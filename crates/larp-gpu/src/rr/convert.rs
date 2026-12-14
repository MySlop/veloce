//! Compute pass that converts the title's G-buffer targets into the linear guides
//! expected by DLSS Ray Reconstruction (`NVSDK_NGX_Feature_SuperSamplingDenoising`):
//! - Diffuse albedo (`RGBA16F`, linearized via sRGB SRV when the backing is typeless)
//! - Specular albedo (`RGBA16F`, integrated with `EnvBRDFApprox2` from F0 and signed N·V)
//! - Normals + packed roughness (`RGBA16F`, `oct24` decoded + normalized, `1 - gloss`)
//! - Optional specular reflection hit distance (`R16F`, decoded from full-res signed `RGBA16F`
//!   or half-res `RG16F` reflection hit distance — never primary camera depth)
//! - Optional HDR emissive reactive mask (`R8_UNORM`, folded into the same 8x8 dispatch)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{HitKind, Map, Normals, Roughness, Specular};
use crate::barriers::{Texture, record_textures, srv_to_uav_around};
use crate::host::HostList;

pub(super) const NOV: f32 = 0.5;
pub(super) const UNWRITTEN: f32 = 0.5;
const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
const HIT_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16_FLOAT;
const REACTIVE_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8_UNORM;
const GROUP: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Kinds {
    pub oct24: bool,
    pub rough_channel: u32,
    pub gloss: bool,
    pub specular: u32,
    pub same_normal_rough: bool,
}

impl Kinds {
    pub(super) fn of(map: &Map) -> Kinds {
        Kinds {
            oct24: map.normals_kind == Normals::Oct24,
            rough_channel: if map.roughness == Roughness::Packed { 3 } else { 0 },
            gloss: matches!(map.roughness, Roughness::Gloss(_)),
            specular: match map.specular_kind {
                Specular::Albedo => 0,
                Specular::F0 => 1,
                Specular::F0Squared => 2,
            },
            same_normal_rough: map.normals == map.roughness_slot(),
        }
    }

    fn defines(&self) -> String {
        format!(
            "#define OCT24 {}\n#define ROUGH_CHANNEL {}\n#define GLOSS {}\n#define SPECULAR {}\n#define SAME_NORMAL_ROUGH {}\n#define UNWRITTEN {:?}\n",
            u32::from(self.oct24),
            self.rough_channel,
            u32::from(self.gloss),
            self.specular,
            u32::from(self.same_normal_rough),
            UNWRITTEN
        )
    }
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=23, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=5))"
cbuffer Constants : register(b0) {
    uint width;
    uint height;
    float nov;
    uint camera;
    float3 right;
    float inv_scale_x;
    float3 up;
    float inv_scale_y;
    float3 back;
    uint flags;
    float pre_exposure;
    float inv_width;
    float inv_height;
    float hit_scale_x;
    float hit_scale_y;
    uint hit_max_x;
    uint hit_max_y;
};
Texture2D<float4> albedo_in : register(t0);
Texture2D<float4> normals_in : register(t1);
Texture2D<float4> rough_in : register(t2);
Texture2D<float4> specular_in : register(t3);
Texture2D<float4> hit_in : register(t4);
Texture2D<float4> color_in : register(t5);
RWTexture2D<float4> albedo_out : register(u0);
RWTexture2D<float4> specular_out : register(u1);
RWTexture2D<float4> normals_out : register(u2);
RWTexture2D<float> hit_out : register(u3);
RWTexture2D<unorm float> reactive_out : register(u4);

float3 oct24(float3 gba) {
    uint3 b = (uint3)round(saturate(gba) * 255.0);
    uint p = b.x | (b.y << 8) | (b.z << 16);
    float2 e = float2((float)(p & 0xfff), (float)((p >> 12) & 0xfff)) / 2047.5 - 1.0;
    float3 n = float3(e, 1.0 - abs(e.x) - abs(e.y));
    float t = saturate(-n.z);
    n.x -= n.x >= 0.0 ? t : -t;
    n.y -= n.y >= 0.0 ? t : -t;
    return n;
}

