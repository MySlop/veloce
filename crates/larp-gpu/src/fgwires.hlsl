// fgwires.hlsl - wire meshes (chain-link fences) for DLSS frame generation (crate::fgwires). One source, compiled
// once per pass with PASS defined, and TILE, the side of the square of texels (or pixels) a thread group does.
//
// Convention, as mvfg.hlsl: motion vectors point from this frame (B, t = 1) to the frame before (A, t = 0), so
// A(p + m(p)) = B(p). Depth is the title's own, whichever way round it runs.
//
// passes: 0 thin (texels clearly nearer than something within 3 texels of them, that a 3x3 opening removes), 1 box
// (over a square around each texel: whether the thin texels are dense, or all of the dense ones, which opens the
// mesh's area), 2 mesh (the area widened, and inside it the depth without the wires and the wire texels), 3 pick
// (the motion of the nearest wire texel within 4 texels, blurred, and the area's feather), 4 redraw (the wires put
// back over a generated frame, at the picture's size).
//
// The masks between the passes are packed: bit i of the word at (x, y) is texel (32 x + i, y), and a texel past the
// part of the depth in use is 0. The passes at render size work on a tile and the texels around it in groupshared
// memory, and read each texel past the frame's edge as the edge's (`inside`, `word_at`), as a pass that reads its
// neighbours from a whole texture does.

cbuffer Constants : register(b0)
{
    uint2 rsz;     // the part of the depth in use (render pixels)
    uint2 vsz;     // the part of the motion vectors in use
    uint2 osz;     // the picture's size
    uint2 tsz;     // the size of our render-size textures
    float2 vscale; // motion vectors to pixels of vsz
    float nearp;   // the plane distances, the lesser and the greater
    float farp;
    float t;       // redraw: the generated frame's time, 0 (A) to 1 (B)
    uint flags;
    int radius;    // box, mesh: the square's texels each side of its middle (at most BOX_MOST)
    uint mode;     // box: 0 density, 1 least
    float scale;   // box density: 1 where the count times scale is above `above`
    float above;
    float feather; // pick: what the feather's 7x7 count is multiplied by
    float sheet;   // pick: what the wire motion's blur multiplies a sum of 5 by, along the rows and then the columns
};

// flags
#define F_DEPTH_INVERTED 1u
#define F_HDR 2u       // the picture is linear scRGB (half float), not display-encoded
#define F_INTERFACE 4u // redraw: in2 is the picture without the title's interface and in3 the one with it
#define F_REDRAW 8u    // mesh: also the area and the wire texels, for the pick and the redraw
#define F_IN_PLACE 16u // redraw: the generated frame is out0's, read and written where the wires go

SamplerState linearClamp : register(s0);

int2 inside(int2 q) { return clamp(q, int2(0, 0), int2(rsz) - 1); }

// 1 at the near plane and 0 at the far one.
float rz_of(float d) { return (flags & F_DEPTH_INVERTED) != 0u ? d : 1.0 - d; }
float meters(float rz)
{
    const float far_inf = nearp / max(rz, 1e-9);
    const float finite = nearp * farp / (nearp + max(rz, 0.0) * (farp - nearp));
    return rz <= 0.0 ? 1e5 : ((farp > 1e6 || farp <= nearp) ? far_inf : finite);
}

// The word of a packed mask with texels 32 wx to 32 wx + 31 of row y, each past the frame's edge read as the edge's.
uint word_at(Texture2D<uint> m, int wx, int y)
{
    y = clamp(y, 0, int(rsz.y) - 1);
    const int last = int(rsz.x) - 1;
    const int lw = last >> 5;
    const uint lb = uint(last) & 31u;
    if (wx < 0)
        return (m.Load(int3(0, y, 0)) & 1u) != 0u ? ~0u : 0u;
    const uint w = m.Load(int3(min(wx, lw), y, 0));
    if (wx > lw)
        return ((w >> lb) & 1u) != 0u ? ~0u : 0u;
    if (wx < lw || lb == 31u)
        return w;
    const uint kept = (2u << lb) - 1u;
    return (w & kept) | (((w >> lb) & 1u) != 0u ? ~kept : 0u);
}