float3 EnvBRDFApprox2(float3 SpecularColor, float alpha, float NoV) {
    // Clamp after abs: grazing/back-facing normal-mapped surfaces must keep |N.V|.
    NoV = saturate(abs(NoV));
    float4 X;
    X.x = 1.f;
    X.y = NoV;
    X.z = NoV * NoV;
    X.w = NoV * X.z;
    float4 Y;
    Y.x = 1.f;
    Y.y = alpha;
    Y.z = alpha * alpha;
    Y.w = alpha * Y.z;
    float2x2 M1 = float2x2(0.99044f, -1.28514f, 1.29678f, -0.755907f);
    float3x3 M2 = float3x3(1.f, 2.92338f, 59.4188f, 20.3225f, -27.0302f, 222.592f, 121.563f, 626.13f, 316.627f);
    float2x2 M3 = float2x2(0.0365463f, 3.32707f, 9.0632f, -9.04756f);
    float3x3 M4 = float3x3(1.f, 3.59685f, -1.36772f, 9.04401f, -16.3174f, 9.22949f, 5.56589f, 19.7886f, -20.2123f);
    float bias = dot(mul(M1, X.xy), Y.xy) * rcp(dot(mul(M2, X.xyw), Y.xyw));
    float scale = dot(mul(M3, X.xy), Y.xy) * rcp(dot(mul(M4, X.xzw), Y.xyw));
    bias *= saturate(SpecularColor.g * 50);
    return mad(SpecularColor, max(0, scale), max(0, bias));
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) {
        return;
    }
    uint hit_mode = flags & 3u;
    if (hit_mode != 0u) {
        uint2 hit_xy = (hit_max_x + 1u == width && hit_max_y + 1u == height)
            ? id.xy
            : min(uint2((float)id.x * hit_scale_x, (float)id.y * hit_scale_y), uint2(hit_max_x, hit_max_y));
        float raw = hit_in[hit_xy].x;
        float hit_distance;
        if (hit_mode == 1u) {
            // Full-res bilateral-upsampled reflection hit distance (`RGBA16F`):
            // sign bit encodes validity; abs(.x) is world-space distance in meters (10000.0 miss).
            hit_distance = isfinite(raw) ? clamp(abs(raw), 0.0, 10000.0) : 0.0;
        } else {
            // Half-res SSR/RT reflection hit distance (`RG16F`):
            // .x is world-space Euclidean distance in meters, < 0.0 on miss/untraced.
            hit_distance = (isfinite(raw) && raw > 0.0) ? min(raw, 10000.0) : 0.0;
        }
        hit_out[id.xy] = hit_distance;
    }
    float4 normal_texel = normals_in[id.xy];
    float3 albedo = albedo_in[id.xy].rgb;
    float3 specular = specular_in[id.xy].rgb;
    if ((flags & 4u) != 0u) {
        float3 c = color_in[id.xy].rgb;
        float3 safe = all(isfinite(c)) ? max(c, 0.0) : float3(0.0, 0.0, 0.0);
        float exposed_luma = dot(safe, float3(0.2126, 0.7152, 0.0722)) / max(pre_exposure, 1e-4);
        float albedo_luma = dot(saturate(albedo), float3(0.2126, 0.7152, 0.0722));
        // Only flag extreme HDR emissives (neon, headlights, fire) so sunlit diffuse
        // surfaces and shadow penumbras never reject temporal history.
        float emissive_ratio = exposed_luma / max(albedo_luma, 0.05);
        float emissive_gate = saturate((emissive_ratio - 24.0) / 16.0);
        reactive_out[id.xy] = saturate((exposed_luma - 12.0) / 24.0) * emissive_gate * 0.75;
    }
    if (!any(normal_texel.rgb) && !any(albedo) && !any(specular)) {
        albedo_out[id.xy] = float4(UNWRITTEN, UNWRITTEN, UNWRITTEN, 1.0);
        specular_out[id.xy] = float4(0.0, 0.0, 0.0, 1.0);
        normals_out[id.xy] = float4(0.0, 0.0, 0.0, 0.0);
        return;
    }
#if OCT24
    float3 n = oct24(normal_texel.gba);
#else
    float3 n = normal_texel.rgb;
#endif
    float length_squared = dot(n, n);
    n = length_squared > 1e-12 ? n * rsqrt(length_squared) : float3(0.0, 0.0, 1.0);
#if SAME_NORMAL_ROUGH
    float roughness = saturate(normal_texel[ROUGH_CHANNEL]);
#else
    float roughness = saturate(rough_in[id.xy][ROUGH_CHANNEL]);
#endif
#if GLOSS
    roughness = 1.0 - roughness;
#endif
#if SPECULAR == 2
    float3 x2 = specular * specular;
    specular = x2 * (2.0 - x2);
#endif
    float n_dot_v = nov;
    if (camera != 0) {
        float2 ndc = float2(((float)id.x + 0.5) * inv_width * 2.0 - 1.0, 1.0 - ((float)id.y + 0.5) * inv_height * 2.0);
        float3 ray = normalize((ndc.x * inv_scale_x) * right + (ndc.y * inv_scale_y) * up - back);
        // Preserve signed N.V until EnvBRDFApprox2 applies abs() before saturate().
        n_dot_v = dot(n, -ray);
    }
#if SPECULAR != 0
    specular = EnvBRDFApprox2(specular, roughness * roughness, n_dot_v);
#endif
    albedo_out[id.xy] = float4(albedo, 1.0);
    specular_out[id.xy] = float4(specular, 1.0);
    normals_out[id.xy] = float4(n, roughness);
}
"#;

struct Made {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

unsafe impl Send for Made {}
unsafe impl Sync for Made {}

impl Made {
    fn new(device: &ID3D12Device, kinds: Kinds) -> Result<Made, String> {
        let source = format!("{}{SOURCE}", kinds.defines());
        let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .map_err(|e| format!("HLSL compile: {e}"))?;
        // SAFETY: valid compiled DXBC blob containing `[RootSignature(RS)]`.
        unsafe {
            let root: ID3D12RootSignature = device
                .CreateRootSignature(0, &code)
                .map_err(|e| format!("CreateRootSignature: {e}"))?;
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("CreateComputePipelineState: {e}"))?;
            Ok(Made { root, pso })
        }
    }
}

fn made(device: &ID3D12Device, kinds: Kinds) -> Result<&'static Made, String> {
    static MADE: OnceLock<Result<(Kinds, Made), String>> = OnceLock::new();
    let entry = MADE.get_or_init(|| {
        let res = Made::new(device, kinds).map(|m| (kinds, m));
        match &res {
            Ok(_) => tracing::info!(?kinds, "Ray Reconstruction: G-buffer conversion pass ready"),
            Err(why) => tracing::warn!("Ray Reconstruction: conversion pass failed: {why}"),
        }
        res
    });
    match entry {
        Ok((k, m)) if *k == kinds => Ok(m),
        Ok((k, _)) => Err(format!("compiled for {k:?}, asked for {kinds:?}")),
        Err(why) => Err(why.clone()),
    }
}

pub(super) struct Input<'a> {
    pub texture: &'a ID3D12Resource,
    pub view_format: u32,
}

pub(super) fn view_format(input: &Input<'_>) -> DXGI_FORMAT {
    // SAFETY: live D3D12 resource.
    let own = unsafe { input.texture.GetDesc() }.Format;
    if super::typeless(own.0 as u32) { DXGI_FORMAT(input.view_format as i32) } else { own }
}

/// Converts a typeless float texture format into its concrete SRV float format so
/// `CreateShaderResourceView` is valid under the D3D12 debug layer.
fn concrete_float_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format.0 as u32 {
        9 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        33 => DXGI_FORMAT_R16G16_FLOAT,
        39 => DXGI_FORMAT_R32_FLOAT,
        53 => DXGI_FORMAT_R16_FLOAT,
        1 => DXGI_FORMAT_R32G32B32A32_FLOAT,
        _ => format,
    }
}

struct Targets {
    size: [u32; 2],
    core: [ID3D12Resource; 3],
    hit: Option<ID3D12Resource>,
    reactive: Option<ID3D12Resource>,
}

struct TargetSet {
    core: [ID3D12Resource; 3],
    hit: Option<ID3D12Resource>,
    reactive: Option<ID3D12Resource>,
}

unsafe impl Send for Targets {}
static TARGETS: Mutex<Option<Targets>> = Mutex::new(None);

/// Persistent ring of small shader-visible descriptor heaps reused across frames
/// so Ray Reconstruction never calls `CreateDescriptorHeap` per frame.
const HEAP_RING_LEN: usize = 6;

struct HeapRing {
    heaps: [ID3D12DescriptorHeap; HEAP_RING_LEN],
    step: usize,
    next: usize,
}