// A row of three words, bit 0 of x first: the 32 texels from bit s (below 64).
uint bits_from(uint3 row, uint s)
{
    const uint lo = s < 32u ? row.x : row.y;
    const uint hi = s < 32u ? row.y : row.z;
    const uint o = s & 31u;
    return o == 0u ? lo : (lo >> o) | (hi << (32u - o));
}

// Such a row with each texel's neighbour on the right, or on the left, in its place.
uint3 from_right(uint3 v) { return uint3((v.x >> 1) | (v.y << 31), (v.y >> 1) | (v.z << 31), v.z >> 1); }
uint3 from_left(uint3 v) { return uint3(v.x << 1, (v.y << 1) | (v.x >> 31), (v.z << 1) | (v.y >> 31)); }

// The bits of a word from texel x0 on that are in the frame.
uint in_frame(int x0)
{
    const int n = int(rsz.x) - x0;
    return n >= 32 ? ~0u : (n <= 0 ? 0u : (1u << uint(n)) - 1u);
}

#if PASS <= 2 && TILE != 32
#error the render-size masks' tiles are a word wide
#endif

#if PASS == 0 // ---------------- thin: t0 the title's depth; u0 the thin texels ----------------
// A tile: the depth within 5 texels of it, and whether each texel within 2 of it is near.
Texture2D<float4> depth_in : register(t0);
RWTexture2D<uint> thin_out : register(u0);
#define DS (TILE + 10)
#define NS (TILE + 4)
groupshared float g_rz[DS * DS];
groupshared float g_most[DS * NS];  // along each row of the depth, the nearest within 3 texels of each near column
groupshared float g_least[DS * NS]; // and the farthest
groupshared uint g_near[NS * 3];    // rows of three words, from 32 texels left of the tile
[numthreads(32, 8, 1)] void main(uint3 gid : SV_GroupID, uint gi : SV_GroupIndex)
{
    const int2 origin = int2(gid.xy) * TILE;
    const int2 d0 = origin - 5, n0 = origin - 2;
    for (uint i = gi; i < DS * DS; i += 256)
        g_rz[i] = rz_of(depth_in.Load(int3(inside(d0 + int2(i % DS, i / DS)), 0)).x);
    for (uint i = gi; i < NS * 3; i += 256)
        g_near[i] = 0u;
    GroupMemoryBarrierWithGroupSync();
    for (uint j = gi; j < DS * NS; j += 256)
    {
        const uint at = (j / NS) * DS + j % NS;
        float most = g_rz[at], least = g_rz[at];
        for (uint k = 1; k <= 6; ++k)
        {
            most = max(most, g_rz[at + k]);
            least = min(least, g_rz[at + k]);
        }
        g_most[j] = most;
        g_least[j] = least;
    }
    GroupMemoryBarrierWithGroupSync();
    // Near: about as near as the nearest thing within 3 texels, with something a fifth farther behind.
    for (uint j = gi; j < NS * NS; j += 256)
    {
        const int2 at = int2(j % NS, j / NS);
        const int2 c = inside(n0 + at);
        const int2 s = c - n0 + int2(0, 3);
        const float rz = g_rz[(c.y - d0.y) * DS + c.x - d0.x];
        float nearest = rz, farthest = rz;
        for (int dy = -3; dy <= 3; ++dy)
        {
            nearest = max(nearest, g_most[(s.y + dy) * NS + s.x]);
            farthest = min(farthest, g_least[(s.y + dy) * NS + s.x]);
        }
        const float z = meters(rz);
        if (z < 1.1 * meters(nearest) && meters(farthest) > 1.2 * z)
        {
            const uint x = uint(at.x) + 30u;
            InterlockedOr(g_near[at.y * 3 + (x >> 5)], 1u << (x & 31u));
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi >= TILE)
        return;
    // A texel stays after a 3x3 opening if some 3x3 block that holds it is all near: such a texel is part of
    // something at least three texels wide and tall, and is no wire. Rows gi to gi + 4 of the near texels.
    uint3 n[5];
    for (uint k = 0; k < 5; ++k)
        n[k] = uint3(g_near[(gi + k) * 3], g_near[(gi + k) * 3 + 1], g_near[(gi + k) * 3 + 2]);
    uint3 rows[5];
    for (uint k = 0; k < 5; ++k)
        rows[k] = n[k] & from_right(n[k]) & from_left(n[k]);
    uint3 opened = uint3(0u, 0u, 0u);
    for (uint k = 0; k < 3; ++k)
    {
        const uint3 eroded = rows[k] & rows[k + 1] & rows[k + 2];
        opened |= eroded | from_right(eroded) | from_left(eroded);
    }
    const int y = origin.y + int(gi);
    if (y < int(rsz.y))
        thin_out[int2(gid.x, y)] = n[2].y & ~opened.y & in_frame(origin.x);
}
#elif PASS == 1 || PASS == 2
// A tile: t0's rows from `radius` above it to `radius` below it, three words each from 32 texels left of it.
#define BOX_MOST 12
#define ROWS (TILE + 2 * BOX_MOST)
Texture2D<uint> bits_in : register(t0);
groupshared uint g_words[ROWS * 3];
groupshared uint g_row[ROWS * TILE]; // density: each row's count around each of the tile's columns; else its word
groupshared uint g_out[TILE];        // the tile's words
void load_rows(uint3 gid, uint gi)
{
    const int y0 = int(gid.y) * TILE - radius;
    for (uint i = gi; i < (TILE + 2 * radius) * 3; i += 256)
        g_words[i] = word_at(bits_in, int(gid.x) - 1 + int(i % 3), y0 + int(i / 3));
    if (gi < TILE)
        g_out[gi] = 0u;
    GroupMemoryBarrierWithGroupSync();
}
uint3 row_of(uint r) { return uint3(g_words[r * 3], g_words[r * 3 + 1], g_words[r * 3 + 2]); }
// The square's least (whether all are ones) or most (whether any is).
void square(bool least, uint gi)
{
    for (uint r = gi; r < TILE + 2 * radius; r += 256)
    {
        const uint3 row = row_of(r);
        uint w = least ? ~0u : 0u;
        for (int d = -radius; d <= radius; ++d)
        {
            const uint v = bits_from(row, uint(32 + d));
            w = least ? w & v : w | v;
        }
        g_row[r] = w;
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi < TILE)
    {
        uint w = least ? ~0u : 0u;
        for (int d = 0; d <= 2 * radius; ++d)
            w = least ? w & g_row[gi + d] : w | g_row[gi + d];
        g_out[gi] = w;
    }
    GroupMemoryBarrierWithGroupSync();
}
// Whether the square's count times `scale` is above `above`.
void dense(uint gi)
{
    const uint side = 2 * radius + 1;
    const uint window = (1u << side) - 1u;
    for (uint j = gi; j < (TILE + 2 * radius) * TILE; j += 256)
        g_row[j] = countbits(bits_from(row_of(j / TILE), 32u + j % TILE - uint(radius)) & window);
    GroupMemoryBarrierWithGroupSync();
    // Down each column, four rows a thread, by a sum that slides.
    const uint x = gi % TILE, y0 = (gi / TILE) * 4;
    uint n = 0;
    for (uint d = 0; d < side; ++d)
        n += g_row[(y0 + d) * TILE + x];
    for (uint k = 0; k < 4; ++k)
    {
        if (k > 0)
            n = n + g_row[(y0 + k + side - 1) * TILE + x] - g_row[(y0 + k - 1) * TILE + x];
        if (float(n) * scale > above)
            InterlockedOr(g_out[y0 + k], 1u << x);
    }
    GroupMemoryBarrierWithGroupSync();
}
#if PASS == 1 // ---------------- box: t0 a mask; u0 the result ----------------
RWTexture2D<uint> bits_out : register(u0);
[numthreads(32, 8, 1)] void main(uint3 gid : SV_GroupID, uint gi : SV_GroupIndex)
{
    load_rows(gid, gi);
    if (mode == 0u)
        dense(gi);
    else
        square(true, gi);
    const int y = int(gid.y) * TILE + int(gi);
    if (gi < TILE && y < int(rsz.y))
        bits_out[int2(gid.x, y)] = g_out[gi] & in_frame(int(gid.x) * TILE);
}
#else // ---------------- mesh: t0 the opened area, t1 the title's depth, t2 the thin texels ----------------
// The area is the opened one widened by the square. u0: the depth frame generation is given: inside the area each
// texel takes the farthest depth within two texels, which takes the wires out and leaves what is behind them whole.
// With F_REDRAW, u1: the area; u2: its wire texels; u3: the same as half floats, for the redraw's filtered reads.
Texture2D<float4> depth_in : register(t1);
Texture2D<uint> thin_in : register(t2);
RWTexture2D<float4> depth_out : register(u0);
RWTexture2D<uint> area_out : register(u1);
RWTexture2D<uint> wires_out : register(u2);
RWTexture2D<float4> wire_texels : register(u3);
[numthreads(32, 8, 1)] void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID, uint gi : SV_GroupIndex)
{
    load_rows(gid, gi);
    square(false, gi);
    const int2 origin = int2(gid.xy) * TILE;
    const bool redraw = (flags & F_REDRAW) != 0u;
    for (uint ty = tid.y; ty < TILE; ty += 8)
    {
        const int2 p = origin + int2(tid.x, ty);
        if (p.x >= int(rsz.x) || p.y >= int(rsz.y))
            break;
        const bool mesh = ((g_out[ty] >> tid.x) & 1u) != 0u;
        const float d = depth_in.Load(int3(p, 0)).x;
        float behind = d;
        if (mesh)
        {
            float rz = rz_of(d);
            for (int dy = -2; dy <= 2; ++dy)
                for (int dx = -2; dx <= 2; ++dx)
                {
                    const float q = depth_in.Load(int3(inside(p + int2(dx, dy)), 0)).x;
                    if (rz_of(q) < rz)
                    {
                        rz = rz_of(q);
                        behind = q;
                    }
                }
        }
        depth_out[p] = float4(behind, 0.0, 0.0, 0.0);
        if (redraw)
        {
            const bool wire = mesh && ((thin_in.Load(int3(gid.x, p.y, 0)) >> tid.x) & 1u) != 0u;
            wire_texels[p] = float4(wire ? 1.0 : 0.0, 0.0, 0.0, 0.0);
        }
    }
    const int y = origin.y + int(gi);
    if (redraw && gi < TILE && y < int(rsz.y))
    {
        const uint area = g_out[gi] & in_frame(origin.x);
        area_out[int2(gid.x, y)] = area;
        wires_out[int2(gid.x, y)] = area & thin_in.Load(int3(gid.x, y, 0));
    }
}
#endif
#elif PASS == 3 // ---------------- pick: t0 the title's depth, t1 its motion vectors, t2 the wire texels, t3 the area ----------------
// The wires of a mesh move as one sheet. Each texel takes the motion of the nearest wire texel within four texels
// (its own where there is none; of equals, the first by rows and then columns), in render pixels, and that is
// blurred over 5x5 (u0). u1: the area's feather, its mean over 7x7. A tile: the wire texels within 6 texels of it,
// the picks within 2 and the area within 3; where none of those texels is a wire, each pick is its own. What the
// blur starts from is rounded to half floats, as a texture of them between passes would hold it.
Texture2D<float4> depth_in : register(t0);
Texture2D<float4> vectors_in : register(t1);
Texture2D<uint> wires_in : register(t2);
Texture2D<uint> area_in : register(t3);
RWTexture2D<float4> motion_out : register(u0);
RWTexture2D<float4> feather_out : register(u1);
#define T TILE
#define WS (T + 12)
#define PS (T + 4)
#define FS (T + 6)
groupshared uint g_wires[WS * 3];  // the wire texels' rows and the area's, three words each from the word before
groupshared uint g_area[FS * 3];   // the tile's
groupshared float g_rz[WS * WS];   // the depth of each wire texel (1 near), -1 elsewhere
groupshared float g_best[WS * PS]; // along each row, the nearest within 4 texels of each pick's column
groupshared uint g_at[WS * PS];    // and where it is
groupshared float2 g_pick[PS * PS];
groupshared float2 g_rows[PS * T];
groupshared uint g_frows[FS * T];
groupshared uint g_any;            // whether a wire texel is in the tile's rows of them
float2 motion(int2 q)
{
    const int2 v = clamp(int2((float2(q) + 0.5) * float2(vsz) / float2(rsz)), int2(0, 0), int2(vsz) - 1);
    return vectors_in.Load(int3(v, 0)).xy * vscale * float2(rsz) / float2(vsz);
}
float2 as_half(float2 v) { return f16tof32(f32tof16(v)); }
[numthreads(T, T, 1)] void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID, uint gi : SV_GroupIndex)
{
    const int2 origin = int2(gid.xy) * T;
    const int2 w0 = origin - 6, p0 = origin - 2, f0 = origin - 3;
    const int bw = (origin.x >> 5) - 1;
    if (gi == 0)
        g_any = 0u;
    GroupMemoryBarrierWithGroupSync();
    for (uint i = gi; i < WS * 3; i += T * T)
    {
        g_wires[i] = word_at(wires_in, bw + int(i % 3), w0.y + int(i / 3));
        if (g_wires[i] != 0u)
            g_any = 1u;
    }
    for (uint i = gi; i < FS * 3; i += T * T)
        g_area[i] = word_at(area_in, bw + int(i % 3), f0.y + int(i / 3));
    GroupMemoryBarrierWithGroupSync();
    const bool wires = g_any != 0u;
    for (uint i = gi; wires && i < WS * WS; i += T * T)
    {
        const int2 q = w0 + int2(i % WS, i / WS);
        const uint x = uint(q.x - 32 * bw);
        const bool wire = ((g_wires[(i / WS) * 3 + (x >> 5)] >> (x & 31u)) & 1u) != 0u;
        g_rz[i] = wire ? rz_of(depth_in.Load(int3(inside(q), 0)).x) : -1.0;
    }
    for (uint j = gi; j < FS * T; j += T * T)
    {
        const uint r = j / T;
        const uint3 row = uint3(g_area[r * 3], g_area[r * 3 + 1], g_area[r * 3 + 2]);
        g_frows[j] = countbits(bits_from(row, uint(f0.x + int(j % T) - 32 * bw)) & 0x7fu);
    }
    GroupMemoryBarrierWithGroupSync();
    for (uint j = gi; wires && j < WS * PS; j += T * T)
    {
        const int y = int(j / PS), x = int(j % PS);
        float best = -1.0;
        uint at = 0;
        for (int dx = -4; dx <= 4; ++dx)
        {
            const float rz = g_rz[y * WS + x + 4 + dx];
            if (rz > best)
            {
                best = rz;
                const int2 q = inside(int2(p0.x + x + dx, w0.y + y));
                at = uint(q.x) | (uint(q.y) << 16);
            }
        }
        g_best[j] = best;
        g_at[j] = at;
    }
    GroupMemoryBarrierWithGroupSync();
    for (uint k = gi; k < PS * PS; k += T * T)
    {
        const int2 s = inside(p0 + int2(k % PS, k / PS));
        const int2 c = s - w0;
        float best = wires ? g_rz[c.y * WS + c.x] : -1.0;
        int2 at = s;
        for (int dy = -4; wires && dy <= 4; ++dy)
        {
            const uint e = uint(c.y + dy) * PS + uint(s.x - p0.x);
            if (g_best[e] > best)
            {
                best = g_best[e];
                at = int2(g_at[e] & 0xffffu, g_at[e] >> 16);
            }
        }
        g_pick[k] = as_half(motion(at));
    }
    GroupMemoryBarrierWithGroupSync();
    for (uint j = gi; j < PS * T; j += T * T)
    {
        const uint at = (j / T) * PS + j % T + 2;
        float2 v = g_pick[at];
        for (uint i = 1; i <= 2; ++i)
            v = v + g_pick[at - i] + g_pick[at + i];
        g_rows[j] = as_half(v * sheet);
    }
    GroupMemoryBarrierWithGroupSync();
    const int2 p = origin + int2(tid.xy);
    if (p.x >= int(rsz.x) || p.y >= int(rsz.y))
        return;
    const uint at = (tid.y + 2) * T + tid.x;
    float2 v = g_rows[at];
    for (uint i = 1; i <= 2; ++i)
        v = v + g_rows[at - i * T] + g_rows[at + i * T];
    motion_out[p] = float4(v * sheet, 0.0, 0.0);
    uint n = 0;
    for (uint d = 0; d <= 6; ++d)
        n += g_frows[(tid.y + d) * T + tid.x];
    feather_out[p] = float4(float(n) * feather, 0.0, 0.0, 0.0);
}
#elif PASS == 4 // ---------------- redraw: the wires over a generated frame ----------------
// in0 the generated frame as frame generation made it (with F_IN_PLACE, out0 is), in1 the picture before (A), in2
// this frame's (B), both without the title's interface where there is such a picture, in3 this frame's with it, in4
// the wire texels, in5 the area's feather, in6 the wire motion (render pixels). out0: the generated frame.
//
// Frame generation is taught on solid things: through a mesh it blurs the wires and smears what is behind them
// into them. The wires need no guessing. They are in both of the title's pictures and they move as one sheet with
// a motion the title gives, so each wire pixel of the generated frame is the two pictures' own pixels along that
// motion, and frame generation's frame is kept between the wires.
Texture2D<float4> in0 : register(t0);
Texture2D<float4> in1 : register(t1);
Texture2D<float4> in2 : register(t2);
Texture2D<float4> in3 : register(t3);
Texture2D<float4> in4 : register(t4);
Texture2D<float4> in5 : register(t5);
Texture2D<float4> in6 : register(t6);
RWTexture2D<float4> out0 : register(u0);
float2 uv_of(float2 o)
{
    // A place in the picture, as a place in our render-size textures (their part in use).
    const float2 r = clamp(o * float2(rsz) / float2(osz), float2(0.5, 0.5), float2(rsz) - 0.5);
    return r / float2(tsz);
}
[numthreads(TILE, TILE, 1)] void main(uint3 id : SV_DispatchThreadID)
{
    const int2 p = int2(id.xy);
    if (p.x >= int(osz.x) || p.y >= int(osz.y))
        return;
    const bool in_place = (flags & F_IN_PLACE) != 0u;
    const float2 pos = float2(p) + 0.5;
    const float2 up = float2(osz) / float2(rsz);
    // The motion of the sheet where this pixel's wire is in B: found by stepping, as it is given at B's places.
    float2 w = in6.SampleLevel(linearClamp, uv_of(pos), 0.0).xy * up;
    for (int i = 0; i < 3; ++i)
        w = in6.SampleLevel(linearClamp, uv_of(pos - (1.0 - t) * w), 0.0).xy * up;
    const float2 b = pos - (1.0 - t) * w;
    const float2 a = pos + t * w;
    float k = in5.SampleLevel(linearClamp, uv_of(b), 0.0).x;
    if (k > 0.0 && all(a >= 0.0) && all(b >= 0.0) && all(a <= float2(osz)) && all(b <= float2(osz)))
    {
        // A wire's texel covers the pixels it was upscaled to and a pixel around them.
        float wire = 0.0;
        for (int dy = -1; dy <= 1; ++dy)
            for (int dx = -1; dx <= 1; ++dx)
                wire = max(wire, in4.SampleLevel(linearClamp, uv_of(b + float2(dx, dy)), 0.0).x);
        k *= saturate(wire);
        if ((flags & F_INTERFACE) != 0u && k > 0.0)
        {
            // The title's interface stays where it is: no wire is drawn over it.
            const float3 with = in3.Load(int3(p, 0)).rgb;
            const float3 bare = in2.Load(int3(p, 0)).rgb;
            const float3 d = abs(with - bare);
            float over = max(d.r, max(d.g, d.b));
            if ((flags & F_HDR) != 0u)
                over /= max(1.0, max(max(with.r, max(with.g, with.b)), max(bare.r, max(bare.g, bare.b))));
            k *= 1.0 - saturate(over * 64.0);
        }
        if (k > 0.0)
        {
            const float3 ca = in1.SampleLevel(linearClamp, a / float2(osz), 0.0).rgb;
            const float3 cb = in2.SampleLevel(linearClamp, b / float2(osz), 0.0).rgb;
            float4 shown = in_place ? out0[p] : in0.Load(int3(p, 0));
            shown.rgb = lerp(shown.rgb, lerp(ca, cb, t), k);
            out0[p] = shown;
            return;
        }
    }
    if (!in_place)
        out0[p] = in0.Load(int3(p, 0));
}
#endif