// SAFETY: D3D12 descriptor heaps are free-threaded; each slot is written only
// once every `HEAP_RING_LEN` (6) frames, well after earlier GPU submissions using
// that slot have retired.
unsafe impl Send for HeapRing {}
static HEAP_RING: Mutex<Option<HeapRing>> = Mutex::new(None);

pub(super) fn release_targets() {
    let targets = TARGETS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let ring = HEAP_RING.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(targets);
    drop(ring);
}

fn next_descriptor_heap(device: &ID3D12Device) -> windows::core::Result<(ID3D12DescriptorHeap, usize)> {
    let mut guard = HEAP_RING.lock().unwrap_or_else(|e| e.into_inner());
    let ring = match guard.as_mut() {
        Some(r) => r,
        None => {
            let desc = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 11,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            };
            let mut heaps = Vec::with_capacity(HEAP_RING_LEN);
            for _ in 0..HEAP_RING_LEN {
                // SAFETY: plain shader-visible descriptor heap creation.
                heaps.push(unsafe { device.CreateDescriptorHeap(&desc) }?);
            }
            let heaps: [ID3D12DescriptorHeap; HEAP_RING_LEN] = heaps
                .try_into()
                .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            // SAFETY: plain device query.
            let step = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
            guard.insert(HeapRing { heaps, step, next: 0 })
        }
    };
    let slot = ring.next;
    ring.next = (slot + 1) % HEAP_RING_LEN;
    Ok((ring.heaps[slot].clone(), ring.step))
}

fn create_texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> windows::core::Result<ID3D12Resource> {
    let mut texture: Option<ID3D12Resource> = None;
    let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    // SAFETY: committed texture created in `D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE` (`LAYOUT_SHADER_RESOURCE`).
    unsafe {
        device.CreateCommittedResource(
            &props,
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(size[0]),
                Height: size[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
            None,
            &mut texture,
        )?;
    }
    let texture = texture.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
    crate::hostmem::committed(crate::hostmem::Pool::Textures, &props, &texture);
    Ok(texture)
}

fn targets(
    device: &ID3D12Device,
    size: [u32; 2],
    need_hit: bool,
    need_reactive: bool,
) -> Result<TargetSet, String> {
    let mut guard = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = guard.as_mut() && t.size == size {
        if need_hit && t.hit.is_none() {
            t.hit = Some(
                create_texture(device, size, HIT_FORMAT)
                    .map_err(|e| format!("failed creating {}x{} RR hit guide texture: {e}", size[0], size[1]))?,
            );
        }
        if need_reactive && t.reactive.is_none() {
            t.reactive = Some(
                create_texture(device, size, REACTIVE_FORMAT)
                    .map_err(|e| format!("failed creating {}x{} RR reactive guide texture: {e}", size[0], size[1]))?,
            );
        }
        return Ok(TargetSet {
            core: t.core.clone(),
            hit: if need_hit { t.hit.clone() } else { None },
            reactive: if need_reactive { t.reactive.clone() } else { None },
        });
    }
    let made = (|| -> windows::core::Result<Targets> {
        Ok(Targets {
            size,
            core: [
                create_texture(device, size, FORMAT)?,
                create_texture(device, size, FORMAT)?,
                create_texture(device, size, FORMAT)?,
            ],
            hit: if need_hit { Some(create_texture(device, size, HIT_FORMAT)?) } else { None },
            reactive: if need_reactive { Some(create_texture(device, size, REACTIVE_FORMAT)?) } else { None },
        })
    })()
    .map_err(|e| format!("failed creating {}x{} RR guide textures: {e}", size[0], size[1]))?;
    tracing::info!(
        ?size,
        hit = need_hit,
        reactive = need_reactive,
        "Ray Reconstruction: created 3x RGBA16F guide textures"
    );
    let out = TargetSet {
        core: made.core.clone(),
        hit: made.hit.clone(),
        reactive: made.reactive.clone(),
    };
    *guard = Some(made);
    Ok(out)
}

fn make_views(
    device: &ID3D12Device,
    inputs: &[Input<'_>; 4],
    hit: Option<&ID3D12Resource>,
    color: Option<&ID3D12Resource>,
    outputs: &TargetSet,
) -> windows::core::Result<ID3D12DescriptorHeap> {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let srv = |format: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
    };
    let uav = |format: DXGI_FORMAT| D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
    };
    let (heap, step) = next_descriptor_heap(device)?;
    // SAFETY: writes views into a retired slot of our private shader-visible ring heap.
    unsafe {
        let start = heap.GetCPUDescriptorHandleForHeapStart();
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + i * step };
        for (i, input) in inputs.iter().enumerate() {
            device.CreateShaderResourceView(input.texture, Some(&srv(view_format(input))), at(i));
        }
        let hit_format = hit.map_or(FORMAT, |h| concrete_float_format(h.GetDesc().Format));
        device.CreateShaderResourceView(hit, Some(&srv(hit_format)), at(4));
        let color_format = color.map_or(FORMAT, |c| concrete_float_format(c.GetDesc().Format));
        device.CreateShaderResourceView(color, Some(&srv(color_format)), at(5));
        for (i, output) in outputs.core.iter().enumerate() {
            device.CreateUnorderedAccessView(output, None, Some(&uav(FORMAT)), at(6 + i));
        }
        device.CreateUnorderedAccessView(outputs.hit.as_ref(), None, Some(&uav(HIT_FORMAT)), at(9));
        device.CreateUnorderedAccessView(outputs.reactive.as_ref(), None, Some(&uav(REACTIVE_FORMAT)), at(10));
        if !LOGGED.swap(true, Ordering::Relaxed) {
            tracing::info!(
                hit = hit.is_some(),
                hit_format = hit_format.0,
                reactive = color.is_some(),
                color_format = color_format.0,
                "Ray Reconstruction: guide heap ready"
            );
        }
        Ok(heap)
    }
}

fn constants(
    render: [u32; 2],
    view: Option<super::View>,
    hit: Option<(HitKind, [u32; 2])>,
    reactive: bool,
    pre_exposure: f32,
) -> [u32; 23] {
    let camera = view.filter(|v| v.scale[0] > 0.0 && v.scale[1] > 0.0);
    let (hit_mode, hit_size) = match hit {
        None => (0u32, [0u32; 2]),
        Some((HitKind::FullResSigned, size)) => (1u32, size),
        Some((HitKind::HalfResSignedMiss, size)) => (2u32, size),
    };
    let flags = hit_mode | (u32::from(reactive) << 2);
    let exposure = if pre_exposure.is_finite() && pre_exposure > 0.0 { pre_exposure } else { 1.0 };
    let inv_width = if render[0] > 0 { 1.0f32 / render[0] as f32 } else { 0.0 };
    let inv_height = if render[1] > 0 { 1.0f32 / render[1] as f32 } else { 0.0 };
    let hit_scale_x = hit_size[0] as f32 * inv_width;
    let hit_scale_y = hit_size[1] as f32 * inv_height;
    let hit_max_x = hit_size[0].saturating_sub(1);
    let hit_max_y = hit_size[1].saturating_sub(1);
    let mut words = [
        render[0],
        render[1],
        NOV.to_bits(),
        u32::from(camera.is_some()),
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        flags,
        exposure.to_bits(),
        inv_width.to_bits(),
        inv_height.to_bits(),
        hit_scale_x.to_bits(),
        hit_scale_y.to_bits(),
        hit_max_x,
        hit_max_y,
    ];
    if let Some(v) = camera {
        for (row, axis) in v.view_to_world.iter().take(3).enumerate() {
            words[4 + row * 4..7 + row * 4].copy_from_slice(&[axis[0], axis[1], axis[2]].map(f32::to_bits));
        }
        (words[7], words[11]) = ((1.0f32 / v.scale[0]).to_bits(), (1.0f32 / v.scale[1]).to_bits());
    }
    words
}

fn barriers_for(outputs: &TargetSet) -> ([Texture; 5], [Texture; 5], usize) {
    let p0 = srv_to_uav_around(&outputs.core[0]);
    let p1 = srv_to_uav_around(&outputs.core[1]);
    let p2 = srv_to_uav_around(&outputs.core[2]);
    let mut to_uav = [p0[0], p1[0], p2[0], p0[0], p0[0]];
    let mut to_srv = [p0[1], p1[1], p2[1], p0[1], p0[1]];
    let mut len = 3usize;
    if let Some(hit) = &outputs.hit {
        let p = srv_to_uav_around(hit);
        to_uav[len] = p[0];
        to_srv[len] = p[1];
        len += 1;
    }
    if let Some(reactive) = &outputs.reactive {
        let p = srv_to_uav_around(reactive);
        to_uav[len] = p[0];
        to_srv[len] = p[1];
        len += 1;
    }
    (to_uav, to_srv, len)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record(
    list: &HostList,
    render: [u32; 2],
    kinds: Kinds,
    inputs: &[Input<'_>; 4],
    hit: Option<(&ID3D12Resource, HitKind)>,
    color: Option<&ID3D12Resource>,
    view: Option<super::View>,
    pre_exposure: f32,
) -> Result<[ID3D12Resource; 5], String> {
    let Some(host) = crate::host::host() else {
        return Err("host device unavailable".to_owned());
    };
    let made = made(&host.device, kinds)?;
    let (hit_res, hit_arg) = match hit {
        Some((r, k)) => {
            // SAFETY: live D3D12 resource.
            let desc = unsafe { r.GetDesc() };
            (Some(r), Some((k, [desc.Width as u32, desc.Height])))
        }
        None => (None, None),
    };
    let outputs = targets(&host.device, render, hit_res.is_some(), color.is_some())?;
    let heap = make_views(&host.device, inputs, hit_res, color, &outputs)
        .map_err(|e| format!("failed creating RR guide descriptor heap: {e}"))?;
    let words = constants(render, view, hit_arg, color.is_some(), pre_exposure);
    for tex in &outputs.core {
        list.keep(tex);
    }
    if let Some(tex) = &outputs.hit {
        list.keep(tex);
    }
    if let Some(tex) = &outputs.reactive {
        list.keep(tex);
    }
    list.keep(&heap);

    let (to_uav, to_srv, barrier_len) = barriers_for(&outputs);
    record_textures(&list.list, &to_uav[..barrier_len]);
    // SAFETY: open command list, private shader-visible heap & compiled root signature/PSO.
    unsafe {
        list.list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.list.SetComputeRootSignature(&made.root);
        list.list.SetPipelineState(&made.pso);
        list.list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
        list.list.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        list.list.Dispatch(render[0].div_ceil(GROUP), render[1].div_ceil(GROUP), 1);
    }
    record_textures(&list.list, &to_srv[..barrier_len]);
    let [albedo, specular, normals] = outputs.core;
    let hit_out = outputs.hit.unwrap_or_else(|| albedo.clone());
    let reactive_out = outputs.reactive.unwrap_or_else(|| albedo.clone());
    Ok([albedo, specular, normals, hit_out, reactive_out])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convert_hlsl_compiles_for_default_and_separate_roughness_kinds() {
        let map = Map::parse(super::super::BUILT_IN).unwrap();
        let kinds = Kinds::of(&map);
        assert!(kinds.same_normal_rough);
        let source = format!("{}{SOURCE}", kinds.defines());
        let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .expect("RR convert HLSL must compile under FXC cs_5_1 with SAME_NORMAL_ROUGH=1");
        assert!(!code.is_empty());

        let separate = Kinds { same_normal_rough: false, ..kinds };
        let source_sep = format!("{}{SOURCE}", separate.defines());
        let code_sep = crate::host::compile(&source_sep, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .expect("RR convert HLSL must compile under FXC cs_5_1 with SAME_NORMAL_ROUGH=0");
        assert!(!code_sep.is_empty());
        assert!(!SOURCE.contains("GetDimensions("));
        assert!(SOURCE.contains("#if SAME_NORMAL_ROUGH"));
    }

    #[test]
    fn oct24_extracts_x_from_low_12_bits_and_y_from_high_12_bits() {
        assert!(SOURCE.contains("float2((float)(p & 0xfff), (float)((p >> 12) & 0xfff))"));
        let decode = |gba: [u8; 3]| -> [f32; 3] {
            let p = u32::from(gba[0]) | (u32::from(gba[1]) << 8) | (u32::from(gba[2]) << 16);
            let ex = (p & 0xfff) as f32 / 2047.5 - 1.0;
            let ey = ((p >> 12) & 0xfff) as f32 / 2047.5 - 1.0;
            let mut n = [ex, ey, 1.0 - ex.abs() - ey.abs()];
            let t = (-n[2]).clamp(0.0, 1.0);
            n[0] -= if n[0] >= 0.0 { t } else { -t };
            n[1] -= if n[1] >= 0.0 { t } else { -t };
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            [n[0] / len, n[1] / len, n[2] / len]
        };
        let xq = 3071u32; // ~+0.5 in [0, 4095]
        let yq = 1024u32; // ~-0.5 in [0, 4095]
        let p = xq | (yq << 12);
        let gba = [(p & 0xff) as u8, ((p >> 8) & 0xff) as u8, ((p >> 16) & 0xff) as u8];
        let n = decode(gba);
        assert!(n[0] > 0.4 && n[1] < -0.4 && n[2] < 0.1);
    }

    #[test]
    fn specular_nov_clamps_after_absolute_value_for_back_facing_normals() {
        let nov = |value: f32| value.abs().clamp(0.0, 1.0);
        assert_eq!(nov(-0.75), 0.75);
        assert_eq!(nov(-1.5), 1.0);
        assert_eq!(nov(0.5), 0.5);
        assert!(SOURCE.contains("NoV = saturate(abs(NoV));"));
        assert!(SOURCE.contains("n_dot_v = dot(n, -ray);"));
        assert!(!SOURCE.contains("n_dot_v = saturate(dot(n, -ray));"));
    }

    #[test]
    fn constants_encode_hit_modes_reciprocals_and_reactive_flag_cleanly() {
        let none = constants([1488, 832], None, None, false, 1.0);
        assert_eq!(none[15], 0);
        assert_eq!(none[17], (1.0f32 / 1488.0).to_bits());
        assert_eq!(none[18], (1.0f32 / 832.0).to_bits());

        let full = constants([1488, 832], None, Some((HitKind::FullResSigned, [1488, 832])), false, 1.0);
        assert_eq!(full[15], 1);
        assert_eq!(full[21], 1487);
        assert_eq!(full[22], 831);

        let half = constants([1488, 832], None, Some((HitKind::HalfResSignedMiss, [744, 416])), false, 1.0);
        assert_eq!(half[15], 2);
        assert_eq!(half[19], (744.0f32 / 1488.0).to_bits());
        assert_eq!(half[20], (416.0f32 / 832.0).to_bits());
        assert_eq!(half[21], 743);
        assert_eq!(half[22], 415);

        let view = super::super::View {
            world_to_view: [[0.0; 4]; 4],
            view_to_world: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            position: [0.0; 3],
            scale: [2.0, 4.0],
        };
        let with_cam = constants([1488, 832], Some(view), Some((HitKind::FullResSigned, [1488, 832])), true, 2.5);
        assert_eq!(with_cam[7], 0.5f32.to_bits());
        assert_eq!(with_cam[11], 0.25f32.to_bits());
        assert_eq!(with_cam[15], 5);
        assert_eq!(with_cam[16], 2.5f32.to_bits());
        assert_eq!(
            constants([1488, 832], None, Some((HitKind::HalfResSignedMiss, [744, 416])), true, 0.0)[16],
            1.0f32.to_bits()
        );
        assert_eq!(
            constants([1488, 832], None, Some((HitKind::HalfResSignedMiss, [744, 416])), true, f32::NAN)[16],
            1.0f32.to_bits()
        );
        assert_eq!(concrete_float_format(DXGI_FORMAT_R16G16B16A16_TYPELESS), DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert_eq!(concrete_float_format(DXGI_FORMAT_R16G16_TYPELESS), DXGI_FORMAT_R16G16_FLOAT);
        assert!(SOURCE.contains("emissive_ratio"));
    }

    #[test]
    fn descriptor_heap_ring_reuses_fixed_slots_without_per_frame_recreation() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::core::Interface;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            return;
        }
        let device = device.expect("device");
        release_targets();
        let mut first_cycle = Vec::with_capacity(HEAP_RING_LEN);
        for _ in 0..HEAP_RING_LEN {
            let (h, step) = next_descriptor_heap(&device).expect("ring slot");
            assert!(step > 0);
            first_cycle.push(h.as_raw() as usize);
        }
        // Second cycle must return the exact same COM heap pointers in ring order.
        for expected in &first_cycle {
            let (h, _) = next_descriptor_heap(&device).expect("reused ring slot");
            assert_eq!(h.as_raw() as usize, *expected);
        }
        release_targets();
    }
}
