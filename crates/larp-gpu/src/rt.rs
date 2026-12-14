//! Host ray-tracing structures, the only ones the title's structures are made as.
//!
//! The title builds its structures through `XboxBvhBuilder.dll` ([`crate::bvh`] hooks the
//! calls). The DLL's prebuild, build, rehydrate and copy are not called: the prebuild is
//! answered with the host device's, and each other call is recorded on the host list of the
//! title's list as host D3D12 work in its place:
//!
//! - **prebuild** ([`prebuild`]): the host's sizes of the same inputs, translated as the build
//!   translates them ([`header`], [`describe`]: levels, counts, formats, flags, which buffers
//!   are present; no buffer is read, as D3D12's prebuild reads none). Every size the title has
//!   for a structure and its scratch comes from this call, so its arena, budget and caps count
//!   the host's bytes. Inputs the layer does not build by their description (procedural, a
//!   format or layout it does not take) are answered 0, the title's own word for no
//!   structure: it allocates and builds nothing for them;
//! - **build**: a bottom level from the call's geometry descriptions (vertex and index
//!   buffers from their host copies, each geometry's 3x4 transform as the title's bytes at the
//!   call ([`Job::transforms`]); the console's packed index format 53, as 16-bit indices, and
//!   its quantised vertex format 16 decoded by passes of ours first), a top level from its
//!   instance descriptions with every prebuilt bottom level's title address replaced by its
//!   host structure's (a pass of ours; an instance naming no host structure gets mask 0 and no
//!   structure, and is counted). An update needs the structure it updates; without one it is
//!   a full build, counted. Its scratch is the range of the title's scratch buffer the call
//!   names ([`title_scratch`]);
//! - **rehydrate**: a full build from the call's geometry descriptions (the build does not
//!   read the dehydrated bytes; diagnostics builds count their leaves' opaque bits), with
//!   scratch of the layer's own (the title gives a rehydrate none);
//! - **copy**: a clone of the source's host structure, or a compaction of it (below).
//!
//! **The title's structure memory is the layer's buffers.** Every block of it the title asks
//! for (`xmem_alloc_wc_256_or_break`: its arena's block, each top level's, the cube's and the
//! quad's) is a host buffer in the structures' state (reserved, below), and the title is
//! given its card address ([`block`]); the title's own allocator hands out ranges of the
//! arena's block as offsets from that address. So a structure the title allocates is named
//! by its card address: a build's or a copy's destination is used as it is, inside the block
//! it lies in, and an update is in place. A build or copy is refused, and counted, when the host's size is
//! larger than the range the title gave it (the arena's size entry for a range it handed out,
//! the block's size for a block) or when the address is in no such range ([`range_at`]). The
//! title's free (`xmem_free_bvh`, [`freed`]) of an arena range ends the layer's record of the
//! structure there and lets the arena have it back; of a block, releases the buffer once the
//! submissions in flight have run, and every record in it ends. The title's order (the fills
//! it waits before a free, its barriers) keeps a range from being written while a list that
//! reads what was there may run, as on the console.
//!
//! **Prebuilt structures** (a rehydrate's: the console builder's output inside a drawable's
//! streamed resource) are the one kind named by a title address, an address of streamed
//! memory. Each lies in a range on 256 bytes of a buffer of the layer's that several share
//! ([`Slab`], [`Lease`]); a rehydrate at a mapped address builds into the same range when it
//! is large enough, else into a new one. One ends when the streamed memory its address lies
//! in is taken back ([`released`]), as on the console, where it is bytes of that memory; its
//! range is free again once no top level built while it was alive can name it ([`Lease`]).
//! No buffer of the layer's that holds structures has a card range that meets streamed
//! memory's address range ([`structure_buffer`]), so a name is one kind or the other.
//!
//! The layer's record of a structure ([`Structure`], [`MAP`], by its name) says what it built
//! there: its level and flags (an update and a compaction need them), where the card writes
//! its compacted size, its copy of positions, and the buffer it lies in (held by the lists that
//! use it). Lifetime: a buffer is released only when the title frees it (a block) or its last
//! range goes (a slab), and no top level built from it and no list that used it (until that
//! list is reset) holds it. A top level holds the buffers its bottom levels lie in ([`Holds`]):
//! the arena's block and the slabs.
//!
//! Translated programs that query a structure view (`larp_shader::emit::sites`) are bound
//! the host top level of the view's address ([`structure`]), or an empty top level of ours
//! when none was built there.
//!
//! The title's compacted-size asks are answered from the host structure's own post-build
//! information (emitted into a layer buffer at the build, copied into the title's destination
//! on the same list, which the layer puts back into title memory after the submission), and a
//! compaction copy compacts the host structure to the size in that layer buffer. Without host
//! ray tracing ([`ready`]: no hooks, or a device below tier 1.1) the calls make nothing, the
//! prebuild is the console library's own and the title's memory functions run as they were
//! ([`crate::bvh`]).
//!
//! Each host bottom level also has a copy of its triangles' positions in one pool buffer
//! ([`Range`]), written by a pass of ours ([`TRIANGLES`]) from the inputs its build reads, and
//! each host top level an array of one dword an instance: the pool offset of the copy of the
//! bottom level the instance names, or [`NONE`]. A replacement shader that declares them
//! (`shader_replace`, `positions` in its `.views`) reads both through root UAVs
//! ([`SLOT_POOL`], [`SLOT_INSTANCES`]).
//!
//! **Memory where it is used.** The blocks of the title's structure memory and the positions'
//! pool are named by addresses that must not change, and are used in a small part of their
//! size: each is a reserved buffer whose memory is mapped chunk by chunk where it is used
//! (`crate::sparse`), made whole where that cannot be. What names bytes of one holds the span
//! of those bytes for as long as it does, so a chunk is not unmapped under it: a structure's
//! record ([`Structure`]), the top levels built over it ([`Holds`]), every list that builds into
//! it, copies from or into it, or binds a top level (the list's holds, until its reset), and a
//! view-heap slot that shows a top level ([`Shown`]); a range of the pool, which its holders
//! hold ([`Range`]). A list recorded before a fill's builds and run behind them traces
//! structures it holds no span of ([`structure`] binds the record of the build before): such a
//! list is of the frame of that fill, and the title gives a structure's memory back two fills
//! after its last request at the earliest,
//! so by then it has been submitted, and an unmapping goes behind everything
//! submitted. A chunk mapped again holds anything: every taker writes its bytes before anything
//! reads them (a build, a structure copy, the passes that write a copy of positions or an
//! instance array).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, PCSTR, s};

use crate::askwhy::{Ask, Who};
use crate::host::{HostList, host, transition};
use crate::sparse::{Class, Span, Sparse};

/// The pool's size, `LARP_RT_POSITIONS_MB` (MiB, 1 to 4095: a pool offset is a dword),
/// default [`POOL_MB`]. The triangles alive are not known before a run counts them; the report
/// says the pool's most used.
fn pool_bytes() -> u64 {
    let mb = std::env::var("LARP_RT_POSITIONS_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&mb| (1..4096).contains(&mb))
        .unwrap_or(POOL_MB);
    mb << 20
}

/// [`pool_bytes`] by default. Not measured: the triangles alive (a copy is 36 bytes a
/// triangle). Host structures were 144.1 MB in one run and 229.4 MB in another.
const POOL_MB: u64 = 512;

/// The pool's chunk where it is a reserved buffer ([`Sparse`]): its ranges are taken first fit
/// ([`Runs`]), so what is in use lies low, and 256 KiB chunks keep pinning 4x lower than 1 MiB.
const POOL_CHUNK: u64 = 256 << 10;

/// A chunk of a block of the title's structure memory where it is a reserved buffer: one tile
/// (where the title's allocators put a structure in a block was not read).
const BLOCK_CHUNK: u64 = 64 << 10;

/// The root UAV `u<SLOT_POOL> space1` of a replacement that declares positions: the pool
/// ([`Range`]), read only.
pub(crate) const SLOT_POOL: u8 = 254;
/// The root UAV `u<SLOT_INSTANCES + k> space1`: the instance array of the top level bound at
/// `t<SLOT_RTAS + k>` (in the pool, read only), beside the structure view `k`.
pub(crate) const SLOT_INSTANCES: u8 = larp_shader::emit::sites::SLOT_RTAS;

/// The structure view whose instance array root UAV `slot` is.
pub(crate) fn instances_view(slot: u8) -> Option<usize> {
    let k = slot.checked_sub(SLOT_INSTANCES)?;
    (k < larp_shader::emit::sites::RTAS_VIEWS).then_some(usize::from(k))
}

/// Whether root UAV `slot` is one of the positions' ([`SLOT_POOL`], [`SLOT_INSTANCES`]).
pub(crate) fn is_positions_slot(slot: u8) -> bool {
    slot == SLOT_POOL || instances_view(slot).is_some()
}

/// An instance array's dword for an instance whose bottom level has no copy.
const NONE: u32 = u32::MAX;

/// What the host side needs, made once: the device's ray-tracing interface, our passes,
/// the empty top level and the counters' buffer.
struct Ready {
    device: ID3D12Device5,
    decode: Pass,
    positions: Pass,
    /// The empty top level (built and run before anything could bind it),
    /// and its cached GPU virtual address.
    empty: ID3D12Resource,
    empty_gpu: u64,
    /// The sites' counters (`larp_shader::emit::sites::RT_COUNTS` dwords), then the
    /// instance misses: written by shaders, read here, plus its cached GPU address.
    counts: ID3D12Resource,
    counts_gpu: u64,
    #[cfg(feature = "diagnostics")]
    counts_data: usize,
    copies: Copies,
}

/// The positions' pool and passes.
struct Copies {
    /// The pool, held for the process's life (the passes and binds use `gpu`): a reserved
    /// buffer mapped where its ranges lie ([`Range`]), or one made whole.
    pool: ID3D12Resource,
    gpu: u64,
    /// Our pass that writes a bottom level's copy ([`TRIANGLES`]).
    triangles: Pass,
    /// Our pass that copies a range of the pool to another ([`COPY`]).
    copy: Pass,
    /// [`INSTANCES`], which also writes the instance array.
    instances: Pass,
}

// SAFETY: D3D12 objects are free-threaded; `counts_data` is a persistent mapping only read.
unsafe impl Send for Ready {}
// SAFETY: as above.
unsafe impl Sync for Ready {}

static READY: OnceLock<Option<Ready>> = OnceLock::new();

/// [`Ready`], made at the first ask (from a builder hook, the prebuild's or the structure
/// memory's detour: no lock of the layer is held there, and making it runs a list of ours);
/// `None` without the builder's hooks or below ray-tracing tier 1.1.
fn ready() -> Option<&'static Ready> {
    if !crate::bvh::hooked() {
        return None;
    }
    READY
        .get_or_init(|| {
            let r = make_ready();
            if r.is_none() {
                tracing::warn!(
                    "host ray tracing: off, the title's build, rehydrate and copy calls make no structures, and the \
                     dispatches of the programs translated with host queries are dropped"
                );
            }
            r
        })
        .as_ref()
}

/// [`Ready`] if it is made, without making it.
fn made() -> Option<&'static Ready> {
    READY.get().and_then(Option::as_ref)
}

fn make_ready() -> Option<Ready> {
    let _zone = larp_tracy::zone!("ray tracing: set-up");
    let host = host()?;
    let tier = crate::host::raytracing_tier(&host.device).unwrap_or(0);
    TIER.store(tier as u64, Ordering::Relaxed);
    tracing::info!(tier = %crate::host::tier_text(tier), "host ray tracing: the device's ray-tracing tier");
    if tier < D3D12_RAYTRACING_TIER_1_1.0 {
        tracing::warn!("host ray tracing: needs tier 1.1 (inline ray queries, the tier-1.1 vertex formats)");
        return None;
    }
    let device = host.device.cast::<ID3D12Device5>().ok()?;
    let decode = pass(&host.device, "packed indices", DECODE, &DECODE_ROOT)?;
    let positions = pass(&host.device, "quantised positions", POSITIONS, &POSITIONS_ROOT)?;
    let size = pool_bytes();
    let Some(copies) = make_copies(&host.device, size) else {
        tracing::warn!(
            mb = size >> 20,
            "host ray tracing: the positions' pool or passes could not be made (its size: LARP_RT_POSITIONS_MB)"
        );
        return None;
    };
    tracing::info!(mb = size >> 20, "host ray tracing: on, the triangles' positions are copied into a pool");
    #[cfg(feature = "diagnostics")]
    let (counts, counts_data) = match counts_heap_for(true) {
        CountsHeap::CpuShared => {
            let (counts, data) = host.shared_buffer(crate::hostmem::Pool::RayTracing, COUNTS_BYTES)?;
            // SAFETY: the mapping of a buffer of that many bytes.
            unsafe { std::ptr::write_bytes(data, 0, COUNTS_BYTES as usize) };
            (counts, data as usize)
        }
        CountsHeap::DeviceLocal => unreachable!(),
    };
    #[cfg(not(feature = "diagnostics"))]
    let counts = match counts_heap_for(false) {
        CountsHeap::DeviceLocal => host.uav_buffer(crate::hostmem::Pool::RayTracing, COUNTS_BYTES)?,
        CountsHeap::CpuShared => unreachable!(),
    };
    crate::host::name(&counts, || "host ray tracing counts".into());
    let empty = make_empty(host, &device)?;
    // SAFETY: live buffers owned by `Ready` for the process lifetime.
    let empty_gpu = unsafe { empty.GetGPUVirtualAddress() };
    let counts_gpu = unsafe { counts.GetGPUVirtualAddress() };
    Some(Ready {
        device,
        decode,
        positions,
        empty,
        empty_gpu,
        counts,
        counts_gpu,
        #[cfg(feature = "diagnostics")]
        counts_data,
        copies,
    })
}

/// The pool (in unordered access for good: it is written on some lists and read on others,
/// on both queues, and no list knows at its recording what state another left it in; a buffer
/// is promoted to it from the common state at its first use in a list) and its passes. The
/// pool is a reserved buffer ([`Sparse`], chunks of [`POOL_CHUNK`]): a run uses what its
/// triangles need of it, and its offsets stay where they are. Where one cannot be made it is
/// made whole.
fn make_copies(device: &ID3D12Device, size: u64) -> Option<Copies> {
    let triangles = pass(device, "triangle positions", TRIANGLES, &TRIANGLES_ROOT)?;
    let copy = pass(device, "copies of positions", COPY, &COPY_ROOT)?;
    let instances = pass(device, "instances with their copies", INSTANCES, &INSTANCES_ROOT)?;
    const WHAT: &str = "ray tracing positions' pool";
    let sparse = Sparse::new(size, POOL_CHUNK, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, Class::Positions);
    let pool = match &sparse {
        Some(s) => {
            crate::host::note_buffer(WHAT, s.resource(), size);
            s.resource().clone()
        }
        None => {
            crate::sparse::whole(Class::Positions);
            buffer(size, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, WHAT)?
        }
    };
    crate::host::name(&pool, || "host ray tracing: the positions' pool".into());
    // SAFETY: a live buffer.
    let gpu = unsafe { pool.GetGPUVirtualAddress() };
    *ranges() = Some(Pool::new(size, sparse));
    Some(Copies { pool, gpu, triangles, copy, instances })
}

/// The first dwords of the counts buffer: the sites' counters, the instance misses, then the
/// samples of the committed hits (`larp_shader::emit::sites::SAMPLES_AT`).
const COUNT_DWORDS: u32 = larp_shader::emit::sites::SAMPLES_AT + larp_shader::emit::sites::SAMPLES;

/// The counts buffer has [`POSITION_COUNTS`] dwords from here: what a
/// replacement that reads positions counts (`shaders/replace/README.md`, "Ray tracing"): per
/// block b (0 to 3) at 3b lanes at the block's position test, lanes with positions, normals of
/// length 0; at 12 lanes at the facing test, lanes passing it. The replacement writes them at
/// byte 4 x this (34000), which its sources state (`RT_COUNTS_AT`); the dwords between
/// [`COUNT_DWORDS`] and it are unused.
pub(crate) const POSITION_COUNTS_AT: u32 = 34000 / 4;
const POSITION_COUNTS: u32 = 16;
const _: () = assert!(COUNT_DWORDS <= POSITION_COUNTS_AT);

/// Dwords of the counts buffer.
const COUNTS_DWORDS: u32 = POSITION_COUNTS_AT + POSITION_COUNTS;

/// Byte size of the counts buffer (`u252`).
const COUNTS_BYTES: u64 = (COUNTS_DWORDS as u64) * 4;

/// Heap selection for `Ready::counts` (`u252`).
///
/// Only `diagnostics` builds read `counts_data` on the CPU (every 5 s). Non-diagnostics
/// builds bind `counts` exclusively as a GPU root UAV, so allocating it in device-local
/// `DEFAULT` VRAM avoids PCIe L0 atomic serialization when full-screen RT replacement
/// shaders (6 V-buffer passes) and `INSTANCES` execute `InterlockedAdd` on `u252`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CountsHeap {
    DeviceLocal,
    CpuShared,
}

const fn counts_heap_for(diagnostics: bool) -> CountsHeap {
    if diagnostics {
        CountsHeap::CpuShared
    } else {
        CountsHeap::DeviceLocal
    }
}

// ---- the pool ----

/// A range of the pool: a bottom level's copy of its triangles' positions, or a top level's
/// instance array. Its bytes go back to the pool when the last holder lets it go: the host
/// structure it belongs to, the top levels built while it was alive, and each list that wrote
/// or bound it (until that list is reset), as for a structure's buffer. Those are every list
/// that names its bytes (a pass that writes it, a copy from or into it, a bind of the top level
/// whose array it is or whose instances' copies it holds), so the range holds the span of its
/// bytes in a reserved pool ([`Span`]): they are mapped while it lives. A pass writes a copy or
/// an array before anything reads it, so a chunk mapped anew holds nothing that is read.
///
/// A copy: dword 0 the geometries G, dwords 1 to G the first triangle of each geometry, dword
/// G + 1 the triangles; from byte 4 (G + 2) 36 bytes a triangle, its three vertices' float3 in
/// the order of its indices, after the geometry's Transform3x4 (the bottom level's space). An
/// array: one dword an instance, in the top level's instance order: the pool offset of the
/// copy of the bottom level the instance names, or [`NONE`].
pub(crate) struct Range {
    at: u64,
    len: u64,
    /// A copy's triangles; 0 for an array.
    triangles: u64,
    array: bool,
    /// Its bytes' memory in a reserved pool ([`allocate`]); `None` in a whole one.
    span: Option<Span>,
}

impl Drop for Range {
    fn drop(&mut self) {
        if let Some(p) = ranges().as_mut() {
            p.give(self);
        }
    }
}

/// Free runs of a range of bytes, taken first fit: offset to length, none touching another. The
/// positions' pool ([`Pool`]) and each buffer of the prebuilt structures ([`Slab`]) are one.
struct Runs(BTreeMap<u64, u64>);

impl Runs {
    /// `len` bytes, all free.
    fn new(len: u64) -> Runs {
        Runs(BTreeMap::from([(0, len)]))
    }

    /// Whether any free run can fit `len` bytes.
    fn can_fit(&self, len: u64) -> bool {
        self.0.values().any(|&free| free >= len)
    }

    /// The first free run of `len` bytes.
    fn take(&mut self, len: u64) -> Option<u64> {
        let (&at, &free) = self.0.iter().find(|e| *e.1 >= len)?;
        self.0.remove(&at);
        if free > len {
            self.0.insert(at + len, free - len);
        }
        Some(at)
    }

    /// `len` bytes at `at` free again, joined with the free runs beside them.
    fn give(&mut self, at: u64, len: u64) {
        let (mut from, mut n) = (at, len);
        if let Some((&before, &l)) = self.0.range(..at).next_back()
            && before + l == at
        {
            self.0.remove(&before);
            from = before;
            n += l;
        }
        if let Some(l) = self.0.remove(&(at + len)) {
            n += l;
        }
        self.0.insert(from, n);
    }
}

/// The pool's ranges: free ones by offset, and what is in use (for the report).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
struct Pool {
    size: u64,
    /// The pool's buffer where it is reserved.
    sparse: Option<Arc<Sparse>>,
    free: Runs,
    used: u64,
    most: u64,
    copies: u64,
    copy_bytes: u64,
    triangles: u64,
    arrays: u64,
    array_bytes: u64,
}

impl Pool {
    fn new(size: u64, sparse: Option<Arc<Sparse>>) -> Pool {
        Pool {
            size,
            sparse,
            free: Runs::new(size),
            used: 0,
            most: 0,
            copies: 0,
            copy_bytes: 0,
            triangles: 0,
            arrays: 0,
            array_bytes: 0,
        }
    }

    /// The first free range of `len` bytes (a multiple of 16).
    fn take(&mut self, len: u64, triangles: u64, array: bool) -> Option<Range> {
        let at = self.free.take(len)?;
        self.used += len;
        self.most = self.most.max(self.used);
        if array {
            self.arrays += 1;
            self.array_bytes += len;
        } else {
            self.copies += 1;
            self.copy_bytes += len;
            self.triangles += triangles;
        }
        Some(Range { at, len, triangles, array, span: None })
    }

    /// `r`'s bytes free again, joined with the free ranges beside them.
    fn give(&mut self, r: &Range) {
        self.free.give(r.at, r.len);
        self.used -= r.len;
        if r.array {
            self.arrays -= 1;
            self.array_bytes -= r.len;
        } else {
            self.copies -= 1;
            self.copy_bytes -= r.len;
            self.triangles -= r.triangles;
        }
    }
}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);

/// The pool's ranges (taken inside [`map`]'s lock where both are held, never the reverse; the
/// reserved pool's lock, `crate::sparse`, is taken after this one, never before).
fn ranges() -> std::sync::MutexGuard<'static, Option<Pool>> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

/// A range of `len` bytes (on 16), or `None` when the pool has no room. In a reserved pool the
/// range takes the span of its bytes now (memory for its chunks that have none): where no heap
/// memory can be had it is refused as with no room.
fn allocate(len: u64, triangles: u64, array: bool) -> Option<Arc<Range>> {
    let len = len.max(16).next_multiple_of(16);
    let (taken, sparse) = {
        let mut p = ranges();
        let p = p.as_mut()?;
        (p.take(len, triangles, array), p.sparse.clone())
    };
    // (a range refused here drops, outside the pool's lock, and gives its bytes back)
    let r = taken.and_then(|mut r| {
        if let Some(s) = &sparse {
            r.span = Some(s.span(r.at, r.len)?);
        }
        Some(Arc::new(r))
    });
    if r.is_none() {
        POS[if array { X_ARRAYS_REFUSED } else { X_REFUSED }].fetch_add(1, Ordering::Relaxed);
    }
    r
}

/// The triangles of a geometry as the host builds it (D3D12's primitive indices run below it).
fn triangles_of(d: &D3D12_RAYTRACING_GEOMETRY_DESC) -> u32 {
    // SAFETY: triangle descriptions (`geometry` makes only those).
    let t = unsafe { d.Anonymous.Triangles };
    if t.VertexCount == 0 || t.VertexBuffer.StartAddress == 0 {
        0
    } else if t.IndexFormat == DXGI_FORMAT_UNKNOWN {
        t.VertexCount / 3
    } else {
        t.IndexCount / 3
    }
}

/// The bytes of a copy of `geometries`, with their triangles.
fn copy_len(geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> (u64, u64) {
    let triangles: u64 = geometries.iter().map(|g| u64::from(triangles_of(g))).sum();
    (4 * (geometries.len() as u64 + 2) + 36 * triangles, triangles)
}

/// Positions' counts ([`POS`]): copies written (and of them in their own range again), their
/// triangles, copies refused (no room), copies of a copy, instance arrays written, arrays
/// refused (no room: the top level gets no host structure), and (diagnostics builds, counted
/// on the CPU from the instance descriptions the call read) instances whose bottom level has a
/// copy and instances whose bottom level has a host structure without one.
const X_WRITTEN: usize = 0;
const X_IN_PLACE: usize = 1;
const X_TRIANGLES: usize = 2;
const X_REFUSED: usize = 3;
const X_COPIED: usize = 4;
const X_ARRAYS: usize = 5;
const X_ARRAYS_REFUSED: usize = 6;
#[cfg(feature = "diagnostics")]
const X_WITH: usize = 7;
#[cfg(feature = "diagnostics")]
const X_WITHOUT: usize = 8;
/// Instance arrays made anew at another place for a top level that had one ([`instance_array`]).
const X_ARRAYS_MOVED: usize = 9;
static POS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// The empty top level, built on a list of ours and run now.
fn make_empty(host: &'static crate::host::Host, device: &ID3D12Device5) -> Option<ID3D12Resource> {
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        ..Default::default()
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: plain inputs, no descriptions.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
    let structure = buffer(
        info.ResultDataMaxSizeInBytes,
        D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        "ray tracing structure",
    )?;
    let scratch =
        buffer(info.ScratchDataSizeInBytes.max(256), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing scratch")?;
    crate::host::name(&structure, || "host ray tracing: the empty top level".into());
    let list = host.new_list().ok()?;
    let l4 = list.list.cast::<ID3D12GraphicsCommandList4>().ok()?;
    // SAFETY: an open list of ours and live buffers.
    unsafe {
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: structure.GetGPUVirtualAddress(),
            Inputs: inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        l4.BuildRaytracingAccelerationStructure(&desc, None);
    }
    list.keep(&scratch);
    list.close();
    host.execute(&[&list]);
    Some(structure)
}

/// A device-local buffer that shaders may write, starting in `state`; `what` it is for, as
/// `crate::host::note_buffer` logs it. Counted as ray tracing's (`crate::hostmem`): every
/// caller is.
#[track_caller]
fn buffer(size: u64, state: D3D12_RESOURCE_STATES, what: &'static str) -> Option<ID3D12Resource> {
    buffer_in(size, state, what, false)
}

/// Like [`buffer`], but places long-lived RT buffers (such as kept decoded indices)
/// into `Bucket::CardRtPersistent` so they never pin 32 MiB transient RT heaps.
#[track_caller]
fn persistent_buffer(size: u64, state: D3D12_RESOURCE_STATES, what: &'static str) -> Option<ID3D12Resource> {
    buffer_in(size, state, what, true)
}

#[track_caller]
fn buffer_in(size: u64, state: D3D12_RESOURCE_STATES, what: &'static str, persistent: bool) -> Option<ID3D12Resource> {
    let host = host()?;
    let aligned = size.max(256).next_multiple_of(256);
    // A piece of a heap of ours (`crate::heaps`): a build writes its
    // structure and uses its scratch as it likes, and the decoded inputs and
    // instance arrays are written before the build reads them.
    let placed = if persistent {
        crate::heaps::persistent_rt_buffer(
            &host.device,
            crate::hostmem::Pool::RayTracing,
            aligned,
            state,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )
    } else {
        crate::heaps::buffer(
            &host.device,
            crate::heaps::Kind::Card,
            crate::hostmem::Pool::RayTracing,
            aligned,
            state,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )
    };
    if let Some(made) = placed {
        crate::host::note_buffer(what, &made, size);
        return Some(made);
    }
    crate::made::at(what, size);
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(256).next_multiple_of(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    let t_comm = crate::perflog::is_enabled().then(std::time::Instant::now);
    // SAFETY: plain creation of a buffer.
    let r = unsafe {
        host.device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made)
    };
    if let Some(t) = t_comm {
        crate::perflog::note_comm_alloc_us(crate::perflog::CommKind::Rt, t.elapsed().as_micros() as u64);
    }
    match r {
        Ok(()) => made.inspect(|b| {
            crate::hostmem::committed(crate::hostmem::Pool::RayTracing, &heap, b);
            crate::host::note_buffer(what, b, size);
        }),
        Err(e) => {
            C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(error = %e, size, "host ray tracing: no buffer");
            None
        }
    }
}

// ---- counts ----

static TIER: AtomicU64 = AtomicU64::new(0);

const C_BUILDS: usize = 0;
const C_UPDATES: usize = 1;
const C_REHYDRATES: usize = 2;
const C_COPIES: usize = 3;
const C_UPDATE_WITHOUT: usize = 4;
const C_TOPS: usize = 5;
const C_FREED: usize = 6;
const C_FREED_OTHER: usize = 7;
const C_COPY_WITHOUT: usize = 8;
const C_NO_MEMORY: usize = 9;
const C_NO_LIST: usize = 10;
const C_IN_PLACE: usize = 11;
const C_DECODED: usize = 12;
/// Geometries of vertex format 16 decoded, and their vertices.
const C_POSITIONS: usize = 13;
const C_POSITION_VERTICES: usize = 14;
/// The title's build, rehydrate and copy calls.
const C_CALL_BUILDS: usize = 15;
const C_CALL_REHYDRATES: usize = 16;
const C_CALL_COPIES: usize = 17;
/// Copies in the compacting mode made as host compactions, and their bytes before
/// and after; such copies made as clones because the source was built without
/// ALLOW_COMPACTION, or because its compacted size was not read back yet; copies of a mode
/// other than clone and compact (made as clones).
const C_COMPACTED: usize = 18;
const C_COMPACTED_FROM: usize = 19;
const C_COMPACTED_TO: usize = 20;
const C_COMPACT_UNFLAGGED: usize = 21;
const C_COMPACT_UNREAD: usize = 22;
const C_COPY_OTHER_MODE: usize = 23;
/// The title's post-build asks for a compacted size, the ones given (copied into
/// its destination), the ones of a structure built without ALLOW_COMPACTION, the ones whose
/// destination has no copy the title reads back (none, the GPU's own memory, a buffer
/// object's upload); asks of another info type.
const C_POST_ASKED: usize = 24;
const C_POST_GIVEN: usize = 25;
const C_POST_UNFLAGGED: usize = 26;
const C_POST_NO_COPY: usize = 27;
const C_POST_OTHER_TYPE: usize = 28;
/// Compacted-size asks of a structure built with ALLOW_COMPACTION whose call's
/// post-build buffer could not be made.
const C_POST_NO_BUFFER: usize = 29;
/// Geometry transforms put in lists' upload memory at the title's call ([`place_transforms`]).
const C_TRANSFORMS: usize = 30;
/// The title's prebuilds answered with the host's sizes, of a bottom level and of a top level;
/// answered by the console library (no host ray tracing); given a stream description.
const C_PREBUILD_BOTTOM: usize = 31;
const C_PREBUILD_TOP: usize = 32;
const C_PREBUILD_CONSOLE: usize = 33;
const C_PREBUILD_STREAM: usize = 34;
/// Structures ended with the streamed memory their title address lies in ([`released`]), and
/// of them those that lay in no [`Slab`] (made by no rehydrate: none is expected there);
/// rehydrates at an address where a structure stands ([`rehydrated`]); instances of a top-level
/// build naming a structure ended with its memory (diagnostics builds, [`count_instances`]);
/// [`Slab`]s made and released.
const C_ENDED_WITH_MEMORY: usize = 35;
const C_ENDED_UNLEASED: usize = 36;
#[cfg(feature = "diagnostics")]
const C_REHYDRATE_OVER: usize = 37;
#[cfg(feature = "diagnostics")]
const C_NAMED_ENDED: usize = 38;
const C_SLABS_MADE: usize = 39;
const C_SLABS_RELEASED: usize = 40;
/// The title's structure memory ([`block`], [`freed`]): blocks made as host buffers,
/// released at the title's free, made by the title's own function (no buffer could be made);
/// builds and copies refused because the host's size is larger than the range the title gave
/// them, and because their address is in no range the title handed out of a block of ours;
/// frees of an address that is neither a range the arena handed out nor a block; buffers kept
/// aside for meeting streamed memory's range.
const C_BLOCKS_MADE: usize = 41;
const C_BLOCKS_RELEASED: usize = 42;
const C_BLOCKS_TITLE: usize = 43;
const C_LARGER: usize = 44;
const C_UNPLACED: usize = 45;
const C_FREED_NEITHER: usize = 46;
const C_ASIDE: usize = 47;
/// Builds refused for their scratch ([`title_scratch`]): the description names none, the
/// address is in no memory the card owns, the range is smaller than the host's need, the host
/// address is not on 256 bytes.
const C_SCRATCH_NONE: usize = 48;
const C_SCRATCH_NOT_OWNED: usize = 49;
const C_SCRATCH_SHORT: usize = 50;
const C_SCRATCH_UNALIGNED: usize = 51;
/// Updates of a structure whose update before left another compacted size than its full
/// build's ([`Structure::resized`]).
const C_UPDATE_RESIZED: usize = 52;
/// Packed index buffers an update took from its structure's full build ([`Kept`]), not decoded.
const C_DECODES_KEPT: usize = 53;
/// Updates given no compacted size: their structure is not compacted again and the title asks
/// none ([`takes_size`]).
const C_UPDATE_UNSIZED: usize = 54;
/// Refusals of a build by [`Refusal`], from here; then prebuilds answered 0, by [`Refusal`],
/// from [`C_PREBUILD_ZERO`].
const C_REFUSED: usize = 55;
/// Structure buffers made before streamed memory's range was reserved that meet it
/// ([`window_opened`]; a total, not a count since the last report).
static MET_AT_OPEN: AtomicU64 = AtomicU64::new(0);
const C_PREBUILD_ZERO: usize = C_REFUSED + Refusal::ALL.len();
static C: [AtomicU64; C_PREBUILD_ZERO + Refusal::ALL.len()] = [const { AtomicU64::new(0) }; C_PREBUILD_ZERO + Refusal::ALL.len()];

/// Cumulative RT acceleration-structure counters since start:
/// `(builds, rehydrates, updates, tops, prebuild_cache_hits, prebuild_cache_misses)`.
pub(crate) fn perf_counts() -> (u64, u64, u64, u64, u64, u64) {
    let (pre_hits, pre_misses) = prebuild_cache_counts();
    (
        C[C_BUILDS].load(Ordering::Relaxed),
        C[C_REHYDRATES].load(Ordering::Relaxed),
        C[C_UPDATES].load(Ordering::Relaxed),
        C[C_TOPS].load(Ordering::Relaxed),
        pre_hits,
        pre_misses,
    )
}

/// Per program of the site table (`larp_shader::emit::sites::program`): its structure
/// views bound to a host top level, to the empty one, its dispatches dropped before the host
/// side was ready, and its dispatches bound with its walks.
const P_BOUND_HOST: usize = 0;
const P_BOUND_EMPTY: usize = 1;
const P_DROPPED: usize = 2;
const P_WALKS_BOUND: usize = 3;
static P: [[AtomicU64; 4]; larp_shader::emit::sites::PROGRAMS] =
    [const { [const { AtomicU64::new(0) }; 4] }; larp_shader::emit::sites::PROGRAMS];

/// The same counts (the first three) for each program outside the table whose structure
/// views its replacement declares (`shader_replace`, `<hash>.<stage>.views`), by hash, since
/// the last report.
#[cfg(feature = "diagnostics")]
static DECLARED: Mutex<Vec<(String, [u64; 3])>> = Mutex::new(Vec::new());

/// Counts `what` for the program with this hash (as logs name it): in [`P`] if it is in the
/// table, else (diagnostics builds) in [`DECLARED`]: a structure slot outside the table is
/// one a replacement declares.
fn count(hash: &str, what: usize) {
    if let Some(k) = u64::from_str_radix(hash, 16).ok().and_then(larp_shader::emit::sites::program) {
        P[k][what].fetch_add(1, Ordering::Relaxed);
        return;
    }
    #[cfg(feature = "diagnostics")]
    if what < 3 {
        let mut d = DECLARED.lock().unwrap_or_else(|e| e.into_inner());
        match d.iter_mut().find(|e| e.0 == hash) {
            Some(e) => e.1[what] += 1,
            None => {
                let mut n = [0; 3];
                n[what] = 1;
                d.push((hash.to_owned(), n));
            }
        }
    }
}
/// Bytes of the layer's own scratch (a rehydrate call's builds) of one call, the most.
static SCRATCH_MOST: AtomicU64 = AtomicU64::new(0);

/// Why a structure gets no host structure. Those [`header`] and [`describe`] find (a format, a
/// stride, procedural, the layout, a description that cannot be read) are of the description
/// alone, and the prebuild answers 0 for them; the others only a build's buffers show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    VertexFormat,
    IndexFormat,
    /// A stride that is not a multiple of the vertex format's component (the description), or
    /// a buffer's host address that is not on its element's size (the build).
    Alignment,
    /// A vertex, index or instance buffer with no host copy.
    NoCopy,
    Procedural,
    /// Descriptions through an array of pointers.
    Layout,
    /// A description that cannot be read.
    Unreadable,
    /// Vertex format 16 whose header (the 32 bytes before the vertex buffer) is not readable
    /// title memory.
    Header,
}

impl Refusal {
    const ALL: [Refusal; 8] = [
        Refusal::VertexFormat,
        Refusal::IndexFormat,
        Refusal::Alignment,
        Refusal::NoCopy,
        Refusal::Procedural,
        Refusal::Layout,
        Refusal::Unreadable,
        Refusal::Header,
    ];

    #[cfg(feature = "diagnostics")]
    fn name(self) -> &'static str {
        match self {
            Refusal::VertexFormat => "vertex format",
            Refusal::IndexFormat => "index format",
            Refusal::Alignment => "alignment",
            Refusal::NoCopy => "no host copy",
            Refusal::Procedural => "procedural",
            Refusal::Layout => "array of pointers",
            Refusal::Unreadable => "unreadable",
            Refusal::Header => "format 16 header",
        }
    }

    fn index(self) -> usize {
        Refusal::ALL.iter().position(|r| *r == self).unwrap_or(0)
    }

    /// A build refused.
    fn count(self) {
        C[C_REFUSED + self.index()].fetch_add(1, Ordering::Relaxed);
    }

    /// A prebuild answered 0.
    fn zero(self) {
        C[C_PREBUILD_ZERO + self.index()].fetch_add(1, Ordering::Relaxed);
    }
}

// ---- the map ----

/// The layer's record of a host structure, by its name in [`MAP`].
struct Structure {
    /// The buffer it lies in: the [`Block`] of the title's structure memory its name lies in, or
    /// its [`Slab`]'s ([`lease`](Structure::lease)).
    resource: ID3D12Resource,
    /// Its card address: its name for one the title allocates, its range's for a prebuilt one.
    gpu: u64,
    /// The host's size of it.
    size: u64,
    /// Its range of a [`Slab`]: a prebuilt structure's (made by a rehydrate). `None`: one the
    /// title allocates.
    lease: Option<Arc<Lease>>,
    /// One the title allocates in a reserved [`Block`]: the span of its bytes ([`placed`]), held
    /// by the record, the top levels built over it ([`Holds`]) and every list and heap slot that
    /// names it. `None` in a slab or a block made whole.
    span: Option<Arc<Span>>,
    top: bool,
    /// Built with `ALLOW_UPDATE`.
    updatable: bool,
    /// Cached `UpdateScratchDataSizeInBytes` from D3D12 prebuild, reused on
    /// compatible in-place `PERFORM_UPDATE` builds so dynamic BLAS/TLAS updates
    /// skip redundant `GetRaytracingAccelerationStructurePrebuildInfo` calls.
    update_scratch: Option<u64>,
    /// Host build flags (without `PERFORM_UPDATE`) used when this structure was built,
    /// checked before permitting an in-place `PERFORM_UPDATE`.
    build_flags: u32,
    /// Stable signature of the geometry/instance layout used when this structure was built,
    /// checked before permitting an in-place `PERFORM_UPDATE`.
    geom_sig: u64,
    /// A top level: the bottom levels alive when it was built (what its instances may name).
    holds: Option<Arc<Holds>>,
    /// A bottom level's copy of its positions, a top level's instance
    /// array (none for a bottom level whose copy was refused, or with no triangles).
    range: Option<Arc<Range>>,
    /// A top level: the copies of the bottom levels alive when it was built.
    ranges: Option<Arc<Vec<Arc<Range>>>>,
    /// Built with `ALLOW_COMPACTION` (a clone keeps the flag; a compacted structure is not
    /// compacted again).
    compactable: bool,
    /// Where the card writes the compacted size of the full build it stands on (a [`PostBuild`]
    /// and its qword), kept through its updates: the size the title is given (only a full build
    /// asks) and sizes a compaction copy's destination from.
    compacted: Option<(Arc<PostBuild>, u32)>,
    /// An updated structure: where the card writes its newest update's compacted size.
    updated: Option<(Arc<PostBuild>, u32)>,
    /// A bottom level built with `ALLOW_UPDATE`: its packed index buffers as its full build
    /// decoded them, which its updates take ([`Kept`]). A copy keeps its source's.
    indices: Option<Arc<Kept>>,
}

/// A bottom level's packed index buffers decoded at its full build, kept for its updates: an
/// update's indices are its build's (D3D12 lets an update change positions, transforms and
/// instances only; Vulkan, which vkd3d builds through, requires the same index values), so an
/// update reads these instead of decoding the same indices again every time.
struct Kept {
    resource: ID3D12Resource,
    /// Each decoded geometry: (geometry, card address of its indices, triangles, corner swap).
    at: Vec<(usize, u64, u32, bool)>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Kept {}
// SAFETY: as above.
unsafe impl Sync for Kept {}

impl Kept {
    /// Whether these are the indices `decodes` would make: the same geometries, triangle
    /// counts and corner swaps (the indices themselves are the title's promise for an update).
    fn takes(&self, decodes: &[(usize, (u64, u64), u32, bool, u32)]) -> bool {
        same_decodes(&self.at, decodes)
    }
}

/// [`Kept::takes`] of kept indices `at`.
fn same_decodes(at: &[(usize, u64, u32, bool)], decodes: &[(usize, (u64, u64), u32, bool, u32)]) -> bool {
    at.len() == decodes.len() && at.iter().zip(decodes).all(|(k, d)| k.0 == d.0 && k.2 == d.2 && k.3 == d.3)
}

impl Structure {
    /// The qword of `slot` as the card wrote it; 0 until then (volatile: written behind the
    /// CPU's back).
    fn qword(slot: &(Arc<PostBuild>, u32)) -> u64 {
        // SAFETY: the mapping of a buffer of at least `slot + 1` qwords, alive while `post` is;
        // the card writes it whole.
        unsafe { std::ptr::read_volatile(slot.0.data.cast::<u64>().add(slot.1 as usize)) }
    }

    /// The size a compaction copy recorded now compacts it to, if the card has written it: not
    /// 0 and no more than the structure. The copy reads the structure as its newest update left
    /// it: that update's compacted size once the card has run the update, else its full
    /// build's. The title compacts two fills after the build and updates the structure every
    /// fill in between, so the copy is recorded before the card has run the last update; the
    /// build's size is written whenever the title has read it (its readback is that qword, put
    /// into title memory after the list that wrote it has run, [`size_copied`]). D3D12 keeps an
    /// update's bytes ("the memory requirement for the output acceleration structure is the
    /// same as in the input") and does not say an update keeps the compacted size; the title
    /// takes it to, sizing the copy's destination from the build's. An update's size, written,
    /// that is larger than that range refuses the copy, counted ([`placed`]); one the card
    /// writes after the copy's recording is not seen here, and the card's copy takes that size:
    /// whether updates change it at all is counted ([`Structure::resized`]).
    fn compacted_size(&self) -> Option<u64> {
        let n = [&self.updated, &self.compacted].into_iter().flatten().map(Self::qword).find(|&n| n != 0)?;
        (n <= self.size).then_some(n)
    }

    /// Its newest update's compacted size, written, is not its full build's.
    fn resized(&self) -> bool {
        let written = |slot: &Option<(Arc<PostBuild>, u32)>| slot.as_ref().map(Self::qword).filter(|&n| n != 0);
        matches!((written(&self.updated), written(&self.compacted)), (Some(update), Some(build)) if update != build)
    }
}

/// A layer buffer the host builds of one call write their compacted sizes into
/// (D3D12 post-build information), a qword a structure built with `ALLOW_COMPACTION`: mapped,
/// zero until the card has written it. Held by the structures whose sizes it has (read at a
/// compaction copy) and by the list that writes it.
/// Standard 64 KiB `PostBuild` capacity in qwords (matches the minimum placed
/// buffer size `64 KiB`, holding up to 8,192 compacted-size qwords).
const POST_BUILD_STD_QWORDS: u64 = 8192;
/// Maximum idle 64 KiB `PostBuild` shared buffers pooled for reuse (1 MiB PC RAM, 0 VRAM).
const POST_BUILD_POOL_MAX: usize = 16;

struct PostBuildSlot {
    resource: ID3D12Resource,
    data: *mut u8,
}
// SAFETY: D3D12 resources are free-threaded; `data` is a persistent CPU mapping.
unsafe impl Send for PostBuildSlot {}

static POST_BUILD_POOL: Mutex<Vec<PostBuildSlot>> = Mutex::new(Vec::new());

struct PostBuild {
    resource: Option<ID3D12Resource>,
    data: *mut u8,
    cap_qwords: u64,
}

impl PostBuild {
    #[inline]
    fn resource(&self) -> &ID3D12Resource {
        self.resource.as_ref().expect("PostBuild resource live until Drop")
    }
}

impl Drop for PostBuild {
    fn drop(&mut self) {
        if self.cap_qwords == POST_BUILD_STD_QWORDS
            && let Some(resource) = self.resource.take()
        {
            let mut pool = POST_BUILD_POOL.lock().unwrap_or_else(|e| e.into_inner());
            if pool.len() < POST_BUILD_POOL_MAX {
                pool.push(PostBuildSlot { resource, data: self.data });
                return;
            }
            drop(pool);
            crate::host::retire_release(64 << 10, resource);
        }
    }
}

// SAFETY: D3D12 objects are free-threaded; `data` is a persistent mapping only read.
unsafe impl Send for PostBuild {}
// SAFETY: as above.
unsafe impl Sync for PostBuild {}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Structure {}

/// The host structures by name, in address order: a card address in a [`Block`] for one the
/// title allocates, a title address of streamed memory for a prebuilt one (the two never meet:
/// [`structure_buffer`]). A range of streamed memory taken back finds the prebuilt structures
/// named in it ([`released`]); a block released, the structures in it ([`freed`]).
static MAP: std::sync::RwLock<Option<BTreeMap<u64, Structure>>> = std::sync::RwLock::new(None);

/// Bounded cache of the last post-build compacted-size answers keyed by staging
/// slot address. Capped at [`MAX_SLOTS`] entries by insertion generation so
/// moved/rotated staging buffers cannot pin 64 KiB `PostBuild` shared buffers
/// indefinitely.
const MAX_SLOTS: usize = 256;

struct PostSlots {
    entries: BTreeMap<u64, (u64, Arc<PostBuild>, usize)>,
    next_seq: u64,
}

impl PostSlots {
    const fn new() -> Self {
        Self { entries: BTreeMap::new(), next_seq: 0 }
    }

    fn insert(&mut self, dest: u64, post: Arc<PostBuild>, from: usize) -> Option<Arc<PostBuild>> {
        self.next_seq = self.next_seq.wrapping_add(1);
        let replaced = self.entries.insert(dest, (self.next_seq, post, from)).map(|(_, p, _)| p);
        if self.entries.len() > MAX_SLOTS {
            if let Some((&oldest_key, _)) = self.entries.iter().min_by_key(|(_, (seq, _, _))| *seq) {
                let evicted = self.entries.remove(&oldest_key).map(|(_, p, _)| p);
                return evicted.or(replaced);
            }
        }
        replaced
    }

    fn get(&self, from: u64) -> Option<(Arc<PostBuild>, usize)> {
        self.entries.get(&from).map(|(_, p, at)| (p.clone(), *at))
    }
}

static SLOTS: Mutex<PostSlots> = Mutex::new(PostSlots::new());

/// The title copies `len` bytes from `from` to `to` on `l` (its `CopyBufferRegion`). True if
/// `from` is a post-build slot the host answered ([`give_sizes`]): the title's copy of a
/// compacted size into the entry's readback buffer, which its CPU reads through `Map`
/// (`tex_readback_first_qword_q`). The host's size is stored at `to` when this list has run, in
/// place of the copy (the slot's bytes in title memory are not the answer when the copy is
/// recorded).
pub(crate) fn size_copied(l: &HostList, to: usize, from: usize, len: u64) -> bool {
    if len != 8 {
        return false;
    }
    let Some((post, at)) = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).get(from as u64) else {
        return false;
    };
    l.defer_write(to as *mut u8, crate::queue::Written::Mapped(at), 8);
    l.hold(Box::new(post));
    C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
    true
}

fn map() -> std::sync::RwLockWriteGuard<'static, Option<BTreeMap<u64, Structure>>> {
    MAP.write().unwrap_or_else(|e| e.into_inner())
}

#[inline]
fn map_read() -> std::sync::RwLockReadGuard<'static, Option<BTreeMap<u64, Structure>>> {
    MAP.read().unwrap_or_else(|e| e.into_inner())
}

/// Changes of what a top level's instance pass reads of the bottom levels in [`MAP`] (their
/// name, card address, buffer and copy), counted under the map's lock: [`live`] makes its
/// table again only after one.
static BOTTOMS: AtomicU64 = AtomicU64::new(1);

/// What the instance pass reads of a bottom level, with the chunks of its span (what a top
/// level built over it holds of its memory); `None` for a top level.
#[allow(clippy::type_complexity)]
fn bottom(s: &Structure) -> Option<(u64, usize, usize, Option<(u64, u32, u32)>)> {
    use windows::core::Interface;
    (!s.top).then(|| {
        (
            s.gpu,
            s.resource.as_raw() as usize,
            s.range.as_ref().map_or(0, |r| Arc::as_ptr(r) as usize),
            s.span.as_ref().map(|p| p.chunks()),
        )
    })
}

/// Top-level acceleration structure snapshot mirrored in [`TOP_MAP`] so all
/// recording threads executing [`structure`] and [`heap_structures`] read only
/// the tiny TLAS map and never contend with BLAS writes on [`MAP`].
#[derive(Clone)]
struct TopStructure {
    resource: ID3D12Resource,
    gpu: u64,
    span: Option<Arc<Span>>,
    holds: Option<Arc<Holds>>,
    range: Option<Arc<Range>>,
    ranges: Option<Arc<Vec<Arc<Range>>>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for TopStructure {}
// SAFETY: as above.
unsafe impl Sync for TopStructure {}

impl TopStructure {
    fn from_structure(s: &Structure) -> Self {
        Self {
            resource: s.resource.clone(),
            gpu: s.gpu,
            span: s.span.clone(),
            holds: s.holds.clone(),
            range: s.range.clone(),
            ranges: s.ranges.clone(),
        }
    }
}

/// Tiny TLAS-only mirror of all `s.top == true` entries in [`MAP`].
/// Always mutated under [`MAP`]'s write lock (via [`put`] / [`gone`]), and
/// read lock-free of [`MAP`] by [`structure`] and [`heap_structures`].
static TOP_MAP: std::sync::RwLock<Option<crate::host::FastMap<u64, TopStructure>>> = std::sync::RwLock::new(None);

#[inline]
fn top_map_read() -> std::sync::RwLockReadGuard<'static, Option<crate::host::FastMap<u64, TopStructure>>> {
    TOP_MAP.read().unwrap_or_else(|e| e.into_inner())
}

#[inline]
fn top_map_write() -> std::sync::RwLockWriteGuard<'static, Option<crate::host::FastMap<u64, TopStructure>>> {
    TOP_MAP.write().unwrap_or_else(|e| e.into_inner())
}

#[inline]
fn opt_arc_ptr_eq<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

fn mirror_top_put<T>(
    top_map: &mut Option<crate::host::FastMap<u64, T>>,
    at: u64,
    new_top: Option<(u64, T)>,
    old_top_gpu: Option<u64>,
) -> (Option<T>, bool) {
    let new_top_gpu = new_top.as_ref().map(|(gpu, _)| *gpu);
    let displaced = if new_top.is_some() || old_top_gpu.is_some() {
        match new_top {
            Some((_, ts)) => top_map.get_or_insert_with(crate::host::FastMap::default).insert(at, ts),
            None => top_map.as_mut().and_then(|tm| tm.remove(&at)),
        }
    } else {
        None
    };
    (displaced, old_top_gpu != new_top_gpu)
}

fn mirror_top_gone<T>(
    top_map: &mut Option<crate::host::FastMap<u64, T>>,
    at: u64,
    was_top: bool,
) -> Option<T> {
    if was_top {
        top_map.as_mut().and_then(|tm| tm.remove(&at))
    } else {
        None
    }
}

/// Maps `s` at `at`, mirroring any TLAS entry into [`TOP_MAP`] and returning
/// any replaced structure so callers can drop it outside the [`MAP`] write lock.
fn put(m: &mut BTreeMap<u64, Structure>, at: u64, s: Structure) -> Option<Structure> {
    let new_top = s.top.then(|| (s.gpu, TopStructure::from_structure(&s)));
    let new_top_gpu = s.top.then_some(s.gpu);
    let new = bottom(&s);
    #[cfg(feature = "diagnostics")]
    with(&ENDED, |e| e.remove(&at));
    let old = m.insert(at, s);
    let old_top_gpu = old.as_ref().filter(|o| o.top).map(|o| o.gpu);
    if new_top.is_some() || old_top_gpu.is_some() {
        let displaced = {
            let mut tm = top_map_write();
            mirror_top_put(&mut tm, at, new_top, old_top_gpu).0
        };
        // `old` is still live here and retains clones of every handle/Arc in `displaced`.
        drop(displaced);
    }
    // Only bump `HEAP_STRUCTURES_GEN` when a TLAS is added, removed, or changes GPU VA;
    // in-place TLAS rebuilds with unchanged GPU VA are synchronized once by `shown_built`
    // (avoiding double-bumping on every TLAS build).
    if old_top_gpu != new_top_gpu {
        bump_heap_structures_gen();
    }
    if new != old.as_ref().and_then(bottom) {
        BOTTOMS.fetch_add(1, Ordering::Relaxed);
    }
    old
}

/// Takes the structure mapped at `at` out, mirroring any TLAS removal into [`TOP_MAP`].
fn gone(m: &mut BTreeMap<u64, Structure>, at: u64) -> Option<Structure> {
    let old = m.remove(&at);
    if let Some(o) = old.as_ref() {
        if o.top {
            let displaced = {
                let mut tm = top_map_write();
                mirror_top_gone(&mut tm, at, true)
            };
            drop(displaced);
            bump_heap_structures_gen();
        } else {
            BOTTOMS.fetch_add(1, Ordering::Relaxed);
        }
    }
    old
}

/// Appends bottom-level entries and their optional holds, deduplicating
/// `buffers` by `buf_key` before cloning so thousands of BLAS entries sharing a
/// handful of backing slabs/blocks only clone each unique buffer once.
#[allow(clippy::type_complexity)]
fn live_parts_dedup<'a, I, B, L, S, R, F>(
    items: I,
    count: usize,
    mut buf_key: F,
) -> (Vec<u64>, Vec<u32>, Vec<B>, Vec<L>, Vec<S>, Vec<R>)
where
    I: IntoIterator<
        Item = (
            bool,
            u64,
            u64,
            u32,
            &'a B,
            Option<&'a L>,
            Option<&'a S>,
            Option<&'a R>,
        ),
    >,
    B: Clone + 'a,
    L: Clone + 'a,
    S: Clone + 'a,
    R: Clone + 'a,
    F: FnMut(&B) -> usize,
{
    let mut table = Vec::with_capacity(count * 2);
    let mut offsets = Vec::with_capacity(count);
    let mut buffers = Vec::new();
    let mut seen_buffers = crate::host::FastSet::default();
    let mut leases = Vec::with_capacity(count);
    let mut spans = Vec::with_capacity(count);
    let mut ranges = Vec::with_capacity(count);
    for (top, address, gpu, offset, buffer, lease, span, range) in items {
        if top {
            continue;
        }
        table.extend_from_slice(&[address, gpu]);
        offsets.push(offset);
        if seen_buffers.insert(buf_key(buffer)) {
            buffers.push(buffer.clone());
        }
        if let Some(lease) = lease {
            leases.push(lease.clone());
        }
        if let Some(span) = span {
            spans.push(span.clone());
        }
        if let Some(range) = range {
            ranges.push(range.clone());
        }
    }
    (table, offsets, buffers, leases, spans, ranges)
}

#[cfg(test)]
#[allow(clippy::type_complexity)]
fn live_parts<'a, I, B, L, S, R>(
    items: I,
    count: usize,
) -> (Vec<u64>, Vec<u32>, Vec<B>, Vec<L>, Vec<S>, Vec<R>)
where
    I: IntoIterator<
        Item = (
            bool,
            u64,
            u64,
            u32,
            &'a B,
            Option<&'a L>,
            Option<&'a S>,
            Option<&'a R>,
        ),
    >,
    B: Clone + 'a,
    L: Clone + 'a,
    S: Clone + 'a,
    R: Clone + 'a,
{
    let mut next_key = 0usize;
    live_parts_dedup(items, count, |_| {
        let k = next_key;
        next_key += 1;
        k
    })
}

/// One-shot upload staging buffer for a [`LiveGpu`] epoch until its
/// `CopyBufferRegion` into `DEFAULT` VRAM has completed on the GPU.
struct LiveStaging {
    upload: Option<ID3D12Resource>,
    bytes: usize,
    upload_table_gpu: u64,
    upload_offsets_gpu: u64,
    copy_list_id: Option<u64>,
    submitted: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    abandoned: Arc<AtomicBool>,
}

impl Drop for LiveStaging {
    fn drop(&mut self) {
        if let Some(upload) = self.upload.take() {
            crate::host::retire_release(self.bytes, upload);
        }
    }
}

/// Held on the `HostList` that records the one-shot `LiveGpu` upload-to-VRAM
/// copy; drops only after that list is reset/cleared (after GPU execution if
/// submitted, or immediately if abandoned without submission).
struct LiveCopyGuard {
    submitted: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    abandoned: Arc<AtomicBool>,
}

impl Drop for LiveCopyGuard {
    fn drop(&mut self) {
        if self.submitted.load(Ordering::Acquire) {
            self.done.store(true, Ordering::Release);
        } else {
            self.abandoned.store(true, Ordering::Release);
        }
    }
}

/// Persistent GPU buffer holding a [`Live`] epoch's `(table, offsets)` arrays in
/// `DEFAULT` VRAM (with a one-shot upload-to-VRAM copy recorded on first use and
/// safe upload fallback for concurrent lists before that copy retires), so all
/// 6-12 TLAS `INSTANCES` passes per frame read from VRAM instead of PCIe upload
/// memory.
struct LiveGpu {
    buffer: Option<ID3D12Resource>,
    bytes: usize,
    table_gpu: u64,
    offsets_gpu: u64,
    /// `true` once `buffer` is guaranteed populated on the GPU for all lists
    /// (after the one-shot VRAM copy finishes, or when constructed directly on
    /// upload memory as an OOM fallback).
    ready: AtomicBool,
    staging: Mutex<Option<LiveStaging>>,
}

impl LiveGpu {
    #[inline]
    fn resource(&self) -> &ID3D12Resource {
        self.buffer.as_ref().expect("LiveGpu buffer live until Drop")
    }

    /// Ensures the epoch's `(table, offsets)` are available for `INSTANCES` on `l`,
    /// recording the one-shot `CopyBufferRegion` + `COPY_DEST -> NON_PIXEL_SHADER_RESOURCE`
    /// barrier into `DEFAULT` VRAM on first use and retiring the upload staging
    /// buffer once that submission completes.
    fn bind_on(&self, l: &HostList) -> (u64, u64) {
        if self.ready.load(Ordering::Acquire) {
            l.keep(self.resource());
            return (self.table_gpu, self.offsets_gpu);
        }
        let mut guard = self.staging.lock().unwrap_or_else(|e| e.into_inner());
        if self.ready.load(Ordering::Acquire) {
            drop(guard);
            l.keep(self.resource());
            return (self.table_gpu, self.offsets_gpu);
        }
        let Some(st) = guard.as_mut() else {
            self.ready.store(true, Ordering::Release);
            drop(guard);
            l.keep(self.resource());
            return (self.table_gpu, self.offsets_gpu);
        };
        if st.done.load(Ordering::Acquire) {
            self.ready.store(true, Ordering::Release);
            let retired = guard.take();
            drop(guard);
            drop(retired);
            l.keep(self.resource());
            return (self.table_gpu, self.offsets_gpu);
        }
        if st.abandoned.load(Ordering::Acquire) {
            st.copy_list_id = None;
            st.submitted.store(false, Ordering::Relaxed);
            st.abandoned.store(false, Ordering::Relaxed);
        }
        let list_id = l.id();
        if st.copy_list_id.is_none() {
            st.copy_list_id = Some(list_id);
            let upload = st.upload.as_ref().expect("LiveStaging upload live").clone();
            let submitted = st.submitted.clone();
            let done = st.done.clone();
            let abandoned = st.abandoned.clone();
            drop(guard);
            let dst = self.resource();
            // SAFETY: `dst` starts in `D3D12_RESOURCE_STATE_COMMON` (auto-promotes to
            // `COPY_DEST` on `CopyBufferRegion`, transitions to `NON_PIXEL_SHADER_RESOURCE`
            // for `INSTANCES`, and decays back to `COMMON` at end of ExecuteCommandLists).
            // `upload` is in `GENERIC_READ`; both are kept alive by `l.keep`.
            unsafe {
                l.list.CopyBufferRegion(dst, 0, &upload, 0, self.bytes as u64);
                l.list.ResourceBarrier(&[transition(
                    dst,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                )]);
            }
            l.keep(dst);
            l.keep(&upload);
            let sub_flag = submitted.clone();
            l.defer_host(move || sub_flag.store(true, Ordering::Release));
            l.hold(Box::new(LiveCopyGuard { submitted, done, abandoned }));
            return (self.table_gpu, self.offsets_gpu);
        }
        if st.copy_list_id == Some(list_id) {
            drop(guard);
            l.keep(self.resource());
            return (self.table_gpu, self.offsets_gpu);
        }
        // Another list claimed the VRAM copy and has not finished on the GPU yet;
        // read from the already-populated upload staging buffer with zero hazard.
        let upload = st.upload.as_ref().expect("LiveStaging upload live").clone();
        let addrs = (st.upload_table_gpu, st.upload_offsets_gpu);
        drop(guard);
        l.keep(&upload);
        addrs
    }
}

impl Drop for LiveGpu {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            crate::host::retire_release(self.bytes, buffer);
        }
    }
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for LiveGpu {}
// SAFETY: as above.
unsafe impl Sync for LiveGpu {}

fn make_live_gpu(table: &[u64], offsets: &[u32]) -> Option<LiveGpu> {
    let host = host()?;
    let table_bytes = (table.len() as u64 * 8).max(16);
    let offsets_off = table_bytes.next_multiple_of(256);
    let offsets_bytes = (offsets.len() as u64 * 4).max(16);
    let total = offsets_off + offsets_bytes;
    let (upload, data) = host.upload_buffer(crate::hostmem::Pool::RayTracing, total)?;
    crate::host::name(&upload, || "host ray tracing: bottom-level table (staging)".into());
    // SAFETY: `data` maps `total` bytes of persistently mapped upload memory.
    unsafe {
        if table.is_empty() {
            std::ptr::write_bytes(data, 0, 16);
        } else {
            std::ptr::copy_nonoverlapping(table.as_ptr().cast::<u8>(), data, table.len() * 8);
        }
        let off_ptr = data.add(offsets_off as usize);
        if offsets.is_empty() {
            std::ptr::write_bytes(off_ptr, 0, 16);
        } else {
            std::ptr::copy_nonoverlapping(offsets.as_ptr().cast::<u8>(), off_ptr, offsets.len() * 4);
        }
    }
    // SAFETY: `upload` is a live D3D12 buffer resource.
    let upload_base = unsafe { upload.GetGPUVirtualAddress() };
    let aligned = total.max(256).next_multiple_of(256);
    let vram = crate::heaps::persistent_rt_buffer(
        &host.device,
        crate::hostmem::Pool::RayTracing,
        aligned,
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_FLAG_NONE,
    )
    .or_else(|| host.uav_buffer(crate::hostmem::Pool::RayTracing, aligned));
    if let Some(vram) = vram {
        crate::host::name(&vram, || "host ray tracing: bottom-level table (VRAM)".into());
        // SAFETY: `vram` is a live D3D12 buffer resource.
        let vram_base = unsafe { vram.GetGPUVirtualAddress() };
        Some(LiveGpu {
            buffer: Some(vram),
            bytes: total as usize,
            table_gpu: vram_base,
            offsets_gpu: vram_base + offsets_off,
            ready: AtomicBool::new(false),
            staging: Mutex::new(Some(LiveStaging {
                upload: Some(upload),
                bytes: total as usize,
                upload_table_gpu: upload_base,
                upload_offsets_gpu: upload_base + offsets_off,
                copy_list_id: None,
                submitted: Arc::new(AtomicBool::new(false)),
                done: Arc::new(AtomicBool::new(false)),
                abandoned: Arc::new(AtomicBool::new(false)),
            })),
        })
    } else {
        Some(LiveGpu {
            buffer: Some(upload),
            bytes: total as usize,
            table_gpu: upload_base,
            offsets_gpu: upload_base + offsets_off,
            ready: AtomicBool::new(true),
            staging: Mutex::new(None),
        })
    }
}

/// The bottom levels alive, as a top level's instance pass reads them: the table of (name,
/// card address) in the order of the names (the two equal for a structure the title
/// allocates; the pass puts a prebuilt one's card address in place of its title address),
/// beside each entry the pool offset of its copy, persistent GPU upload arrays for the epoch,
/// what a top level built from the table holds ([`Holds`]), and the copies' ranges.
struct Live {
    entries: u32,
    gpu: Option<LiveGpu>,
    table: Vec<u64>,
    offsets: Vec<u32>,
    holds: Arc<Holds>,
    ranges: Arc<Vec<Arc<Range>>>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Live {}
// SAFETY: as above.
unsafe impl Sync for Live {}

/// [`Live`]s made, for the report.
static TABLES: AtomicU64 = AtomicU64::new(0);

/// The last [`Live`] made and the count of [`BOTTOMS`] it was made at.
static LIVE: Mutex<Option<(u64, Arc<Live>)>> = Mutex::new(None);

/// The bottom levels alive now ([`Live`]): the one made last while no bottom level changed
/// since, else made here (the map is locked for a single pass over its entries only).
fn live() -> Arc<Live> {
    let mut kept = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let (at, table, offsets, buffers, leases, spans, ranges) = {
        let m = map_read();
        let at = BOTTOMS.load(Ordering::Relaxed);
        if let Some((made_at, live)) = kept.as_ref()
            && *made_at == at
        {
            return live.clone();
        }
        // Single-pass scan over `MAP` (using `m.len()` as capacity upper bound
        // instead of counting `!s.top` in a separate pre-pass), deduplicating
        // backing ID3D12Resource COM pointers before cloning.
        let cap = m.as_ref().map_or(0, BTreeMap::len);
        let items = m
            .as_ref()
            .into_iter()
            .flat_map(|m| m.iter())
            .map(|(&address, s)| {
                (
                    s.top,
                    address,
                    s.gpu,
                    s.range.as_ref().map_or(NONE, |r| r.at as u32),
                    &s.resource,
                    s.lease.as_ref(),
                    s.span.as_ref(),
                    s.range.as_ref(),
                )
            });
        let (table, offsets, buffers, leases, spans, ranges) =
            live_parts_dedup(items, cap, |r| r.as_raw() as usize);
        (at, table, offsets, buffers, leases, spans, ranges)
    };
    let entries = (table.len() / 2) as u32;
    let gpu = make_live_gpu(&table, &offsets);
    let (table, offsets) = if gpu.is_some() && !cfg!(feature = "diagnostics") {
        (Vec::new(), Vec::new())
    } else {
        (table, offsets)
    };
    let live = Arc::new(Live {
        entries,
        gpu,
        table,
        offsets,
        ranges: Arc::new(ranges),
        holds: Arc::new(Holds { buffers, leases, spans }),
    });
    TABLES.fetch_add(1, Ordering::Relaxed);
    let displaced = kept.replace((at, live.clone()));
    drop(kept);
    if let Some((_, old)) = displaced {
        let bytes = old
            .gpu
            .as_ref()
            .map_or(0, |g| g.bytes)
            .saturating_add(old.table.len().saturating_mul(size_of::<u64>()))
            .saturating_add(old.offsets.len().saturating_mul(size_of::<u32>()))
            .max(1);
        crate::host::retire_release(bytes, old);
    }
    live
}

/// What a top level holds of the bottom levels alive when it was built ([`Live`]): the buffers
/// they lie in, each once (the arena's [`Block`], the [`Slab`]s), the prebuilt ones'
/// ranges ([`Lease`]) and the spans of the others' bytes in a reserved block ([`Span`]), so
/// that no buffer a top level's instances may name is released, no slab range is another
/// structure's, and no chunk of a bottom level's memory is unmapped, while the top level stands
/// or a list that built or used it is not reset (a top-level build may read its bottom levels).
/// (A range of the arena is the title's to hand out again, by its own order.)
struct Holds {
    #[allow(dead_code)]
    buffers: Vec<ID3D12Resource>,
    #[allow(dead_code)]
    leases: Vec<Arc<Lease>>,
    #[allow(dead_code)]
    spans: Vec<Arc<Span>>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Holds {}
// SAFETY: as above.
unsafe impl Sync for Holds {}

/// What a top level holds, held by a list as one thing.
struct Held(#[allow(dead_code)] Arc<Holds>);
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Held {}

/// `list` keeps what a top level holds until it is reset: the set once, whatever its
/// length.
fn keep_holds(list: &HostList, holds: &Arc<Holds>) {
    if list.first(Arc::as_ptr(holds) as usize) {
        list.hold(Box::new(Held(holds.clone())));
    }
}

/// `list` keeps the span of a structure's bytes (if it has one) until it is reset: once.
fn keep_span(list: &HostList, span: &Option<Arc<Span>>) {
    if let Some(span) = span
        && list.first(Arc::as_ptr(span) as usize)
    {
        list.hold(Box::new(span.clone()));
    }
}

/// The record at `at` ends, as the title gives the memory there back (counted: a structure
/// was there, or none was).
fn end_at(at: u64) {
    let gone = map().as_mut().and_then(|m| gone(m, at));
    C[if gone.is_some() { C_FREED } else { C_FREED_OTHER }].fetch_add(1, Ordering::Relaxed);
    ended(at, gone);
}

/// The structure at `at`, taken out of the map, ends: the heap slots that show it stop, and the
/// diagnostics' records of it. Dropped here, with no lock of this module held: its buffer, and
/// its range of a [`Slab`], live on while a top level or a list holds them.
fn ended(at: u64, gone: Option<Structure>) {
    // `HEAP_SLOTS` only ever tracks top-level acceleration structures (`s.top`).
    // Skipping the lock and linear `by_handle` scan for known bottom-level
    // BLASes removes heavy contention during `rt::released` under the pager lock.
    let maybe_top = gone.as_ref().is_none_or(|s| s.top);
    let mut retired = Vec::new();
    if maybe_top {
        if let Some(s) = heap_slots().as_mut() {
            if let Some(old) = s.built.remove(&at) {
                retired.push(old);
            }
            // Release any `Shown` (`holds`/`span`) cached on slots naming `at`
            // without removing the `by_handle` registration, so `Remake` /
            // `heap_structures` still remake the slot if `at` is later rebuilt.
            for (t, now) in s.by_handle.values_mut() {
                if *t == at
                    && let Some(old) = now.take()
                {
                    retired.push(old);
                }
            }
        }
    }
    if !retired.is_empty() {
        bump_heap_structures_gen();
    }
    for old in retired {
        crate::host::retire(old);
    }
    #[cfg(feature = "diagnostics")]
    {
        with(&MADE, |m| m.remove(&at));
        with(&TOPS, |m| m.remove(&at));
    }
    drop(gone);
}

/// The streaming allocator takes back `[at, at + len)` of its arena (`crate::pager`, a block or
/// a small page's slots, beside `crate::pieces::released`): the structures named in it end, as
/// [`freed`] ends one. On the console a prebuilt structure is bytes of its resource's memory
/// and goes with it; the title frees none. A structure the title
/// allocates is named by a card address, which never lies in streamed memory's range
/// ([`structure_buffer`]), so only prebuilt ones are found here (any other is counted).
///
/// Called under the title's pager lock and the allocator's, from a title thread: this module's
/// locks are taken one at a time here ([`MAP`], then [`HEAP_SLOTS`], the diagnostics' maps, and
/// [`SLABS`] and the positions' pool as the structures drop), and no lock of this module is held
/// where the pager's are taken.
pub(crate) fn released(at: usize, len: usize) {
    if made().is_none() || len == 0 {
        return;
    }
    let t0 = crate::perflog::is_enabled().then(std::time::Instant::now);
    let (from, to) = (at as u64, at as u64 + len as u64);
    let ended_here: Vec<(u64, Structure)> = {
        let mut m = map();
        let Some(m) = m.as_mut() else { return };
        let names: Vec<u64> = m.range(from..to).map(|(&a, _)| a).collect();
        names.into_iter().filter_map(|a| gone(m, a).map(|s| (a, s))).collect()
    };
    for (name, s) in ended_here {
        C[C_ENDED_WITH_MEMORY].fetch_add(1, Ordering::Relaxed);
        if s.lease.is_none() {
            C[C_ENDED_UNLEASED].fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        with(&ENDED, |e| e.insert(name, ()));
        ended(name, Some(s));
    }
    if let Some(t0) = t0 {
        crate::perflog::note_rt_us(t0.elapsed().as_micros() as u64);
    }
}

/// The host GPU address of the top level a structure view names, for a translated query
/// (`draw.rs`): the host structure mapped at `title`, else our empty one; kept alive with
/// what it holds until `list` is reset. `None` before [`Ready`] is made: the dispatch is
/// dropped. Counted for the program `hash` (as logs name it), whose structure view `view`
/// (its slot: `sites::view_slot` for a program of the table, the `k` a replacement's
/// declaration gives otherwise) this is.
///
/// Beside it, from the same look-up, the address of that top level's instance array
/// ([`SLOT_INSTANCES`]): for the empty top level, or one with no instances, the pool's start
/// (a top level with no instances has no hit, so it is not read).
pub(crate) fn structure(list: &HostList, title: Option<u64>, hash: &str, view: u32) -> Option<(u64, u64)> {
    #[cfg(feature = "diagnostics")]
    if let (Some(t), Some(k)) = (title, u64::from_str_radix(hash, 16).ok().and_then(larp_shader::emit::sites::program)) {
        with(&BOUND_TOPS, |m| m.insert((k, view), t));
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = view;
    let ready = made();
    let Some(ready) = ready else {
        count(hash, P_DROPPED);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "host ray tracing: a program translated with ray queries is dispatched before the host side is ready \
                 (no builder call yet, the builder not hooked, or the tier refused): its dispatches are dropped until it is"
            );
        });
        return None;
    };
    list.note_rt_read();
    let pool = ready.copies.gpu;
    if let Some(title) = title
        && let Some(s) = top_map_read().as_ref().and_then(|m| m.get(&title))
    {
        list.keep(&s.resource);
        keep_span(list, &s.span);
        if let Some(holds) = &s.holds {
            keep_holds(list, holds);
        }
        if let Some(r) = &s.ranges
            && list.first(Arc::as_ptr(r) as usize)
        {
            list.hold(Box::new(r.clone()));
        }
        let array = match &s.range {
            Some(r) => {
                if list.first(Arc::as_ptr(r) as usize) {
                    list.hold(Box::new(r.clone()));
                }
                pool + r.at
            }
            None => pool,
        };
        count(hash, P_BOUND_HOST);
        return Some((s.gpu, array));
    }
    list.keep(&ready.empty);
    count(hash, P_BOUND_EMPTY);
    Some((ready.empty_gpu, pool))
}

// ---- the prebuilt structures' buffers ----

/// The size of a [`Slab`]: 1 MiB cuts worst-case long-lived BLAS pinning 4x vs
/// 4 MiB while staying well above D3D12's 64 KiB placed-buffer alignment.
const SLAB: u64 = 1 << 20;

/// A structure over this many bytes has a slab of its own, of its size: one over half a slab
/// would leave the rest of it to smaller ones only (as `crate::pieces` gives a piece over half
/// a large buffer a buffer of its own).
const SLAB_OWN: u64 = SLAB / 2;

/// A buffer of the layer's in the structures' state that prebuilt structures lie in, several to
/// it, each in a range on 256 bytes (D3D12's alignment of a structure's address) ([`Lease`]).
struct Slab {
    resource: ID3D12Resource,
    gpu: u64,
    len: u64,
    free: Runs,
    /// Bytes leased.
    used: u64,
}

/// The slabs by the order they were made in, which is the order a range is looked for in: the
/// oldest fill first, and the newest are the first to empty and go.
struct Slabs {
    by_id: BTreeMap<u64, Slab>,
    next: u64,
    /// Leases alive and their bytes, for the report.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    leases: u64,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    leased: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Slabs {}

static SLABS: Mutex<Slabs> = Mutex::new(Slabs { by_id: BTreeMap::new(), next: 0, leases: 0, leased: 0 });

fn slabs() -> std::sync::MutexGuard<'static, Slabs> {
    SLABS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A structure's range of a [`Slab`]: its bytes are free again when its last holder drops it.
/// The holders are the structure and every top level built while the structure was alive
/// ([`Holds`]), with the lists that built or bound such a top level until their reset. So a
/// range is another structure's only once no top level that could name the first stands or is
/// in a list not yet run: when the title takes a resource's memory back relative to the last
/// top level that named its structure was not read in the title, so the layer does not rest on
/// it (the positions' copies are held the same way, [`Range`]).
///
/// A slab whose last range is given back leaves [`SLABS`] and its buffer is let go once the
/// submissions in flight have run (`crate::host::retire`).
struct Lease {
    slab: u64,
    at: u64,
    len: u64,
    resource: ID3D12Resource,
    /// The range's card address.
    gpu: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Lease {}

impl Lease {
    /// A range for a structure of `size` bytes: in the first slab with room, else in a new one;
    /// over [`SLAB_OWN`] bytes, a slab of its own. `None` when no buffer could be made (counted).
    fn take(size: u64) -> Option<Lease> {
        let len = size.max(1).next_multiple_of(256);
        let try_existing = |s: &mut Slabs| -> Option<(u64, u64)> {
            if len > SLAB_OWN {
                return None;
            }
            // Pack into the fullest slab that can fit `len` so sparse slabs drain
            // down to `used == 0` and return to `CardRtSlabs` sooner.
            let best = s
                .by_id
                .iter()
                .filter(|(_, b)| b.len - b.used >= len && b.free.can_fit(len))
                .min_by_key(|(_, b)| b.len - b.used)
                .map(|(&id, _)| id);
            best.and_then(|id| s.by_id.get_mut(&id).and_then(|b| b.free.take(len).map(|at| (id, at))))
        };
        {
            let mut s = slabs();
            if let Some((id, at)) = try_existing(&mut s) {
                let b = s.by_id.get_mut(&id)?;
                b.used += len;
                let (resource, gpu) = (b.resource.clone(), b.gpu + at);
                s.leases += 1;
                s.leased += len;
                return Some(Lease { slab: id, at, len, resource, gpu });
            }
        }
        // Allocate the new D3D12 slab buffer OUTSIDE `SLABS` so concurrent RT
        // threads never stall behind `CreatePlacedResource` / `CreateHeap`.
        let whole = if len > SLAB_OWN { len } else { SLAB };
        let (resource, _) = structure_buffer(whole, "ray tracing prebuilt structures", false)?;
        crate::host::name(&resource, || "host ray tracing: prebuilt structures".into());
        // SAFETY: a live buffer.
        let gpu = unsafe { resource.GetGPUVirtualAddress() };
        let mut free = Runs::new(whole);
        let at = free.take(len)?;
        let mut s = slabs();
        let id = s.next;
        s.next += 1;
        let lease_resource = resource.clone();
        s.by_id.insert(id, Slab { resource, gpu, len: whole, free, used: len });
        C[C_SLABS_MADE].fetch_add(1, Ordering::Relaxed);
        s.leases += 1;
        s.leased += len;
        Some(Lease { slab: id, at, len, resource: lease_resource, gpu: gpu + at })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let emptied = {
            let mut s = slabs();
            s.leases -= 1;
            s.leased -= self.len;
            match s.by_id.get_mut(&self.slab) {
                Some(b) => {
                    b.free.give(self.at, self.len);
                    b.used -= self.len;
                    if b.used == 0 { s.by_id.remove(&self.slab) } else { None }
                }
                None => None,
            }
        };
        if let Some(b) = emptied {
            C[C_SLABS_RELEASED].fetch_add(1, Ordering::Relaxed);
            crate::host::retire_release(b.len as usize, b.resource);
        }
    }
}

/// The slabs now: (leases, their bytes, slabs, their bytes, slabs of one structure each).
#[cfg(feature = "diagnostics")]
fn slab_counts() -> (u64, u64, usize, u64, usize) {
    let s = slabs();
    let own = s.by_id.values().filter(|b| b.len != SLAB).count();
    (s.leases, s.leased, s.by_id.len(), s.by_id.values().map(|b| b.len).sum(), own)
}

// ---- the title's structure memory ----
//
// Lock order: the title's arena lock (taken inside its size and owns entries, `crate::bvh`)
// is never taken while a lock of this module is held; [`BLOCKS`] is taken alone, or before
// [`MAP`]'s ([`range_at`] lets it go first; [`freed`] takes them one after the other); the
// slabs' lock ([`SLABS`]) is held while a structure buffer is made, which takes no other lock
// of this module. A structure dropped under [`MAP`]'s lock gives its range back ([`SLABS`], the
// positions' pool): those are taken after [`MAP`]'s there and never before it. The reserved
// buffers' lock (`crate::sparse`) comes after every lock of this module: a span is taken or
// dropped under any of them or none (a record, a range, what a top level holds or a heap slot
// shows dropped under its lock; [`placed`] takes one with [`BLOCKS`] let go), and that module
// takes none of this one's.

/// Whether a [`Block`] is the title's BVH arena, a dedicated non-arena block
/// (TLAS, cube, quad), or not yet classified by [`range_at`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Unknown,
    Arena,
    Dedicated,
}

/// A block of structure memory the title asked for (`xmem_alloc_wc_256_or_break`): a host
/// buffer in the structures' state, named by its card address ([`BLOCKS`]). It is a reserved
/// buffer ([`Sparse`], chunks of [`BLOCK_CHUNK`]) mapped where structures lie ([`placed`]):
/// the title sizes the arena's block for all it may hold and a top level's for its capacity,
/// not its instance count, and a structure in it is named by its address there. Where a
/// reserved buffer cannot be made the block is made whole.
struct Block {
    resource: ID3D12Resource,
    /// The reserved buffer it is; `None` for a block made whole.
    sparse: Option<Arc<Sparse>>,
    /// The size the title asked for.
    len: u64,
    /// The buffer's bytes (the size on D3D12's or a heap piece's step, or on a reserved
    /// buffer's chunk).
    width: u64,
    /// Classified once by [`range_at`] so dedicated TLAS blocks skip title arena probes.
    kind: BlockKind,
}

/// The blocks alive by card address, and the addresses of blocks the title's own function made
/// where no buffer could be made (title memory: no structure is built there, and their free is
/// the title's).
struct Blocks {
    by_gpu: BTreeMap<u64, Block>,
    title: BTreeSet<u64>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Blocks {}

static BLOCKS: Mutex<Blocks> = Mutex::new(Blocks { by_gpu: BTreeMap::new(), title: BTreeSet::new() });

fn blocks() -> std::sync::MutexGuard<'static, Blocks> {
    BLOCKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Buffers made one after another that met streamed memory's range, at most, before the
/// making is given up (a block or slab then has no buffer).
const ASIDE_MOST: usize = 16;

/// A device-local buffer of `size` bytes in the structures' state (`what` it is for, as
/// [`buffer`] logs it) whose card range does not meet the address range of streamed memory
/// (`crate::pager::meets_window`): one that does is kept aside until another is made, then
/// released (never named by anything, it goes at once), so that the next is not the same
/// range again. A structure in such a buffer is named by its card address, a prebuilt one by
/// its address in streamed memory: so no name is both, and the title's window test on a top
/// level's view address (`xmem_bvh_tlas_srv_init_q`, which rebases an address inside window
/// A) is never true. With `reserved`, a reserved buffer ([`Sparse`], chunks of
/// [`BLOCK_CHUNK`]; its card range is its whole size, and one set aside costs no memory) where
/// one can be made, else a whole one. `None` when no buffer could be made, or every one tried
/// met the range.
fn structure_buffer(size: u64, what: &'static str, reserved: bool) -> Option<(ID3D12Resource, Option<Arc<Sparse>>)> {
    const STATE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE;
    let mut aside = Vec::new();
    loop {
        let sparse = if reserved { Sparse::new(size, BLOCK_CHUNK, STATE, Class::Structures) } else { None };
        let made = match sparse {
            Some(s) => {
                crate::host::note_buffer(what, s.resource(), size);
                (s.resource().clone(), Some(s))
            }
            None => {
                if reserved {
                    crate::sparse::whole(Class::Structures);
                }
                (buffer(size, STATE, what)?, None)
            }
        };
        // SAFETY: a live buffer.
        let (gpu, width) = unsafe { (made.0.GetGPUVirtualAddress(), made.0.GetDesc().Width) };
        if !crate::pager::meets_window(gpu, width) {
            return Some(made);
        }
        C[C_ASIDE].fetch_add(1, Ordering::Relaxed);
        if aside.len() >= ASIDE_MOST {
            tracing::warn!(
                tries = ASIDE_MOST + 1,
                size,
                "host ray tracing: every structure buffer made met streamed memory's address range; none is made"
            );
            return None;
        }
        aside.push(made);
    }
}

/// In place of `xmem_alloc_wc_256_or_break(size)`: a host buffer of `size` bytes in the
/// structures' state ([`structure_buffer`]), and its card address, the name the title uses for
/// the block from now on. The title's own function (`title`) makes it without host ray tracing
/// ([`ready`]), and where no buffer could be made: rather than a null the title breaks on,
/// title memory, in which every build is then refused as in no block of ours (counted, said
/// once), and whose free is the title's.
pub(crate) fn block(size: u64, title: impl FnOnce(u64) -> u64) -> u64 {
    if ready().is_none() {
        return title(size);
    }
    let Some((resource, sparse)) = structure_buffer(size, "ray tracing structure memory", true) else {
        C[C_BLOCKS_TITLE].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                size,
                "host ray tracing: no buffer for a block of the title's structure memory; the title's function makes it \
                 in title memory, and no structure is built in it"
            );
        });
        let at = title(size);
        if at != 0 {
            blocks().title.insert(at);
        }
        return at;
    };
    crate::host::name(&resource, || format!("host ray tracing: structure memory, {size} bytes"));
    // SAFETY: a live buffer.
    let (gpu, width) = unsafe { (resource.GetGPUVirtualAddress(), resource.GetDesc().Width) };
    blocks().by_gpu.insert(gpu, Block { resource, sparse, len: size, width, kind: BlockKind::Unknown });
    C[C_BLOCKS_MADE].fetch_add(1, Ordering::Relaxed);
    tracing::trace!(at = format_args!("{gpu:#x}"), size, "host ray tracing: a block of the title's structure memory made");
    gpu
}

/// In place of `xmem_free_bvh(at)`: what the title gives back. True: the title's own function
/// runs after (it gives the address to the arena or the write-combined heap).
///
/// - A range the title's arena handed out (its owns entry, then its size entry not 0): the
///   record there ends, and the arena has the range back by the title's own free.
/// - A block of ours: the records in it end and its buffer is released once the submissions in
///   flight have run (`crate::host::retire`; a list or top level holding it keeps it until
///   then). The arena's block has the address of the first range the arena can hand out: the
///   arena's size entry tells them apart, 0 for its base when nothing is handed out there,
///   which is so whenever the title frees the block (at a re-creation after everything was
///   evicted, while the old arena is current; at the device's end, with the arena gone).
/// - A block the title's function made (no buffer): the title's.
/// - Anything else (no caller was found to pass one: a prebuilt entry's +0x20 is freed only
///   when the write-combined heap owns it, `xmem_bvh_deferred_free_list_flush_q`): counted,
///   its record (if any) ends, and the title's function does what it does with it.
///
/// Without host ray tracing nothing here was made, and the title's function runs.
pub(crate) fn freed(at: u64) -> bool {
    if at == 0 || made().is_none() {
        return true;
    }
    // The title's arena first: its entries take a lock of the title's.
    if crate::bvh::arena_range(at).is_some_and(|n| n != 0) {
        end_at(at);
        arrays_end(at, 1);
        return true;
    }
    let (block, title) = {
        let mut b = blocks();
        match b.by_gpu.remove(&at) {
            Some(block) => (Some(block), false),
            None => (None, b.title.remove(&at)),
        }
    };
    if let Some(block) = block {
        let ended_here: Vec<(u64, Structure)> = {
            let mut m = map();
            m.as_mut().map_or_else(Vec::new, |m| {
                let names: Vec<u64> = m.range(at..at + block.len).map(|(&a, _)| a).collect();
                names.into_iter().filter_map(|a| gone(m, a).map(|s| (a, s))).collect()
            })
        };
        for (name, s) in ended_here {
            ended(name, Some(s));
        }
        arrays_end(at, block.len);
        C[C_BLOCKS_RELEASED].fetch_add(1, Ordering::Relaxed);
        // (a reserved block's memory goes once no span of it is left either)
        crate::host::retire_release(block.len as usize, (block.resource, block.sparse));
        return false;
    }
    if !title {
        C[C_FREED_NEITHER].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                "host ray tracing: the title frees structure memory at an address that is neither a range its arena \
                 handed out nor a block; the title's function frees it (the first 8 are said)"
            );
        }
        end_at(at);
        arrays_end(at, 1);
    }
    true
}

/// The block a structure the title allocated at `dest` lies in, and the size of the range the
/// title gave it: the arena's size entry for an address in the arena's block (0 for one it did
/// not hand out), the block's size for a block's own address, else 0; with the block's
/// reserved buffer and `dest`'s offset in it. `None`: in no block of ours. Checks [`BLOCKS`]
/// first (skipping title arena probes for unknown addresses and dedicated non-arena TLAS blocks),
/// and calls the arena's combined entry with no lock of the layer held.
#[allow(clippy::type_complexity)]
fn range_at(dest: u64) -> Option<(ID3D12Resource, u64, Option<(Arc<Sparse>, u64)>)> {
    let (base, resource, len, sparse, kind) = {
        let b = blocks();
        let (&base, block) = b.by_gpu.range(..=dest).next_back()?;
        if dest >= base + block.len {
            return None;
        }
        (base, block.resource.clone(), block.len, block.sparse.clone(), block.kind)
    };
    let range = if kind == BlockKind::Dedicated {
        if dest == base { len } else { 0 }
    } else {
        match crate::bvh::arena_range(dest) {
            Some(handed) => {
                if kind != BlockKind::Arena
                    && let Some(block) = blocks().by_gpu.get_mut(&base)
                {
                    block.kind = BlockKind::Arena;
                }
                handed
            }
            None => {
                if kind == BlockKind::Unknown
                    && dest == base
                    && let Some(block) = blocks().by_gpu.get_mut(&base)
                {
                    block.kind = BlockKind::Dedicated;
                }
                if dest == base { len } else { 0 }
            }
        }
    };
    Some((resource, range, sparse.map(|s| (s, dest - base))))
}

/// Where a build or copy of the title's at `dest` goes: its block's buffer, when the host's
/// size `need` fits the range the title gave it ([`range_at`]), with the span of its `need`
/// bytes in a reserved block: taken here, so that they are mapped before the list that writes
/// them runs (a chunk is mapped before the first build into it: mapping a tile into an
/// acceleration structure invalidates its contents). Else refused, counted, and the record at
/// `dest` ends (the title's structure there is not built); refused too where no heap memory can
/// be had for the span (counted by `crate::sparse`). `what`: the kind of call, for the line.
fn placed(dest: u64, need: u64, what: &'static str) -> Option<(ID3D12Resource, Option<Arc<Span>>)> {
    let refuse = |why: Option<usize>| {
        if let Some(why) = why {
            C[why].fetch_add(1, Ordering::Relaxed);
        }
        map().as_mut().and_then(|m| gone(m, dest));
        None
    };
    match range_at(dest) {
        None | Some((_, 0, _)) => refuse(Some(C_UNPLACED)),
        Some((_, range, _)) if need > range => {
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(
                    at = format_args!("{dest:#x}"),
                    host = need,
                    range,
                    what,
                    "host ray tracing: a structure's host size is larger than the range the title gave it; refused \
                     (the first 8 are said)"
                );
            }
            refuse(Some(C_LARGER))
        }
        Some((block, _, None)) => Some((block, None)),
        Some((block, _, Some((sparse, at)))) => match sparse.span(at, need) {
            Some(span) => Some((block, Some(Arc::new(span)))),
            None => refuse(None),
        },
    }
}

/// Streamed memory's range `[base, base + len)` was reserved (`crate::pager::open`): a
/// structure buffer made before it, whose card range meets it, is counted and said (none is
/// expected: the title makes its structure memory after its pager's).
pub(crate) fn window_opened(base: u64, len: u64) {
    let meets = |gpu: u64, width: u64| gpu < base + len && base < gpu + width;
    let blocks = blocks().by_gpu.iter().filter(|(g, b)| meets(**g, b.width)).count();
    let slabs = slabs().by_id.values().filter(|b| meets(b.gpu, b.len)).count();
    let n = (blocks + slabs) as u64;
    if n > 0 {
        MET_AT_OPEN.fetch_add(n, Ordering::Relaxed);
        tracing::warn!(
            n,
            "host ray tracing: structure buffers made before streamed memory's range was reserved meet it"
        );
    }
}

/// The blocks alive: (the arena's: blocks, bytes; the others': blocks, bytes).
#[cfg(feature = "diagnostics")]
fn block_counts() -> (u64, u64, u64, u64) {
    let b = blocks();
    let (arena, other): (Vec<&Block>, Vec<&Block>) = b.by_gpu.values().partition(|b| b.kind == BlockKind::Arena);
    let bytes = |v: &[&Block]| v.iter().map(|b| b.width).sum::<u64>();
    (arena.len() as u64, bytes(&arena), other.len() as u64, bytes(&other))
}

// ---- heap slots ----
//
// Title view-heap slots that hold a structure view show, at the same host index, the host top
// level at that view's address: for programs that pick their structure from the heap by an
// index they read from memory. A top level's name is its card address and never changes, so
// a slot shows our empty top level until the first build there has run ([`Remake`], once per
// top level), and that address from then on; a build afterwards is in place and changes only
// what the slot keeps ([`shown_built`]). (Before the first build the address holds no
// structure D3D12 may trace; the title's window test leaves the view's address as it is.)

/// A top level, as a heap slot shows it and keeps it: its buffer, the span of its bytes in a
/// reserved block, and the bottom levels it holds.
#[derive(Clone)]
struct Shown {
    resource: ID3D12Resource,
    gpu: u64,
    span: Option<Arc<Span>>,
    holds: Option<Arc<Holds>>,
}

/// The slots, by the title slot's handle: the title address of the top level its view names,
/// and what it shows (`None`: a null view, made before [`Ready`]).
#[derive(Default)]
struct Slots {
    by_handle: HashMap<u64, (u64, Option<Shown>)>,
    /// By title address, the newest top level whose build has finished: what a slot shows.
    built: HashMap<u64, Shown>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Slots {}

static HEAP_SLOTS: Mutex<Option<Slots>> = Mutex::new(None);

/// Monotonic generation bumped whenever [`HEAP_SLOTS`] or a top-level entry in
/// [`MAP`] changes, allowing [`heap_structures_cached`] to skip redundant lock
/// acquisitions and descriptor scans on repeated RT dispatches in the same
/// `HostList`.
static HEAP_STRUCTURES_GEN: AtomicU64 = AtomicU64::new(1);

#[inline]
fn bump_heap_structures_gen() {
    HEAP_STRUCTURES_GEN.fetch_add(1, Ordering::Release);
}

#[inline]
fn heap_structures_cache_hit(cached: (u64, u64), list_id: u64, epoch: u64) -> bool {
    epoch != 0 && cached == (list_id, epoch)
}

fn heap_slots() -> std::sync::MutexGuard<'static, Option<Slots>> {
    HEAP_SLOTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counts: remakes retired (at a build's submission), remakes run (when it finished), slots made
/// while the host side was not ready, dispatches of programs that read heap structures, those
/// dispatched while no slot showed a structure.
const H_RETIRED: usize = 0;
const H_RUN: usize = 1;
const H_UNREADY: usize = 2;
const H_DISPATCHES: usize = 3;
const H_NONE_SHOWN: usize = 4;
static H: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Makes the host slot at `at` for the title slot `handle`, which holds a structure view of the
/// top level at `title`: a structure view of the newest top level built there, else of our empty
/// one. What the slot keeps; `None` before [`Ready`] is made (the slot is made null, and made
/// again at the first bind of a program that reads it).
pub(crate) fn show(handle: u64, title: u64, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Option<ID3D12Resource> {
    let mut s = heap_slots();
    let s = s.get_or_insert_with(Slots::default);
    let shown = s.built.get(&title).cloned().or_else(|| {
        made().map(|r| Shown {
            resource: r.empty.clone(),
            gpu: r.empty_gpu,
            span: None,
            holds: None,
        })
    });
    let Some(shown) = shown else {
        H[H_UNREADY].fetch_add(1, Ordering::Relaxed);
        s.by_handle.insert(handle, (title, None));
        bump_heap_structures_gen();
        return None;
    };
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV { Location: shown.gpu },
        },
    };
    let host = host()?;
    // SAFETY: a slot of our heap; a structure view names no resource.
    unsafe { host.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at) };
    crate::shows::wrote(at, None, "as a structure's view");
    let resource = shown.resource.clone();
    // What it showed before goes once the submissions running now have finished.
    if let Some((_, Some(old))) = s.by_handle.insert(handle, (title, Some(shown))) {
        crate::host::retire(old);
    }
    bump_heap_structures_gen();
    Some(resource)
}

/// The top level at `dest` was built on `l` into `gpu` (its name), its bytes' span `span`: if
/// the slots of `dest` do not show it yet (its first build), they show it once `l`'s
/// submission has finished ([`Remake`]), the empty top level until then; else they keep what
/// it holds now.
fn shown_built(
    l: &HostList,
    dest: u64,
    resource: &ID3D12Resource,
    gpu: u64,
    span: &Option<Arc<Span>>,
    holds: &Option<Arc<Holds>>,
) {
    let in_place = {
        let mut s = heap_slots();
        if let Some(s) = s.as_mut()
            && s.built.get(&dest).is_some_and(|b| b.gpu == gpu)
        {
            // Built in place: the slots show this buffer already, and keep what it holds now
            // (the bottom levels of before go once the submissions running now have finished;
            // a list that binds the slots keeps them too, `heap_structures`).
            let shown = s.built.get_mut(&dest).into_iter().chain(
                s.by_handle.values_mut().filter(|(t, _)| *t == dest).filter_map(|(_, now)| now.as_mut()),
            );
            let mut retired_holds: Vec<Arc<Holds>> = Vec::new();
            let mut retired_spans: Vec<Arc<Span>> = Vec::new();
            let mut changed = false;
            for now in shown.filter(|n| n.gpu == gpu) {
                if !opt_arc_ptr_eq(&now.holds, holds) {
                    if let Some(old) = std::mem::replace(&mut now.holds, holds.clone()) {
                        retired_holds.push(old);
                    }
                    changed = true;
                }
                if !opt_arc_ptr_eq(&now.span, span) {
                    if let Some(old) = std::mem::replace(&mut now.span, span.clone()) {
                        retired_spans.push(old);
                    }
                    changed = true;
                }
            }
            if changed {
                bump_heap_structures_gen();
            }
            Some((retired_holds, retired_spans))
        } else {
            None
        }
    };
    if let Some((retired_holds, retired_spans)) = in_place {
        for old in retired_holds {
            crate::host::retire(old);
        }
        for old in retired_spans {
            crate::host::retire(old);
        }
        return;
    }
    let shown = Shown { resource: resource.clone(), gpu, span: span.clone(), holds: holds.clone() };
    l.defer_host(move || {
        H[H_RETIRED].fetch_add(1, Ordering::Relaxed);
        crate::host::retire(Remake { dest, shown: Some(shown.clone()) });
    });
}

/// Dropped when the submission that builds a top level has finished: the slots of `dest` show it.
struct Remake {
    dest: u64,
    shown: Option<Shown>,
}

impl Drop for Remake {
    fn drop(&mut self) {
        let Some(shown) = self.shown.take() else { return };
        H[H_RUN].fetch_add(1, Ordering::Relaxed);
        let handles: Vec<u64> = {
            let mut s = heap_slots();
            let s = s.get_or_insert_with(Slots::default);
            let gpu = shown.gpu;
            if let Some(old) = s.built.insert(self.dest, shown) {
                crate::host::retire(old);
            }
            s.by_handle
                .iter()
                .filter(|(_, (title, now))| *title == self.dest && now.as_ref().is_none_or(|n| n.gpu != gpu))
                .map(|(&h, _)| h)
                .collect()
        };
        // Only a slot that still holds a view of this top level: one the title wrote with
        // another view since leaves the registry.
        let (now, stale): (Vec<u64>, Vec<u64>) =
            handles.into_iter().partition(|&h| crate::descriptor::structure_view_at(h) == Some(self.dest));
        if !stale.is_empty() {
            let mut s = heap_slots();
            if let Some(s) = s.as_mut() {
                for h in &stale {
                    if let Some((_, Some(old))) = s.by_handle.remove(h) {
                        crate::host::retire(old);
                    }
                }
            }
        }
        bump_heap_structures_gen();
        for handle in now {
            crate::descriptor::remake(handle, crate::descriptor::host::By::Write);
        }
    }
}

/// Fast-path wrapper over [`heap_structures`] keyed on `(list.id(), HEAP_STRUCTURES_GEN)`
/// so repeated RT dispatches on the same open `HostList` skip re-locking
/// `HEAP_SLOTS`/`MAP` and scanning descriptors unless a top-level structure or
/// view-heap slot changed.
pub(crate) fn heap_structures_cached(list: &HostList, hash: &str, cached: &mut (u64, u64)) -> bool {
    let list_id = list.id();
    let epoch = HEAP_STRUCTURES_GEN.load(Ordering::Acquire);
    if heap_structures_cache_hit(*cached, list_id, epoch) {
        H[H_DISPATCHES].fetch_add(1, Ordering::Relaxed);
        return true;
    }
    if !heap_structures(list, hash) {
        *cached = (0, 0);
        return false;
    }
    // Record the epoch sampled BEFORE `heap_structures` ran: any concurrent
    // mutation (or an `unmade` slot remake inside `heap_structures`) bumped
    // `HEAP_STRUCTURES_GEN`, so the next dispatch will re-sync cleanly.
    *cached = (list_id, epoch);
    true
}

/// At a bind of a program that picks structures from the view heap (`shader_replace`, a
/// `.views` file's `heap` line) on `list`: the slots made before the host side was ready are
/// made, and the list keeps what every slot shows and the structure at its title address now
/// (an in-place rebuild changes what a top level holds). False before [`Ready`] is made: the
/// dispatch is dropped (counted for `hash`).
pub(crate) fn heap_structures(list: &HostList, hash: &str) -> bool {
    if made().is_none() {
        count(hash, P_DROPPED);
        return false;
    }
    list.note_rt_read();
    H[H_DISPATCHES].fetch_add(1, Ordering::Relaxed);
    // A slot the title wrote with another view since is let go of here.
    let entries: Vec<(u64, u64)> = heap_slots()
        .as_ref()
        .map(|s| s.by_handle.iter().map(|(&h, &(t, _))| (h, t)).collect())
        .unwrap_or_default();
    let stale: Vec<u64> = entries
        .iter()
        .filter(|&&(h, t)| crate::descriptor::structure_view_at(h) != Some(t))
        .map(|&(h, _)| h)
        .collect();
    let unmade: Vec<u64> = {
        let mut s = heap_slots();
        let s = s.get_or_insert_with(Slots::default);
        for h in &stale {
            if let Some((_, Some(old))) = s.by_handle.remove(h) {
                crate::host::retire(old);
            }
        }
        s.by_handle.iter().filter(|(_, (_, now))| now.is_none()).map(|(&h, _)| h).collect()
    };
    for handle in unmade {
        crate::descriptor::remake(handle, crate::descriptor::host::By::Write);
    }
    let mut titles: Vec<u64> = Vec::new();
    let mut shown = 0usize;
    if let Some(s) = heap_slots().as_ref() {
        for (title, now) in s.by_handle.values() {
            if let Some(now) = now {
                shown += 1;
                list.keep(&now.resource);
                keep_span(list, &now.span);
                if let Some(holds) = &now.holds {
                    keep_holds(list, holds);
                }
            }
            if !titles.contains(title) {
                titles.push(*title);
            }
        }
    }
    if let Some(m) = top_map_read().as_ref() {
        for title in &titles {
            if let Some(s) = m.get(title) {
                list.keep(&s.resource);
                keep_span(list, &s.span);
                if let Some(holds) = &s.holds {
                    keep_holds(list, holds);
                }
            }
        }
    }
    if shown == 0 {
        H[H_NONE_SHOWN].fetch_add(1, Ordering::Relaxed);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                hash,
                "host ray tracing: a program that picks structures from the view heap is dispatched while no heap slot \
                 shows a structure: a slot its records name holds no structure view of the layer's"
            );
        });
    }
    true
}

/// The slots showing a host top level and the empty one, and the [`H`] counts.
#[cfg(feature = "diagnostics")]
fn heap_counts() -> [u64; 7] {
    let (mut host, mut empty) = (0u64, 0u64);
    let empty_gpu = made().map(|r| r.empty_gpu);
    if let Some(s) = heap_slots().as_ref() {
        for (_, now) in s.by_handle.values() {
            match now {
                Some(n) if Some(n.gpu) == empty_gpu => empty += 1,
                Some(_) => host += 1,
                None => {}
            }
        }
    }
    let h = |i: usize| H[i].load(Ordering::Relaxed);
    [host, empty, h(H_RETIRED), h(H_RUN), h(H_UNREADY), h(H_DISPATCHES), h(H_NONE_SHOWN)]
}

/// The pool's address ([`SLOT_POOL`]); `None` before [`Ready`] is made.
pub(crate) fn pool() -> Option<u64> {
    Some(made()?.copies.gpu)
}

/// The host address of the sites' counters (`larp_shader::emit::sites::SLOT_RT_COUNTS`).
pub(crate) fn counters() -> Option<u64> {
    made().map(|r| r.counts_gpu)
}

/// Fast non-zero 64-bit FxHash over shader hash strings for [`SaidFilter`].
#[inline]
fn fx_hash_str(s: &str) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h: u64 = 0;
    let mut bytes = s.as_bytes();
    while bytes.len() >= 8 {
        let word = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        h = (h.rotate_left(5) ^ word).wrapping_mul(K);
        bytes = &bytes[8..];
    }
    if bytes.len() >= 4 {
        let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        h = (h.rotate_left(5) ^ u64::from(word)).wrapping_mul(K);
        bytes = &bytes[4..];
    }
    for &b in bytes {
        h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
    }
    h ^= h >> 33;
    if h == 0 { 1 } else { h }
}

/// Lock-free 64-slot FxHash filter fronting an exact `FastSet<String>` for
/// one-time per-shader warnings ([`walks_bound`], [`walks_unbuilt`]).
/// Repeated calls hit `fast` with a single `Relaxed` load (~2 ns, zero locks).
struct SaidFilter {
    fast: [AtomicU64; 64],
    said: Mutex<Option<crate::host::FastSet<String>>>,
}

impl SaidFilter {
    const fn new() -> Self {
        Self {
            fast: [const { AtomicU64::new(0) }; 64],
            said: Mutex::new(None),
        }
    }

    fn first_time(&self, hash: &str) -> bool {
        let h = fx_hash_str(hash);
        let base = (h as usize) & 63;
        for probe in 0..4 {
            let cur = self.fast[(base + probe) & 63].load(Ordering::Relaxed);
            if cur == h {
                return false;
            }
            if cur == 0 {
                break;
            }
        }
        let mut guard = self.said.lock().unwrap_or_else(|e| e.into_inner());
        let set = guard.get_or_insert_with(crate::host::FastSet::default);
        let inserted = set.insert(hash.to_owned());
        for probe in 0..4 {
            let idx = (base + probe) & 63;
            let cur = self.fast[idx].load(Ordering::Relaxed);
            if cur == h {
                break;
            }
            if cur == 0 {
                self.fast[idx].store(h, Ordering::Relaxed);
                break;
            }
        }
        inserted
    }
}

/// A listed program bound with its walks (its translation without queries).
pub(crate) fn walks_bound(hash: &str) {
    count(hash, P_WALKS_BOUND);
    static SAID: SaidFilter = SaidFilter::new();
    if SAID.first_time(hash) {
        tracing::warn!(hash, "host ray tracing: a program with query sites runs with its walks (its translation says why)");
    }
}

/// A program that reads title memory by address and traces no host structure is bound for a
/// dispatch: one of the title's programs with a node test that is neither in the site table
/// nor replaced, whose walks read title memory where nothing
/// builds a structure. The first of each program is said once; diagnostics builds count the
/// dispatches by program for the report.
pub(crate) fn walks_unbuilt(hash: &str) {
    static SAID: SaidFilter = SaidFilter::new();
    if SAID.first_time(hash) {
        tracing::warn!(
            hash,
            "host ray tracing: a program runs with its walks of the console's structures, which nothing builds"
        );
    }
    #[cfg(feature = "diagnostics")]
    {
        let mut u = UNBUILT.lock().unwrap_or_else(|e| e.into_inner());
        match u.iter_mut().find(|e| e.0 == hash) {
            Some(e) => e.1 += 1,
            None => u.push((hash.to_owned(), 1)),
        }
    }
}

/// [`walks_unbuilt`]'s dispatches since the last report: program, count.
#[cfg(feature = "diagnostics")]
static UNBUILT: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

// ---- the hooks ----

/// Reads a `T` of title memory.
///
/// The hooks read small things the title has just written for its own
/// builder (call descriptions, geometry descriptions, transforms, a packed
/// buffer's header), mostly in its ordinary heap, which no view or guard
/// of ours knows as readable: through the kernel that is a system call
/// each, some 430 ns on a desktop CPU against a few ns for the copy. So
/// they are copied in place first ([`crate::safecopy::copy_known`]); a page
/// that is not readable (or a guard page) faults into that routine's failure
/// return, and the range is read as before ([`crate::host::read_into`]). A
/// range reaching below what this thread's stack has committed, or a run
/// whose fault handler could not be installed, is read as before too.
/// `LARP_RT_READ_IN_PLACE=0` restores the previous read path for every
/// read.
fn read<T: Copy + Default>(at: u64) -> Option<T> {
    if at == 0 {
        return None;
    }
    let mut v = T::default();
    // SAFETY: `v` is plain data of that many bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut v).cast::<u8>(), size_of::<T>()) };
    if read_in_place() {
        return match crate::host::read_into_known(at as *const u8, bytes) {
            crate::host::KnownRead::InPlace => {
                #[cfg(feature = "diagnostics")]
                check_in_place(at, bytes);
                Some(v)
            }
            crate::host::KnownRead::Read(read) => read.then_some(v),
        };
    }
    crate::host::read_into(at as *const u8, bytes).then_some(v)
}

fn read_bytes<const N: usize>(at: u64) -> Option<[u8; N]> {
    if at == 0 {
        return None;
    }
    let mut v = [0u8; N];
    if read_in_place() {
        return match crate::host::read_into_known(at as *const u8, &mut v) {
            crate::host::KnownRead::InPlace => {
                #[cfg(feature = "diagnostics")]
                check_in_place(at, &v);
                Some(v)
            }
            crate::host::KnownRead::Read(read) => read.then_some(v),
        };
    }
    crate::host::read_into(at as *const u8, &mut v).then_some(v)
}

/// Whether [`read`] copies in place first (`LARP_RT_READ_IN_PLACE`, on
/// unless `0`, which restores the previous read path).
pub(crate) fn read_in_place() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_read_in_place(std::env::var("LARP_RT_READ_IN_PLACE").ok().as_deref());
        if !on {
            tracing::info!("host ray tracing: the builder hooks read title memory by the previous path (LARP_RT_READ_IN_PLACE=0)");
        }
        on
    })
}

fn parse_read_in_place(value: Option<&str>) -> bool {
    !matches!(value.map(str::trim), Some("0" | "off" | "false" | "no"))
}

/// Diagnostics: the bytes [`read`] copied in place against a read of the
/// same range through the kernel only ([`crate::host::read_kernel_only`],
/// never in place); the first differences are said.
#[cfg(feature = "diagnostics")]
fn check_in_place(at: u64, got: &[u8]) {
    static DIFFERING: AtomicU64 = AtomicU64::new(0);
    let mut kernel = vec![0u8; got.len()];
    if crate::host::read_kernel_only(at as *const u8, &mut kernel)
        && kernel != got
        && DIFFERING.fetch_add(1, Ordering::Relaxed) < 8
    {
        tracing::warn!(at = format_args!("{at:#x}"), len = got.len(), "host ray tracing: bytes read in place differ from the kernel's (the first 8 are said)");
    }
}

/// One structure of a call, as the host builds it.
struct Job {
    dest: u64,
    top: bool,
    flags: u32,
    count: u32,
    /// Bottom level: the geometry descriptions (host addresses).
    geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    /// Bottom level: packed index buffers to decode (geometry, source, triangles, corner swap, ib bytes).
    decodes: Vec<(usize, (u64, u64), u32, bool, u32)>,
    /// Bottom level: its decoded indices kept for its updates ([`Kept`]): an update's taken from
    /// the structure it updates in place of [`decodes`](Job::decodes), a full build's made by it.
    kept: Option<Arc<Kept>>,
    /// Bottom level: quantised positions (vertex format 16) to decode (geometry, source of the
    /// header and vertices, vertices, stride).
    positions: Vec<(usize, (u64, u64), u32, u32)>,
    /// Bottom level: each geometry's 3x4 transform (geometry, title address, its 48 bytes as
    /// read at the call), put in the list's upload memory where the build reads it
    /// ([`place_transforms`]). The title writes a transform only where it makes the record
    /// that holds it (`rt_MakeBvhRecord_Prebuild`, `rt_make_blob_bvh_record`,
    /// `rt_bvh_record_copy`), before it hands the record to the call, in memory of the
    /// coherent heap no object holds; nothing on the GPU but the builder reads it.
    transforms: Vec<(usize, u64, [u32; 12])>,
    /// Top level: the title's instance array (host address, its bias from 16 bytes).
    instances: Option<(u64, u32)>,
    /// Top level: its instance array's range ([`instance_array`]).
    array: Option<Arc<Range>>,
    /// The host's sizes of the structure, built in full ([`size_job`]), or
    /// cached standing update sizes when [`Self::reused_standing`] is `Some`.
    info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
    /// True once [`size_job`] has filled [`Self::info`].
    sized: bool,
    /// When a compatible standing structure was reused directly for an in-place
    /// update in [`built`], holds its validated byte size so [`record_jobs`]
    /// avoids a full-build write exceeding it on a rare concurrent eviction.
    reused_standing: Option<u64>,
    /// Precomputed [`geom_signature_with_transforms`] when already hashed in [`built`].
    geom_sig: Option<u64>,
    /// A build's: the [`Block`] its destination lies in ([`placed`]). `None` for a rehydrate's
    /// (a prebuilt structure, in a [`Slab`]).
    block: Option<ID3D12Resource>,
    /// A build's in a reserved block: the span of its destination's bytes, and the bytes it was
    /// taken for ([`placed`]).
    span: Option<(Arc<Span>, u64)>,
    /// A build's: its range of the title's scratch buffer, the host address, bytes,
    /// and backing resource ([`title_scratch`]). `None` for a rehydrate's: the title
    /// gives a rehydrate no scratch, and the layer's own is used.
    scratch: Option<(u64, u64, ID3D12Resource)>,
    /// Where the title asks for the structure's compacted size (its post-build
    /// descriptions' destinations).
    posts: Vec<u64>,
    /// Top level: the title's instance descriptions as read at the call, for the report.
    #[cfg(feature = "diagnostics")]
    described: Vec<[u32; 16]>,
    /// Bottom level: where each geometry's triangles are in title memory, for the report.
    #[cfg(feature = "diagnostics")]
    sources: Vec<Source>,
}

/// Batch-local 4-slot shadow lookup cache used across a single [`built`] or
/// [`rehydrated`] call so hundreds of geometry/scratch lookups sharing a handful
/// of `pieces` or scratch buffers pay 1 `shadow::find` instead of hundreds.
struct ShadowCache {
    slots: [Option<(u64, u64, Arc<crate::shadow::Shadow>)>; 4],
    next: usize,
}

impl ShadowCache {
    fn new() -> Self {
        Self { slots: [None, None, None, None], next: 0 }
    }

    fn find(&mut self, at: u64, len: u64) -> Option<Arc<crate::shadow::Shadow>> {
        let end = at.checked_add(len.max(1))?;
        for slot in &self.slots {
            if let Some((s_start, s_end, shadow)) = slot
                && at >= *s_start
                && end <= *s_end
            {
                shadow.used_again();
                return Some(shadow.clone());
            }
        }
        let found = crate::shadow::find(at, len)?;
        let (start, slen) = found.span();
        let s_end = start.saturating_add(slen);
        if at >= start && end <= s_end {
            self.slots[self.next] = Some((start, s_end, found.clone()));
            self.next = (self.next + 1) & 3;
        }
        Some(found)
    }
}

/// Standing-structure snapshot fetched in a single batched `MAP.read()` in [`built`].
enum Standing {
    Compatible {
        block: ID3D12Resource,
        span: Option<Arc<Span>>,
        size: u64,
        update_scratch: u64,
    },
    IncompatibleUpdatable {
        size: u64,
    },
    None,
}

/// In place of the DLL's `BuildRaytracingAccelerationStructureBatched2X(list, count, descs)`:
/// the title's asks for compacted sizes (the descriptions' post-build information) are
/// answered from the host structures.
///
/// Each structure is built at its destination, in the block of the title's structure memory
/// it lies in, when its host size fits the range the title gave it ([`placed`], decided here,
/// where no lock of the layer is held: the arena's entries take a lock of the title's), with
/// the scratch the title gave it ([`title_scratch`]).
pub(crate) fn built(list: usize, count: u32, descs: *const u8) {
    let Some(ready) = ready() else { return };
    C[C_CALL_BUILDS].fetch_add(1, Ordering::Relaxed);
    let count = u64::from(count.min(4096));
    // Read the first 64 bytes of each 80-byte build description in a single
    // safecopy call (dest +0x00, header +0x08..0x20, scratch +0x28, post-build
    // count/ptr +0x30..0x40) instead of 4 separate safecopy calls per build.
    let mut raw_descs: Vec<Option<[u8; 64]>> = Vec::with_capacity(count as usize);
    let mut scratches: Vec<u64> = Vec::with_capacity(count as usize);
    for i in 0..count {
        let d = descs as u64 + i * 80;
        let raw = read_bytes::<64>(d);
        let scratch = match raw {
            Some(b) => u64::from_le_bytes([b[40], b[41], b[42], b[43], b[44], b[45], b[46], b[47]]),
            None => read::<u64>(d + 0x28).unwrap_or(0),
        };
        scratches.push(scratch);
        raw_descs.push(raw);
    }
    let sorted_scratches = sort_scratches(&scratches);
    let mut shadow_cache = ShadowCache::new();
    let mut parsed: Vec<(usize, Job)> = Vec::with_capacity(count as usize);
    let mut any_update = false;
    for i in 0..count {
        let d = descs as u64 + i * 80;
        let (dest, hdr, posts) = match raw_descs[i as usize] {
            Some(b) => {
                let dest = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                if dest == 0 {
                    continue;
                }
                let mut h = [0u8; 24];
                h.copy_from_slice(&b[8..32]);
                let mut p = [0u8; 16];
                p.copy_from_slice(&b[48..64]);
                (dest, parse_header(h), post_asks_from_hdr(p))
            }
            None => {
                let Some(dest) = read::<u64>(d).filter(|&a| a != 0) else { continue };
                (dest, header(d + 8), post_asks(d))
            }
        };
        if let Some(mut job) = job_with_header(dest, hdr, &mut shadow_cache) {
            job.posts = posts;
            if job.flags & PERFORM_UPDATE != 0 {
                let geom_sig = geom_signature_with_transforms(job.top, job.count, &job.geometries, &job.transforms);
                job.geom_sig = Some(geom_sig);
                any_update = true;
            }
            parsed.push((i as usize, job));
        }
    }
    // Single batched `MAP.read()` for all update candidates in this call instead
    // of taking `MAP.read()` once per job.
    let mut standings: Vec<Standing> = Vec::new();
    if any_update {
        standings.reserve(parsed.len());
        let m_guard = map_read();
        for (_, job) in &parsed {
            if job.flags & PERFORM_UPDATE == 0 {
                standings.push(Standing::None);
                continue;
            }
            let geom_sig = job.geom_sig.unwrap_or(0);
            let s = m_guard
                .as_ref()
                .and_then(|m| m.get(&job.dest))
                .map_or(Standing::None, |s| {
                    if update_compatible((s.top, s.updatable, s.build_flags, s.geom_sig), job.top, job.flags, geom_sig)
                        && s.lease.is_none()
                        && s.gpu == job.dest
                        && let Some(update_scratch) = s.update_scratch
                    {
                        Standing::Compatible {
                            block: s.resource.clone(),
                            span: s.span.clone(),
                            size: s.size,
                            update_scratch,
                        }
                    } else if s.top == job.top && s.updatable {
                        Standing::IncompatibleUpdatable { size: s.size }
                    } else {
                        Standing::None
                    }
                });
            standings.push(s);
        }
    }
    let mut jobs = Vec::with_capacity(parsed.len());
    let mut size_scratch = Vec::new();
    let mut standings_iter = standings.into_iter();
    for (i, mut job) in parsed {
        let standing = if any_update {
            standings_iter.next().unwrap_or(Standing::None)
        } else {
            Standing::None
        };
        let dest = job.dest;
        if job.flags & PERFORM_UPDATE != 0 {
            match standing {
                Standing::Compatible { block, span, size, update_scratch } => {
                    // Compatible in-place update: reuse standing block/span and cached
                    // update scratch size without driver prebuild or arena/sparse locks.
                    job.info.ResultDataMaxSizeInBytes = size;
                    job.info.UpdateScratchDataSizeInBytes = update_scratch;
                    job.reused_standing = Some(size);
                    job.block = Some(block);
                    job.span = span.map(|s| (s, size));
                }
                other => {
                    size_job(ready, &mut job, &mut size_scratch);
                    let (need, what) = match other {
                        Standing::IncompatibleUpdatable { size } => (size, "an update"),
                        _ => (job.info.ResultDataMaxSizeInBytes, "an update with no structure, a full build"),
                    };
                    let Some((block, span)) = placed(dest, need, what) else { continue };
                    job.block = Some(block);
                    job.span = span.map(|s| (s, need));
                }
            }
        } else {
            size_job(ready, &mut job, &mut size_scratch);
            let need = job.info.ResultDataMaxSizeInBytes;
            let Some((block, span)) = placed(dest, need, "a build") else { continue };
            job.block = Some(block);
            job.span = span.map(|s| (s, need));
        }
        let Some(scratch) = title_scratch(dest, scratches[i], &sorted_scratches, &mut shadow_cache) else {
            continue;
        };
        job.scratch = Some(scratch);
        jobs.push(job);
    }
    record(list, jobs, false);
}

/// Unique non-zero scratch addresses sorted ascending for O(log N) upper-bound
/// lookup in [`title_scratch`].
fn sort_scratches(all: &[u64]) -> Vec<u64> {
    let mut sorted: Vec<u64> = all.iter().copied().filter(|&s| s != 0).collect();
    sorted.sort_unstable();
    sorted.dedup();
    sorted
}

/// Distance from `at` to the smallest scratch address strictly greater than `at`
/// in ascending `sorted`, clamped to `left`.
#[inline]
fn scratch_range_sorted(at: u64, left: u64, sorted: &[u64]) -> u64 {
    let idx = sorted.partition_point(|&s| s <= at);
    sorted.get(idx).map_or(left, |&next| (next - at).min(left))
}

/// The scratch the title gave the build of the structure at `dest`: its address `at` in the
/// title's scratch buffer (`rt_BuildBvhBatch_dup` hands each build of a batch the next range
/// of it, on 256 bytes, of the size its prebuild returned, the host's), as the host address
/// of the buffer's copy, and the bytes to the next build's range in the same call (`all`, the
/// call's scratch addresses) or to the buffer's end. The title's buffer is memory the card
/// owns (`gbuf_new_rw_transient`: the alias pool or the write-combined heap), whose copy is a
/// buffer in the card's memory with unordered access that nothing copies in or out
/// (`crate::shadow`, `owned_copy`), kept by the list it is used on; between batches that
/// reuse the buffer the title puts an unordered access barrier, as on the console. Refused,
/// counted (the record at `dest` ends), when the description names no scratch, the address
/// is in no memory the card owns, or its host address is not on 256 bytes.
fn title_scratch(dest: u64, at: u64, sorted: &[u64], shadow_cache: &mut ShadowCache) -> Option<(u64, u64, ID3D12Resource)> {
    let refuse = |why: usize| {
        C[why].fetch_add(1, Ordering::Relaxed);
        let old = map().as_mut().and_then(|m| gone(m, dest));
        drop(old);
        None
    };
    if at == 0 {
        return refuse(C_SCRATCH_NONE);
    }
    let Some(copy) = shadow_cache.find(at, 1).filter(|c| c.owned()) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                "host ray tracing: a build's scratch is not in memory the card owns; refused"
            );
        });
        return refuse(C_SCRATCH_NOT_OWNED);
    };
    let left = copy.left(at);
    let range = scratch_range_sorted(at, left, sorted);
    let gpu = copy.gpu(at);
    // D3D12 wants a build's scratch on 256 bytes; the title's are (its cursor steps by 256 from
    // its buffer's start), so the host's are when the copy begins where the title's buffer does.
    if !gpu.is_multiple_of(256) {
        return refuse(C_SCRATCH_UNALIGNED);
    }
    let res = copy.buffer.clone();
    COPIES.with(|c| c.borrow_mut().push((copy, at, range)));
    Some((gpu, range, res))
}

/// The compacted-size asks of the 80-byte build description at `d`: its post-build
/// descriptions (count at +0x30, pointer at +0x38; each D3D12's 16 bytes, the destination
/// then the info type). Asks of another type are counted and not answered (the first of each
/// type said once).
fn post_asks(d: u64) -> Vec<u64> {
    let Some(hdr) = read_bytes::<16>(d + 0x30) else { return Vec::new() };
    post_asks_from_hdr(hdr)
}

fn post_asks_from_hdr(hdr: [u8; 16]) -> Vec<u64> {
    let n = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    if n == 0 {
        return Vec::new();
    }
    let at = u64::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15]]);
    let mut asks = Vec::new();
    for p in 0..u64::from(n.min(16)) {
        let Some(entry) = read_bytes::<16>(at + p * 16) else { continue };
        let dest = u64::from_le_bytes([entry[0], entry[1], entry[2], entry[3], entry[4], entry[5], entry[6], entry[7]]);
        let kind = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);
        if dest == 0 {
            continue;
        }
        if kind == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE.0 as u32 {
            C[C_POST_ASKED].fetch_add(1, Ordering::Relaxed);
            asks.push(dest);
            continue;
        }
        C[C_POST_OTHER_TYPE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&kind) {
            said.push(kind);
            tracing::warn!(
                kind,
                dest = format_args!("{dest:#x}"),
                "host ray tracing: the title asks for post-build information of a type other \
                 than the compacted size; not answered"
            );
        }
    }
    asks
}

/// In place of the DLL's `RehydrateRaytracingAccelerationStructureBatched2X(list, count, descs,
/// cpu)`: full builds from the descriptions' inputs. Diagnostics builds also count the opaque
/// bits of the dehydrated leaves against the geometries' flags ([`leaf_flags`]).
pub(crate) fn rehydrated(list: usize, count: u32, descs: *const u8, cpu: *const u64) {
    let Some(ready) = ready() else { return };
    C[C_CALL_REHYDRATES].fetch_add(1, Ordering::Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = cpu;
    let mut jobs = Vec::new();
    // (the description's index, its address, its destination, optional pre-read header)
    let dests: Vec<(u64, u64, u64, Option<[u8; 24]>)> = (0..u64::from(count.min(4096)))
        .filter_map(|i| {
            let d = descs as u64 + i * 48;
            if let Some(b) = read_bytes::<32>(d) {
                let dest = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                if dest == 0 {
                    return None;
                }
                let mut h = [0u8; 24];
                h.copy_from_slice(&b[8..32]);
                Some((i, d, dest, Some(h)))
            } else {
                read::<u64>(d).filter(|&a| a != 0).map(|dest| (i, d, dest, None))
            }
        })
        .collect();
    // A rehydrate where a structure stands: diagnostics-only check.
    #[cfg(feature = "diagnostics")]
    {
        let over = map_read().as_ref().map_or(0, |m| dests.iter().filter(|e| m.contains_key(&e.2)).count());
        C[C_REHYDRATE_OVER].fetch_add(over as u64, Ordering::Relaxed);
    }
    let mut size_scratch = Vec::new();
    let mut shadow_cache = ShadowCache::new();
    for (i, d, dest, pre_hdr) in dests {
        #[cfg(not(feature = "diagnostics"))]
        let _ = (i, d);
        let hdr = match pre_hdr {
            Some(h) => parse_header(h),
            None => header(d + 8),
        };
        if let Some(mut job) = job_with_header(dest, hdr, &mut shadow_cache) {
            // Rehydrated world BLASes live in fixed slabs and are never compacted; strip
            // unused ALLOW_COMPACTION alongside PERFORM_UPDATE before prebuild sizing.
            job.flags = effective_build_flags(job.top, job.flags & !(PERFORM_UPDATE | ALLOW_COMPACTION));
            size_job(ready, &mut job, &mut size_scratch);
            #[cfg(feature = "diagnostics")]
            leaf_flags(&job, d, cpu as u64, i);
            jobs.push(job);
        }
    }
    record(list, jobs, true);
}

/// In place of the DLL's `CopyRaytracingAccelerationStructure(list, dest, source, mode)`: a
/// copy in the compacting mode (D3D12's, 1) of a source built with `ALLOW_COMPACTION` whose
/// compacted size the card has written compacts the host structure to that size; any other
/// copy is a clone, counted by why. The copy is made at its destination, in its block, when
/// its size fits the range the title gave it ([`placed`]).
pub(crate) fn copied(list: usize, dest: u64, source: u64, mode: u32) {
    let Some(ready) = ready() else { return };
    const COMPACT: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT.0 as u32;
    C[C_CALL_COPIES].fetch_add(1, Ordering::Relaxed);
    if mode != COMPACT && mode != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE.0 as u32 {
        C[C_COPY_OTHER_MODE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&mode) {
            said.push(mode);
            tracing::warn!(
                mode,
                "host ray tracing: a structure copy of a mode other than clone and compact; made as a clone"
            );
        }
    }
    // The compacted size when this copy compacts, read once (the card writes it), and the
    // bytes the copy needs: the map is not held over the title's arena entries ([`placed`]).
    // Also inspect whether `dest` already owns a reusable positions range so any new
    // `allocate()` (which may invoke `Sparse::span` -> `CreateHeap`) runs outside `MAP`.
    let sized = map_read().as_ref().and_then(|m| {
        let from = m.get(&source)?;
        let compact = (mode == COMPACT)
            .then(|| {
                if !from.compactable {
                    C[C_COMPACT_UNFLAGGED].fetch_add(1, Ordering::Relaxed);
                    return None;
                }
                let n = from.compacted_size();
                if n.is_none() {
                    C[C_COMPACT_UNREAD].fetch_add(1, Ordering::Relaxed);
                }
                n
            })
            .flatten();
        let need_pos = from.range.as_ref().and_then(|f| {
            let dest_fits = m
                .get(&dest)
                .is_some_and(|s| s.top == from.top && s.range.as_ref().is_some_and(|d| d.len >= f.len));
            (!dest_fits).then_some((f.len, f.triangles, f.array))
        });
        Some((compact, compact.unwrap_or(from.size), need_pos))
    });
    let Some((compact, size, need_pos)) = sized else {
        C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
        let old = map().as_mut().and_then(|m| gone(m, dest));
        drop(old);
        return;
    };
    // At the destination, in its block, when it fits the range the title gave it.
    let Some((block, span)) = placed(dest, size, if compact.is_some() { "a compaction copy" } else { "a copy" }) else {
        return;
    };
    let mut pre_range = need_pos.and_then(|(len, triangles, array)| allocate(len, triangles, array));
    let done = crate::list::with_recording(list as crate::object::This, |l, state| {
        let Ok(l4) = l.list.cast::<ID3D12GraphicsCommandList4>() else {
            let old = map().as_mut().and_then(|m| gone(m, dest));
            drop(old);
            return;
        };
        struct CopyPlan {
            from_gpu: u64,
            from_size: u64,
            from_resource: ID3D12Resource,
            from_span: Option<Arc<Span>>,
            from_range: Option<Arc<Range>>,
            resource: ID3D12Resource,
            span: Option<Arc<Span>>,
            range: Option<Arc<Range>>,
            #[cfg(feature = "diagnostics")]
            top: bool,
        }
        let displaced: Option<Structure>;
        let mut plan: Option<CopyPlan> = None;
        let mut extra_range: Option<Arc<Range>> = None;
        let mut tried_fallback = false;
        loop {
            let mut need_alloc: Option<(u64, u64, bool)> = None;
            {
                let mut m_guard = map();
                let m = m_guard.get_or_insert_with(BTreeMap::new);
                let Some(from) = m.get(&source) else {
                    C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
                    displaced = gone(m, dest);
                    break;
                };
                let (from_gpu, from_size, top, holds) = (from.gpu, from.size, from.top, from.holds.clone());
                let (build_flags, geom_sig, update_scratch) = (from.build_flags, from.geom_sig, from.update_scratch);
                // A compacted structure takes updates as its source did (D3D12 keeps in it what an
                // update needs while ALLOW_UPDATE is set, and an update's output needs its input's
                // bytes: the title updates it in place, in the range of the compacted size) and is not
                // compacted again; a clone keeps the source's flags and compacted size.
                let (updatable, compactable, compacted, updated) = match compact {
                    Some(_) => (from.updatable, false, None, None),
                    None => (from.updatable, from.compactable, from.compacted.clone(), from.updated.clone()),
                };
                let (from_resource, from_span) = (from.resource.clone(), from.span.clone());
                let from_indices = from.indices.clone();
                let (from_range, ranges) = (from.range.clone(), from.ranges.clone());
                // The copy's positions: the destination's own range again where it holds them, else a
                // new one.
                let fits = |s: &Structure| s.range.as_ref().zip(from_range.as_ref()).is_some_and(|(d, f)| d.len >= f.len);
                let range = match &from_range {
                    None => None,
                    Some(f) => {
                        let own = m.get(&dest).filter(|s| s.top == top && fits(s)).and_then(|s| s.range.clone());
                        if let Some(r) = own {
                            Some(r)
                        } else if let Some(r) = pre_range
                            .take()
                            .filter(|r| r.len >= f.len && r.triangles == f.triangles && r.array == f.array)
                        {
                            Some(r)
                        } else if let Some(r) = extra_range
                            .take()
                            .filter(|r| r.len >= f.len && r.triangles == f.triangles && r.array == f.array)
                        {
                            Some(r)
                        } else if !tried_fallback {
                            need_alloc = Some((f.len, f.triangles, f.array));
                            None
                        } else {
                            None
                        }
                    }
                };
                if need_alloc.is_none() {
                    if top && from_range.is_some() && range.is_none() {
                        // No room for the instance array: no host structure.
                        displaced = gone(m, dest);
                        break;
                    }
                    let holds_for_check = holds.clone();
                    let span_for_check = span.clone();
                    let old = put(
                        m,
                        dest,
                        Structure {
                            resource: block.clone(),
                            gpu: dest,
                            size,
                            lease: None,
                            span: span.clone(),
                            top,
                            updatable,
                            update_scratch,
                            build_flags,
                            geom_sig,
                            holds,
                            range: range.clone(),
                            ranges,
                            compactable,
                            compacted,
                            updated,
                            indices: from_indices,
                        },
                    );
                    if top
                        && let Some(ref o) = old
                        && o.top
                        && o.gpu == dest
                        && (!opt_arc_ptr_eq(&o.holds, &holds_for_check)
                            || !opt_arc_ptr_eq(&o.span, &span_for_check))
                    {
                        bump_heap_structures_gen();
                    }
                    displaced = old;
                    plan = Some(CopyPlan {
                        from_gpu,
                        from_size,
                        from_resource,
                        from_span,
                        from_range,
                        resource: block,
                        span,
                        range,
                        #[cfg(feature = "diagnostics")]
                        top,
                    });
                    break;
                }
            }
            if let Some((len, triangles, array)) = need_alloc {
                tried_fallback = true;
                extra_range = allocate(len, triangles, array);
            }
        }
        drop(displaced);
        drop(pre_range);
        drop(extra_range);
        let Some(plan) = plan else {
            return;
        };
        if let Some(n) = compact {
            C[C_COMPACTED].fetch_add(1, Ordering::Relaxed);
            C[C_COMPACTED_FROM].fetch_add(plan.from_size, Ordering::Relaxed);
            C[C_COMPACTED_TO].fetch_add(n, Ordering::Relaxed);
        }
        let how = if compact.is_some() {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT
        } else {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE
        };
        let copy_positions = plan.from_range.is_some() && plan.range.is_some();
        let (pre_targets, pre_len) = pre_copy_uav_targets(
            &plan.from_resource,
            &plan.resource,
            copy_positions.then_some(&ready.copies.pool),
        );
        let pre_barriers = pre_targets.map(uav_barrier_for);
        l.note_rt_write();
        l.noted_barrier();
        structure_copy_wait(l, crate::barriers::Wait::StructureCopyBefore);
        // SAFETY: an open list; both structures (and the process-lifetime positions pool)
        // live while the list holds them.
        unsafe {
            l4.ResourceBarrier(&pre_barriers[..pre_len]);
            l4.CopyRaytracingAccelerationStructure(dest, plan.from_gpu, how);
        }
        if let (Some(f), Some(r)) = (&plan.from_range, &plan.range) {
            let copies = &ready.copies;
            copies.copy.bind(l);
            let quads = (f.len / 16) as u32;
            let groups = quads.div_ceil(64).clamp(1, MOST_GROUPS);
            // SAFETY: an open list; the pool lives as long as the process, both ranges while
            // the list holds them.
            unsafe {
                let constants = [f.at as u32, r.at as u32, quads, groups * 64];
                l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
                l.list.SetComputeRootUnorderedAccessView(1, copies.gpu);
                l.list.Dispatch(groups, 1, 1);
            }
            l.hold(Box::new([f.clone(), r.clone()]));
            state.host_compute_lost();
            POS[X_COPIED].fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: an open list; targeted UAV barriers on the written AS (and positions pool if copied).
        unsafe {
            if copy_positions {
                l4.ResourceBarrier(&[uav_barrier_for(&plan.resource), uav_barrier_for(&ready.copies.pool)]);
            } else {
                l4.ResourceBarrier(&[uav_barrier_for(&plan.resource)]);
            }
        }
        structure_copy_wait(l, crate::barriers::Wait::StructureCopyAfter);
        l.keep(&plan.from_resource);
        l.keep(&plan.resource);
        keep_span(l, &plan.from_span);
        keep_span(l, &plan.span);
        C[C_COPIES].fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        if plan.top {
            with(&TOPS, |m| {
                if let Some(d) = m.get(&source).cloned() {
                    m.insert(dest, d);
                }
            });
        } else {
            with(&MADE, |m| {
                let geometries = m.get(&source).map(|f| f.geometries.clone()).unwrap_or_default();
                m.insert(dest, Made { how: format!("copied from {source:#x}"), geometries });
            });
        }
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
    }
}

/// The host form of the D3D12 inputs at `inputs` (type, flags, count, layout, pointer) for a
/// structure at `dest`; `None` (the structure loses any host structure it had) when refused.
fn job_with_header(dest: u64, hdr: Result<Header, Refusal>, shadow_cache: &mut ShadowCache) -> Option<Job> {
    let refuse = |r: Refusal| -> Option<Job> {
        r.count();
        let old = map().as_mut().and_then(|m| gone(m, dest));
        drop(old);
        None
    };
    let Header { top, flags, count, descs: at } = match hdr {
        Ok(h) => h,
        Err(r) => return refuse(r),
    };
    let mut job = Job {
        dest,
        top,
        flags,
        count,
        geometries: Vec::new(),
        decodes: Vec::new(),
        kept: None,
        positions: Vec::new(),
        transforms: Vec::new(),
        instances: None,
        array: None,
        info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default(),
        sized: false,
        reused_standing: None,
        geom_sig: None,
        block: None,
        span: None,
        scratch: None,
        posts: Vec::new(),
        #[cfg(feature = "diagnostics")]
        described: Vec::new(),
        #[cfg(feature = "diagnostics")]
        sources: Vec::new(),
    };
    if count == 0 {
        return Some(job);
    }
    if top {
        // 64-byte instance descriptions in title memory.
        let len = u64::from(count) * 64;
        let Some(copy) = shadow_cache.find(at, len).filter(|c| c.left(at) >= len) else {
            return refuse(Refusal::NoCopy);
        };
        let gpu = copy.gpu(at);
        if gpu % 4 != 0 {
            return refuse(Refusal::Alignment);
        }
        job.instances = Some((gpu, (gpu & 15) as u32));
        #[cfg(feature = "diagnostics")]
        {
            let mut d = vec![[0u32; 16]; count.min(1 << 16) as usize];
            // SAFETY: plain data of that many bytes.
            let bytes = unsafe { std::slice::from_raw_parts_mut(d.as_mut_ptr().cast::<u8>(), d.len() * 64) };
            // Title memory holds the descriptions as the CPU wrote them, which is
            // what the build reads, also when the ring member is a buffer the GPU
            // owns (its shader writes come after the build): not a stale read.
            if crate::host::read_title(at as *const u8, bytes) {
                job.described = d;
            }
        }
        COPIES.with(|c| c.borrow_mut().push((copy, at, len)));
        return Some(job);
    }
    let mut copies = Vec::new();
    for i in 0..u64::from(count.min(MOST_GEOMETRIES)) {
        match geometry(at + i * 56, &mut copies, shadow_cache) {
            Ok((g, decode, positions, transform, seen)) => {
                if let Some((source, triangles, swap, ib_bytes)) = decode {
                    job.decodes.push((job.geometries.len(), source, triangles, swap, ib_bytes));
                }
                if let Some((source, stride)) = positions {
                    // SAFETY: triangle descriptions (`geometry` makes only those).
                    let vertices = unsafe { g.Anonymous.Triangles.VertexCount };
                    job.positions.push((job.geometries.len(), source, vertices, stride));
                }
                if let Some((at, bytes)) = transform {
                    job.transforms.push((job.geometries.len(), at, bytes));
                }
                job.geometries.push(g);
                #[cfg(feature = "diagnostics")]
                job.sources.push(seen);
                #[cfg(not(feature = "diagnostics"))]
                let () = seen;
            }
            Err(r) => return refuse(r),
        }
    }
    COPIES.with(|c| c.borrow_mut().extend(copies));
    Some(job)
}

/// Structural key for [`D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO`]:
/// D3D12's prebuild info depends strictly on AS type, build flags (without
/// `PERFORM_UPDATE`), desc count, and per-geometry counts/formats/flags/stride/
/// transform-presence — never on GPU virtual addresses. Exact equality eliminates
/// hash collisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GeomSizeKey {
    flags: u32,
    index_count: u32,
    index_format: u32,
    vertex_count: u32,
    vertex_format: u32,
    vertex_stride: u64,
    has_transform: bool,
}

impl GeomSizeKey {
    const ZERO: Self = Self {
        flags: 0,
        index_count: 0,
        index_format: 0,
        vertex_count: 0,
        vertex_format: 0,
        vertex_stride: 0,
        has_transform: false,
    };

    fn from_desc(d: &D3D12_RAYTRACING_GEOMETRY_DESC) -> Option<Self> {
        if d.Type != D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
            return None;
        }
        // SAFETY: `d.Type == TRIANGLES` selects the `Triangles` union field.
        let t = unsafe { &d.Anonymous.Triangles };
        Some(Self {
            flags: d.Flags.0 as u32,
            index_count: t.IndexCount,
            index_format: t.IndexFormat.0 as u32,
            vertex_count: t.VertexCount,
            vertex_format: t.VertexFormat.0 as u32,
            vertex_stride: t.VertexBuffer.StrideInBytes,
            has_transform: t.Transform3x4 != 0,
        })
    }
}

const PREBUILD_INLINE_MAX: usize = 8;

#[derive(Clone, Debug)]
enum PrebuildGeoms {
    Inline { len: u8, items: [GeomSizeKey; PREBUILD_INLINE_MAX] },
    Heap(Box<[GeomSizeKey]>),
}

impl PrebuildGeoms {
    #[inline]
    fn as_slice(&self) -> &[GeomSizeKey] {
        match self {
            Self::Inline { len, items } => &items[..usize::from(*len)],
            Self::Heap(b) => b,
        }
    }

    fn from_slice(geoms: &[GeomSizeKey]) -> Self {
        if geoms.len() <= PREBUILD_INLINE_MAX {
            let mut items = [GeomSizeKey::ZERO; PREBUILD_INLINE_MAX];
            items[..geoms.len()].copy_from_slice(geoms);
            Self::Inline { len: geoms.len() as u8, items }
        } else {
            Self::Heap(geoms.to_vec().into_boxed_slice())
        }
    }
}

/// Borrowed view shared by owned [`PrebuildKey`] and zero-alloc [`PrebuildKeyRef`]
/// so `FastMap::get` hits perform zero heap allocations even for multi-geometry BLASes.
trait PrebuildKeyView {
    fn top(&self) -> bool;
    fn flags(&self) -> u32;
    fn count(&self) -> u32;
    fn geoms(&self) -> &[GeomSizeKey];
}

impl PartialEq for dyn PrebuildKeyView + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.top() == other.top()
            && self.flags() == other.flags()
            && self.count() == other.count()
            && self.geoms() == other.geoms()
    }
}

impl Eq for dyn PrebuildKeyView + '_ {}

impl std::hash::Hash for dyn PrebuildKeyView + '_ {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.top().hash(state);
        self.flags().hash(state);
        self.count().hash(state);
        self.geoms().hash(state);
    }
}

#[derive(Clone, Debug)]
struct PrebuildKey {
    top: bool,
    flags: u32,
    count: u32,
    geoms: PrebuildGeoms,
}

impl PrebuildKeyView for PrebuildKey {
    #[inline]
    fn top(&self) -> bool {
        self.top
    }
    #[inline]
    fn flags(&self) -> u32 {
        self.flags
    }
    #[inline]
    fn count(&self) -> u32 {
        self.count
    }
    #[inline]
    fn geoms(&self) -> &[GeomSizeKey] {
        self.geoms.as_slice()
    }
}

impl PartialEq for PrebuildKey {
    fn eq(&self, other: &Self) -> bool {
        self.top == other.top
            && self.flags == other.flags
            && self.count == other.count
            && self.geoms.as_slice() == other.geoms.as_slice()
    }
}

impl Eq for PrebuildKey {}

impl std::hash::Hash for PrebuildKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.top.hash(state);
        self.flags.hash(state);
        self.count.hash(state);
        self.geoms.as_slice().hash(state);
    }
}

impl<'a> std::borrow::Borrow<dyn PrebuildKeyView + 'a> for PrebuildKey {
    #[inline]
    fn borrow(&self) -> &(dyn PrebuildKeyView + 'a) {
        self
    }
}

struct PrebuildKeyRef<'a> {
    top: bool,
    flags: u32,
    count: u32,
    geoms: &'a [GeomSizeKey],
}

impl PrebuildKeyView for PrebuildKeyRef<'_> {
    #[inline]
    fn top(&self) -> bool {
        self.top
    }
    #[inline]
    fn flags(&self) -> u32 {
        self.flags
    }
    #[inline]
    fn count(&self) -> u32 {
        self.count
    }
    #[inline]
    fn geoms(&self) -> &[GeomSizeKey] {
        self.geoms
    }
}

impl PrebuildKeyRef<'_> {
    fn to_key(&self) -> PrebuildKey {
        PrebuildKey {
            top: self.top,
            flags: self.flags,
            count: self.count,
            geoms: PrebuildGeoms::from_slice(self.geoms),
        }
    }
}

impl PrebuildKey {
    #[cfg(test)]
    fn from_inputs(top: bool, flags: u32, count: u32, geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> Option<Self> {
        with_prebuild_key_ref(top, flags, count, geometries, |kr| kr.map(PrebuildKeyRef::to_key))
    }

    #[cfg(test)]
    fn key_hash(&self) -> u64 {
        prebuild_key_hash(self)
    }
}

fn prebuild_key_hash(view: &dyn PrebuildKeyView) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut h = crate::host::FastHash::default().build_hasher();
    view.hash(&mut h);
    h.finish()
}

#[inline]
fn prebuild_shard_for(view: &dyn PrebuildKeyView) -> usize {
    ((prebuild_key_hash(view) >> 32) as usize) & (PREBUILD_SHARDS - 1)
}

fn with_prebuild_key_ref<R>(
    top: bool,
    flags: u32,
    count: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    f: impl FnOnce(Option<&PrebuildKeyRef<'_>>) -> R,
) -> R {
    // Strip `PERFORM_UPDATE` (`0x20`) so `rt::prebuild()` and `size_job()` always
    // share the exact same prebuild cache key.
    let flags = flags & !PERFORM_UPDATE;
    if top || geometries.is_empty() {
        let key = PrebuildKeyRef { top, flags, count, geoms: &[] };
        return f(Some(&key));
    }
    if geometries.len() <= PREBUILD_INLINE_MAX {
        let mut items = [GeomSizeKey::ZERO; PREBUILD_INLINE_MAX];
        for (dst, src) in items.iter_mut().zip(geometries.iter()) {
            let Some(k) = GeomSizeKey::from_desc(src) else {
                return f(None);
            };
            *dst = k;
        }
        let key = PrebuildKeyRef { top, flags, count, geoms: &items[..geometries.len()] };
        return f(Some(&key));
    }
    thread_local! {
        static KEY_SCRATCH: std::cell::RefCell<Vec<GeomSizeKey>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    KEY_SCRATCH.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.reserve(geometries.len());
        for src in geometries {
            let Some(k) = GeomSizeKey::from_desc(src) else {
                buf.clear();
                return f(None);
            };
            buf.push(k);
        }
        let key = PrebuildKeyRef { top, flags, count, geoms: &buf };
        let res = f(Some(&key));
        buf.clear();
        if buf.capacity() > 4096 {
            buf.shrink_to(4096);
        }
        res
    })
}

const PREBUILD_SHARDS: usize = 16;
const PREBUILD_MAX_PER_SHARD: usize = 2048;

type PrebuildShard = std::sync::RwLock<crate::host::FastMap<PrebuildKey, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO>>;
static PREBUILD_CACHE: OnceLock<[PrebuildShard; PREBUILD_SHARDS]> = OnceLock::new();
static PREBUILD_HITS: AtomicU64 = AtomicU64::new(0);
static PREBUILD_MISSES: AtomicU64 = AtomicU64::new(0);

/// Cumulative `(hits, misses)` of the RT prebuild info cache (for `perflog`).
pub(crate) fn prebuild_cache_counts() -> (u64, u64) {
    (PREBUILD_HITS.load(Ordering::Relaxed), PREBUILD_MISSES.load(Ordering::Relaxed))
}

fn new_prebuild_cache() -> [PrebuildShard; PREBUILD_SHARDS] {
    std::array::from_fn(|_| std::sync::RwLock::new(crate::host::FastMap::default()))
}

fn prebuild_cache() -> &'static [PrebuildShard; PREBUILD_SHARDS] {
    PREBUILD_CACHE.get_or_init(new_prebuild_cache)
}

fn prebuild_cache_get(
    cache: &[PrebuildShard; PREBUILD_SHARDS],
    key: &PrebuildKeyRef<'_>,
) -> Option<D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO> {
    let view: &(dyn PrebuildKeyView + '_) = key;
    let shard = prebuild_shard_for(view);
    cache[shard].read().unwrap_or_else(|e| e.into_inner()).get(view).copied()
}

fn prebuild_cache_insert(
    cache: &[PrebuildShard; PREBUILD_SHARDS],
    key: PrebuildKey,
    info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
    cap_per_shard: usize,
) {
    let shard = prebuild_shard_for(&key);
    let mut map = cache[shard].write().unwrap_or_else(|e| e.into_inner());
    if map.len() >= cap_per_shard && !map.contains_key(&key) {
        let mut keep = false;
        map.retain(|_, _| {
            keep = !keep;
            keep
        });
        if map.len() >= cap_per_shard {
            map.clear();
        }
    }
    map.insert(key, info);
}

fn query_prebuild_info(
    ready: &Ready,
    top: bool,
    flags: u32,
    count: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    instances: u64,
) -> D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO {
    let flags = flags & !PERFORM_UPDATE;
    enum CacheProbe {
        Hit(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO),
        Miss(Option<PrebuildKey>),
    }
    let probe = with_prebuild_key_ref(top, flags, count, geometries, |key_ref| {
        let Some(kr) = key_ref else {
            return CacheProbe::Miss(None);
        };
        if let Some(info) = prebuild_cache_get(prebuild_cache(), kr) {
            return CacheProbe::Hit(info);
        }
        CacheProbe::Miss(Some(kr.to_key()))
    });
    match probe {
        CacheProbe::Hit(info) => {
            PREBUILD_HITS.fetch_add(1, Ordering::Relaxed);
            info
        }
        CacheProbe::Miss(owned_key) => {
            let inputs = host_inputs(top, flags, count, geometries, instances);
            let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            let t0 = crate::perflog::is_enabled().then(std::time::Instant::now);
            // SAFETY: inputs whose descriptions live through the call; D3D12 reads no address.
            unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
            if let Some(t0) = t0 {
                crate::perflog::note_rt_pre_us(t0.elapsed().as_micros() as u64);
            }
            PREBUILD_MISSES.fetch_add(1, Ordering::Relaxed);
            if let Some(k) = owned_key {
                prebuild_cache_insert(prebuild_cache(), k, info, PREBUILD_MAX_PER_SHARD);
            }
            info
        }
    }
}

/// The host's sizes of `job` built in full (an update's scratch beside them), into
/// [`Job::info`]: the prebuild of the inputs the build will take, with the addresses the
/// build sets later (transforms, decoded indices and positions, the instances) present.
/// Reuses caller-owned `scratch` across a batch to avoid per-job heap allocations.
fn size_job(ready: &Ready, job: &mut Job, scratch: &mut Vec<D3D12_RAYTRACING_GEOMETRY_DESC>) {
    let stand_in = ready.empty_gpu;
    fill_size_geometries(scratch, &job.geometries, &job.transforms, &job.decodes, &job.positions, stand_in);
    let instances = if job.top && job.count > 0 { stand_in } else { 0 };
    job.info = query_prebuild_info(ready, job.top, job.flags & !0x20, job.count, scratch, instances);
    job.sized = true;
}

#[allow(clippy::type_complexity)]
fn fill_size_geometries(
    scratch: &mut Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    transforms: &[(usize, u64, [u32; 12])],
    decodes: &[(usize, (u64, u64), u32, bool, u32)],
    positions: &[(usize, (u64, u64), u32, u32)],
    stand_in: u64,
) {
    scratch.clear();
    scratch.extend_from_slice(geometries);
    for g in transforms.iter().map(|t| t.0) {
        scratch[g].Anonymous.Triangles.Transform3x4 = stand_in;
    }
    for g in decodes.iter().map(|d| d.0) {
        scratch[g].Anonymous.Triangles.IndexBuffer = stand_in;
    }
    for g in positions.iter().map(|p| p.0) {
        scratch[g].Anonymous.Triangles.VertexBuffer.StartAddress = stand_in;
    }
}

thread_local! {
    /// Host copies the jobs being made read, with the title range: brought up to date on the
    /// list the jobs are recorded on.
    static COPIES: std::cell::RefCell<Vec<(Arc<crate::shadow::Shadow>, u64, u64)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The component bytes of a vertex format the host builds from (tier 1.1), `None` for
/// others.
fn component(format: u32) -> Option<u64> {
    match format {
        6 | 16 | 24 => Some(4),
        10 | 34 | 13 | 37 | 11 | 35 => Some(2),
        28 | 31 | 49 | 51 => Some(1),
        _ => None,
    }
}

/// The bytes of one vertex of a format [`component`] takes.
fn vertex_bytes(format: u32) -> u64 {
    match format {
        6 => 12,
        16 | 10 | 13 | 11 => 8,
        34 | 37 | 35 | 24 | 28 | 31 => 4,
        _ => 2,
    }
}

/// What [`geometry`] says of the title's side of a geometry: its [`Source`] in diagnostics
/// builds, nothing in others.
#[cfg(feature = "diagnostics")]
type Seen = Source;
#[cfg(not(feature = "diagnostics"))]
type Seen = ();

/// Geometries of one bottom level the host builds and sizes at most (the rest of a longer
/// list are not built).
const MOST_GEOMETRIES: u32 = 1 << 16;

/// The 24-byte D3D12 inputs at `at` (type, flags, count, layout, pointer) as the host takes
/// them: the level, the D3D12 build flags (the title's bits above them dropped), the count, the
/// title address of the instance or geometry descriptions. A layout other than an array is
/// refused (with descriptions to read).
struct Header {
    top: bool,
    flags: u32,
    count: u32,
    descs: u64,
}

fn parse_header(raw: [u8; 24]) -> Result<Header, Refusal> {
    let kind = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let flags = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let count = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let layout = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    let descs = u64::from_le_bytes([raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23]]);
    if count > 0 && layout != 0 {
        return Err(Refusal::Layout);
    }
    let top = kind == 0;
    let flags = effective_build_flags(top, flags);
    Ok(Header { top, flags, count, descs })
}

fn header(at: u64) -> Result<Header, Refusal> {
    let raw = read_bytes::<24>(at).ok_or(Refusal::Unreadable)?;
    parse_header(raw)
}

/// A geometry description as the host builds it, from its 56 bytes alone ([`describe`]), and
/// the title's side of it that the build reads buffers by.
struct Described {
    desc: D3D12_RAYTRACING_GEOMETRY_DESC,
    /// The title's index and vertex formats, the description's transform field (an address, or
    /// at a prebuild a marker: 0 none, else one), index and vertex counts, index and vertex
    /// buffers (title addresses), stride (the low 15 bits), corner swap (stride bit 15).
    index_format: u32,
    vertex_format: u32,
    transform: u64,
    indices: u32,
    vertices: u32,
    ib: u64,
    vb: u64,
    stride: u64,
    swap: bool,
}

/// The geometry description (56 bytes: type, flags, transform, index format, vertex format,
/// index count, vertex count, index buffer, vertex buffer, stride) at `g` in host form, reading
/// no buffer: what the build takes ([`geometry`] sets its addresses) and the prebuild sizes
/// ([`prebuild`]), so that the title is told the sizes of what the host builds. The host's
/// formats: format 16 (quantised positions) decoded to R32G32B32_FLOAT with a stride of 12,
/// the packed index format 53 decoded to R16_UINT, three indices a triangle (what the title
/// tells its prebuilds: 57 and that count). D3D12's prebuild may look at whether an address is
/// null and at nothing behind it: each address the build will have (a transform where the
/// field is not 0, an index buffer where there is an index format, a vertex buffer where there
/// are vertices) is `stand_in` here, the others 0.
fn describe(g: u64, stand_in: u64) -> Result<Described, Refusal> {
    let raw = read_bytes::<56>(g).ok_or(Refusal::Unreadable)?;
    let u32_at = |o: usize| u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
    let u64_at = |o: usize| {
        u64::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3], raw[o + 4], raw[o + 5], raw[o + 6], raw[o + 7]])
    };
    if u32_at(0) != 0 {
        return Err(Refusal::Procedural);
    }
    let flags = u32_at(4);
    let transform = u64_at(8);
    let (index_format, vertex_format) = (u32_at(16), u32_at(20));
    let (indices, vertices) = (u32_at(24), u32_at(28));
    let (ib, vb) = (u64_at(32), u64_at(40));
    let stride_word = u64_at(48);
    // The console's stride is the low 15 bits; bit 15 swaps corners 0 and 2 of a packed
    // index buffer's triangles.
    let stride = stride_word & 0x7FFF;
    let swap = stride_word & 0x8000 != 0;
    let comp = component(vertex_format).ok_or(Refusal::VertexFormat)?;
    if vertices > 0 && stride % comp != 0 {
        return Err(Refusal::Alignment);
    }
    // What the build reads: the decoded positions of format 16, else the title's vertices.
    let (vertex_host, stride_host) =
        if vertex_format == 16 { (DXGI_FORMAT_R32G32B32_FLOAT, 12) } else { (DXGI_FORMAT(vertex_format as i32), stride) };
    let (index_host, count_host) = match index_format {
        0 => (DXGI_FORMAT_UNKNOWN, indices),
        57 | 42 => (DXGI_FORMAT(index_format as i32), indices),
        53 => (DXGI_FORMAT_R16_UINT, indices / 3 * 3),
        _ => return Err(Refusal::IndexFormat),
    };
    let present = |yes: bool| if yes { stand_in } else { 0 };
    let desc = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32 & 3),
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                Transform3x4: present(transform != 0),
                IndexFormat: index_host,
                VertexFormat: vertex_host,
                IndexCount: count_host,
                VertexCount: vertices,
                IndexBuffer: present(index_format != 0),
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                    StartAddress: present(vertices > 0),
                    StrideInBytes: stride_host,
                },
            },
        },
    };
    Ok(Described { desc, index_format, vertex_format, transform, indices, vertices, ib, vb, stride, swap })
}

/// Whether a structure stays eligible for `COMPACT` copies after a build or in-place update.
/// An update leaves its structure as compactable as it was: an already-compacted structure is
/// not compacted again even if the title keeps `ALLOW_COMPACTION` on its update flags (#6364),
/// while an uncompacted structure whose update omits `ALLOW_COMPACTION` stays compactable so
/// the title's later compaction copy succeeds (skuza-oss/vodka PR #154).
fn compactable_after_build(flags: u32, updating: bool, prev_compactable: bool) -> bool {
    if updating {
        prev_compactable
    } else {
        flags & ALLOW_COMPACTION != 0
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::{ALLOW_COMPACTION, compactable_after_build};

    #[test]
    fn in_place_update_preserves_prior_compactability() {
        assert!(compactable_after_build(ALLOW_COMPACTION, false, false));
        assert!(compactable_after_build(0, true, true));
        assert!(!compactable_after_build(0, true, false));
        assert!(!compactable_after_build(ALLOW_COMPACTION, true, false));
        assert!(!compactable_after_build(0, false, true));
    }
}

/// D3D12 inputs of a structure: `count` instances at `instances` for a top level, `geometries`
/// for a bottom level. The prebuild and the build make theirs here.
fn host_inputs(
    top: bool,
    flags: u32,
    count: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    instances: u64,
) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: if top {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL
        } else {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL
        },
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(flags as i32),
        NumDescs: if top { count } else { geometries.len() as u32 },
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: if top {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instances }
        } else {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: geometries.as_ptr() }
        },
    }
}

/// In place of the DLL's `GetRaytracingAccelerationStructurePrebuildInfo(inputs, stream,
/// info)`: the sizes (result, scratch, update scratch) the title is told for a structure of the
/// 24-byte D3D12 inputs at `inputs` (descriptions as the build's, [`header`] and [`describe`]),
/// the host device's prebuild of them; 0 for inputs the layer does not build by their
/// description (counted by why), which the title takes as no structure. `None` without host
/// ray tracing ([`ready`]): the console library answers ([`crate::bvh`]). The stream
/// description (the console's, of a dehydrated structure) is null at every call the title
/// makes; one that is not is said once, counted and not read.
pub(crate) fn prebuild(inputs: u64, stream: u64) -> Option<[u64; 3]> {
    let Some(ready) = ready() else {
        C[C_PREBUILD_CONSOLE].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    if stream != 0 {
        C[C_PREBUILD_STREAM].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                stream = format_args!("{stream:#x}"),
                "host ray tracing: a prebuild with a stream description; answered with the host's sizes of its \
                 inputs, the description not read"
            );
        });
    }
    let stand_in = ready.empty_gpu;
    thread_local! {
        static PREBUILD_GEOMS: std::cell::RefCell<Vec<D3D12_RAYTRACING_GEOMETRY_DESC>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    let sized = header(inputs).and_then(|h| {
        PREBUILD_GEOMS.with_borrow_mut(|geometries| {
            geometries.clear();
            if !h.top {
                let n = h.count.min(MOST_GEOMETRIES) as usize;
                geometries.reserve(n);
                for i in 0..n as u64 {
                    geometries.push(describe(h.descs + i * 56, stand_in)?.desc);
                }
            }
            let instances = if h.top && h.count > 0 { stand_in } else { 0 };
            let info = query_prebuild_info(ready, h.top, h.flags & !PERFORM_UPDATE, h.count, geometries, instances);
            Ok((h.top, h.top.then_some(h.count), info))
        })
    });
    match sized {
        Ok((top, top_count, info)) => {
            C[if top { C_PREBUILD_TOP } else { C_PREBUILD_BOTTOM }].fetch_add(1, Ordering::Relaxed);
            if let Some(count) = top_count.filter(|_| info.ResultDataMaxSizeInBytes > 0) {
                let mut asked = top_asks();
                let most = asked.entry(info.ResultDataMaxSizeInBytes).or_insert(0);
                *most = (*most).max(count);
            }
            // A scratch of 0 is the title's word for no structure as much as a result of 0;
            // D3D12 may need none for a structure it builds: the title is told 256 bytes (the
            // scratch's alignment) for it.
            let result = info.ResultDataMaxSizeInBytes;
            let scratch = if result > 0 { info.ScratchDataSizeInBytes.max(256) } else { info.ScratchDataSizeInBytes };
            Some([result, scratch, info.UpdateScratchDataSizeInBytes])
        }
        Err(r) => {
            r.zero();
            Some([0; 3])
        }
    }
}

/// A geometry description (56 bytes) at `g` in host form ([`describe`], with the build's
/// addresses), the packed index buffer to decode for it: (host address and bias, triangles,
/// corner swap), the quantised positions to decode for it: (host address and bias of the
/// header, stride), its transform (title address, the 48 bytes there now; the description's
/// `Transform3x4` is set by [`place_transforms`]), and its title side.
#[allow(clippy::type_complexity)]
fn geometry(
    g: u64,
    copies: &mut Vec<(Arc<crate::shadow::Shadow>, u64, u64)>,
    shadow_cache: &mut ShadowCache,
) -> Result<
    (
        D3D12_RAYTRACING_GEOMETRY_DESC,
        Option<((u64, u64), u32, bool, u32)>,
        Option<((u64, u64), u32)>,
        Option<(u64, [u32; 12])>,
        Seen,
    ),
    Refusal,
> {
    let Described { mut desc, index_format, vertex_format, transform, indices, vertices, ib, vb, stride, swap } =
        describe(g, 0)?;
    let comp = component(vertex_format).ok_or(Refusal::VertexFormat)?;
    let mut copy_of = |at: u64, len: u64| -> Result<u64, Refusal> {
        let c = shadow_cache.find(at, len).ok_or(Refusal::NoCopy)?;
        if c.left(at) < len {
            return Err(Refusal::NoCopy);
        }
        let gpu = c.gpu(at);
        copies.push((c, at, len));
        Ok(gpu)
    };
    // The title's bytes now: it wrote them before the call and does not again while the
    // record is in use ([`Job::transforms`]).
    let transform_bytes = if transform != 0 {
        Some((transform, read::<[u32; 12]>(transform).ok_or(Refusal::Unreadable)?))
    } else {
        None
    };
    // Vertex format 16, the console's quantised position ([`POSITIONS`]): its header, before
    // the vertex buffer, is read with the vertices from the same host copy.
    let quantised = vertex_format == 16;
    let mut positions = None;
    let vertex_gpu = if vertices > 0 {
        let len = u64::from(vertices - 1) * stride + vertex_bytes(vertex_format);
        let gpu = if quantised {
            let header = vb.checked_sub(HEADER).ok_or(Refusal::Header)?;
            // Readable title memory: a page that is not reads as zeros in a
            // copy. A piece's address is not memory: its system copy is
            // read (`crate::pieces`), and a header outside the vertex
            // buffer's piece is counted.
            crate::pieces::header(header, vb);
            read::<[u32; 8]>(crate::pieces::readable(header, HEADER, crate::pieces::Reader::Header)).ok_or(Refusal::Header)?;
            copy_of(header, HEADER + len)? + HEADER
        } else {
            copy_of(vb, len)?
        };
        if gpu % comp != 0 {
            return Err(Refusal::Alignment);
        }
        if quantised {
            let header = gpu - HEADER;
            // (the decoded buffer's address is set when it is made)
            positions = Some(((header & !15, header & 15), stride as u32));
            0
        } else {
            gpu
        }
    } else {
        0
    };
    let (index_gpu, decode) = match index_format {
        0 => (0, None),
        57 | 42 => {
            let size = if index_format == 57 { 2 } else { 4 };
            let gpu = copy_of(ib, u64::from(indices) * size)?;
            if gpu % size != 0 {
                return Err(Refusal::Alignment);
            }
            (gpu, None)
        }
        // 53 ([`describe`] takes no other)
        _ => {
            let len = crate::bvh::packed_indices(ib);
            if len == 0 {
                return Err(Refusal::Unreadable);
            }
            let ib_bytes = u32::try_from(len)
                .ok()
                .filter(|&n| n <= u32::MAX - 16)
                .ok_or(Refusal::Unreadable)?;
            let gpu = copy_of(ib, len)?;
            if gpu % 4 != 0 {
                return Err(Refusal::Alignment);
            }
            // (the decoded buffer's address is set when it is made)
            (0, Some(((gpu & !15, gpu & 15), indices / 3, swap, ib_bytes)))
        }
    };
    // SAFETY: triangle descriptions (`describe` makes only those).
    unsafe {
        let t = &mut desc.Anonymous.Triangles;
        t.Transform3x4 = 0;
        t.IndexBuffer = index_gpu;
        t.VertexBuffer.StartAddress = vertex_gpu;
    }
    #[cfg(feature = "diagnostics")]
    let seen = Source {
        vertices_at: vb,
        indices_at: ib,
        transform_at: transform,
        stride,
        vertex_format,
        index_format,
        swap,
        vertices,
        indices,
    };
    #[cfg(not(feature = "diagnostics"))]
    let seen = ();
    Ok((desc, decode, positions, transform_bytes, seen))
}

/// Puts the jobs' transforms ([`Job::transforms`]) in `l`'s upload memory, 48 bytes each (on
/// 16 bytes, as D3D12 asks), and points their geometries' `Transform3x4` there. Without
/// upload memory the jobs that have transforms are taken out (counted: no buffer) and their
/// structures lose any host structure. In diagnostics builds the title's bytes are read again when the list is submitted, where the mirror read
/// them before, and compared ([`transforms_checked`]).
fn place_transforms(l: &HostList, jobs: &mut Vec<Job>) {
    let n: usize = jobs.iter().map(|j| j.transforms.len()).sum();
    if n == 0 {
        return;
    }
    let Some((gpu, data)) = l.scratch(48 * n as u64) else {
        C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
        let mut dropped = Vec::new();
        {
            let mut m = map();
            jobs.retain(|j| {
                if j.transforms.is_empty() {
                    return true;
                }
                if let Some(old) = m.as_mut().and_then(|m| gone(m, j.dest)) {
                    dropped.push(old);
                }
                false
            });
        }
        drop(dropped);
        return;
    };
    let mut at = 0u64;
    for job in jobs.iter_mut() {
        for &(g, _, bytes) in &job.transforms {
            // SAFETY: `data` maps `48 * n` bytes of upload memory the list holds until it is
            // reset; `at` stays below that.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<u8>(), data.add(at as usize), 48) };
            job.geometries[g].Anonymous.Triangles.Transform3x4 = gpu + at;
            at += 48;
        }
    }
    C[C_TRANSFORMS].fetch_add(n as u64, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    {
        let kept: Vec<(u64, [u32; 12])> =
            jobs.iter().flat_map(|j| j.transforms.iter().map(|&(_, at, bytes)| (at, bytes))).collect();
        l.defer_host(move || transforms_checked(&kept));
    }
}

/// The transforms' check (diagnostics builds), at the
/// submission of the list a call's builds were recorded on: the title's 48 bytes at each
/// transform's address against those read at the call ([`TRANSFORM_CHECK`]).
#[cfg(feature = "diagnostics")]
fn transforms_checked(kept: &[(u64, [u32; 12])]) {
    for &(at, bytes) in kept {
        let mut now = [0u32; 12];
        // SAFETY: plain data of 48 bytes.
        let to = unsafe { std::slice::from_raw_parts_mut(now.as_mut_ptr().cast::<u8>(), 48) };
        let i = if !crate::host::read_title(at as *const u8, to) {
            T_UNREADABLE
        } else if now != bytes {
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(
                    at = format_args!("{at:#x}"),
                    "host ray tracing: a geometry transform changed in title memory between the title's build call and \
                     the submission of its list, the build used the bytes at the call (the first 8 are said)"
                );
            }
            T_CHANGED
        } else {
            T_SAME
        };
        TRANSFORM_CHECK[i].fetch_add(1, Ordering::Relaxed);
    }
}

/// The transforms' check since the last report: the same at the submission, changed, not
/// readable.
#[cfg(feature = "diagnostics")]
static TRANSFORM_CHECK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
#[cfg(feature = "diagnostics")]
const T_SAME: usize = 0;
#[cfg(feature = "diagnostics")]
const T_CHANGED: usize = 1;
#[cfg(feature = "diagnostics")]
const T_UNREADABLE: usize = 2;

/// Records `jobs` on the host list of the title's list `list`: the decodes and instance
/// passes, then the builds and the compacted sizes.
fn record(list: usize, jobs: Vec<Job>, rehydrate: bool) {
    let mut copies = COPIES.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if jobs.is_empty() {
        return;
    }
    let Some(ready) = made() else { return };
    // Deduplicate `COPIES` before calling `copy.refresh`: hundreds of BLAS jobs
    // sharing one GPU-owned scratch buffer or a few `pieces` buffers collapse to
    // one `refresh` per unique owned shadow (and exact `(shadow, at, len)` dedup
    // for CPU-mirrored or diagnostics ranges).
    if copies.len() > 1 {
        #[cfg(not(feature = "diagnostics"))]
        let mut seen_owned: crate::host::FastSet<usize> = crate::host::FastSet::default();
        let mut seen_exact: crate::host::FastSet<(usize, u64, u64)> = crate::host::FastSet::default();
        copies.retain(|(copy, at, len)| {
            let ptr = Arc::as_ptr(copy) as usize;
            #[cfg(not(feature = "diagnostics"))]
            if copy.owned() {
                return seen_owned.insert(ptr);
            }
            seen_exact.insert((ptr, *at, *len))
        });
    }
    let done = crate::list::with_recording(list as crate::object::This, |l, state| {
        for (copy, at, len) in &copies {
            copy.refresh(l, *at, *len, Ask::sized(Who::RtRange, *len));
        }
        let passes = record_jobs(ready, l, jobs, rehydrate);
        if passes {
            // Our passes set the compute root signature and pipeline.
            state.host_compute_lost();
        }
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
    }
}

/// Takes the next entry for a job index from an index-sorted table list.
#[inline]
fn next_indexed<'a, T>(items: &'a [(usize, T)], cursor: &mut usize, index: usize) -> Option<&'a T> {
    while items.get(*cursor).is_some_and(|(at, _)| *at < index) {
        *cursor += 1;
    }
    let (at, item) = items.get(*cursor)?;
    if *at != index {
        return None;
    }
    *cursor += 1;
    Some(item)
}

#[cfg(test)]
mod indexed_table_tests {
    use super::next_indexed;

    #[test]
    fn sorted_cursor_matches_linear_lookup_for_sparse_indices() {
        let tables = [(1usize, 10usize), (4, 40), (7, 70)];
        let mut cursor = 0;

        for index in 0..9 {
            let expected = tables
                .iter()
                .find(|(at, _)| *at == index)
                .map(|(_, value)| value);
            assert_eq!(next_indexed(&tables, &mut cursor, index), expected);
        }
        assert_eq!(cursor, tables.len());
    }

    #[test]
    #[ignore = "microbenchmark; run in release mode with --ignored --nocapture"]
    fn benchmark_sorted_table_cursor() {
        use std::{hint::black_box, time::Instant};

        for (jobs, rounds) in [(64usize, 1_000usize), (256, 250), (1_024, 50), (4_096, 5)] {
            // Half the jobs have a table, matching a sparse set of top-level builds.
            let tables: Vec<(usize, usize)> =
                (0..jobs).step_by(2).map(|index| (index, index)).collect();

            let begin = Instant::now();
            for _ in 0..rounds {
                for job in 0..jobs {
                    black_box(
                        tables
                            .iter()
                            .find(|(at, _)| *at == job)
                            .map(|(_, value)| value),
                    );
                }
            }
            let linear = begin.elapsed();

            let begin = Instant::now();
            for _ in 0..rounds {
                let mut cursor = 0;
                for job in 0..jobs {
                    black_box(next_indexed(&tables, &mut cursor, job));
                }
            }
            let sorted = begin.elapsed();

            println!(
                "rt_table_lookup jobs={jobs} tables={} rounds={rounds} linear_find={:.2} ms sorted_cursor={:.2} ms speedup={:.2}x",
                tables.len(),
                linear.as_secs_f64() * 1_000.0,
                sorted.as_secs_f64() * 1_000.0,
                linear.as_secs_f64() / sorted.as_secs_f64().max(1e-9),
            );
        }
    }
}

/// Maximum cumulative decoded-input bytes per sub-batch chunk in [`record_jobs`]
/// before splitting so one reusable placed buffer handles arbitrarily large bursts
/// without falling back to `CreateCommittedResource` (4 MiB decoded + 8 MiB
/// scratch = 12 MiB max so 2+ frames fit in a single 32 MiB `CardRtTransient` heap).
const MAX_CHUNK_DECODED: u64 = 4 << 20;
/// Maximum cumulative layer-scratch bytes per sub-batch chunk in [`record_jobs`].
const MAX_CHUNK_SCRATCH: u64 = 8 << 20;

fn job_decoded_bytes(job: &Job) -> u64 {
    let indices: u64 = if job.kept.is_none() {
        job.decodes.iter().map(|d| decoded_indices(d.2)).sum()
    } else {
        0
    };
    let positions: u64 = job.positions.iter().map(|p| (u64::from(p.2) * 12).next_multiple_of(256)).sum();
    indices + positions
}

fn job_layer_scratch_bytes(job: &Job) -> u64 {
    if job.scratch.is_none() {
        job.info.ScratchDataSizeInBytes.max(1).next_multiple_of(256)
    } else {
        0
    }
}

/// Partitions a slice of `(decoded_bytes, scratch_bytes)` job costs into contiguous
/// sub-batch ranges where every multi-job chunk stays within `max_decoded` and
/// `max_scratch` (a single job larger than a cap forms its own 1-job chunk).
fn partition_chunks(costs: &[(u64, u64)], max_decoded: u64, max_scratch: u64) -> Vec<std::ops::Range<usize>> {
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut cur_dec = 0u64;
    let mut cur_scr = 0u64;
    for (i, &(dec, scr)) in costs.iter().enumerate() {
        if i > start
            && (cur_dec.saturating_add(dec) > max_decoded || cur_scr.saturating_add(scr) > max_scratch)
        {
            chunks.push(start..i);
            start = i;
            cur_dec = 0;
            cur_scr = 0;
        }
        cur_dec = cur_dec.saturating_add(dec);
        cur_scr = cur_scr.saturating_add(scr);
    }
    if start < costs.len() {
        chunks.push(start..costs.len());
    }
    chunks
}

#[inline]
fn opt_arc_matches_ref<T>(a: &Option<Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// [`record`] on the host list `l`; whether a pass of ours ran.
fn record_jobs(ready: &Ready, l: &HostList, mut jobs: Vec<Job>, rehydrate: bool) -> bool {
    let _zone = larp_tracy::zone!("ray tracing: host structure builds recorded");
    let Ok(l4) = l.list.cast::<ID3D12GraphicsCommandList4>() else { return false };
    place_transforms(l, &mut jobs);
    if jobs.is_empty() {
        return false;
    }
    let mut passes = false;
    // An update in place of a bottom level whose full build kept its decoded indices takes them
    // ([`Kept`]) and decodes none (#6364).
    {
        let m = map_read();
        for i in 0..jobs.len() {
            let s = standing(m.as_ref(), &jobs, i);
            let kept = s.and_then(|s| s.indices.clone()).filter(|k| {
                !jobs[i].decodes.is_empty() && k.takes(&jobs[i].decodes)
            });
            jobs[i].kept = kept;
        }
    }
    for job in &mut jobs {
        let Some(kept) = job.kept.clone() else { continue };
        for &(g, at, ..) in &kept.at {
            job.geometries[g].Anonymous.Triangles.IndexBuffer = at;
        }
        l.keep(&kept.resource);
        C[C_DECODES_KEPT].fetch_add(kept.at.len() as u64, Ordering::Relaxed);
    }
    // A full build of a bottom level that takes updates decodes its indices into a buffer of
    // their own, kept with the structure for its future updates; the rest of the call's decoded
    // indices and quantised positions go into the chunk-reused `decoded_buf`.
    let index_len = |j: &Job| j.decodes.iter().map(|d| decoded_indices(d.2)).sum::<u64>();
    let keeps = |j: &Job| j.kept.is_none() && !j.top && j.flags & ALLOW_UPDATE != 0 && !j.decodes.is_empty();
    let keeping: u64 = jobs.iter().filter(|j| keeps(j)).map(index_len).sum();
    if keeping > 0
        && let Some(kept_out) =
            persistent_buffer(keeping, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing kept indices")
    {
        // SAFETY: a live buffer.
        let base = unsafe { kept_out.GetGPUVirtualAddress() };
        let mut at = 0u64;
        ready.decode.bind(l);
        let mut decoded_count = 0u64;
        for job in &mut jobs {
            if !keeps(job) {
                continue;
            }
            let mut at_kept = Vec::with_capacity(job.decodes.len());
            for &(g, (source, bias), triangles, swap, ib_bytes) in &job.decodes {
                let to = base + at;
                // SAFETY: an open list, live buffers (the copy is held by the list).
                unsafe {
                    let vertex_count = job.geometries[g].Anonymous.Triangles.VertexCount;
                    let constants = [triangles, u32::from(swap), bias as u32, vertex_count, ib_bytes];
                    l.list.SetComputeRoot32BitConstants(0, 5, constants.as_ptr().cast(), 0);
                    l.list.SetComputeRootShaderResourceView(1, source);
                    l.list.SetComputeRootUnorderedAccessView(2, to);
                    l.list.Dispatch(triangles.div_ceil(2).div_ceil(64).max(1), 1, 1);
                    job.geometries[g].Anonymous.Triangles.IndexBuffer = to;
                }
                at += decoded_indices(triangles);
                at_kept.push((g, to, triangles, swap));
                decoded_count += 1;
            }
            job.kept = Some(Arc::new(Kept { resource: kept_out.clone(), at: at_kept }));
        }
        C[C_DECODED].fetch_add(decoded_count, Ordering::Relaxed);
        // SAFETY: `kept_out` is in `UNORDERED_ACCESS`; transition once to read-only SRV for
        // this full build, position copies, and every future update that reuses it.
        unsafe {
            l.list.ResourceBarrier(&[transition(
                &kept_out,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            )]);
        }
        l.keep(&kept_out);
        passes = true;
    }
    // Chunk large BLAS build/rehydrate batches so one reusable `decoded` buffer
    // (<= 4 MiB unless a single job exceeds it) and one reusable `scratch` buffer
    // (<= 8 MiB unless a single job exceeds it) serve every sub-batch with a targeted
    // UAV barrier between chunks instead of giant `CreateCommittedResource` spikes.
    let mut all_bottom = jobs.iter().all(|j| !j.top);
    let mut costs: Vec<(u64, u64)> = jobs
        .iter()
        .map(|j| (job_decoded_bytes(j), job_layer_scratch_bytes(j)))
        .collect();
    let mut chunks: Vec<std::ops::Range<usize>> = if all_bottom {
        partition_chunks(&costs, MAX_CHUNK_DECODED, MAX_CHUNK_SCRATCH)
    } else {
        vec![0..jobs.len()]
    };
    let max_chunk_decoded: u64 = chunks
        .iter()
        .map(|r| costs[r.clone()].iter().map(|c| c.0).sum::<u64>())
        .max()
        .unwrap_or(0);
    let mut decoded_buf: Option<ID3D12Resource> = None;
    if max_chunk_decoded > 0 {
        if let Some(out) = buffer(max_chunk_decoded, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing decoded inputs") {
            // SAFETY: a live buffer.
            let decoded_base = unsafe { out.GetGPUVirtualAddress() };
            // Pre-assign chunk-local output addresses directly into `job.geometries`
            // so `copy_len` sees real non-zero `StartAddress` for format-16 positions
            // and the chunk decode dispatches write the exact same addresses.
            for range in &chunks {
                let mut at = 0u64;
                for job in &mut jobs[range.clone()] {
                    if job.kept.is_some() {
                        continue;
                    }
                    for &(g, _, triangles, _, _) in &job.decodes {
                        job.geometries[g].Anonymous.Triangles.IndexBuffer = decoded_base + at;
                        at += decoded_indices(triangles);
                    }
                }
                for job in &mut jobs[range.clone()] {
                    for &(g, _, vertices, _) in &job.positions {
                        job.geometries[g].Anonymous.Triangles.VertexBuffer.StartAddress = decoded_base + at;
                        at += (u64::from(vertices) * 12).next_multiple_of(256);
                    }
                }
            }
            decoded_buf = Some(out);
        } else {
            // No buffer: the structures with packed indices (not kept) or quantised positions get none.
            let mut dropped = Vec::new();
            {
                let mut m = map();
                jobs.retain(|j| {
                    if (j.kept.is_some() || j.decodes.is_empty()) && j.positions.is_empty() {
                        return true;
                    }
                    if let Some(old) = m.as_mut().and_then(|m| gone(m, j.dest)) {
                        dropped.push(old);
                    }
                    false
                });
            }
            drop(dropped);
            if jobs.is_empty() {
                return passes;
            }
            all_bottom = jobs.iter().all(|j| !j.top);
            costs = jobs
                .iter()
                .map(|j| (job_decoded_bytes(j), job_layer_scratch_bytes(j)))
                .collect();
            chunks = if all_bottom {
                partition_chunks(&costs, MAX_CHUNK_DECODED, MAX_CHUNK_SCRATCH)
            } else {
                vec![0..jobs.len()]
            };
        }
    }
    // Top levels: the instances with host addresses, and each instance's copy in the top
    // level's instance array. Entries stay in job-index order for the cursor below.
    type InstanceTable = (u64, Arc<Holds>, Arc<Vec<Arc<Range>>>);
    let mut tables: Vec<(usize, InstanceTable)> = Vec::new();
    let mut written_tlas: Vec<ID3D12Resource> = Vec::new();
    if !all_bottom {
        let mut batch_live: Option<(Arc<Live>, u64, u64)> = None;
        let mut tlas_barrier_emitted = false;
        let mut seen_tlas_arrays: crate::host::FastSet<u64> = crate::host::FastSet::default();
        for (k, job) in jobs.iter_mut().enumerate() {
            // (an empty top level has its array too: a list recorded while it was empty binds it, and
            // may run after a build with instances)
            if job.top {
                job.array = instance_array(job);
            }
            let Some((source, bias)) = job.instances else { continue };
            let Some(array) = job.array.clone() else {
                // No room for its instance array: the top level gets no host structure.
                continue;
            };
            let Some(out) = buffer(u64::from(job.count) * 64, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing instances")
            else {
                continue;
            };
            if batch_live.is_none() {
                let live = live();
                let (table_gpu, offsets_gpu) = if let Some(gpu) = &live.gpu {
                    gpu.bind_on(l)
                } else {
                    let bytes = (live.table.len() as u64 * 8).max(16);
                    let Some((t_gpu, data)) = l.scratch(bytes) else { continue };
                    // SAFETY: `bytes` of upload memory the list holds; the table fits.
                    unsafe { std::ptr::copy_nonoverlapping(live.table.as_ptr().cast::<u8>(), data, live.table.len() * 8) };
                    let bytes = (live.offsets.len() as u64 * 4).max(16);
                    let Some((o_gpu, data)) = l.scratch(bytes) else { continue };
                    // SAFETY: `bytes` of upload memory the list holds; the offsets fit.
                    unsafe { std::ptr::copy_nonoverlapping(live.offsets.as_ptr().cast::<u8>(), data, live.offsets.len() * 4) };
                    (t_gpu, o_gpu)
                };
                batch_live = Some((live, table_gpu, offsets_gpu));
            }
            let (live, table_gpu, offsets_gpu) = batch_live.as_ref().unwrap();
            let holds = live.holds.clone();
            let ranges = live.ranges.clone();
            l.hold(Box::new(array.clone()));
            #[cfg(feature = "diagnostics")]
            count_instances(&job.described, &live.table, &live.offsets);
            let array_gpu = ready.copies.gpu + array.at;
            // SAFETY: an open list, live buffers.
            let out_gpu = unsafe { out.GetGPUVirtualAddress() };
            // SAFETY: an open list, live buffers.
            unsafe {
                if !tlas_barrier_emitted {
                    ready.copies.instances.bind(l);
                    // Hoisted pre-loop barrier orders prior reads/writes to `ready.copies.pool`
                    // and `ready.counts` once for the batch; `ready.counts` is written only via
                    // atomics, and distinct TLAS jobs write disjoint `array.at` slices.
                    l.list.ResourceBarrier(&[uav_barrier_for(&ready.copies.pool), uav_barrier_for(&ready.counts)]);
                    l.keep(&ready.counts);
                    tlas_barrier_emitted = true;
                    seen_tlas_arrays.insert(array.at);
                } else if !seen_tlas_arrays.insert(array.at) {
                    // Two jobs in the same batch target the same TLAS array slice: order writes.
                    l.list.ResourceBarrier(&[uav_barrier_for(&ready.copies.pool)]);
                    seen_tlas_arrays.clear();
                    seen_tlas_arrays.insert(array.at);
                }
                let constants = [job.count, live.entries, bias, 0];
                l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
                l.list.SetComputeRootShaderResourceView(1, source - u64::from(bias));
                l.list.SetComputeRootShaderResourceView(2, *table_gpu);
                l.list.SetComputeRootShaderResourceView(3, *offsets_gpu);
                l.list.SetComputeRootUnorderedAccessView(4, out_gpu);
                l.list.SetComputeRootUnorderedAccessView(
                    5,
                    ready.counts_gpu + u64::from(larp_shader::emit::sites::RT_COUNTS) * 4,
                );
                l.list.SetComputeRootUnorderedAccessView(6, array_gpu);
                l.list.Dispatch(job.count.div_ceil(64), 1, 1);
            }
            POS[X_ARRAYS].fetch_add(1, Ordering::Relaxed);
            passes = true;
            tables.push((k, (out_gpu, holds, ranges)));
            written_tlas.push(out);
        }
        if !written_tlas.is_empty() {
            let mut barriers = Vec::with_capacity(written_tlas.len() + 2);
            barriers.push(uav_barrier_for(&ready.copies.pool));
            barriers.push(uav_barrier_for(&ready.counts));
            barriers.extend(written_tlas.iter().map(|w| {
                transition(w, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)
            }));
            // SAFETY: an open list, live buffers in unordered access.
            unsafe { l.list.ResourceBarrier(&barriers) };
            for w in &written_tlas {
                l.keep(w);
            }
        }
    }
    // Precompute geometry signatures, position-copy lengths, and duplicate destination
    // tracking OUTSIDE all `MAP` locks.
    let geom_sigs: Vec<u64> = jobs
        .iter()
        .map(|j| {
            j.geom_sig
                .unwrap_or_else(|| geom_signature_with_transforms(j.top, j.count, &j.geometries, &j.transforms))
        })
        .collect();
    let copy_lens: Vec<(u64, u64)> = jobs
        .iter()
        .map(|j| if j.top { (0, 0) } else { copy_len(&j.geometries) })
        .collect();
    let mut dup_dests: crate::host::FastSet<u64> = crate::host::FastSet::default();
    if jobs.len() > 1 {
        let mut seen: crate::host::FastSet<u64> = crate::host::FastSet::default();
        for j in &jobs {
            if !seen.insert(j.dest) {
                dup_dests.insert(j.dest);
            }
        }
    }
    // A qword of the call's post-build buffer for each structure given its compacted size
    // ([`takes_size`]; one taken by a structure skipped below stays unused).
    let sized: u32 = {
        let m = map_read();
        let mut sized = 0u32;
        for i in 0..jobs.len() {
            if takes_size(
                jobs[i].flags,
                standing(m.as_ref(), &jobs, i).map(|s| s.compactable),
                !jobs[i].posts.is_empty(),
            ) {
                sized += 1;
            }
        }
        sized
    };
    let post = (sized > 0).then(|| post_build(u64::from(sized))).flatten();
    struct Committed {
        k: usize,
        resource: ID3D12Resource,
        gpu: u64,
        size: u64,
        flags: u32,
        updating: bool,
        instance_descs: u64,
        scratch_pos: Result<u64, u64>,
        scratch_res: Option<ID3D12Resource>,
        scratch_need: u64,
        span: Option<Arc<Span>>,
        lease: Option<Arc<Lease>>,
        holds: Option<Arc<Holds>>,
        ranges: Option<Arc<Vec<Arc<Range>>>>,
        write_range: Option<Arc<Range>>,
        post_slot: Option<u32>,
        top_info: bool,
        counter: usize,
    }
    enum PreLease {
        NotNeeded,
        Taken(Option<Arc<Lease>>),
    }
    let mut committed: Vec<Committed> = Vec::with_capacity(jobs.len());
    let mut handled: Vec<bool> = vec![false; jobs.len()];
    let mut need_write_lock = false;
    let mut need_leases: Vec<(usize, u64)> = Vec::new();
    let mut need_ranges: Vec<(usize, u64, u64)> = Vec::new();
    // Single batched `MAP.read()` pass:
    // 1. Validate and commit compatible in-place BLAS updates (`rt_u` fast path)
    //    WITHOUT ever acquiring `MAP.write()` or replacing `Structure`.
    // 2. Collect slab lease and position range pre-allocations for remaining jobs.
    {
        let m_read = map_read();
        let mut table_cursor = 0;
        let mut in_place_pos = 0u64;
        for (k, job) in jobs.iter().enumerate() {
            let instances = next_indexed(&tables, &mut table_cursor, k);
            if job.top && job.count > 0 && (job.array.is_none() || instances.is_none()) {
                need_write_lock = true;
                continue;
            }
            let existing = m_read.as_ref().and_then(|m| m.get(&job.dest));
            // Read-only in-place BLAS update fast path: every field of `Structure` is
            // unchanged (`updating && !job.top && own range fits && !takes_size &&
            // prev.updated.is_none() && prev.indices == job.kept`), so skip `MAP.write()`
            // and compacted-size post-build writes completely.
            if !job.top
                && (job.flags & PERFORM_UPDATE != 0)
                && !dup_dests.contains(&job.dest)
                && let Some(block) = &job.block
                && let Some((scratch_gpu, scratch_range, scratch_res)) = &job.scratch
                && let Some(prev) = existing
                && !takes_size(job.flags, Some(prev.compactable), !job.posts.is_empty())
                && update_compatible((prev.top, prev.updatable, prev.build_flags, prev.geom_sig), false, job.flags, geom_sigs[k])
                && prev.lease.is_none()
                && prev.gpu == job.dest
                && prev.updated.is_none()
                && opt_arc_ptr_eq(&prev.indices, &job.kept)
                && prev.resource.as_raw() == block.as_raw()
                && opt_arc_matches_ref(&prev.span, job.span.as_ref().map(|s| &s.0))
            {
                let validated_limit = job.span.as_ref().map(|s| s.1).or(job.reused_standing);
                let need = job.info.UpdateScratchDataSizeInBytes;
                let (pos_len, triangles) = copy_lens[k];
                let range_ok = if triangles == 0 {
                    prev.range.is_none()
                } else {
                    prev.range.as_ref().is_some_and(|r| r.len >= pos_len)
                };
                if validated_limit.is_none_or(|limit| prev.size <= limit) && need <= *scratch_range && range_ok {
                    if job.flags & ALLOW_COMPACTION != 0 {
                        C[C_UPDATE_UNSIZED].fetch_add(1, Ordering::Relaxed);
                    }
                    let write_range = if triangles > 0 {
                        in_place_pos += 1;
                        prev.range.clone()
                    } else {
                        None
                    };
                    committed.push(Committed {
                        k,
                        resource: prev.resource.clone(),
                        gpu: job.dest,
                        size: prev.size,
                        flags: job.flags,
                        updating: true,
                        instance_descs: 0,
                        scratch_pos: Ok(*scratch_gpu),
                        scratch_res: Some(scratch_res.clone()),
                        scratch_need: need.max(1),
                        span: prev.span.clone(),
                        lease: None,
                        holds: None,
                        ranges: None,
                        write_range,
                        post_slot: None,
                        top_info: false,
                        counter: C_UPDATES,
                    });
                    handled[k] = true;
                    continue;
                }
            }
            need_write_lock = true;
            let mut reusable_lease_gpu = None;
            if job.block.is_none() {
                if let Some(s) = existing.filter(|s| {
                    s.top == job.top && s.size >= job.info.ResultDataMaxSizeInBytes && s.lease.is_some()
                }) {
                    reusable_lease_gpu = Some(s.gpu);
                } else {
                    need_leases.push((k, job.info.ResultDataMaxSizeInBytes));
                }
            }
            if !job.top {
                let (len, triangles) = copy_lens[k];
                if triangles > 0 {
                    let expected_gpu = if job.block.is_some() { Some(job.dest) } else { reusable_lease_gpu };
                    let has_own = expected_gpu.is_some_and(|gpu| {
                        existing
                            .filter(|s| s.gpu == gpu)
                            .and_then(|s| s.range.as_ref())
                            .is_some_and(|r| r.len >= len)
                    });
                    if !has_own {
                        need_ranges.push((k, len, triangles));
                    }
                }
            }
        }
        if in_place_pos > 0 {
            POS[X_IN_PLACE].fetch_add(in_place_pos, Ordering::Relaxed);
        }
    }
    if need_write_lock {
        let mut pre_leases: Vec<PreLease> = (0..jobs.len()).map(|_| PreLease::NotNeeded).collect();
        let mut pre_ranges: Vec<Option<Arc<Range>>> = vec![None; jobs.len()];
        for (k, size) in need_leases {
            pre_leases[k] = PreLease::Taken(Lease::take(size).map(Arc::new));
        }
        for (k, len, triangles) in need_ranges {
            pre_ranges[k] = allocate(len, triangles, false);
        }
        let mut slots = 0u32;
        let mut dropped_structures: Vec<Structure> = Vec::new();
        let mut fallback_size_scratch: Vec<D3D12_RAYTRACING_GEOMETRY_DESC> = Vec::new();
        {
            let mut m_guard = map();
            let mut table_cursor = 0;
            for (k, job) in jobs.iter_mut().enumerate() {
                let instances = next_indexed(&tables, &mut table_cursor, k);
                if handled[k] {
                    continue;
                }
                if job.top && job.count > 0 && job.array.is_none() {
                    // No room for its instance array (counted).
                    if let Some(old) = m_guard.as_mut().and_then(|m| gone(m, job.dest)) {
                        dropped_structures.push(old);
                    }
                    continue;
                }
                if job.top && job.count > 0 && instances.is_none() {
                    Refusal::NoCopy.count();
                    if let Some(old) = m_guard.as_mut().and_then(|m| gone(m, job.dest)) {
                        dropped_structures.push(old);
                    }
                    continue;
                }
                let mut flags = job.flags;
                let geom_sig = geom_sigs[k];
                let update = flags & PERFORM_UPDATE != 0;
                let mut need_fallback_size = false;
                let (placed, need_fallback_lease) = {
                    let m = m_guard.get_or_insert_with(BTreeMap::new);
                    let existing = m.get(&job.dest);
                    if update
                        && !existing.is_some_and(|s| {
                            update_compatible((s.top, s.updatable, s.build_flags, s.geom_sig), job.top, flags, geom_sig)
                        })
                    {
                        C[C_UPDATE_WITHOUT].fetch_add(1, Ordering::Relaxed);
                        flags &= !PERFORM_UPDATE;
                        if !job.sized {
                            need_fallback_size = true;
                        }
                    }
                    match &job.block {
                        Some(block) => (Some((block.clone(), job.dest, None)), false),
                        None => match existing
                            .filter(|s| s.top == job.top && s.size >= job.info.ResultDataMaxSizeInBytes && s.lease.is_some())
                        {
                            Some(s) => {
                                C[C_IN_PLACE].fetch_add(1, Ordering::Relaxed);
                                (Some((s.resource.clone(), s.gpu, s.lease.clone())), false)
                            }
                            None => match &mut pre_leases[k] {
                                PreLease::Taken(slot) => (
                                    slot.take().map(|lease| (lease.resource.clone(), lease.gpu, Some(lease))),
                                    false,
                                ),
                                PreLease::NotNeeded => (None, true),
                            },
                        },
                    }
                };
                if need_fallback_size {
                    drop(m_guard);
                    size_job(ready, job, &mut fallback_size_scratch);
                    m_guard = map();
                }
                let info = job.info;
                // Rare race: an in-place rehydrate candidate was evicted between the
                // read pre-pass and this write lock, so no lease was pre-allocated.
                // Release MAP while calling Lease::take to preserve lock ordering.
                let placed = if need_fallback_lease {
                    drop(m_guard);
                    let taken = Lease::take(info.ResultDataMaxSizeInBytes)
                        .map(|lease| (lease.resource.clone(), lease.gpu, Some(Arc::new(lease))));
                    m_guard = map();
                    taken
                } else {
                    placed
                };
                let Some((resource, gpu, lease)) = placed else {
                    let m = m_guard.get_or_insert_with(BTreeMap::new);
                    if let Some(old) = gone(m, job.dest) {
                        dropped_structures.push(old);
                    }
                    continue;
                };
                let updating = flags & PERFORM_UPDATE != 0;
                // In a reserved block (or a fast-path standing reuse), the build writes only bytes
                // validated at the call ([`built`]): an update downgraded to a full build after a
                // concurrent eviction may exceed the standing allocation and is refused as C_LARGER.
                let validated_limit = job.span.as_ref().map(|s| s.1).or(job.reused_standing);
                {
                    let m = m_guard.get_or_insert_with(BTreeMap::new);
                    if let Some(limit) = validated_limit {
                        let full = info.ResultDataMaxSizeInBytes;
                        let writes = if updating { m.get(&job.dest).map_or(full, |s| s.size) } else { full };
                        if writes > limit {
                            C[C_LARGER].fetch_add(1, Ordering::Relaxed);
                            if let Some(old) = gone(m, job.dest) {
                                dropped_structures.push(old);
                            }
                            continue;
                        }
                    }
                }
                let need = if updating { info.UpdateScratchDataSizeInBytes } else { info.ScratchDataSizeInBytes };
                let (scratch_pos, scratch_res) = match &job.scratch {
                    // (an update the layer makes a full build needs the full build's scratch, more
                    // than the title gave it)
                    Some((_, range, _)) if need > *range => {
                        C[C_SCRATCH_SHORT].fetch_add(1, Ordering::Relaxed);
                        let m = m_guard.get_or_insert_with(BTreeMap::new);
                        if let Some(old) = gone(m, job.dest) {
                            dropped_structures.push(old);
                        }
                        continue;
                    }
                    Some((at, _, res)) => (Ok(*at), Some(res.clone())),
                    None => (Err(need.max(1).next_multiple_of(256)), None),
                };
                // A bottom level's copy: in its own range again where its structure is built in
                // place (an update always is) and the range is large enough, else in a new one.
                let range = if job.top {
                    job.array.clone()
                } else {
                    let (len, triangles) = copy_lens[k];
                    if triangles == 0 {
                        None
                    } else {
                        let own = m_guard
                            .as_ref()
                            .and_then(|m| m.get(&job.dest))
                            .filter(|s| s.gpu == gpu)
                            .and_then(|s| s.range.clone())
                            .filter(|r| r.len >= len);
                        if let Some(own) = own {
                            POS[X_IN_PLACE].fetch_add(1, Ordering::Relaxed);
                            Some(own)
                        } else if let Some(pre) = pre_ranges[k]
                            .take()
                            .filter(|r| r.len >= len && r.triangles == triangles)
                        {
                            Some(pre)
                        } else {
                            // Rare race: allocate outside `MAP.write()` so `Sparse::span` never
                            // blocks under the write lock.
                            drop(m_guard);
                            let allocated = allocate(len, triangles, false);
                            m_guard = map();
                            allocated
                        }
                    }
                };
                let m = m_guard.get_or_insert_with(BTreeMap::new);
                // (a range of a slab keeps its size; an update keeps the structure's)
                let size = match &lease {
                    Some(l) => l.len,
                    None if updating => m.get(&job.dest).map_or(info.ResultDataMaxSizeInBytes, |s| s.size),
                    None => info.ResultDataMaxSizeInBytes,
                };
                let span = job.span.as_ref().map(|s| s.0.clone());
                let holds = instances.map(|t| t.1.clone());
                let ranges = instances.map(|t| t.2.clone());
                let instance_descs = instances.map_or(0, |t| t.0);
                let write_range = if job.top { None } else { range.clone() };
                // An update leaves its structure as compactable as it was: a compacted one is not
                // compacted again ([`copied`]), so write a post-build size only when `takes_size`.
                let standing_compactable = updating.then(|| m.get(&job.dest).map(|s| s.compactable)).flatten();
                let sizes = takes_size(flags, standing_compactable, !job.posts.is_empty()) && slots < sized;
                if updating && !sizes && flags & ALLOW_COMPACTION != 0 {
                    C[C_UPDATE_UNSIZED].fetch_add(1, Ordering::Relaxed);
                }
                // Its compacted size's qword.
                let slot = post.as_ref().filter(|_| sizes).map(|p| {
                    slots += 1;
                    (p.clone(), slots - 1)
                });
                let at = slot.as_ref().map(|s| s.1);
                // (an update keeps the full build's qword of the structure it updates, and its own
                // is its newest update's, [`Structure::compacted_size`])
                if updating && m.get(&job.dest).is_some_and(Structure::resized) {
                    C[C_UPDATE_RESIZED].fetch_add(1, Ordering::Relaxed);
                }
                let (compacted, updated, prev_compactable, stored_build_flags) = if updating {
                    let prev = m.get(&job.dest);
                    (
                        prev.and_then(|s| s.compacted.clone()),
                        slot,
                        prev.is_some_and(|s| s.compactable),
                        prev.map_or(flags & !PERFORM_UPDATE, |s| s.build_flags),
                    )
                } else {
                    (slot, None, false, flags & !PERFORM_UPDATE)
                };
                let stored_compactable = compactable_after_build(flags, updating, prev_compactable);
                if let Some(old) = put(
                    m,
                    job.dest,
                    Structure {
                        resource: resource.clone(),
                        gpu,
                        size,
                        lease: lease.clone(),
                        span: span.clone(),
                        top: job.top,
                        updatable: flags & ALLOW_UPDATE != 0,
                        update_scratch: Some(info.UpdateScratchDataSizeInBytes),
                        build_flags: stored_build_flags,
                        geom_sig,
                        holds: holds.clone(),
                        range,
                        ranges: ranges.clone(),
                        compactable: stored_compactable,
                        compacted,
                        updated,
                        indices: job.kept.clone(),
                    },
                ) {
                    dropped_structures.push(old);
                }
                let counter = match (rehydrate, job.top, updating) {
                    (true, ..) => C_REHYDRATES,
                    (_, true, _) => C_TOPS,
                    (_, _, true) => C_UPDATES,
                    _ => C_BUILDS,
                };
                committed.push(Committed {
                    k,
                    resource,
                    gpu,
                    size,
                    flags,
                    updating,
                    instance_descs,
                    scratch_pos,
                    scratch_res,
                    scratch_need: need.max(1),
                    span,
                    lease,
                    holds,
                    ranges,
                    write_range,
                    post_slot: at,
                    top_info: job.top,
                    counter,
                });
            }
        }
        drop(dropped_structures);
        drop(pre_leases);
        drop(pre_ranges);
    }
    if committed.is_empty() {
        return passes;
    }
    if need_write_lock && committed.len() > 1 {
        committed.sort_unstable_by_key(|c| c.k);
    }
    // Assign chunk-local layer scratch offsets and size the single reusable
    // scratch buffer to the maximum chunk scratch requirement.
    let mut max_chunk_scratch = 0u64;
    {
        let mut cursor = 0usize;
        for range in &chunks {
            let mut chunk_scratch = 0u64;
            while cursor < committed.len() && committed[cursor].k < range.end {
                if let Err(aligned_need) = committed[cursor].scratch_pos {
                    committed[cursor].scratch_pos = Err(chunk_scratch);
                    chunk_scratch += aligned_need;
                }
                cursor += 1;
            }
            max_chunk_scratch = max_chunk_scratch.max(chunk_scratch);
        }
    }
    SCRATCH_MOST.fetch_max(max_chunk_scratch, Ordering::Relaxed);
    let scratch_buf = if max_chunk_scratch == 0 {
        None
    } else {
        let Some(scratch) = buffer(max_chunk_scratch, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing scratch") else {
            // The structures stay mapped but unbuilt this time: they are taken out.
            let mut dropped = Vec::new();
            {
                let mut m = map();
                for c in &committed {
                    if let Some(old) = m.as_mut().and_then(|m| gone(m, jobs[c.k].dest)) {
                        dropped.push(old);
                    }
                }
            }
            drop(dropped);
            return passes;
        };
        Some(scratch)
    };
    // Perform all list resource keeps/holds, counters, and diagnostics bookkeeping
    // OUTSIDE `MAP.write()`, batching `Lease` and `Range` holds into one `Box` each.
    let mut held_leases: Vec<Arc<Lease>> = Vec::new();
    let mut held_ranges: Vec<Arc<Range>> = Vec::new();
    #[allow(clippy::type_complexity)]
    let mut tops: Vec<(u64, ID3D12Resource, u64, Option<Arc<Span>>, Option<Arc<Holds>>)> = Vec::new();
    let mut give_list: Vec<(usize, Option<u32>)> = Vec::with_capacity(committed.len());
    for c in &committed {
        l.keep(&c.resource);
        keep_span(l, &c.span);
        if let Some(lease) = &c.lease {
            held_leases.push(lease.clone());
        }
        if let Some(h) = &c.holds {
            keep_holds(l, h);
        }
        if let Some(r) = &c.ranges
            && l.first(Arc::as_ptr(r) as usize)
        {
            l.hold(Box::new(r.clone()));
        }
        if let Some(r) = &c.write_range {
            held_ranges.push(r.clone());
        }
        if c.top_info {
            tops.push((jobs[c.k].dest, c.resource.clone(), c.gpu, c.span.clone(), c.holds.clone()));
        }
        give_list.push((c.k, c.post_slot));
        C[c.counter].fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            let job = &mut jobs[c.k];
            if job.top {
                let described = Arc::new(std::mem::take(&mut job.described));
                with(&TOPS, |m| {
                    let builds = m.entry(job.dest).or_default();
                    builds.push_front(described);
                    builds.truncate(KEPT_BUILDS);
                });
            } else {
                let how = match (rehydrate, c.updating, job.flags & PERFORM_UPDATE != 0) {
                    (true, ..) => "rehydrated",
                    (_, true, _) => "updated",
                    (_, false, true) => "built (an update without a structure)",
                    _ => "built",
                };
                let geometries = job
                    .geometries
                    .iter()
                    .enumerate()
                    .map(|(g, d)| {
                        // SAFETY: triangle descriptions (`geometry` makes only those).
                        let t = unsafe { d.Anonymous.Triangles };
                        Geometry {
                            vertex_format: t.VertexFormat.0 as u32,
                            stride: t.VertexBuffer.StrideInBytes,
                            vertices: t.VertexCount,
                            index_format: t.IndexFormat.0 as u32,
                            indices: t.IndexCount,
                            transform: t.Transform3x4 != 0,
                            packed: job.decodes.iter().any(|x| x.0 == g),
                            quantised: job.positions.iter().any(|x| x.0 == g),
                            opaque: d.Flags.0 & 1 != 0,
                            source: job.sources[g],
                        }
                    })
                    .collect();
                with(&MADE, |m| m.insert(job.dest, Made { how: how.to_owned(), geometries }));
            }
        }
    }
    if !held_leases.is_empty() {
        l.hold(Box::new(held_leases));
    }
    if !held_ranges.is_empty() {
        l.hold(Box::new(held_ranges));
    }
    if let Some(d) = &decoded_buf {
        l.keep(d);
    }
    if let Some(s) = &scratch_buf {
        l.keep(s);
    }
    // SAFETY: live buffers.
    let scratch_base = scratch_buf.as_ref().map_or(0, |s| unsafe { s.GetGPUVirtualAddress() });
    // SAFETY: live buffer.
    let post_gpu = post.as_ref().map_or(0, |p| unsafe { p.resource().GetGPUVirtualAddress() });
    l.note_rt_write();
    l.used_pipeline("[layer: host ray-tracing builds]");
    let mut decoded_in_srv = false;
    let mut before_emitted = false;
    let mut cursor = 0usize;
    let mut chunk_writes: Vec<(usize, &Arc<Range>)> = Vec::new();
    let mut active_scratch: Vec<(u64, u64)> = Vec::new();
    let mut active_dest: Vec<(u64, u64)> = Vec::new();
    let mut active_res_seen: crate::host::FastSet<usize> = crate::host::FastSet::default();
    let mut active_res_barriers: Vec<D3D12_RESOURCE_BARRIER> = Vec::new();
    let mut active_rehydrate_dest: crate::host::FastSet<u64> = crate::host::FastSet::default();
    let mut barrier_seen: crate::host::FastSet<usize> = crate::host::FastSet::default();
    let mut barrier_batch: Vec<D3D12_RESOURCE_BARRIER> = Vec::new();
    for range in &chunks {
        let start = cursor;
        while cursor < committed.len() && committed[cursor].k < range.end {
            cursor += 1;
        }
        let chunk_committed = &committed[start..cursor];
        if chunk_committed.is_empty() {
            continue;
        }
        // 1. Decode packed indices & quantised positions for this chunk into the
        //    reusable `decoded_buf` (transitioning SRV -> UAV between chunks).
        if let Some(out) = &decoded_buf {
            let has_decodes = chunk_committed
                .iter()
                .any(|c| jobs[c.k].kept.is_none() && !jobs[c.k].decodes.is_empty());
            let has_positions = chunk_committed.iter().any(|c| !jobs[c.k].positions.is_empty());
            if has_decodes || has_positions {
                if decoded_in_srv {
                    // SAFETY: `out` is in `NON_PIXEL_SHADER_RESOURCE` from the prior chunk.
                    unsafe {
                        l.list.ResourceBarrier(&[transition(
                            out,
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        )]);
                    }
                }
                if has_decodes {
                    ready.decode.bind(l);
                    let mut decoded_count = 0u64;
                    for c in chunk_committed {
                        let job = &jobs[c.k];
                        if job.kept.is_some() {
                            continue;
                        }
                        for &(g, (source, bias), triangles, swap, ib_bytes) in &job.decodes {
                            // SAFETY: an open list, live buffers; output address pre-assigned above.
                            unsafe {
                                let t = &job.geometries[g].Anonymous.Triangles;
                                let constants = [triangles, u32::from(swap), bias as u32, t.VertexCount, ib_bytes];
                                l.list.SetComputeRoot32BitConstants(0, 5, constants.as_ptr().cast(), 0);
                                l.list.SetComputeRootShaderResourceView(1, source);
                                l.list.SetComputeRootUnorderedAccessView(2, t.IndexBuffer);
                                l.list.Dispatch(triangles.div_ceil(2).div_ceil(64).max(1), 1, 1);
                            }
                            decoded_count += 1;
                        }
                    }
                    C[C_DECODED].fetch_add(decoded_count, Ordering::Relaxed);
                }
                if has_positions {
                    ready.positions.bind(l);
                    let mut pos_count = 0u64;
                    let mut pos_verts = 0u64;
                    for c in chunk_committed {
                        let job = &jobs[c.k];
                        for &(g, (source, bias), vertices, stride) in &job.positions {
                            // SAFETY: an open list, live buffers; output address pre-assigned above.
                            unsafe {
                                let out_gpu = job.geometries[g].Anonymous.Triangles.VertexBuffer.StartAddress;
                                let constants = [vertices, stride, bias as u32, 0];
                                l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
                                l.list.SetComputeRootShaderResourceView(1, source);
                                l.list.SetComputeRootUnorderedAccessView(2, out_gpu);
                                l.list.Dispatch(vertices.div_ceil(64).max(1), 1, 1);
                            }
                            pos_count += 1;
                            pos_verts += u64::from(vertices);
                        }
                    }
                    C[C_POSITIONS].fetch_add(pos_count, Ordering::Relaxed);
                    C[C_POSITION_VERTICES].fetch_add(pos_verts, Ordering::Relaxed);
                }
                // SAFETY: `out` is in `UNORDERED_ACCESS`; transition to SRV for builds & position copies.
                unsafe {
                    l.list.ResourceBarrier(&[transition(
                        out,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    )]);
                }
                decoded_in_srv = true;
                passes = true;
            }
        }
        // 2. Pre-build targeted barrier (once for chunk 0; subsequent chunks already follow
        //    the previous chunk's trailing targeted UAV barrier).
        if !before_emitted {
            barrier_batch.clear();
            barrier_seen.clear();
            for c in &committed {
                push_unique_uav(&mut barrier_batch, &mut barrier_seen, &c.resource);
                if let Some(sr) = &c.scratch_res {
                    push_unique_uav(&mut barrier_batch, &mut barrier_seen, sr);
                }
            }
            if committed.iter().any(|c| c.write_range.is_some()) {
                push_unique_uav(&mut barrier_batch, &mut barrier_seen, &ready.copies.pool);
            }
            if let Some(p) = &post {
                barrier_batch.push(transition(
                    p.resource(),
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ));
            }
            if !barrier_batch.is_empty() {
                // SAFETY: an open list; all referenced buffers live for the call and
                // the post-build buffer is new, in the common state.
                unsafe { l4.ResourceBarrier(&barrier_batch) };
            }
            before_emitted = true;
        }
        // 3. Position copies for this chunk (ranges already batch-held above).
        chunk_writes.clear();
        for c in chunk_committed {
            if let Some(r) = &c.write_range {
                chunk_writes.push((c.k, r));
            }
        }
        if !chunk_writes.is_empty() {
            write_copies(&ready.copies, l, &jobs, &chunk_writes);
            passes = true;
        }
        // 4. Acceleration structure builds for this chunk.
        crate::cardzones::own(l, "layer: ray-tracing structure builds");
        active_scratch.clear();
        active_dest.clear();
        active_res_seen.clear();
        active_res_barriers.clear();
        active_rehydrate_dest.clear();
        // SAFETY: an open list; structures, scratch and inputs live while the list holds them.
        unsafe {
            for c in chunk_committed {
                let job = &jobs[c.k];
                let s_addr = match c.scratch_pos {
                    Ok(title) => title,
                    Err(offset) => scratch_base + offset,
                };
                if rehydrate {
                    // Within a chunk, rehydrate layer scratch offsets are strictly
                    // monotonically increasing and disjoint, so skip the O(N^2)
                    // `active_scratch` interval scan and check only duplicate dests.
                    if !active_rehydrate_dest.insert(c.gpu) {
                        l4.ResourceBarrier(&[uav_barrier_for(&c.resource)]);
                        active_rehydrate_dest.clear();
                        active_rehydrate_dest.insert(c.gpu);
                    }
                } else {
                    let s_range = (s_addr, s_addr.saturating_add(c.scratch_need));
                    let d_range = (c.gpu, c.gpu.saturating_add(c.size.max(1)));
                    if batch_needs_barrier(&mut active_scratch, &mut active_dest, s_range, d_range) {
                        if !active_res_barriers.is_empty() {
                            l4.ResourceBarrier(&active_res_barriers);
                        }
                        active_res_seen.clear();
                        active_res_barriers.clear();
                    }
                    push_unique_uav(&mut active_res_barriers, &mut active_res_seen, &c.resource);
                    if let Some(sr) = c.scratch_res.as_ref().or(scratch_buf.as_ref()) {
                        push_unique_uav(&mut active_res_barriers, &mut active_res_seen, sr);
                    }
                }
                let inputs = host_inputs(job.top, c.flags, job.count, &job.geometries, c.instance_descs);
                let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: c.gpu,
                    Inputs: inputs,
                    SourceAccelerationStructureData: if c.updating { c.gpu } else { 0 },
                    ScratchAccelerationStructureData: s_addr,
                };
                let info = c.post_slot.map(|s| D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: post_gpu + 8 * u64::from(s),
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                });
                l4.BuildRaytracingAccelerationStructure(&desc, info.as_ref().map(std::slice::from_ref));
            }
            // Post-chunk targeted UAV barriers order destination AS, scratch, position pool,
            // and post-build writes before the next chunk (or `give_sizes` after the last chunk).
            barrier_batch.clear();
            barrier_seen.clear();
            let mut wrote_post = false;
            for c in chunk_committed {
                push_unique_uav(&mut barrier_batch, &mut barrier_seen, &c.resource);
                if let Some(sr) = &c.scratch_res {
                    push_unique_uav(&mut barrier_batch, &mut barrier_seen, sr);
                }
                wrote_post |= c.post_slot.is_some();
            }
            if let Some(s) = &scratch_buf {
                push_unique_uav(&mut barrier_batch, &mut barrier_seen, s);
            }
            if !chunk_writes.is_empty() {
                push_unique_uav(&mut barrier_batch, &mut barrier_seen, &ready.copies.pool);
            }
            if wrote_post && let Some(p) = &post {
                push_unique_uav(&mut barrier_batch, &mut barrier_seen, p.resource());
            }
            if !barrier_batch.is_empty() {
                l4.ResourceBarrier(&barrier_batch);
            }
        }
    }
    // Clear borrowed barrier pointers before referenced buffers leave scope.
    active_res_barriers.clear();
    barrier_batch.clear();
    for (dest, resource, gpu, span, holds) in &tops {
        shown_built(l, *dest, resource, *gpu, span, holds);
    }
    give_sizes(l, post.as_ref(), &jobs, &give_list);
    drop(jobs);
    passes
}

/// D3D12's (and the title's build descriptions') AS build flags.
const ALLOW_UPDATE: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32;
const ALLOW_COMPACTION: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;
const PREFER_FAST_TRACE: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
const PREFER_FAST_BUILD: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD.0 as u32;
const PERFORM_UPDATE: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32;

/// Opt-in `LARP_TLAS_FAST_TRACE=1` (default OFF) to force `PREFER_FAST_TRACE`
/// on TLASes for A/B testing trace-time vs build-time tradeoffs.
fn tlas_fast_trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::on("LARP_TLAS_FAST_TRACE"))
}

/// Normalizes title AS build flags for host D3D12: static / non-updating BLASes
/// (including rehydrated world geometry) use `PREFER_FAST_TRACE` (clearing
/// `PREFER_FAST_BUILD`, as D3D12 forbids combining the two). Dynamic / updatable
/// BLASes keep their original flags; TLASes keep their original flags by default
/// or switch to `PREFER_FAST_TRACE` when `tlas_fast_trace` (`LARP_TLAS_FAST_TRACE=1`)
/// is enabled.
///
/// Applied uniformly in `header()` (shared by `prebuild()`, `built()`, and
/// `rehydrated()`) and after stripping `PERFORM_UPDATE | ALLOW_COMPACTION` in
/// `rehydrated()`, so prebuild sizes and actual builds always agree.
fn effective_build_flags_with(top: bool, flags: u32, tlas_fast_trace: bool) -> u32 {
    let mut f = flags & 0x3F;
    if (!top && (f & (ALLOW_UPDATE | PERFORM_UPDATE)) == 0) || (top && tlas_fast_trace) {
        f = (f & !PREFER_FAST_BUILD) | PREFER_FAST_TRACE;
        debug_assert!(f & (PREFER_FAST_TRACE | PREFER_FAST_BUILD) == PREFER_FAST_TRACE);
    }
    f
}

fn effective_build_flags(top: bool, flags: u32) -> u32 {
    effective_build_flags_with(top, flags, tlas_fast_trace())
}

/// A [`PostBuild`] of `qwords` qwords, zeroed; `None` (counted: no buffer) when it cannot be
/// made, and then the call's structures have no compacted size. Reuses pooled
/// 64 KiB shared buffers when `qwords <= POST_BUILD_STD_QWORDS` to avoid
/// per-call `CreatePlacedResource` + `SetPrivateDataInterface` + `Map`.
fn post_build(qwords: u64) -> Option<Arc<PostBuild>> {
    if qwords <= POST_BUILD_STD_QWORDS {
        if let Some(slot) = POST_BUILD_POOL.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            // SAFETY: persistent mapping of a 64 KiB buffer (`>= qwords * 8` bytes).
            unsafe { std::ptr::write_bytes(slot.data, 0, qwords as usize * 8) };
            return Some(Arc::new(PostBuild {
                resource: Some(slot.resource),
                data: slot.data,
                cap_qwords: POST_BUILD_STD_QWORDS,
            }));
        }
    }
    let alloc_qwords = qwords.max(POST_BUILD_STD_QWORDS);
    let (resource, data) = host()?.shared_scratch(crate::hostmem::Pool::RayTracing, alloc_qwords * 8).or_else(|| {
        C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
        None
    })?;
    crate::host::name(&resource, || "host ray tracing: compacted sizes".into());
    // SAFETY: the mapping of a buffer of that many bytes.
    unsafe { std::ptr::write_bytes(data, 0, qwords as usize * 8) };
    Some(Arc::new(PostBuild { resource: Some(resource), data, cap_qwords: alloc_qwords }))
}

/// After the builds of [`record_jobs`] on `l` (their post-build information
/// written into `post`, in unordered access), each title ask for a compacted size of a
/// structure built here is answered: the qword copied from `post` into the host copy of the
/// title's destination, declared written, so that the layer puts it back into title memory
/// after the submission, where the title reads it (`gbuf_readback_size_qword_then_alloc_q`,
/// two BVH frames later). As a title copy into that memory is (`list.rs` `copy_owned`): a
/// buffer object there leaves its class first; a destination whose copy is the GPU's own
/// memory, or that has no copy, is not answered (counted).
/// Barrier transitioning the post-build compacted-size buffer from UAV to
/// `COPY_SOURCE` after [`record_jobs`] has already emitted its post-build global
/// UAV barrier. No extra global `uav_barrier()` is needed here or after the
/// `CopyBufferRegion` copies below.
fn post_build_transition_barrier(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    transition(resource, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)
}

fn give_sizes(
    l: &HostList,
    post: Option<&Arc<PostBuild>>,
    jobs: &[Job],
    descs: &[(usize, Option<u32>)],
) {
    if let Some(post) = post {
        // SAFETY: an open list; the buffer was written by this list's builds and
        // synchronized by the post-build UAV barrier immediately before `give_sizes`.
        unsafe {
            l.list.ResourceBarrier(&[post_build_transition_barrier(post.resource())]);
        }
        // Hold `Arc<PostBuild>` until this list finishes on the GPU so `Drop for PostBuild`
        // can never recycle `resource` into `POST_BUILD_POOL` while the GPU still uses it.
        l.hold(Box::new(post.clone()));
    }
    for (k, slot) in descs {
        let job = &jobs[*k];
        if job.posts.is_empty() {
            continue;
        }
        let (Some(post), Some(slot)) = (post, slot) else {
            // Built without ALLOW_COMPACTION, or the call's post-build buffer could not be
            // made.
            let why = if job.flags & ALLOW_COMPACTION == 0 { C_POST_UNFLAGGED } else { C_POST_NO_BUFFER };
            C[why].fetch_add(job.posts.len() as u64, Ordering::Relaxed);
            continue;
        };
        for &dest in &job.posts {
            // At a piece's address (`crate::pieces`): not memory; refused.
            if crate::pieces::holds(dest, 8) {
                crate::pieces::refused(crate::pieces::Refused::PostBuild, dest, 8);
                continue;
            }
            crate::bufobj::destination(dest as usize, 8);
            // The destination is a slot of the title's staging buffer, memory the GPU owns
            // (the write-combined heap): the size is stored there when the list has run, and
            // the slot remembers its answer for the title's own copy of it into the entry's
            // readback buffer ([`size_copied`]), which is what its CPU reads.
            if crate::regions::owned(dest as usize, 8) {
                let from = post.data as usize + 8 * *slot as usize;
                l.defer_write(dest as *mut u8, crate::queue::Written::Mapped(from), 8);
                let evicted = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).insert(dest, post.clone(), from);
                drop(evicted);
                continue;
            }
            let Some(copy) = crate::shadow::find(dest, 8).filter(|c| c.left(dest) >= 8 && !c.owned() && !c.uploaded())
            else {
                C[C_POST_NO_COPY].fetch_add(1, Ordering::Relaxed);
                continue;
            };
            copy.refresh(l, dest, 8, Ask::sized(Who::RtRange, 8));
            copy.gpu_writes(l, dest, 8);
            // SAFETY: an open list; both buffers live while the list holds them (the copy is
            // kept by its refresh).
            unsafe { l.list.CopyBufferRegion(&copy.buffer, copy.offset(dest), post.resource(), 8 * u64::from(*slot), 8) };
            C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Thread groups a pass of ours dispatches at most in x; its threads step by the threads
/// dispatched (D3D12's limit is 65535).
const MOST_GROUPS: u32 = 65535;

/// The instance counts the title asked top-level sizes for ([`prebuild`]): the host's size to
/// the largest count answered with it. The title sizes a top level's memory once, by a
/// prebuild of its capacity (`xmem_bvh_tlas_prebuild`), and builds any count up to that there.
static TOP_ASKS: Mutex<BTreeMap<u64, u32>> = Mutex::new(BTreeMap::new());

fn top_asks() -> std::sync::MutexGuard<'static, BTreeMap<u64, u32>> {
    TOP_ASKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The top levels' instance arrays by the structure's name, from its first build until the
/// title gives the memory at that name back ([`arrays_end`]). Taken with no other lock of this
/// module held but the pool's inside it.
static ARRAYS: Mutex<BTreeMap<u64, Arc<Range>>> = Mutex::new(BTreeMap::new());

fn arrays() -> std::sync::MutexGuard<'static, BTreeMap<u64, Arc<Range>>> {
    ARRAYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title gives `len` bytes of structure memory at `at` back: the instance arrays of the
/// top levels named there go (a list or record that holds one keeps it until it is reset or
/// replaced).
fn arrays_end(at: u64, len: u64) {
    let ended: Vec<Arc<Range>> = {
        let mut a = arrays();
        let names: Vec<u64> = a.range(at..at + len.max(1)).map(|(&n, _)| n).collect();
        names.into_iter().filter_map(|n| a.remove(&n)).collect()
    };
    drop(ended);
}

/// The range of top-level `job`'s instance array: one for the structure's name, at one place
/// from its first build on. The structure is built in place at its name, so a list recorded
/// before a build and run after it traces the new structure: the array it bound when it was
/// recorded ([`structure`]) must be the one that build writes, in the same list order. So the
/// array is made for every count the title can build there: the largest count it asked a
/// top-level size for that fits the range it gave the structure ([`TOP_ASKS`]: its capacity),
/// and no less than this build's. A build of more instances than the array holds gets a new
/// one at another place (counted: must be 0; a list recorded before then reads the old one,
/// which is short of the new structure's instances). `None` when the pool has no room
/// (counted): the top level gets no host structure.
fn instance_array(job: &Job) -> Option<Arc<Range>> {
    let len = u64::from(job.count) * 4;
    if let Some(r) = arrays().get(&job.dest).filter(|r| r.len >= len) {
        return Some(r.clone());
    }
    // (the title's arena entries take a lock of its own: with none of ours held)
    let given = range_at(job.dest).map_or(0, |r| r.1);
    let most = top_asks().range(..=given).map(|(_, &count)| count).max().unwrap_or(0);
    let made = allocate(u64::from(most.max(job.count)) * 4, 0, true);
    match &made {
        Some(r) => {
            if arrays().insert(job.dest, r.clone()).is_some() {
                POS[X_ARRAYS_MOVED].fetch_add(1, Ordering::Relaxed);
            }
        }
        None => {
            map().as_mut().and_then(|m| gone(m, job.dest));
        }
    }
    made
}

/// Records [`TRIANGLES`] for each bottom level of `writes` (its job in `jobs`, its range):
/// one dispatch a geometry, from the geometry descriptions as the build takes them (the
/// decoded indices and positions in place of the console's formats). Callers batch-hold the
/// ranges once per `record_jobs` call instead of boxing each range individually.
fn write_copies(copies: &Copies, l: &HostList, jobs: &[Job], writes: &[(usize, &Arc<Range>)]) {
    l.used_pipeline("[layer: position copies]");
    crate::cardzones::own(l, "layer: position copies for the builds");
    copies.triangles.bind(l);
    let align = |a: u64| (a & !15, (a & 15) as u32);
    let mut total_triangles = 0u64;
    for &(k, range) in writes {
        let job = &jobs[k];
        let geometries = job.geometries.len() as u32;
        let mut first = 0u32;
        for (g, d) in job.geometries.iter().enumerate() {
            let triangles = triangles_of(d);
            // SAFETY: triangle descriptions (`geometry` makes only those).
            let t = unsafe { d.Anonymous.Triangles };
            let index_size = match t.IndexFormat {
                DXGI_FORMAT_R16_UINT => 2,
                DXGI_FORMAT_R32_UINT => 4,
                _ => 0,
            };
            // (a view nothing reads, where a geometry has no such buffer: the vertices', or the
            // pool's)
            let any = if t.VertexBuffer.StartAddress != 0 { t.VertexBuffer.StartAddress } else { copies.gpu };
            let (vb, vbias) = align(any);
            let (ib, ibias) = align(if index_size != 0 && t.IndexBuffer != 0 { t.IndexBuffer } else { any });
            let (tf, tbias) = align(if t.Transform3x4 != 0 { t.Transform3x4 } else { any });
            let groups = triangles.div_ceil(64).clamp(1, MOST_GROUPS);
            let constants = [
                triangles,
                first,
                g as u32,
                geometries,
                t.VertexFormat.0 as u32,
                t.VertexBuffer.StrideInBytes as u32,
                t.VertexCount,
                vbias,
                index_size,
                ibias,
                u32::from(t.Transform3x4 != 0),
                tbias,
                groups * 64,
                0,
                0,
                0,
            ];
            // SAFETY: an open list; the inputs live while the list holds them (their copies, the
            // call's decode buffer), the pool as long as the process.
            unsafe {
                l.list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
                l.list.SetComputeRootShaderResourceView(1, vb);
                l.list.SetComputeRootShaderResourceView(2, ib);
                l.list.SetComputeRootShaderResourceView(3, tf);
                l.list.SetComputeRootUnorderedAccessView(4, copies.gpu + range.at);
                l.list.Dispatch(groups, 1, 1);
            }
            first += triangles;
        }
        total_triangles += u64::from(first);
    }
    POS[X_WRITTEN].fetch_add(writes.len() as u64, Ordering::Relaxed);
    POS[X_TRIANGLES].fetch_add(total_triangles, Ordering::Relaxed);
}

/// Counts (diagnostics) the instances of a top-level build (`described`, as the call read them)
/// whose bottom level has a copy, and those whose bottom level has a host structure without
/// one, by the instance pass's table of (title, host) pairs and the copies' offsets beside it;
/// and those that name no host structure at an address whose structure ended with its memory
/// ([`ENDED`]).
#[cfg(feature = "diagnostics")]
fn count_instances(described: &[[u32; 16]], table: &[u64], offsets: &[u32]) {
    let (mut with, mut without) = (0u64, 0u64);
    let mut unnamed: Vec<u64> = Vec::new();
    for d in described {
        let bottom = u64::from(d[14]) | u64::from(d[15]) << 32;
        if bottom == 0 {
            continue;
        }
        // (the table's title addresses are sorted, as the pass searches them)
        let (mut lo, mut hi) = (0, offsets.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if table[2 * mid] < bottom {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < offsets.len() && table[2 * lo] == bottom {
            if offsets[lo] != NONE {
                with += 1;
            } else {
                without += 1;
            }
        } else {
            unnamed.push(bottom);
        }
    }
    POS[X_WITH].fetch_add(with, Ordering::Relaxed);
    POS[X_WITHOUT].fetch_add(without, Ordering::Relaxed);
    if !unnamed.is_empty() {
        let n = self::with(&ENDED, |e| unnamed.iter().filter(|a| e.contains_key(a)).count());
        C[C_NAMED_ENDED].fetch_add(n as u64, Ordering::Relaxed);
    }
}

#[inline]
fn ranges_overlap((a0, a1): (u64, u64), (b0, b1): (u64, u64)) -> bool {
    a0 < b1 && b0 < a1
}

/// Returns `true` when the next acceleration-structure build in a batch overlaps any scratch or
/// destination interval written since the previous UAV barrier, resetting the active sets to this
/// build so callers emit a `uav_barrier()` before recording it.
fn batch_needs_barrier(
    active_scratch: &mut Vec<(u64, u64)>,
    active_dest: &mut Vec<(u64, u64)>,
    scratch: (u64, u64),
    dest: (u64, u64),
) -> bool {
    let overlaps = active_scratch.iter().any(|&r| ranges_overlap(scratch, r))
        || active_dest.iter().any(|&r| ranges_overlap(dest, r));
    if overlaps {
        active_scratch.clear();
        active_dest.clear();
    }
    active_scratch.push(scratch);
    active_dest.push(dest);
    overlaps
}

/// Checks whether an existing structure `(top, updatable, build_flags, geom_sig)` can legally be
/// updated in place with `PERFORM_UPDATE` (`flags` and `geom_sig`).
///
/// D3D12 and Vulkan (`VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR`, including
/// `VUID-vkCmdBuildAccelerationStructuresKHR-primitiveCount-03769`) require the non-update build
/// flags, level, geometry count/types/flags/formats/counts, transform presence, and primitive or
/// instance counts to match the original build. An update of an `ALLOW_COMPACTION` structure may
/// omit `ALLOW_COMPACTION` (keeping its original compactability via `compactable_after_build`)
/// without forcing a full rebuild; adding `ALLOW_COMPACTION` to a structure built without it is
/// still rejected.
#[inline]
fn update_compatible(existing: (bool, bool, u32, u64), top: bool, flags: u32, geom_sig: u64) -> bool {
    let req = flags & !PERFORM_UPDATE;
    let flags_ok = (existing.2 & !ALLOW_COMPACTION) == (req & !ALLOW_COMPACTION)
        && (req & ALLOW_COMPACTION == 0 || existing.2 & ALLOW_COMPACTION != 0);
    existing.0 == top && existing.1 && flags_ok && existing.3 == geom_sig
}

/// The structure each of `jobs` updates in place, from map `m` before the call records them:
/// the one at an update's destination that takes it ([`update_compatible`]). `None` for a full
/// build, and for a job whose destination an earlier job of the call builds again (that one's
/// structure is not made yet).
fn standing<'a>(
    m: Option<&'a BTreeMap<u64, Structure>>,
    jobs: &[Job],
    index: usize,
) -> Option<&'a Structure> {
    let j = jobs.get(index)?;
    if j.flags & PERFORM_UPDATE == 0 || jobs[..index].iter().any(|earlier| earlier.dest == j.dest) {
        return None;
    }
    let s = m?.get(&j.dest)?;
    let sig = j
        .geom_sig
        .unwrap_or_else(|| geom_signature_with_transforms(j.top, j.count, &j.geometries, &j.transforms));
    update_compatible((s.top, s.updatable, s.build_flags, s.geom_sig), j.top, j.flags, sig).then_some(s)
}

/// Whether a build with `flags` writes its compacted size (D3D12 post-build information) into
/// a qword of the call's [`PostBuild`]: built with `ALLOW_COMPACTION`, and, for an update
/// (`standing`: whether the structure it updates may still be compacted), only while that
/// structure may be compacted, whose copy reads its newest size ([`Structure::compacted_size`]),
/// or where the title asks. A compacted structure the title updates every frame asks for
/// nothing: each size it wrote was a query and a copy on the card for no reader.
fn takes_size(flags: u32, standing: Option<bool>, asked: bool) -> bool {
    flags & ALLOW_COMPACTION != 0 && (standing.unwrap_or(true) || asked)
}

/// Stable signature of an RT structure's geometry/instance layout for validating in-place
/// `PERFORM_UPDATE` compatibility. Accounts for pending `transforms` not yet written into
/// `geometries[i].Anonymous.Triangles.Transform3x4` so signatures match before and after
/// [`place_transforms`].
fn geom_signature_with_transforms(
    top: bool,
    count: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    transforms: &[(usize, u64, [u32; 12])],
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    top.hash(&mut h);
    count.hash(&mut h);
    if !top {
        geometries.len().hash(&mut h);
        for (i, d) in geometries.iter().enumerate() {
            d.Type.0.hash(&mut h);
            d.Flags.0.hash(&mut h);
            if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
                // SAFETY: `d.Type` is `D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES`.
                let t = unsafe { d.Anonymous.Triangles };
                t.VertexFormat.0.hash(&mut h);
                t.VertexCount.hash(&mut h);
                t.IndexFormat.0.hash(&mut h);
                t.IndexCount.hash(&mut h);
                let has_transform = t.Transform3x4 != 0 || transforms.binary_search_by_key(&i, |x| x.0).is_ok();
                has_transform.hash(&mut h);
            } else if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS {
                // SAFETY: `d.Type` is `D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS`.
                let a = unsafe { d.Anonymous.AABBs };
                a.AABBCount.hash(&mut h);
            }
        }
    }
    h.finish()
}

#[cfg(test)]
fn geom_signature(top: bool, count: u32, geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> u64 {
    geom_signature_with_transforms(top, count, geometries, &[])
}

/// Records the wait `wait` on one side of a structure copy, under Wine only.
/// vkd3d-proton turns the UAV barriers around the copy into a barrier on the
/// build and trace stages. The Vulkan spec allows that, but on NVIDIA's
/// driver it did not hold the copy back: loads that compact many structures
/// faulted the card (an MMU fault at an address never mapped) until a barrier
/// named the copy stage. On Windows the UAV barriers are enough, and nothing
/// is recorded.
fn structure_copy_wait(l: &HostList, wait: crate::barriers::Wait) {
    if crate::host::on_wine() {
        crate::barriers::wait(l, wait);
    }
}

fn uav_barrier_for(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
            }),
        },
    }
}

#[inline]
fn push_unique_uav(
    barriers: &mut Vec<D3D12_RESOURCE_BARRIER>,
    seen: &mut crate::host::FastSet<usize>,
    resource: &ID3D12Resource,
) {
    if seen.insert(resource.as_raw() as usize) {
        barriers.push(uav_barrier_for(resource));
    }
}

/// Deduplicated resources that need a UAV barrier ahead of
/// `CopyRaytracingAccelerationStructure` and its accompanying positions-pool
/// copy dispatch in [`copied`]: always `from`, `dest` when distinct from `from`
/// (ordering against prior reads/writes to a reused destination buffer on the
/// same list), and `pool` when the positions copy dispatch runs (RAW/WAR on
/// `ready.copies.pool`).
fn pre_copy_uav_targets<T: Copy + Eq>(from: T, dest: T, pool: Option<T>) -> ([T; 3], usize) {
    let mut out = [from; 3];
    let mut len = 1;
    if dest != from {
        out[len] = dest;
        len += 1;
    }
    if let Some(p) = pool
        && !out[..len].contains(&p)
    {
        out[len] = p;
        len += 1;
    }
    (out, len)
}

// ---- our passes ----

/// A compute pass of ours.
struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

impl Pass {
    fn bind(&self, l: &HostList) {
        // SAFETY: an open list; the objects live as long as the process.
        unsafe {
            l.list.SetComputeRootSignature(&self.root);
            l.list.SetPipelineState(&self.pso);
        }
    }
}

/// Root parameters: `constants` constants at b0, then root SRVs and UAVs from register 0 each.
struct RootShape {
    constants: u32,
    srvs: u32,
    uavs: u32,
}

const DECODE_ROOT: RootShape = RootShape { constants: 5, srvs: 1, uavs: 1 };
const POSITIONS_ROOT: RootShape = RootShape { constants: 4, srvs: 1, uavs: 1 };
/// [`INSTANCES`]: the copies' offsets beside the table (t2), the instance array (u2).
const INSTANCES_ROOT: RootShape = RootShape { constants: 4, srvs: 3, uavs: 3 };
const TRIANGLES_ROOT: RootShape = RootShape { constants: 16, srvs: 3, uavs: 1 };
const COPY_ROOT: RootShape = RootShape { constants: 4, srvs: 0, uavs: 1 };

const D3DCOMPILE_OPTIMIZATION_LEVEL3: u32 = 1 << 15;

/// One of our passes, `source` compiled for a root signature of `shape`.
fn pass(device: &ID3D12Device, what: &str, source: &str, shape: &RootShape) -> Option<Pass> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if compiled.is_err() {
        let text = errors.map(|e| {
            // SAFETY: the blob's own bytes.
            let b = unsafe { std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()) };
            String::from_utf8_lossy(b).into_owned()
        });
        if crate::host::on_wine() {
            tracing::warn!(
                what,
                errors = text.unwrap_or_default(),
                "host ray tracing: a pass of ours does not compile (under Wine/Proton, install native d3dcompiler_47.dll e.g. via `winetricks d3dcompiler_47`)"
            );
        } else {
            tracing::warn!(what, errors = text.unwrap_or_default(), "host ray tracing: a pass of ours does not compile");
        }
        return None;
    }
    let code = code?;
    let mut params = vec![crate::host::root_param_constants(0, shape.constants)];
    params.extend((0..shape.srvs).map(|r| crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, r)));
    params.extend((0..shape.uavs).map(|r| crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, r)));
    let root = crate::host::root_signature_from_params(device, &params).ok()?;
    // SAFETY: the blob's own bytes; the root signature outlives the call.
    let pso = unsafe {
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
            ..Default::default()
        })
    };
    match pso {
        Ok(pso) => Some(Pass { root, pso }),
        Err(e) => {
            tracing::warn!(what, error = %e, "host ray tracing: a pass of ours has no pipeline");
            None
        }
    }
}

/// The bytes [`DECODE`] writes for `triangles` triangles, on 256 bytes: 12 a pair.
fn decoded_indices(triangles: u32) -> u64 {
    (u64::from(triangles.div_ceil(2)) * 12).next_multiple_of(256)
}

/// The console's packed index buffer (DXGI format 53) as 16-bit
/// indices (R16_UINT, what the title's prebuilds are told; an index is one of the buffer's
/// 16-bit values), in triangle order, one pair of triangles a thread: the pair's six indices are
/// three whole dwords at 12 bytes a pair, so no two threads write one dword (a store to a
/// `RWByteAddressBuffer` is of dwords). The last pair of an odd count has a second triangle of
/// 0 0 0, past the build's index count. At `bias` bytes into t0: a 12-byte header (dword 0 bits
/// 16:0 the block records, dword 1 the triangle dwords), the 16-byte block records, a dword per
/// triangle (corners in bits 6:0, 13:7, 20:14, block in 31:21), then the 16-bit indices; a
/// block's base in indices is its record's dword 0 bit 14 << 16 | dword 1 bits 15:0. A triangle
/// past the triangle dwords is 0 0 0. `swap`: corners 0 and 2 change places (the geometry's
/// stride bit 15).
const DECODE: &str = r"
cbuffer C : register(b0) { uint triangles; uint swap; uint bias; uint vertex_count; uint ib_bytes; };
ByteAddressBuffer ib : register(t0);
RWByteAddressBuffer outb : register(u0);
uint u16at(uint o) {
    uint a = bias + o;
    uint w = ib.Load(a & ~3u);
    return (w >> ((a & 2u) * 8u)) & 0xFFFFu;
}
uint3 corners(uint t, uint first, uint words, uint blocks, uint at) {
    if (t >= triangles || t >= words) return uint3(0u, 0u, 0u);
    uint tri = ib.Load(bias + first + 4u * t);
    uint id = tri >> 21;
    if (id >= blocks) return uint3(0u, 0u, 0u);
    uint2 rec = ib.Load2(bias + 12u + 16u * id);
    uint base = (((rec.x >> 14) & 1u) << 16) | (rec.y & 0xFFFFu);
    uint c0 = tri & 0x7Fu;
    uint c1 = (tri >> 7) & 0x7Fu;
    uint c2 = (tri >> 14) & 0x7Fu;
    if (swap != 0u) { uint c = c0; c0 = c2; c2 = c; }
    uint max_c = max(c0, max(c1, c2));
    uint max_off = 2u * (base + max_c);
    uint stream_bytes = ib_bytes - at;
    if (stream_bytes < 4u || (max_off & ~3u) > stream_bytes - 4u) return uint3(0u, 0u, 0u);
    uint3 v = uint3(u16at(at + 2u * (base + c0)), u16at(at + 2u * (base + c1)), u16at(at + 2u * (base + c2)));
    if (v.x >= vertex_count || v.y >= vertex_count || v.z >= vertex_count) {
        return uint3(0u, 0u, 0u);
    }
    return v;
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint p = id.x;
    if (2u * p >= triangles) return;
    uint blocks = ib.Load(bias) & 0x1FFFFu;
    uint words = ib.Load(bias + 4u);
    uint first = 12u + 16u * blocks;
    if (vertex_count == 0u || first > ib_bytes || words > ((ib_bytes - first) >> 2)) {
        outb.Store3(12u * p, uint3(0u, 0u, 0u));
        return;
    }
    uint at = first + 4u * words;
    uint3 a = corners(2u * p, first, words, blocks, at);
    uint3 b = corners(2u * p + 1u, first, words, blocks, at);
    outb.Store3(12u * p, uint3(a.x | (a.y << 16), a.z | (b.x << 16), b.y | (b.z << 16)));
}
";

/// Bytes of vertex format 16's header before the vertex buffer ([`POSITIONS`]).
const HEADER: u64 = 32;

/// [`POSITIONS`] on the CPU, for the report: one vertex (dwords `d0`, `d1`) with its geometry's
/// header (8 dwords).
#[cfg(feature = "diagnostics")]
fn quantised(header: &[u32; 8], d0: u32, d1: u32) -> [f64; 3] {
    let q = [d0 >> 8, ((d1 & 0xFFFF) << 8) | (d0 & 0xFF), d1 >> 16];
    let p: [f32; 3] = std::array::from_fn(|i| q[i] as f32 * f32::from_bits(header[4 + i]) + f32::from_bits(header[i]));
    let p = p.map(f64::from);
    match header[3] {
        0 => [p[2], p[1], p[0]],
        1 => [p[1], p[2], p[0]],
        _ => p,
    }
}

/// The console's vertex format 16, a quantised position of 8 bytes, as the console's builder
/// decodes it (`LeafRehydration` block 404), written as R32G32B32_FLOAT
/// for every vertex of a geometry, one vertex a thread. [`HEADER`] bytes before the vertex
/// buffer (at `bias` bytes into t0): the offset (3 floats) and a mode dword, then the scale (3
/// floats) at -16. A vertex is two dwords d0, d1 at the stride's step: a = d0 bits 31:8, b = d1
/// bits 15:0 << 8 | d0 bits 7:0, c = d1 bits 31:16, as unsigned integers;
/// p = (a, b, c) * scale + offset per component. The mode orders p's components as x, y, z:
/// 0 (p2, p1, p0), 1 (p1, p2, p0), any other (p0, p1, p2).
const POSITIONS: &str = r"
cbuffer C : register(b0) { uint vertices; uint stride; uint bias; uint unused; };
ByteAddressBuffer vb : register(t0);
RWByteAddressBuffer outb : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v = id.x;
    if (v >= vertices) return;
    uint4 head = vb.Load4(bias);
    float3 offset = asfloat(head.xyz);
    float3 scale = asfloat(vb.Load3(bias + 16u));
    uint2 d = vb.Load2(bias + 32u + stride * v);
    float3 q = float3(float(d.x >> 8), float(((d.y & 0xFFFFu) << 8) | (d.x & 0xFFu)), float(d.y >> 16));
    float3 p = q * scale + offset;
    float3 o = head.w == 0u ? p.zyx : (head.w == 1u ? p.yzx : p);
    uint3 u = asuint(o);
    uint3 m = u & 0x7FFFFFFFu;
    // Map NaN, +/-Inf, or |coord| > 1e10 (0x501502F9) to quiet NaN (DXR inactive triangle).
    if (m.x > 0x501502F9u || m.y > 0x501502F9u || m.z > 0x501502F9u) {
        u = uint3(0x7FC00000u, 0x7FC00000u, 0x7FC00000u);
    }
    outb.Store3(12u * v, u);
}
";

/// The title's instance descriptions (64 bytes, the bottom level's title address at +56) with
/// that address replaced by its host structure's, found in the table of (title, host) pairs
/// sorted by title address, and with the flags byte (+55) cut to the four D3D12 instance flags
/// (the title's `rt_instance_flags_to_d3d12` can set 0xC0 there, which is no D3D12 flag). An instance whose structure is not there gets mask 0 and no
/// structure (it stays in its place, so instance indices do not move), and is counted.
///
/// Beside the table, a dword an entry (t2), the pool
/// offset of the entry's copy or [`NONE`]; instance i's goes to dword i of the instance array
/// (u2), [`NONE`] for an instance that names no bottom level or one with no host structure.
const INSTANCES: &str = r"
cbuffer C : register(b0) { uint count; uint entries; uint bias; uint unused; };
ByteAddressBuffer src : register(t0);
ByteAddressBuffer table : register(t1);
RWByteAddressBuffer outb : register(u0);
RWByteAddressBuffer misses : register(u1);
ByteAddressBuffer copies : register(t2);
RWByteAddressBuffer arrayb : register(u2);
bool before(uint2 a, uint2 b) { return a.y < b.y || (a.y == b.y && a.x < b.x); }
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= count) return;
    uint at = bias + 64u * i;
    uint4 d0 = src.Load4(at);
    uint4 d1 = src.Load4(at + 16u);
    uint4 d2 = src.Load4(at + 32u);
    uint4 d3 = src.Load4(at + 48u);
    // Of the flags byte only the four D3D12 instance flags: the title's can hold 0xC0.
    d3.y &= 0x0FFFFFFFu;
    uint2 blas = d3.zw;
    uint copy = 4294967295u;
    if (blas.x != 0u || blas.y != 0u) {
        uint lo = 0u;
        uint hi = entries;
        while (lo < hi) {
            uint mid = (lo + hi) / 2u;
            if (before(table.Load2(16u * mid), blas)) lo = mid + 1u; else hi = mid;
        }
        bool found = false;
        if (lo < entries) {
            uint2 k = table.Load2(16u * lo);
            found = k.x == blas.x && k.y == blas.y;
        }
        if (found) {
            d3.zw = table.Load2(16u * lo + 8u);
            copy = copies.Load(4u * lo);
        } else {
            d3.x &= 0x00FFFFFFu;
            d3.zw = uint2(0u, 0u);
            uint was;
            misses.InterlockedAdd(0, 1u, was);
        }
    }
    outb.Store4(64u * i, d0);
    outb.Store4(64u * i + 16u, d1);
    outb.Store4(64u * i + 32u, d2);
    outb.Store4(64u * i + 48u, d3);
    arrayb.Store(4u * i, copy);
}
";

/// A bottom level's copy of its triangles' positions ([`Range`]), one geometry a dispatch,
/// from the inputs its build reads: vertices at `vbias` bytes into t0 (stride, count, the DXGI
/// format the build takes: the decoded format 16 is R32G32B32_FLOAT), indices at `ibias` into
/// t1 (2 or 4 bytes; 0: none, the vertices in threes), the Transform3x4 at `tbias` into t2
/// (when `transform`), into u0 from the range's start. A vertex is decoded as D3D12 reads it:
/// UNORM n / (2^b - 1), SNORM max(n / (2^(b-1) - 1), -1), a two-component format's z 0, a
/// fourth component not read. An index past the vertices reads the last vertex (a root view
/// has no bounds). Thread 0 writes the geometry's dword of the header (and the first
/// geometry's the count, the last's the total); the threads step by `threads`.
const TRIANGLES: &str = r"
cbuffer C : register(b0) {
    uint triangles; uint first; uint geometry; uint geometries;
    uint format; uint stride; uint vertices; uint vbias;
    uint index_size; uint ibias; uint transform; uint tbias;
    uint threads; uint unused0; uint unused1; uint unused2;
};
ByteAddressBuffer vb : register(t0);
ByteAddressBuffer ib : register(t1);
ByteAddressBuffer tf : register(t2);
RWByteAddressBuffer outb : register(u0);
uint byte_at(uint a) { return (vb.Load(a & ~3u) >> ((a & 3u) * 8u)) & 0xFFu; }
uint3 half3_at(uint a) {
    uint2 w = vb.Load2(a & ~3u);
    return (a & 2u) == 0u
        ? uint3(w.x & 0xFFFFu, w.x >> 16u, w.y & 0xFFFFu)
        : uint3(w.x >> 16u, w.y & 0xFFFFu, w.y >> 16u);
}
uint2 half2_at(uint a) {
    if ((a & 2u) == 0u) {
        uint w = vb.Load(a);
        return uint2(w & 0xFFFFu, w >> 16u);
    }
    uint2 w = vb.Load2(a & ~3u);
    return uint2(w.x >> 16u, w.y & 0xFFFFu);
}
uint3 byte3_at(uint a) {
    uint sh = a & 3u;
    if (sh <= 1u) {
        uint w = vb.Load(a & ~3u) >> (sh * 8u);
        return uint3(w & 0xFFu, (w >> 8u) & 0xFFu, (w >> 16u) & 0xFFu);
    }
    return uint3(byte_at(a), byte_at(a + 1u), byte_at(a + 2u));
}
uint2 byte2_at(uint a) {
    uint sh = a & 3u;
    if (sh <= 2u) {
        uint w = vb.Load(a & ~3u) >> (sh * 8u);
        return uint2(w & 0xFFu, (w >> 8u) & 0xFFu);
    }
    return uint2(byte_at(a), byte_at(a + 1u));
}
float unorm16(uint h) { return float(h) / 65535.0; }
float snorm16(uint h) { return max(float(asint(h << 16u) >> 16) / 32767.0, -1.0); }
float unorm8(uint b) { return float(b) / 255.0; }
float snorm8(uint b) { return max(float(asint(b << 24u) >> 24) / 127.0, -1.0); }
float3 vertex(uint v) {
    uint a = vbias + stride * min(v, vertices - 1u);
    if (format == 6u) return asfloat(vb.Load3(a));
    if (format == 10u) return f16tof32(half3_at(a));
    if (format == 34u) return float3(f16tof32(half2_at(a)), 0.0);
    if (format == 13u) { uint3 h = half3_at(a); return float3(snorm16(h.x), snorm16(h.y), snorm16(h.z)); }
    if (format == 37u) { uint2 h = half2_at(a); return float3(snorm16(h.x), snorm16(h.y), 0.0); }
    if (format == 11u) { uint3 h = half3_at(a); return float3(unorm16(h.x), unorm16(h.y), unorm16(h.z)); }
    if (format == 35u) { uint2 h = half2_at(a); return float3(unorm16(h.x), unorm16(h.y), 0.0); }
    if (format == 24u) {
        uint w = vb.Load(a);
        return float3(float(w & 0x3FFu), float((w >> 10) & 0x3FFu), float((w >> 20) & 0x3FFu)) / 1023.0;
    }
    if (format == 28u) { uint3 b = byte3_at(a); return float3(unorm8(b.x), unorm8(b.y), unorm8(b.z)); }
    if (format == 31u) { uint3 b = byte3_at(a); return float3(snorm8(b.x), snorm8(b.y), snorm8(b.z)); }
    if (format == 49u) { uint2 b = byte2_at(a); return float3(unorm8(b.x), unorm8(b.y), 0.0); }
    if (format == 51u) { uint2 b = byte2_at(a); return float3(snorm8(b.x), snorm8(b.y), 0.0); }
    return float3(0.0, 0.0, 0.0);
}
uint3 indices_of(uint t) {
    if (index_size == 0u) return uint3(3u * t, 3u * t + 1u, 3u * t + 2u);
    if (index_size == 2u) {
        uint a = ibias + 6u * t;
        uint2 w = ib.Load2(a & ~3u);
        return (a & 2u) == 0u
            ? uint3(w.x & 0xFFFFu, w.x >> 16u, w.y & 0xFFFFu)
            : uint3(w.x >> 16u, w.y & 0xFFFFu, w.y >> 16u);
    }
    return ib.Load3(ibias + 12u * t);
}
float3 placed(float3 p, float4 r0, float4 r1, float4 r2) {
    if (transform == 0u) return p;
    return float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x == 0u) {
        if (geometry == 0u) outb.Store(0u, geometries);
        outb.Store(4u + 4u * geometry, first);
        if (geometry + 1u == geometries) outb.Store(8u + 4u * geometry, first + triangles);
    }
    float4 r0 = float4(0.0, 0.0, 0.0, 0.0);
    float4 r1 = float4(0.0, 0.0, 0.0, 0.0);
    float4 r2 = float4(0.0, 0.0, 0.0, 0.0);
    if (transform != 0u && id.x < triangles) {
        r0 = asfloat(tf.Load4(tbias));
        r1 = asfloat(tf.Load4(tbias + 16u));
        r2 = asfloat(tf.Load4(tbias + 32u));
    }
    uint area = 4u * (geometries + 2u);
    for (uint t = id.x; t < triangles; t += threads) {
        uint3 idx = indices_of(t);
        float3 p0 = placed(vertex(idx.x), r0, r1, r2);
        float3 p1 = placed(vertex(idx.y), r0, r1, r2);
        float3 p2 = placed(vertex(idx.z), r0, r1, r2);
        uint at = area + 36u * (first + t);
        outb.Store3(at, asuint(p0));
        outb.Store3(at + 12u, asuint(p1));
        outb.Store3(at + 24u, asuint(p2));
    }
}
";

/// A range of the pool copied to another: `quads` 16-byte units from byte `source` to byte
/// `dest` of u0 (both 16-byte aligned by [`allocate`]), the threads stepping by `threads`.
///
/// Uses `RWStructuredBuffer<uint4>` instead of `RWByteAddressBuffer::Load4`: Wine's builtin
/// `d3dcompiler_47` (vkd3d-shader) does not implement `Load4` on `RWByteAddressBuffer`,
/// while `RWStructuredBuffer<uint4>` compiles cleanly on both FXC and vkd3d-shader and
/// performs 128-bit vectorized loads/stores.
const COPY: &str = r"
cbuffer C : register(b0) { uint source; uint dest; uint quads; uint threads; };
RWStructuredBuffer<uint4> pool : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint s = source >> 4;
    uint d = dest >> 4;
    for (uint q = id.x; q < quads; q += threads) {
        pool[d + q] = pool[s + q];
    }
}
";

// ---- what the report says of the structures the committed hits' samples name ----

/// A bottom level's geometry as the host built it.
#[cfg(feature = "diagnostics")]
#[derive(Clone)]
struct Geometry {
    vertex_format: u32,
    stride: u64,
    vertices: u32,
    /// The host's (a packed buffer: R16 after the decode).
    index_format: u32,
    indices: u32,
    transform: bool,
    /// From the title's packed format 53, decoded.
    packed: bool,
    /// From the title's quantised vertex format 16, decoded.
    quantised: bool,
    opaque: bool,
    source: Source,
}

/// Where a geometry's triangles are in title memory, as its build named them: what the report
/// needs to read one triangle again.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
struct Source {
    vertices_at: u64,
    indices_at: u64,
    /// 0: none.
    transform_at: u64,
    /// The low 15 bits, as the build masks it (bit 15 is `swap`).
    stride: u64,
    vertex_format: u32,
    /// The title's: 0 none, 57 R16, 42 R32, 53 packed.
    index_format: u32,
    /// Packed indices: corners 0 and 2 change places.
    swap: bool,
    vertices: u32,
    indices: u32,
}

/// How a bottom level's host structure was last made, and its geometries.
#[cfg(feature = "diagnostics")]
struct Made {
    how: String,
    geometries: Vec<Geometry>,
}

#[cfg(feature = "diagnostics")]
static MADE: Mutex<Option<HashMap<u64, Made>>> = Mutex::new(None);
/// Title addresses whose structure ended with its memory ([`released`]) and where none was
/// made since ([`put`]): an instance that names one ([`count_instances`]) is the title naming a
/// prebuilt structure after its resource's memory was taken back.
#[cfg(feature = "diagnostics")]
static ENDED: Mutex<Option<HashMap<u64, ()>>> = Mutex::new(None);
/// Top levels by title address: the instance descriptions as each of their last
/// [`KEPT_BUILDS`] builds read them, the last first. A top level is built every frame from
/// another instance list, so a sample's instance is looked for by its ID among these. The
/// samples are the first lanes after the report before cleared them, so their build is a
/// whole report interval back: about 65 frames in one run (a report every 5 s at 13 frames a
/// second), one build of a top level a frame.
#[cfg(feature = "diagnostics")]
static TOPS: Mutex<Option<HashMap<u64, std::collections::VecDeque<Arc<Vec<[u32; 16]>>>>>> = Mutex::new(None);
#[cfg(feature = "diagnostics")]
const KEPT_BUILDS: usize = 192;
/// The top level last bound to each (program, structure view).
#[cfg(feature = "diagnostics")]
static BOUND_TOPS: Mutex<Option<HashMap<(usize, u32), u64>>> = Mutex::new(None);

/// Opaque bits of rehydrated leaves, by [`leaf_flags`]:
/// structures read, their leaves, leaves whose opaque bit is set, leaves opaque whose geometry
/// is not, leaves not opaque whose geometry is, leaves naming a geometry past the call's,
/// structures not readable, structures whose leaf arrays lie in a buffer the card owns.
#[cfg(feature = "diagnostics")]
const L_STRUCTURES: usize = 0;
#[cfg(feature = "diagnostics")]
const L_LEAVES: usize = 1;
#[cfg(feature = "diagnostics")]
const L_OPAQUE: usize = 2;
#[cfg(feature = "diagnostics")]
const L_LEAF_ONLY: usize = 3;
#[cfg(feature = "diagnostics")]
const L_GEOMETRY_ONLY: usize = 4;
#[cfg(feature = "diagnostics")]
const L_NO_GEOMETRY: usize = 5;
#[cfg(feature = "diagnostics")]
const L_UNREADABLE: usize = 6;
#[cfg(feature = "diagnostics")]
const L_TAKEN: usize = 7;
/// [`L_STRUCTURES`].. since the last report (the report takes them) and since the start.
#[cfg(feature = "diagnostics")]
static LEAVES: [[AtomicU64; 8]; 2] = [const { [const { AtomicU64::new(0) }; 8] }; 2];
/// One line for each of the first [`MISMATCHED_KEPT`] structures with a leaf whose opaque bit
/// differs from its geometry's flag, and how many of them the report has said.
#[cfg(feature = "diagnostics")]
static MISMATCHED: Mutex<(Vec<String>, usize)> = Mutex::new((Vec::new(), 0));
#[cfg(feature = "diagnostics")]
const MISMATCHED_KEPT: usize = 8;
/// A leaf count above this is taken as a header misread.
#[cfg(feature = "diagnostics")]
const MOST_LEAVES: u32 = 1 << 22;

/// Counts the opaque bits of the leaves of the dehydrated source of the rehydrate description
/// at `desc` (the `i`th of its call; `cpu` the call's array of header CPU addresses, or 0)
/// against `job`'s geometries' flags as the host build takes them (`D3D12_RAYTRACING_GEOMETRY_
/// FLAG_OPAQUE`, [`geometry`]). The console's `LeafRehydration` stores each leaf's flags byte
/// as its node's flags, and its bit 0 is the node's opaque bit.
/// Where the DLL's Rehydrate takes them: the header at
/// `cpu[i]`, else at the source (desc +0x20); its +0xC the leaf count, its +0x34 the offset of
/// the leaf arrays from the source. Leaves in groups of 2048: group g's arrays at source +
/// [+0x34] + g * 0x20000, for n leaves: the geometry index (24 bits) of leaf l at 3l, its
/// flags byte at 3n + l. Read with [`peek`]'s reader: the report's reads, not the layer's.
#[cfg(feature = "diagnostics")]
fn leaf_flags(job: &Job, desc: u64, cpu: u64, i: u64) {
    let add = |k: usize, v: u64| {
        for c in &LEAVES {
            c[k].fetch_add(v, Ordering::Relaxed);
        }
    };
    let taken = |at: u64, len: usize| crate::regions::touches_taken(at as usize, len);
    let geometry_opaque: Vec<bool> = job.geometries.iter().map(|g| g.Flags.0 & 1 != 0).collect();
    let source = peek::<u64>(desc + 0x20).unwrap_or(0);
    let header = if cpu != 0 { peek::<u64>(cpu + 8 * i).unwrap_or(0) } else { source };
    if header != 0 && taken(header, 0x38) {
        add(L_TAKEN, 1);
        return;
    }
    let Some(h) = peek::<[u32; 14]>(header) else {
        add(L_UNREADABLE, 1);
        return;
    };
    let (leaves, base) = (h[3], h[13]);
    if source == 0 || leaves > MOST_LEAVES {
        add(L_UNREADABLE, 1);
        return;
    }
    let mut bytes = Vec::new();
    let (mut opaque, mut leaf_only, mut geometry_only, mut none) = (0u64, 0u64, 0u64, 0u64);
    for g in 0..leaves.div_ceil(2048) {
        let n = (leaves - g * 2048).min(2048) as usize;
        let at = source + u64::from(base) + u64::from(g) * 0x20000;
        if taken(at, 4 * n) {
            add(L_TAKEN, 1);
            return;
        }
        bytes.resize(4 * n, 0);
        if !crate::host::read_title(at as *const u8, &mut bytes) {
            add(L_UNREADABLE, 1);
            return;
        }
        for l in 0..n {
            let geometry = u32::from_le_bytes([bytes[3 * l], bytes[3 * l + 1], bytes[3 * l + 2], 0]);
            let leaf = bytes[3 * n + l] & 1 != 0;
            opaque += u64::from(leaf);
            match geometry_opaque.get(geometry as usize) {
                None => none += 1,
                Some(&g) if g != leaf => {
                    if leaf {
                        leaf_only += 1;
                    } else {
                        geometry_only += 1;
                    }
                }
                Some(_) => {}
            }
        }
    }
    add(L_STRUCTURES, 1);
    add(L_LEAVES, u64::from(leaves));
    add(L_OPAQUE, opaque);
    add(L_LEAF_ONLY, leaf_only);
    add(L_GEOMETRY_ONLY, geometry_only);
    add(L_NO_GEOMETRY, none);
    if leaf_only + geometry_only > 0 {
        let mut m = MISMATCHED.lock().unwrap_or_else(|e| e.into_inner());
        if m.0.len() < MISMATCHED_KEPT {
            m.0.push(format!(
                "    structure {:#x}: {} geometries ({} opaque), {leaves} leaves ({opaque} opaque), {} differ from their \
                 geometry's flag: {leaf_only} leaf opaque and geometry not, {geometry_only} geometry opaque and leaf \
                 not; {none} name no geometry",
                job.dest,
                geometry_opaque.len(),
                geometry_opaque.iter().filter(|&&o| o).count(),
                leaf_only + geometry_only,
            ));
        }
    }
}

/// `f` on one of the maps above (taken after [`map`]'s lock where both are held).
#[cfg(feature = "diagnostics")]
fn with<K, V, R>(m: &Mutex<Option<HashMap<K, V>>>, f: impl FnOnce(&mut HashMap<K, V>) -> R) -> R {
    f(m.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

/// The samples of the committed hits of site `n` (ordinal, a site with a candidate body; `k`
/// its view's place in program `program`, `label` its name in the report) as report lines,
/// from the counts buffer's mapping `counts` (whose sample count it clears). Under each hit:
/// the instance it names, found by its ID among the kept top-level builds ([`find`]), and its
/// triangle checked against title memory ([`check`]); then what the layer knows of each
/// instance found.
#[cfg(feature = "diagnostics")]
fn samples(counts: *mut u32, program: usize, hash: u64, n: usize, k: usize, label: &str) -> Vec<String> {
    use larp_shader::emit::sites::{SAMPLE_DWORDS, SAMPLE_SITES, SAMPLES_AT, SAMPLES_KEPT, SITE_SAMPLES};
    if n as u32 >= SAMPLE_SITES {
        return Vec::new();
    }
    let area = (SAMPLES_AT + n as u32 * SITE_SAMPLES) as usize;
    // SAFETY: the mapping holds COUNT_DWORDS dwords, the site's area among them.
    let dword = |i: usize| unsafe { counts.add(i).read_volatile() };
    let f = |w: u32| f32::from_bits(w);
    let bound = with(&BOUND_TOPS, |m| m.get(&(program, k as u32)).copied());
    let mut lines = Vec::new();
    // The instances found, with the geometry the sample names.
    let mut named: Vec<(Found, u32)> = Vec::new();
    let first = area + 1;
    let seen = dword(area);
    let records = seen.min(SAMPLES_KEPT) as usize;
    if seen > 0 {
        lines.push(format!("    {hash:016x} {label}, committed hit: {seen} lanes, the first {records}:"));
    }
    for r in 0..records {
        let w: Vec<u32> = (0..SAMPLE_DWORDS as usize).map(|i| dword(first + r * SAMPLE_DWORDS as usize + i)).collect();
        lines.push(format!(
            "      origin ({}, {}, {}) direction ({}, {}, {}) t min {} t max {}; query: t {} instance index {} ID {} \
             geometry {} primitive {} {} face",
            f(w[0]),
            f(w[1]),
            f(w[2]),
            f(w[3]),
            f(w[4]),
            f(w[5]),
            f(w[6]),
            f(w[7]),
            f(w[8]),
            w[9],
            w[10],
            w[11],
            w[12],
            if w[13] != 0 { "front" } else { "back" }
        ));
        let (index, id, geometry) = (w[9], w[10], w[11]);
        let Some(found) = find(bound, index, id) else {
            lines.push(format!("        instance index {index} ID {id}: no kept build of a top level has that ID at that index"));
            continue;
        };
        lines.push(format!("        instance index {index} ID {id}: {}; {}", found.at(), check(&found, &w)));
        if !named.iter().any(|(n, g)| n.top == found.top && n.back == found.back && n.index == index && *g == geometry) {
            named.push((found, geometry));
        }
    }
    // (a count of 0 again: the next lanes are kept)
    // SAFETY: as above.
    unsafe { counts.add(area).write_volatile(0) };
    if named.is_empty() {
        return lines;
    }
    lines.push(match bound {
        Some(top) => format!("      top level last bound to this view: {top:#x}"),
        None => "      (no top level bound to this site's view is known)".to_owned(),
    });
    for (found, geometry) in named {
        let d = found.d;
        let bottom = u64::from(d[14]) | u64::from(d[15]) << 32;
        let rows: Vec<String> = (0..3)
            .map(|r| format!("({}, {}, {}, {})", f(d[4 * r]), f(d[4 * r + 1]), f(d[4 * r + 2]), f(d[4 * r + 3])))
            .collect();
        lines.push(format!(
            "      instance {} ({}): transform {}; ID {} mask {:#x} contribution {} flags {:#x}; bottom level {bottom:#x}",
            found.index,
            found.at(),
            rows.join(" "),
            d[12] & 0xFF_FFFF,
            d[12] >> 24,
            d[13] & 0xFF_FFFF,
            d[13] >> 24,
        ));
        let Some(m) = with(&MADE, |m| m.get(&bottom).map(|m| (m.how.clone(), m.geometries.clone()))) else {
            lines.push("        bottom level: no host structure is known at that address".to_owned());
            continue;
        };
        let m = Made { how: m.0, geometries: m.1 };
        let g = match m.geometries.get(geometry as usize) {
            Some(g) => format!(
                "geometry {geometry}: vertex format {}{} stride {} vertices {}, index format {}{} indices {}, {}, {}; in \
                 title memory: vertices at {:#x}, indices at {:#x} (format {}{}), transform {}",
                g.vertex_format,
                if g.quantised { " (decoded from the quantised format 16)" } else { "" },
                g.stride,
                g.vertices,
                g.index_format,
                if g.packed { " (decoded from the packed format)" } else { "" },
                g.indices,
                if g.transform { "a Transform3x4" } else { "no transform" },
                if g.opaque { "opaque" } else { "not opaque" },
                g.source.vertices_at,
                g.source.indices_at,
                g.source.index_format,
                if g.source.swap { ", corners 0 and 2 swapped" } else { "" },
                if g.source.transform_at != 0 { format!("at {:#x}", g.source.transform_at) } else { "none".to_owned() },
            ),
            None => format!("geometry {geometry}: not among them"),
        };
        lines.push(format!("        bottom level: {}, {} geometries; {g}", m.how, m.geometries.len()));
    }
    lines
}

/// A sample's instance as a kept top-level build describes it.
#[cfg(feature = "diagnostics")]
struct Found {
    top: u64,
    /// Builds before the top level's last (0: the last).
    back: usize,
    /// Of the top level's kept builds, those with the sample's ID at that index.
    with_id: usize,
    /// Those all describe the instance alike, so which of them the sample saw does not matter.
    alike: bool,
    kept: usize,
    index: u32,
    /// The top level is the one last bound to the sample's view.
    bound: bool,
    /// The instance's description as that build read it.
    d: [u32; 16],
}

#[cfg(feature = "diagnostics")]
impl Found {
    /// Which build it is, for the report.
    fn at(&self) -> String {
        format!(
            "{} of top level {:#x}{} ({} of its {} kept builds have that ID there{})",
            if self.back == 0 { "the last build".to_owned() } else { format!("{} builds before the last", self.back) },
            self.top,
            if self.bound { "" } else { ", not the one last bound to this view" },
            self.with_id,
            self.kept,
            if self.with_id < 2 {
                ""
            } else if self.alike {
                ", all with the same description"
            } else {
                ", not all with the same description"
            },
        )
    }
}

/// The latest kept build with instance ID `id` at instance index `index`: among the builds of
/// the top level last bound to the view (`bound`) first, then among the other top levels'.
#[cfg(feature = "diagnostics")]
fn find(bound: Option<u64>, index: u32, id: u32) -> Option<Found> {
    with(&TOPS, |m| {
        let mut others: Vec<u64> = m.keys().copied().filter(|&t| Some(t) != bound).collect();
        others.sort_unstable();
        bound.into_iter().chain(others).find_map(|top| {
            let builds = m.get(&top)?;
            let at = |b: &Arc<Vec<[u32; 16]>>| b.get(index as usize).filter(|d| d[12] & 0xFF_FFFF == id).copied();
            let (back, d) = builds.iter().enumerate().find_map(|(i, b)| at(b).map(|d| (i, d)))?;
            Some(Found {
                top,
                back,
                with_id: builds.iter().filter(|b| at(*b).is_some()).count(),
                alike: builds.iter().filter_map(at).all(|other| other == d),
                kept: builds.len(),
                index,
                bound: Some(top) == bound,
                d,
            })
        })
    })
}

/// A query hit's triangle (sample record `w`) read from title memory, placed by its geometry's
/// Transform3x4 and by the found instance's transform, and the sample's ray intersected with
/// it on the CPU in double precision, beside the query's t and face. Title memory now is not
/// necessarily what the build read (a structure may have been rebuilt since, or its buffers
/// reused); the bottom level's geometries are those of its last build.
#[cfg(feature = "diagnostics")]
fn check(found: &Found, w: &[u32]) -> String {
    let f = |i: usize| f64::from(f32::from_bits(w[i]));
    let (geometry, primitive) = (w[11], w[12]);
    let bottom = u64::from(found.d[14]) | u64::from(found.d[15]) << 32;
    let source = with(&MADE, |m| m.get(&bottom).map(|m| m.geometries.get(geometry as usize).map(|g| g.source)));
    let source = match source {
        None => return format!("triangle: no host structure is known at the bottom level's address {bottom:#x}"),
        Some(None) => return format!("triangle: geometry {geometry} is not among the bottom level's"),
        Some(Some(s)) => s,
    };
    let (indices, v) = match triangle(&source, primitive) {
        Ok(t) => t,
        Err(e) => return format!("triangle (geometry {geometry} primitive {primitive}): {e}"),
    };
    let instance: [f64; 12] = std::array::from_fn(|i| f64::from(f32::from_bits(found.d[i])));
    let world = v.map(|p| apply(&instance, p));
    let (o, d, t_min, t_max) = ([f(0), f(1), f(2)], [f(3), f(4), f(5)], f(6), f(7));
    let cpu = match intersect(o, d, world) {
        None => "no intersection".to_owned(),
        Some((t, b1, b2, clockwise)) => {
            // D3D12 decides the face in object space: an instance transform that mirrors does
            // not turn it round; the instance flag TRIANGLE_FRONT_COUNTERCLOCKWISE (0x2) does.
            let front = clockwise ^ (det3(&instance) < 0.0) ^ (found.d[13] >> 24 & 2 != 0);
            format!(
                "t {t:.6}{} (barycentrics {b1:.4}, {b2:.4}) {} face",
                if t < t_min || t > t_max { ", outside t min..t max" } else { "" },
                if front { "front" } else { "back" }
            )
        }
    };
    let p = |p: [f64; 3]| format!("({:.4}, {:.4}, {:.4})", p[0], p[1], p[2]);
    format!(
        "triangle (geometry {geometry} primitive {primitive}, indices {} {} {}; world-space vertices from title memory \
         as it holds them now) {} {} {}; CPU: {cpu}; query: t {} {} face",
        indices[0],
        indices[1],
        indices[2],
        p(world[0]),
        p(world[1]),
        p(world[2]),
        f32::from_bits(w[8]),
        if w[13] != 0 { "front" } else { "back" },
    )
}

/// Reads a `T` of title memory for the report, with no count of a read inside a buffer the
/// card owns: the count is of the layer's reads, and this one is the report's.
#[cfg(feature = "diagnostics")]
fn peek<T: Copy + Default>(at: u64) -> Option<T> {
    if at == 0 {
        return None;
    }
    let mut v = T::default();
    // SAFETY: `v` is plain data of that many bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut v).cast::<u8>(), size_of::<T>()) };
    crate::host::read_title(at as *const u8, bytes).then_some(v)
}

/// Triangle `p` of a geometry from title memory: its three indices and its vertices in the
/// bottom level's space (the geometry's Transform3x4 applied), or what failed.
#[cfg(feature = "diagnostics")]
fn triangle(s: &Source, p: u32) -> Result<([u32; 3], [[f64; 3]; 3]), String> {
    let triangles = if s.index_format == 0 { s.vertices / 3 } else { s.indices / 3 };
    if p >= triangles {
        return Err(format!("primitive {p} is past the geometry's {triangles} triangles"));
    }
    let unreadable = |at: u64| format!("indices at {at:#x} not readable");
    let i: [u32; 3] = match s.index_format {
        0 => [3 * p, 3 * p + 1, 3 * p + 2],
        57 => {
            let at = s.indices_at + 6 * u64::from(p);
            peek::<[u16; 3]>(at).ok_or_else(|| unreadable(at))?.map(u32::from)
        }
        42 => {
            let at = s.indices_at + 12 * u64::from(p);
            peek::<[u32; 3]>(at).ok_or_else(|| unreadable(at))?
        }
        53 => packed(s, p)?,
        other => return Err(format!("index format {other} not decoded")),
    };
    if component(s.vertex_format).is_none() {
        return Err(format!("vertex format {} not decoded", s.vertex_format));
    }
    // Format 16: its header, before the vertices ([`POSITIONS`]).
    let header = if s.vertex_format == 16 {
        let at = s.vertices_at.saturating_sub(HEADER);
        Some(peek::<[u32; 8]>(at).ok_or_else(|| format!("the format 16 header at {at:#x} not readable"))?)
    } else {
        None
    };
    let mut v = [[0.0; 3]; 3];
    for (c, &x) in i.iter().enumerate() {
        if x >= s.vertices {
            return Err(format!("indices {i:?}: {x} is past the geometry's {} vertices", s.vertices));
        }
        let at = s.vertices_at + s.stride * u64::from(x);
        let mut b = [0u8; 12];
        if at == 0 || !crate::host::read_title(at as *const u8, &mut b[..vertex_bytes(s.vertex_format) as usize]) {
            return Err(format!("indices {i:?}: vertex {x} at {at:#x} not readable"));
        }
        v[c] = match &header {
            Some(h) => {
                let d = |k: usize| u32::from_le_bytes([b[4 * k], b[4 * k + 1], b[4 * k + 2], b[4 * k + 3]]);
                quantised(h, d(0), d(1))
            }
            None => position(s.vertex_format, &b)
                .ok_or_else(|| format!("vertex format {} not decoded", s.vertex_format))?,
        };
    }
    if s.transform_at != 0 {
        let t = peek::<[f32; 12]>(s.transform_at)
            .ok_or_else(|| format!("the Transform3x4 at {:#x} not readable", s.transform_at))?;
        let m = t.map(f64::from);
        v = v.map(|x| apply(&m, x));
    }
    Ok((i, v))
}

/// Triangle `p` of a packed index buffer (format 53) from title memory, decoded as [`DECODE`]
/// decodes it, with the corner swap.
#[cfg(feature = "diagnostics")]
fn packed(s: &Source, p: u32) -> Result<[u32; 3], String> {
    let ib = s.indices_at;
    let unreadable = |at: u64| format!("packed indices: {at:#x} not readable");
    let [head, words] = peek::<[u32; 2]>(ib).ok_or_else(|| unreadable(ib))?;
    if p >= words {
        return Err(format!(
            "primitive {p} is past the packed buffer's {words} triangle dwords (decoded as 0 0 0, an inactive triangle)"
        ));
    }
    let first = ib + 12 + 16 * u64::from(head & 0x1_FFFF);
    let tri_at = first + 4 * u64::from(p);
    let tri = peek::<u32>(tri_at).ok_or_else(|| unreadable(tri_at))?;
    let record_at = ib + 12 + 16 * u64::from(tri >> 21);
    let record = peek::<[u32; 2]>(record_at).ok_or_else(|| unreadable(record_at))?;
    let base = u64::from((((record[0] >> 14) & 1) << 16) | (record[1] & 0xFFFF));
    let at = first + 4 * u64::from(words);
    let mut c = [tri & 0x7F, (tri >> 7) & 0x7F, (tri >> 14) & 0x7F];
    if s.swap {
        c.swap(0, 2);
    }
    let mut i = [0u32; 3];
    for (k, corner) in c.into_iter().enumerate() {
        let a = at + 2 * (base + u64::from(corner));
        i[k] = u32::from(peek::<u16>(a).ok_or_else(|| unreadable(a))?);
    }
    Ok(i)
}

/// A vertex position of a format [`component`] takes but 16 ([`quantised`]), from its bytes: x,
/// y, z, with D3D12's third component 0 for a two-component format (a fourth is not read).
#[cfg(feature = "diagnostics")]
fn position(format: u32, b: &[u8; 12]) -> Option<[f64; 3]> {
    let u16at = |i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
    let float = |i: usize| f64::from(f32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]));
    let float16 = |i: usize| half(u16at(i));
    let unorm16 = |i: usize| f64::from(u16at(i)) / 65535.0;
    let snorm16 = |i: usize| (f64::from(u16at(i) as i16) / 32767.0).max(-1.0);
    let unorm8 = |i: usize| f64::from(b[i]) / 255.0;
    let snorm8 = |i: usize| (f64::from(b[i] as i8) / 127.0).max(-1.0);
    let (n, c): (usize, &dyn Fn(usize) -> f64) = match format {
        6 => (3, &float),
        10 => (3, &float16),
        34 => (2, &float16),
        13 => (3, &snorm16),
        37 => (2, &snorm16),
        11 => (3, &unorm16),
        35 => (2, &unorm16),
        28 => (3, &unorm8),
        49 => (2, &unorm8),
        31 => (3, &snorm8),
        51 => (2, &snorm8),
        24 => {
            let w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            return Some([0, 10, 20].map(|s| f64::from((w >> s) & 0x3FF) / 1023.0));
        }
        _ => return None,
    };
    Some(std::array::from_fn(|i| if i < n { c(i) } else { 0.0 }))
}

/// An IEEE half.
#[cfg(feature = "diagnostics")]
fn half(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((h >> 10) & 0x1F);
    let mantissa = f64::from(h & 0x3FF);
    sign * match exponent {
        0 => mantissa * 2f64.powi(-24),
        31 if mantissa == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        e => (1.0 + mantissa / 1024.0) * 2f64.powi(e - 15),
    }
}

/// A 3x4 row-major affine transform applied to `p`.
#[cfg(feature = "diagnostics")]
fn apply(m: &[f64; 12], p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| m[4 * r] * p[0] + m[4 * r + 1] * p[1] + m[4 * r + 2] * p[2] + m[4 * r + 3])
}

/// The determinant of a 3x4 transform's 3x3 part.
#[cfg(feature = "diagnostics")]
fn det3(m: &[f64; 12]) -> f64 {
    dot([m[0], m[1], m[2]], cross([m[4], m[5], m[6]], [m[8], m[9], m[10]]))
}

#[cfg(feature = "diagnostics")]
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[cfg(feature = "diagnostics")]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(feature = "diagnostics")]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The ray `o + t d` against triangle `v` (Moller-Trumbore): t, the barycentrics of vertices
/// 1 and 2, and whether the corners run clockwise seen along the ray (D3D12's front face, in
/// its left-handed space, before the instance's flags); `None` where the ray's line passes
/// outside the triangle or along its plane.
#[cfg(feature = "diagnostics")]
fn intersect(o: [f64; 3], d: [f64; 3], v: [[f64; 3]; 3]) -> Option<(f64, f64, f64, bool)> {
    let (e1, e2) = (sub(v[1], v[0]), sub(v[2], v[0]));
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det == 0.0 {
        return None;
    }
    let s = sub(o, v[0]);
    let b1 = dot(s, p) / det;
    let q = cross(s, e1);
    let b2 = dot(d, q) / det;
    if !(0.0..=1.0).contains(&b1) || b2 < 0.0 || b1 + b2 > 1.0 {
        return None;
    }
    // det = -d . (e1 x e2): positive when the corners run clockwise seen along d.
    Some((dot(e2, q) / det, b1, b2, det > 0.0))
}

// ---- the report ----

/// The positions' line of the report: the pool, the copies and arrays in
/// it, what was written, and what a replacement that reads positions counted
/// ([`POSITION_COUNTS_AT`], `delta` the counts buffer's dwords since the last report).
#[cfg(feature = "diagnostics")]
fn positions_report(frames: f64, delta: &[u32]) {
    let x: Vec<u64> = POS.iter().map(|v| v.swap(0, Ordering::Relaxed)).collect();
    let per = |i: usize| x[i] as f64 / frames;
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let Some((size, used, most, copies, copy_bytes, triangles, arrays, array_bytes)) = ranges()
        .as_ref()
        .map(|p| (p.size, p.used, p.most, p.copies, p.copy_bytes, p.triangles, p.arrays, p.array_bytes))
    else {
        return;
    };
    let d = |i: u32| delta.get((POSITION_COUNTS_AT + i) as usize).copied().unwrap_or(0);
    let blocks: Vec<String> = ["site 1", "sites 2 and 5", "site 3", "sites 4 and 6"]
        .iter()
        .enumerate()
        .map(|(b, name)| {
            let b = 3 * b as u32;
            format!(
                "{name}: lanes {:.0}, with positions {:.0}, normals of length 0 {:.0}",
                f64::from(d(b)) / frames,
                f64::from(d(b + 1)) / frames,
                f64::from(d(b + 2)) / frames
            )
        })
        .collect();
    tracing::debug!(
        "  host ray tracing, vertex positions: pool {:.0} MB, {:.1} MB in use, at most {:.1} \
         MB; copies alive {copies} ({:.1} MB, {triangles} triangles), instance arrays alive {arrays} ({:.2} MB); per \
         frame: copies written {:.2} (in their own range again {:.2}) with {:.0} triangles, copies of a copy {:.2}, \
         copies refused (no room) {:.2}, instance arrays written {:.2}, arrays refused (no room: no host top level) \
         {:.2}, arrays made anew at another place for a top level that had one {:.2} (must be 0); instances whose bottom level has a copy {:.1}, whose bottom level has a host structure without one \
         {:.1}; read by replacements, lanes per frame: {}; at the facing test {:.0}, passing it {:.0}",
        mb(size),
        mb(used),
        mb(most),
        mb(copy_bytes),
        mb(array_bytes),
        per(X_WRITTEN),
        per(X_IN_PLACE),
        per(X_TRIANGLES),
        per(X_COPIED),
        per(X_REFUSED),
        per(X_ARRAYS),
        per(X_ARRAYS_REFUSED),
        per(X_ARRAYS_MOVED),
        per(X_WITH),
        per(X_WITHOUT),
        blocks.join("; "),
        f64::from(d(12)) / frames,
        f64::from(d(13)) / frames,
    );
}

/// Counter values at the last report: the sites' cells, instance misses.
#[cfg(feature = "diagnostics")]
static LAST: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The title's failed allocations of structure memory at the last report.
#[cfg(feature = "diagnostics")]
static FAILURES_SEEN: AtomicU64 = AtomicU64::new(0);

/// The report's lines (diagnostics): what the hooks built, refused and bound, and the counts
/// of the sites with a candidate body.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    let c: Vec<u64> = C.iter().map(|v| v.swap(0, Ordering::Relaxed)).collect();
    let pc: Vec<Vec<u64>> = P.iter().map(|p| p.iter().map(|v| v.swap(0, Ordering::Relaxed)).collect()).collect();
    let declared = std::mem::take(&mut *DECLARED.lock().unwrap_or_else(|e| e.into_inner()));
    let per = |i: usize| c[i] as f64 / frames;
    let tier = TIER.load(Ordering::Relaxed);
    let Some(ready) = made() else {
        tracing::debug!(
            "  host ray tracing: not running (builder hooked {}, tier {}.{}); prebuilds answered by the console \
             library per frame {:.2}",
            crate::bvh::hooked(),
            tier / 10,
            tier % 10,
            per(C_PREBUILD_CONSOLE),
        );
        return;
    };
    let (alive, bytes, tops) = map_read().as_ref().map_or((0, 0, 0), |m| {
        (m.len(), m.values().map(|s| s.size).sum::<u64>(), m.values().filter(|s| s.top).count())
    });
    let refused: Vec<String> = Refusal::ALL
        .iter()
        .enumerate()
        .filter(|(i, _)| c[C_REFUSED + i] > 0)
        .map(|(i, r)| format!("{} {:.2}", r.name(), per(C_REFUSED + i)))
        .collect();
    // SAFETY: the counts buffer's mapping, COUNTS_DWORDS dwords; shaders add to it while it
    // is read (a count may be one behind).
    let now: Vec<u32> = unsafe {
        std::slice::from_raw_parts(ready.counts_data as *const u32, COUNTS_DWORDS as usize).to_vec()
    };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.len() != now.len() {
        *last = vec![0; now.len()];
    }
    let delta: Vec<u32> = now.iter().zip(last.iter()).map(|(n, l)| n.wrapping_sub(*l)).collect();
    *last = now;
    let misses = delta[larp_shader::emit::sites::RT_COUNTS as usize];
    let leaves: Vec<u64> = LEAVES[0].iter().map(|v| v.swap(0, Ordering::Relaxed)).collect();
    let all: Vec<u64> = LEAVES[1].iter().map(|v| v.load(Ordering::Relaxed)).collect();
    let lp = |k: usize| format!("{:.1} ({})", leaves[k] as f64 / frames, all[k]);
    tracing::debug!(
        "  host ray tracing (tier {}.{}), per frame: builds {:.2}, updates {:.2}, top-level builds \
         {:.2} (the table of the bottom levels made again {:.2} times), rehydrates {:.2}, copies {:.2}, rehydrates in the range of the structure they replace {:.2}, packed index buffers decoded {:.2} (taken from their full build by updates {:.2}), quantised \
         (format 16) geometries decoded {:.2} with {:.0} vertices; updates without a structure (full builds) {:.2}, \
         updates given no compacted size (not compacted again, not asked) {:.2}, \
         copies without a source {:.2}; refused: {}; instances naming no host structure {:.1}; structures alive \
         {alive} ({tops} top levels), {:.1} MB; the layer's scratch (rehydrates) at most {:.1} MB a call; frees {:.2} of a structure, {:.2} \
         of other memory; no buffer {:.2}, not one of our lists {:.2}; rehydrated leaves' opaque bit against \
         their geometry's flag, per frame (since the start): structures read {}, leaves {}, opaque {}, differing \
         {} of which leaf opaque and geometry not {} and geometry opaque and leaf not {}, naming no geometry {}; \
         structures not read: unreadable {}, in a buffer the card owns {}",
        tier / 10,
        tier % 10,
        per(C_BUILDS),
        per(C_UPDATES),
        per(C_TOPS),
        TABLES.swap(0, Ordering::Relaxed) as f64 / frames,
        per(C_REHYDRATES),
        per(C_COPIES),
        per(C_IN_PLACE),
        per(C_DECODED),
        per(C_DECODES_KEPT),
        per(C_POSITIONS),
        per(C_POSITION_VERTICES),
        per(C_UPDATE_WITHOUT),
        per(C_UPDATE_UNSIZED),
        per(C_COPY_WITHOUT),
        if refused.is_empty() { "none".to_owned() } else { refused.join(", ") },
        f64::from(misses) / frames,
        bytes as f64 / (1 << 20) as f64,
        SCRATCH_MOST.load(Ordering::Relaxed) as f64 / (1 << 20) as f64,
        per(C_FREED),
        per(C_FREED_OTHER),
        per(C_NO_MEMORY),
        per(C_NO_LIST),
        lp(L_STRUCTURES),
        lp(L_LEAVES),
        lp(L_OPAQUE),
        format!(
            "{:.1} ({})",
            (leaves[L_LEAF_ONLY] + leaves[L_GEOMETRY_ONLY]) as f64 / frames,
            all[L_LEAF_ONLY] + all[L_GEOMETRY_ONLY]
        ),
        lp(L_LEAF_ONLY),
        lp(L_GEOMETRY_ONLY),
        lp(L_NO_GEOMETRY),
        lp(L_UNREADABLE),
        lp(L_TAKEN),
    );
    {
        let (leases, leased, slabs, slab_bytes, own) = slab_counts();
        let mb = |b: u64| b as f64 / (1 << 20) as f64;
        tracing::debug!(
            "  host ray tracing, prebuilt structures (rehydrated, ended with their memory): ranges held {leases} ({:.1} MB) \
             in {slabs} buffers of the layer's ({:.1} MB; of them {own} of one structure); per frame: buffers made \
             {:.2}, released {:.2}; structures ended with their memory {:.2} (of them in no such buffer {:.2}); \
             rehydrates at an address where a structure stands {:.2}; instances of top-level builds naming a \
             structure ended with its memory {:.2} (must be 0)",
            mb(leased),
            mb(slab_bytes),
            per(C_SLABS_MADE),
            per(C_SLABS_RELEASED),
            per(C_ENDED_WITH_MEMORY),
            per(C_ENDED_UNLEASED),
            per(C_REHYDRATE_OVER),
            per(C_NAMED_ENDED),
        );
    }
    {
        let t: [u64; 3] = std::array::from_fn(|i| TRANSFORM_CHECK[i].swap(0, Ordering::Relaxed));
        let check = format!(
            "checked at the list's submission: the same as at the call {:.1}, changed since the call {:.1} (must be \
             0), not readable {:.1}",
            t[T_SAME] as f64 / frames,
            t[T_CHANGED] as f64 / frames,
            t[T_UNREADABLE] as f64 / frames
        );
        tracing::debug!(
            "  host ray tracing, geometry transforms per frame: {:.1} put in the lists' upload memory as the title's \
             bytes at its build and rehydrate calls ({:.1} KB); {check}",
            per(C_TRANSFORMS),
            per(C_TRANSFORMS) * 48.0 / 1024.0,
        );
    }
    let [host_slots, empty_slots, retired, run, unready, dispatches, none_shown] = heap_counts();
    tracing::debug!(
        "  host ray tracing: structures in view-heap slots (since the start): slots showing a host top level \
         {host_slots}, the empty one {empty_slots}; made while the host side was not ready {unready}; remakes after \
         a build retired {retired}, run {run}; dispatches of programs that pick structures from the heap \
         {dispatches}, with no slot showing one {none_shown}"
    );
    {
        let mut unbuilt = std::mem::take(&mut *UNBUILT.lock().unwrap_or_else(|e| e.into_inner()));
        unbuilt.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let walks = {
            let text: Vec<String> = unbuilt.iter().map(|u| format!("{} {:.2}", u.0, u.1 as f64 / frames)).collect();
            if text.is_empty() { "none".to_owned() } else { text.join(", ") }
        };
        let mb = |i: usize| c[i] as f64 / (1 << 20) as f64;
        tracing::debug!(
            "  host ray tracing, the title's calls per frame: builds {:.2}, rehydrates {:.2}, copies {:.2}; \
             compaction copies {:.2} \
             ({:.2} MB compacted to {:.2} MB over these frames), compaction copies made as clones: source without \
             ALLOW_COMPACTION {:.2}, its compacted size not read back yet {:.2}; updates of a structure whose update \
             before left another compacted size than its build's {:.2} (taken to be 0); copies of another mode {:.2}; the \
             title's asks for a compacted size {:.2}, given (copied into its readback) {:.2}, not given: structure \
             without ALLOW_COMPACTION {:.2}, no post-build buffer {:.2}, destination with no copy the title reads \
             {:.2}, the rest (no host structure built) {:.2}; asks of another type {:.2}; dispatches of programs \
             that walk the console's structures, which nothing builds: {}",
            per(C_CALL_BUILDS),
            per(C_CALL_REHYDRATES),
            per(C_CALL_COPIES),
            per(C_COMPACTED),
            mb(C_COMPACTED_FROM),
            mb(C_COMPACTED_TO),
            per(C_COMPACT_UNFLAGGED),
            per(C_COMPACT_UNREAD),
            per(C_UPDATE_RESIZED),
            per(C_COPY_OTHER_MODE),
            per(C_POST_ASKED),
            per(C_POST_GIVEN),
            per(C_POST_UNFLAGGED),
            per(C_POST_NO_BUFFER),
            per(C_POST_NO_COPY),
            c[C_POST_ASKED]
                .saturating_sub(c[C_POST_GIVEN] + c[C_POST_UNFLAGGED] + c[C_POST_NO_BUFFER] + c[C_POST_NO_COPY])
                as f64
                / frames,
            per(C_POST_OTHER_TYPE),
            walks,
        );
    }
    {
        let zero: Vec<String> = Refusal::ALL
            .iter()
            .enumerate()
            .filter(|(i, _)| c[C_PREBUILD_ZERO + i] > 0)
            .map(|(i, r)| format!("{} {:.2}", r.name(), per(C_PREBUILD_ZERO + i)))
            .collect();
        tracing::debug!(
            "  host ray tracing, the title's prebuilds per frame: answered with the host's sizes, bottom levels \
             {:.2}, top levels {:.2}; answered 0 (the title allocates and builds nothing): {}; by the console \
             library {:.2}; with a stream description {:.2}",
            per(C_PREBUILD_BOTTOM),
            per(C_PREBUILD_TOP),
            if zero.is_empty() { "none".to_owned() } else { zero.join(", ") },
            per(C_PREBUILD_CONSOLE),
            per(C_PREBUILD_STREAM),
        );
    }
    {
        let (arena, arena_bytes, other, other_bytes) = block_counts();
        let mb = |b: u64| b as f64 / (1 << 20) as f64;
        let failed = crate::bvh::alloc_failures();
        let failed_delta = failed.map(|n| n.saturating_sub(FAILURES_SEEN.swap(n, Ordering::Relaxed)));
        tracing::debug!(
            "  host ray tracing, the title's structure memory (host buffers named by their card address): blocks \
             alive, the arena's {arena} ({:.1} MB), the others' (top levels, cube, quad) {other} ({:.1} MB); per \
             frame: blocks made {:.2}, released {:.2}, made by the title's function for want of a buffer {:.2}; \
             builds and copies refused: the host's size larger than the range the title gave {:.2} (must be 0), at an \
             address in no range the title handed out {:.2}; frees of an address neither a range of the arena nor \
             a block {:.2}; structure buffers kept aside for meeting streamed memory's range {:.2}, met it when it \
             was reserved {} (must be 0); the title's failed allocations {}; builds refused for their scratch in \
             the title's buffer: none named {:.2}, not memory the card owns {:.2}, smaller than the host's need \
             {:.2}, a host address not on 256 bytes {:.2} (all must be 0)",
            mb(arena_bytes),
            mb(other_bytes),
            per(C_BLOCKS_MADE),
            per(C_BLOCKS_RELEASED),
            per(C_BLOCKS_TITLE),
            per(C_LARGER),
            per(C_UNPLACED),
            per(C_FREED_NEITHER),
            per(C_ASIDE),
            MET_AT_OPEN.load(Ordering::Relaxed),
            match (failed, failed_delta) {
                (Some(n), Some(d)) => format!("{:.2} per frame ({n} since the start)", d as f64 / frames),
                _ => "not known for this build".to_owned(),
            },
            per(C_SCRATCH_NONE),
            per(C_SCRATCH_NOT_OWNED),
            per(C_SCRATCH_SHORT),
            per(C_SCRATCH_UNALIGNED),
        );
    }
    for (class, what) in [(Class::Positions, "the positions' pool"), (Class::Structures, "blocks of the title's structure memory")] {
        let n = crate::sparse::counts(class);
        let mb = |b: u64| b as f64 / (1 << 20) as f64;
        tracing::debug!(
            "  host ray tracing, {what} as reserved buffers mapped where they are used (tiled resources tier {}): \
             reserved buffers alive {} ({:.1} MB reserved, {:.1} MB with memory, {} chunks mapped); per frame: \
             chunks mapped {:.2}, unmapped {:.2}; since the start: spans refused for want of heap memory {} (must \
             be 0), buffers made whole in place of reserved ones {}",
            n.tier,
            n.buffers,
            mb(n.reserved),
            mb(n.held),
            n.mapped,
            n.maps as f64 / frames,
            n.unmaps as f64 / frames,
            n.refused,
            n.whole,
        );
    }
    positions_report(frames, &delta);
    {
        let mut m = MISMATCHED.lock().unwrap_or_else(|e| e.into_inner());
        let said = m.1;
        if m.0.len() > said {
            tracing::debug!(
                "  host ray tracing, rehydrated structures whose leaves' opaque bit differs from their geometry's \
                 flag (the first {MISMATCHED_KEPT}):\n{}",
                m.0[said..].join("\n")
            );
            m.1 = m.0.len();
        }
    }
    // Per program: its bindings, then each site's agreement.
    let mut programs = Vec::new();
    let mut examples: Vec<String> = Vec::new();
    for (k, n) in pc.iter().enumerate() {
        let Some(hash) = larp_shader::emit::sites::program_hash(k) else { break };
        let mut sites = Vec::new();
        for s in 0..larp_shader::emit::sites::sites_listed() {
            let Some((h, site, of, entry)) = larp_shader::emit::sites::counter_site(s) else { break };
            if h != hash {
                continue;
            }
            // Numbered from 1, as the design numbers them, with the entry offset.
            let label = format!("site {} of {of} (E {entry:#x})", site + 1);
            let cell = |i: usize| delta.get(4 * s + i).copied().unwrap_or(0);
            // (a site without a candidate body counts nothing)
            if !larp_shader::emit::sites::has_body(s) {
                continue;
            }
            // The structure slot the site's view is bound at (`structure` keys by it).
            let view = larp_shader::emit::sites::view_slot(s as u32).unwrap_or(0) as usize;
            // (lanes traced, candidates, commits, committed hits)
            let lanes = cell(0);
            if lanes == 0 {
                continue;
            }
            let per = |i: usize| f64::from(cell(i)) / f64::from(lanes);
            sites.push(format!(
                "{label} (candidate body): {lanes} lanes traced, {} candidates ({:.2} per lane), {} commits ({:.2} per lane), committed hits {:.2}%",
                cell(1),
                per(1),
                cell(2),
                per(2),
                100.0 * per(3)
            ));
            examples.extend(samples(ready.counts_data as *mut u32, k, hash, s, view, &label));
        }
        if n.iter().all(|&v| v == 0) && sites.is_empty() {
            continue;
        }
        let per = |i: usize| n[i] as f64 / frames;
        programs.push(format!(
            "{hash:016x}: structure views bound to a host top level {:.2}, to the empty one {:.2}, dispatches \
             dropped before the host side was ready {:.2}, bound with its walks {:.2}; sites with a candidate \
             body (lanes over these frames): {}",
            per(P_BOUND_HOST),
            per(P_BOUND_EMPTY),
            per(P_DROPPED),
            per(P_WALKS_BOUND),
            if sites.is_empty() { "none".to_owned() } else { sites.join("; ") }
        ));
    }
    for (hash, n) in &declared {
        let per = |i: usize| n[i] as f64 / frames;
        programs.push(format!(
            "{hash}: (a replacement with declared structure views) structure views bound to a host top level \
             {:.2}, to the empty one {:.2}, dispatches dropped before the host side was ready {:.2}",
            per(P_BOUND_HOST),
            per(P_BOUND_EMPTY),
            per(P_DROPPED),
        ));
    }
    tracing::debug!(
        "  host ray tracing, query programs per frame: {}",
        if programs.is_empty() { "none".to_owned() } else { programs.join(" | ") }
    );
    if !examples.is_empty() {
        tracing::debug!("  host ray tracing, committed hits' samples (lanes since the last report):\n{}", examples.join("\n"));
    }
}

#[cfg(test)]
mod meshlet_bounds_tests {
    #[test]
    fn decode_and_positions_shaders_compile() {
        use super::{D3DCompile, DECODE, ID3DBlob, PCSTR, POSITIONS, s};

        for (name, src) in [("DECODE", DECODE), ("POSITIONS", POSITIONS)] {
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            // SAFETY: static source string and entry/target literals live for the call.
            let res = unsafe {
                D3DCompile(
                    src.as_ptr().cast(),
                    src.len(),
                    PCSTR::null(),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            assert!(res.is_ok(), "{name} shader failed to compile: {res:?}");
            let blob = code.expect("compiled DXBC blob");
            // SAFETY: valid COM blob returned by D3DCompile.
            assert!(unsafe { blob.GetBufferSize() } > 0);
        }
    }

    #[test]
    fn decode_and_positions_enforce_bounds_and_nan_sanitize_on_gpu() {
        use super::{DECODE, DECODE_ROOT, POSITIONS, POSITIONS_ROOT, Pass, pass};
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no host GPU here");
            return;
        };
        let decode = pass(&host.device, "test decode", DECODE, &DECODE_ROOT)
            .expect("DECODE PSO");
        let positions = pass(&host.device, "test positions", POSITIONS, &POSITIONS_ROOT)
            .expect("POSITIONS PSO");

        let queue_desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        };
        // SAFETY: standalone D3D12 objects created on the live host device for this test.
        let (queue, alloc, list, fence): (
            ID3D12CommandQueue,
            ID3D12CommandAllocator,
            ID3D12GraphicsCommandList,
            ID3D12Fence,
        ) = unsafe {
            let q = host.device.CreateCommandQueue(&queue_desc).unwrap();
            let a = host
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let l: ID3D12GraphicsCommandList = host
                .device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)
                .unwrap();
            l.Close().unwrap();
            let f = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            (q, a, l, f)
        };

        let make_buf = |heap_type: D3D12_HEAP_TYPE,
                        size: u64,
                        flags: D3D12_RESOURCE_FLAGS,
                        state: D3D12_RESOURCE_STATES|
         -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut out: Option<ID3D12Resource> = None;
            // SAFETY: valid buffer creation parameters.
            unsafe {
                host.device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
                    .unwrap();
            }
            out.unwrap()
        };

        let mut fence_val = 0u64;
        let mut run_pass = |p: &Pass, input: &[u8], constants: &[u32], out_len: usize| -> Vec<u8> {
            let in_size = input.len().max(256) as u64;
            let out_size = out_len.max(256) as u64;
            let upload = make_buf(
                D3D12_HEAP_TYPE_UPLOAD,
                in_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            let poison = make_buf(
                D3D12_HEAP_TYPE_UPLOAD,
                out_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            let output = make_buf(
                D3D12_HEAP_TYPE_DEFAULT,
                out_size,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            let readback = make_buf(
                D3D12_HEAP_TYPE_READBACK,
                out_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            // SAFETY: mapped CPU pointers match buffer sizes; command list submitted and awaited before readback.
            unsafe {
                let mut ptr = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut ptr)).unwrap();
                std::ptr::write_bytes(ptr.cast::<u8>(), 0, in_size as usize);
                std::ptr::copy_nonoverlapping(input.as_ptr(), ptr.cast::<u8>(), input.len());
                upload.Unmap(0, None);

                let mut pptr = std::ptr::null_mut();
                poison.Map(0, None, Some(&mut pptr)).unwrap();
                std::ptr::write_bytes(pptr.cast::<u8>(), 0xEE, out_size as usize);
                poison.Unmap(0, None);

                alloc.Reset().unwrap();
                list.Reset(&alloc, Some(&p.pso)).unwrap();
                list.CopyBufferRegion(&output, 0, &poison, 0, out_size);
                list.ResourceBarrier(&[crate::host::transition(
                    &output,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )]);
                list.SetComputeRootSignature(&p.root);
                list.SetComputeRoot32BitConstants(
                    0,
                    constants.len() as u32,
                    constants.as_ptr().cast(),
                    0,
                );
                list.SetComputeRootShaderResourceView(1, upload.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(2, output.GetGPUVirtualAddress());
                list.Dispatch(1, 1, 1);
                list.ResourceBarrier(&[crate::host::transition(
                    &output,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list.CopyBufferRegion(&readback, 0, &output, 0, out_size);
                list.Close().unwrap();

                let cmd: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
                queue.ExecuteCommandLists(&[Some(cmd)]);
                fence_val += 1;
                queue.Signal(&fence, fence_val).unwrap();
                while fence.GetCompletedValue() < fence_val {
                    std::thread::yield_now();
                }

                let mut rptr = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut rptr)).unwrap();
                let mut res = vec![0u8; out_len];
                std::ptr::copy_nonoverlapping(rptr.cast::<u8>(), res.as_mut_ptr(), out_len);
                readback.Unmap(0, None);
                res
            }
        };

        let run_decode = |run: &mut dyn FnMut(&Pass, &[u8], &[u32], usize) -> Vec<u8>,
                          ib: &[u8],
                          ib_bytes: u32,
                          bias: u32,
                          triangles: u32,
                          swap: bool,
                          vertex_count: u32|
         -> Vec<u16> {
            let bytes = run(
                &decode,
                ib,
                &[triangles, u32::from(swap), bias, vertex_count, ib_bytes],
                12,
            );
            bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect()
        };

        let pack_tri = |block: u32, c0: u32, c1: u32, c2: u32| -> u32 {
            (block << 21) | (c2 << 14) | (c1 << 7) | c0
        };
        let build_meshlet = |bias: usize,
                             blocks: u32,
                             words: u32,
                             base: u32,
                             tris: &[u32],
                             indices: &[u16]|
         -> (Vec<u8>, u32) {
            let mut buf = vec![0u8; bias];
            buf.extend_from_slice(&blocks.to_le_bytes());
            buf.extend_from_slice(&words.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            // 16-byte block record: dword0 bit14 = base>>16, dword1 low16 = base & 0xFFFF.
            let r0 = ((base >> 16) & 1) << 14;
            let r1 = base & 0xFFFF;
            buf.extend_from_slice(&r0.to_le_bytes());
            buf.extend_from_slice(&r1.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
            for &t in tris {
                buf.extend_from_slice(&t.to_le_bytes());
            }
            for &idx in indices {
                buf.extend_from_slice(&idx.to_le_bytes());
            }
            while buf.len() % 4 != 0 {
                buf.push(0);
            }
            let ib_bytes = (buf.len() - bias) as u32;
            // Append non-zero sentinel indices past ib_bytes so an unchecked OOB read
            // would decode non-zero values rather than zeros.
            for sentinel in 1u16..=64 {
                buf.extend_from_slice(&sentinel.to_le_bytes());
            }
            (buf, ib_bytes)
        };

        // 1. Valid 2-triangle decode with bias=4, both unswapped and swapped.
        let tris = [pack_tri(0, 0, 1, 2), pack_tri(0, 1, 2, 3)];
        let (valid_buf, valid_len) = build_meshlet(4, 1, 2, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 50),
            vec![10, 20, 30, 20, 30, 40]
        );
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, true, 50),
            vec![30, 20, 10, 40, 30, 20]
        );

        // 2. Hostile header: blocks exceeds ib_bytes.
        let (hostile_blocks, hb_len) = build_meshlet(0, 1000, 2, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_blocks, hb_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 3. Hostile header: words = u32::MAX (overflows 4 * words without subtraction check).
        let (hostile_overflow, ho_len) =
            build_meshlet(0, 1, u32::MAX, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_overflow, ho_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 4. Hostile header: words fits u32 multiply but exceeds ib_bytes.
        let (hostile_words, hw_len) = build_meshlet(0, 1, 64, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_words, hw_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 5. Hostile block base pointing past ib_bytes into trailing sentinel indices.
        let (hostile_base, base_len) = build_meshlet(0, 1, 2, 16, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_base, base_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 6. Hostile triangle referencing block id >= blocks.
        let bad_id_tris = [pack_tri(1, 0, 1, 2), pack_tri(0, 1, 2, 3)];
        let (bad_id_buf, bad_id_len) = build_meshlet(0, 1, 2, 0, &bad_id_tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &bad_id_buf, bad_id_len, 0, 2, false, 50),
            vec![0, 0, 0, 20, 30, 40]
        );

        // 7. VertexCount guard: index 40 >= 35 turns tri 1 degenerate; vertex_count == 0 turns all degenerate.
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 35),
            vec![10, 20, 30, 0, 0, 0]
        );
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 0),
            vec![0; 6]
        );

        // 8. Truncated header (ib_bytes < 12).
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, 8, 4, 2, false, 50),
            vec![0; 6]
        );

        // 9. POSITIONS sanitization: finite passes through; NaN, Inf, and |coord| > 1e10 map to quiet NaN.
        let build_pos = |offset: [f32; 3], scale: [f32; 3]| -> Vec<u8> {
            let mut b = Vec::with_capacity(40);
            for f in offset {
                b.extend_from_slice(&f.to_le_bytes());
            }
            b.extend_from_slice(&2u32.to_le_bytes()); // mode 2: identity xyz
            for f in scale {
                b.extend_from_slice(&f.to_le_bytes());
            }
            b.extend_from_slice(&0u32.to_le_bytes());
            // Vertex 0: q = (1, 1, 1) -> d0 = (1<<8) | 1, d1 = 1<<16.
            b.extend_from_slice(&((1u32 << 8) | 1u32).to_le_bytes());
            b.extend_from_slice(&(1u32 << 16).to_le_bytes());
            b
        };
        let to_u32s = |bytes: Vec<u8>| -> Vec<u32> {
            bytes
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };
        let ok_pos = to_u32s(run_pass(
            &positions,
            &build_pos([1.0, 2.0, 3.0], [0.5, 0.5, 0.5]),
            &[1, 8, 0, 0],
            12,
        ));
        assert_eq!(
            ok_pos,
            vec![1.5f32.to_bits(), 2.5f32.to_bits(), 3.5f32.to_bits()]
        );
        for bad_offset in [
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
            [0.0, 0.0, -2.0e10],
        ] {
            let out = to_u32s(run_pass(
                &positions,
                &build_pos(bad_offset, [1.0, 1.0, 1.0]),
                &[1, 8, 0, 0],
                12,
            ));
            assert_eq!(out, vec![0x7FC0_0000; 3], "failed to sanitize {bad_offset:?}");
        }
    }
}

#[cfg(test)]
mod live_parts_tests {
    use super::live_parts;

    #[test]
    fn live_parts_keeps_entry_arrays_aligned_and_filters_optional_holds() {
        let buffers = [1u8, 2, 3, 4];
        let leases = [10u8];
        let spans = [20u8];
        let ranges = [30u8, 40];
        let items = [
            (
                true,
                0x01,
                0x101,
                99,
                &buffers[0],
                Some(&leases[0]),
                Some(&spans[0]),
                Some(&ranges[0]),
            ),
            (false, 0x10, 0x110, 1, &buffers[1], None, None, None),
            (
                false,
                0x20,
                0x220,
                2,
                &buffers[2],
                Some(&leases[0]),
                None,
                Some(&ranges[0]),
            ),
            (
                false,
                0x30,
                0x330,
                3,
                &buffers[3],
                None,
                Some(&spans[0]),
                Some(&ranges[1]),
            ),
        ];
        let (table, offsets, buffers, leases, spans, ranges) = live_parts(items, 3);
        assert_eq!(table, [0x10, 0x110, 0x20, 0x220, 0x30, 0x330]);
        assert_eq!(offsets, [1, 2, 3]);
        assert_eq!(buffers, [2, 3, 4]);
        assert_eq!(leases, [10]);
        assert_eq!(spans, [20]);
        assert_eq!(ranges, [30, 40]);
    }

    #[test]
    fn live_parts_dedup_clones_each_unique_buffer_only_once() {
        use std::cell::Cell;
        use std::rc::Rc;

        struct Counted {
            id: usize,
            clones: Rc<Cell<usize>>,
        }
        impl Clone for Counted {
            fn clone(&self) -> Self {
                self.clones.set(self.clones.get() + 1);
                Self { id: self.id, clones: self.clones.clone() }
            }
        }

        let clones = Rc::new(Cell::new(0));
        let b0 = Counted { id: 0xAA00, clones: clones.clone() };
        let b1 = Counted { id: 0xBB00, clones: clones.clone() };
        let items = (0..1000usize).map(|i| {
            let buf = if i % 2 == 0 { &b0 } else { &b1 };
            (false, 0x1000 + i as u64 * 0x100, 0x2000 + i as u64 * 0x100, i as u32, buf, None::<&u8>, None::<&u8>, None::<&u8>)
        });
        let (table, offsets, buffers, _, _, _) = super::live_parts_dedup(items, 1000, |b| b.id);
        assert_eq!(table.len(), 2000);
        assert_eq!(offsets.len(), 1000);
        assert_eq!(buffers.len(), 2);
        assert_eq!(clones.get(), 2, "must clone only unique buffers, not all 1000 entries");
    }

    #[test]
    fn fill_size_geometries_reuses_scratch_capacity_and_patches_stand_ins() {
        use super::{D3D12_RAYTRACING_GEOMETRY_DESC, fill_size_geometries};
        let base = vec![D3D12_RAYTRACING_GEOMETRY_DESC::default(); 3];
        let mut scratch = Vec::new();
        let transforms = [(0usize, 0x100u64, [0u32; 12])];
        let decodes = [(1usize, (0x200u64, 0u64), 10u32, false, 64u32)];
        let positions = [(2usize, (0x300u64, 0u64), 30u32, 12u32)];
        let stand_in = 0xDEAD_BEEF_0000u64;
        fill_size_geometries(&mut scratch, &base, &transforms, &decodes, &positions, stand_in);
        let cap_after_first = scratch.capacity();
        let ptr_after_first = scratch.as_ptr();
        // SAFETY: triangle descriptors zero-initialized to D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES (0).
        unsafe {
            assert_eq!(scratch[0].Anonymous.Triangles.Transform3x4, stand_in);
            assert_eq!(scratch[1].Anonymous.Triangles.IndexBuffer, stand_in);
            assert_eq!(scratch[2].Anonymous.Triangles.VertexBuffer.StartAddress, stand_in);
        }
        // Second call with <= capacity must reuse allocation without reallocating.
        fill_size_geometries(&mut scratch, &base[..2], &[], &[], &[], stand_in);
        assert_eq!(scratch.len(), 2);
        assert_eq!(scratch.capacity(), cap_after_first);
        assert_eq!(scratch.as_ptr(), ptr_after_first);
    }

    #[test]
    fn triangles_shader_hoists_transform_loads_and_compiles() {
        use super::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile, ID3DBlob, PCSTR, TRIANGLES, s};

        let loop_pos = TRIANGLES.find("for (uint t = id.x;").expect("triangle loop present");
        let (before_loop, in_loop) = TRIANGLES.split_at(loop_pos);
        assert!(before_loop.contains("if (transform != 0u && id.x < triangles)"));
        assert_eq!(before_loop.matches("tf.Load4(").count(), 3);
        assert_eq!(in_loop.matches("tf.Load4(").count(), 0);
        assert!(TRIANGLES.contains("vb.Load2("));
        assert!(TRIANGLES.contains("ib.Load3("));

        // Compile the built-in cs_5_1 shader via D3DCompile to verify syntax and
        // register bindings without needing a GPU device.
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: static source string and entry/target literals live for the call.
        let res = unsafe {
            D3DCompile(
                TRIANGLES.as_ptr().cast(),
                TRIANGLES.len(),
                PCSTR::null(),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        assert!(res.is_ok(), "TRIANGLES shader failed to compile: {res:?}");
        let blob = code.expect("compiled DXBC blob");
        // SAFETY: valid COM blob returned by D3DCompile.
        assert!(unsafe { blob.GetBufferSize() } > 0);
    }

    #[test]
    fn copy_shader_uses_structured_uav_and_compiles() {
        use super::{COPY, D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile, ID3DBlob, PCSTR, s};

        assert!(COPY.contains("RWStructuredBuffer<uint4>"));
        assert!(!COPY.contains("RWByteAddressBuffer"));
        assert!(!COPY.contains(".Load4("));

        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: static source string and entry/target literals live for the call.
        let res = unsafe {
            D3DCompile(
                COPY.as_ptr().cast(),
                COPY.len(),
                PCSTR::null(),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        assert!(res.is_ok(), "COPY shader failed to compile: {res:?}");
        let blob = code.expect("compiled DXBC blob");
        // SAFETY: valid COM blob returned by D3DCompile.
        assert!(unsafe { blob.GetBufferSize() } > 0);
    }

    #[test]
    fn updates_of_compacted_structures_write_no_compacted_size() {
        use super::{ALLOW_COMPACTION, ALLOW_UPDATE, PERFORM_UPDATE, takes_size};
        let flags = ALLOW_UPDATE | ALLOW_COMPACTION;
        // A full build, and an update of a structure that may still be compacted: sized.
        assert!(takes_size(flags, None, false));
        assert!(takes_size(flags | PERFORM_UPDATE, Some(true), false));
        // An update of a compacted structure: no size, unless the title asks for one.
        assert!(!takes_size(flags | PERFORM_UPDATE, Some(false), false));
        assert!(takes_size(flags | PERFORM_UPDATE, Some(false), true));
        // Never without ALLOW_COMPACTION.
        assert!(!takes_size(ALLOW_UPDATE, None, true));
    }

    #[test]
    fn kept_indices_serve_only_the_same_decodes() {
        use super::same_decodes;
        let kept = [(0usize, 0x1000u64, 64u32, false), (2, 0x1100, 9, true)];
        let decodes = [(0usize, (0xa000u64, 12u64), 64u32, false, 384u32), (2, (0xb000, 12), 9, true, 384)];
        // The source's address may change between build and update: the same decodes.
        let moved = [(0usize, (0xc000u64, 4u64), 64u32, false, 384u32), (2, (0xd000, 4), 9, true, 384)];
        assert!(same_decodes(&kept, &decodes));
        assert!(same_decodes(&kept, &moved));
        // Another geometry, triangle count, corner swap or number of decodes: not these indices.
        assert!(!same_decodes(&kept, &[(1, (0xa000, 12), 64, false, 384), (2, (0xb000, 12), 9, true, 384)]));
        assert!(!same_decodes(&kept, &[(0, (0xa000, 12), 63, false, 384), (2, (0xb000, 12), 9, true, 384)]));
        assert!(!same_decodes(&kept, &[(0, (0xa000, 12), 64, true, 384), (2, (0xb000, 12), 9, true, 384)]));
        assert!(!same_decodes(&kept, &decodes[..1]));
    }

    #[test]
    fn batch_needs_barrier_only_on_scratch_or_dest_overlap() {
        use super::batch_needs_barrier;

        let mut scratch = Vec::new();
        let mut dest = Vec::new();

        // Disjoint scratch and destination ranges emit zero barriers.
        assert!(!batch_needs_barrier(&mut scratch, &mut dest, (0x1000, 0x2000), (0x10000, 0x11000)));
        assert!(!batch_needs_barrier(&mut scratch, &mut dest, (0x2000, 0x3000), (0x11000, 0x12000)));
        assert_eq!(scratch.len(), 2);
        assert_eq!(dest.len(), 2);

        // Overlapping title-supplied scratch range triggers a barrier and resets active sets.
        assert!(batch_needs_barrier(&mut scratch, &mut dest, (0x1800, 0x2800), (0x12000, 0x13000)));
        assert_eq!(scratch, vec![(0x1800, 0x2800)]);
        assert_eq!(dest, vec![(0x12000, 0x13000)]);

        // Previous ranges before the barrier no longer collide.
        assert!(!batch_needs_barrier(&mut scratch, &mut dest, (0x1000, 0x1800), (0x10000, 0x11000)));

        // Overlapping destination range (e.g. build + update on same AS) triggers a barrier.
        assert!(batch_needs_barrier(&mut scratch, &mut dest, (0x4000, 0x5000), (0x12800, 0x13800)));
        assert_eq!(scratch, vec![(0x4000, 0x5000)]);
        assert_eq!(dest, vec![(0x12800, 0x13800)]);
    }

    #[test]
    fn update_compatible_rejects_flag_and_geometry_mismatches() {
        use super::{
            D3D12_RAYTRACING_GEOMETRY_DESC, D3D12_RAYTRACING_GEOMETRY_DESC_0,
            D3D12_RAYTRACING_GEOMETRY_FLAG_NONE, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC, D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32B32_FLOAT,
            geom_signature, update_compatible,
        };

        let make_tri = |vcount, icount, ifmt, transform, flags| D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: flags,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: transform,
                    IndexFormat: ifmt,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: icount,
                    VertexCount: vcount,
                    IndexBuffer: 0,
                    VertexBuffer: Default::default(),
                },
            },
        };

        let base_geom = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let sig_base = geom_signature(false, 1, &base_geom);
        let existing = (false, true, 0x05, sig_base); // ALLOW_UPDATE | PREFER_FAST_TRACE

        // Exact match with PERFORM_UPDATE (0x20) set is allowed.
        assert!(update_compatible(existing, false, 0x25, sig_base));
        // Moving vertex/index addresses (not hashed) with identical topology stays compatible.
        assert!(update_compatible(existing, false, 0x25, geom_signature(false, 1, &base_geom)));
        // Mismatched non-update build flags (e.g. PREFER_FAST_BUILD vs PREFER_FAST_TRACE) rejected.
        assert!(!update_compatible(existing, false, 0x29, sig_base));
        // Mismatched level or non-updatable structure rejected.
        assert!(!update_compatible(existing, true, 0x25, sig_base));
        assert!(!update_compatible((false, false, 0x05, sig_base), false, 0x25, sig_base));
        // Any topology/format/flag/transform-presence change invalidates the signature.
        let diff_vcount = [make_tri(101, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_icount = [make_tri(100, 303, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_ifmt = [make_tri(100, 300, DXGI_FORMAT_R32_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_xform = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0x1000, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_gflag = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_NONE)];
        for alt in [&diff_vcount, &diff_icount, &diff_ifmt, &diff_xform, &diff_gflag] {
            let sig = geom_signature(false, 1, alt);
            assert!(!update_compatible(existing, false, 0x25, sig));
        }
        // TLAS instance count mismatch also rejected (VUID-vkCmdBuildAccelerationStructuresKHR-primitiveCount-03769).
        let tlas_sig_10 = geom_signature(true, 10, &[]);
        let tlas_sig_11 = geom_signature(true, 11, &[]);
        assert!(update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_10));
        assert!(!update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_11));
    }

    #[test]
    fn counts_buffer_uses_device_local_vram_without_diagnostics_and_covers_all_slots() {
        use super::{
            COUNT_DWORDS, COUNTS_BYTES, COUNTS_DWORDS, CountsHeap, POSITION_COUNTS, POSITION_COUNTS_AT,
            counts_heap_for,
        };

        assert_eq!(counts_heap_for(false), CountsHeap::DeviceLocal);
        assert_eq!(counts_heap_for(true), CountsHeap::CpuShared);
        #[cfg(not(feature = "diagnostics"))]
        assert_eq!(counts_heap_for(cfg!(feature = "diagnostics")), CountsHeap::DeviceLocal);
        #[cfg(feature = "diagnostics")]
        assert_eq!(counts_heap_for(cfg!(feature = "diagnostics")), CountsHeap::CpuShared);

        // Buffer must cover both translated-site + instance-miss counters and the 16 replacement
        // position counters starting at byte 34000 (RT_COUNTS_AT).
        assert_eq!(COUNTS_BYTES, u64::from(COUNTS_DWORDS) * 4);
        assert!(COUNTS_BYTES >= u64::from(COUNT_DWORDS) * 4);
        assert!(COUNTS_BYTES >= 34000 + u64::from(POSITION_COUNTS) * 4);
        assert_eq!(POSITION_COUNTS_AT * 4, 34000);
    }

    #[test]
    fn pre_copy_uav_targets_includes_dest_and_positions_pool_without_duplicates() {
        use super::pre_copy_uav_targets;

        // Distinct AS buffers + positions copy: barriers all three in one batch.
        let (targets, len) = pre_copy_uav_targets(1u32, 2, Some(3));
        assert_eq!(&targets[..len], &[1, 2, 3]);

        // Distinct AS buffers without positions copy: barriers source and destination.
        let (targets, len) = pre_copy_uav_targets(1u32, 2, None);
        assert_eq!(&targets[..len], &[1, 2]);

        // Suballocated source and destination in the same buffer + positions copy: deduplicates AS buffer.
        let (targets, len) = pre_copy_uav_targets(1u32, 1, Some(3));
        assert_eq!(&targets[..len], &[1, 3]);

        // Same AS buffer and no positions copy: single barrier.
        let (targets, len) = pre_copy_uav_targets(1u32, 1, None);
        assert_eq!(&targets[..len], &[1]);
    }

    #[test]
    fn prefer_fast_trace_applies_only_to_static_blases_and_never_combines_fast_build() {
        use super::{
            ALLOW_COMPACTION, ALLOW_UPDATE, PERFORM_UPDATE, PREFER_FAST_BUILD, PREFER_FAST_TRACE,
            effective_build_flags,
        };

        // Static / rehydrated BLASes get PREFER_FAST_TRACE and clear PREFER_FAST_BUILD.
        assert_eq!(effective_build_flags(false, 0), PREFER_FAST_TRACE);
        assert_eq!(effective_build_flags(false, PREFER_FAST_BUILD), PREFER_FAST_TRACE);
        assert_eq!(
            effective_build_flags(false, ALLOW_COMPACTION | PREFER_FAST_BUILD),
            ALLOW_COMPACTION | PREFER_FAST_TRACE
        );
        // Never combine PREFER_FAST_TRACE | PREFER_FAST_BUILD, and drop title bits above 0x3F.
        for raw in 0u32..=0x3F {
            let out = effective_build_flags(false, raw | 0xFF00);
            assert_eq!(out & !0x3F, 0);
            if raw & (ALLOW_UPDATE | PERFORM_UPDATE) == 0 {
                assert_eq!(
                    out & (PREFER_FAST_TRACE | PREFER_FAST_BUILD),
                    PREFER_FAST_TRACE,
                    "raw={raw:#x} produced illegal flag combo {out:#x}"
                );
            } else {
                assert_eq!(out, raw);
            }
        }
        // Dynamic / updatable BLASes (`ALLOW_UPDATE` or `PERFORM_UPDATE`) stay untouched.
        assert_eq!(
            effective_build_flags(false, ALLOW_UPDATE | PREFER_FAST_BUILD),
            ALLOW_UPDATE | PREFER_FAST_BUILD
        );
        assert_eq!(
            effective_build_flags(false, ALLOW_UPDATE | PERFORM_UPDATE | PREFER_FAST_BUILD),
            ALLOW_UPDATE | PERFORM_UPDATE | PREFER_FAST_BUILD
        );
        // TLASes (rebuilt every frame) stay untouched by default (still masked to 0x3F).
        assert_eq!(effective_build_flags(true, PREFER_FAST_BUILD), PREFER_FAST_BUILD);
        assert_eq!(effective_build_flags(true, 0), 0);
        assert_eq!(
            effective_build_flags(true, 0xFF00 | PREFER_FAST_BUILD),
            PREFER_FAST_BUILD
        );
        // Opt-in LARP_TLAS_FAST_TRACE forces PREFER_FAST_TRACE on TLASes and clears PREFER_FAST_BUILD.
        assert_eq!(
            super::effective_build_flags_with(true, PREFER_FAST_BUILD, true),
            PREFER_FAST_TRACE
        );
        assert_eq!(
            super::effective_build_flags_with(true, ALLOW_UPDATE | PREFER_FAST_BUILD, true),
            ALLOW_UPDATE | PREFER_FAST_TRACE
        );
        assert_eq!(
            super::effective_build_flags_with(true, PREFER_FAST_BUILD, false),
            PREFER_FAST_BUILD
        );
    }

    #[test]
    fn heap_structures_cache_hit_tracks_list_id_and_generation_epochs() {
        use super::{HEAP_STRUCTURES_GEN, bump_heap_structures_gen, heap_structures_cache_hit};
        use std::sync::atomic::Ordering;

        let e0 = HEAP_STRUCTURES_GEN.load(Ordering::Acquire);
        assert!(e0 >= 1);
        assert!(!heap_structures_cache_hit((0, 0), 0, e0));
        assert!(!heap_structures_cache_hit((7, 0), 7, 0));
        assert!(heap_structures_cache_hit((7, e0), 7, e0));
        assert!(!heap_structures_cache_hit((7, e0), 8, e0));
        bump_heap_structures_gen();
        let e1 = HEAP_STRUCTURES_GEN.load(Ordering::Acquire);
        assert!(e1 > e0);
        assert!(!heap_structures_cache_hit((7, e0), 7, e1));
        assert!(heap_structures_cache_hit((7, e1), 7, e1));
    }

    #[test]
    fn scratch_range_sorted_matches_linear_scan_for_batches() {
        use super::{scratch_range_sorted, sort_scratches};

        let raw = vec![0x4000, 0, 0x1000, 0x2000, 0x1000, 0x8000, 0];
        let sorted = sort_scratches(&raw);
        assert_eq!(sorted, vec![0x1000, 0x2000, 0x4000, 0x8000]);
        for &(at, left) in &[(0x1000, 0x5000), (0x1000, 0x200), (0x2000, 0x3000), (0x8000, 0x1234)] {
            let linear = raw.iter().filter(|&&s| s > at).min().map_or(left, |&next| (next - at).min(left));
            assert_eq!(scratch_range_sorted(at, left, &sorted), linear);
        }
    }

    #[test]
    fn runs_can_fit_and_fullest_slab_selection() {
        use super::Runs;

        let mut runs = Runs::new(1024);
        assert!(runs.can_fit(1024));
        assert!(!runs.can_fit(1025));
        assert_eq!(runs.take(512), Some(0));
        assert!(runs.can_fit(512));
        assert!(!runs.can_fit(768));
        runs.give(0, 256);
        // Two non-adjacent free runs (256 and 512): largest contiguous is 512.
        assert!(runs.can_fit(512));
        assert!(!runs.can_fit(768));
    }

    #[test]
    fn geom_signature_matches_before_and_after_transform_placement() {
        use super::*;

        let mut g = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: 0,
                    IndexFormat: DXGI_FORMAT_R16_UINT,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: 30,
                    VertexCount: 15,
                    IndexBuffer: 0x1000,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: 0x2000,
                        StrideInBytes: 12,
                    },
                },
            },
        };
        let pre = geom_signature_with_transforms(false, 1, &[g], &[(0, 0x3000, [0u32; 12])]);
        let without = geom_signature(false, 1, &[g]);
        assert_ne!(pre, without);
        g.Anonymous.Triangles.Transform3x4 = 0x5000;
        let post = geom_signature(false, 1, &[g]);
        assert_eq!(pre, post);
    }

    #[test]
    fn header_and_describe_contiguous_reads_parse_valid_and_reject_invalid() {
        use super::{describe, header};

        // 24-byte header: top=false (kind=1), flags=0x01 (ALLOW_UPDATE), count=2, layout=0, descs=0x12345678
        let mut hdr = [0u8; 24];
        hdr[0..4].copy_from_slice(&1u32.to_le_bytes());
        hdr[4..8].copy_from_slice(&1u32.to_le_bytes());
        hdr[8..12].copy_from_slice(&2u32.to_le_bytes());
        hdr[12..16].copy_from_slice(&0u32.to_le_bytes());
        hdr[16..24].copy_from_slice(&0x1234_5678u64.to_le_bytes());
        let parsed = header(hdr.as_ptr() as u64).expect("valid 24-byte header");
        assert!(!parsed.top);
        assert_eq!(parsed.flags, 1);
        assert_eq!(parsed.count, 2);
        assert_eq!(parsed.descs, 0x1234_5678);

        // 56-byte triangle geometry desc (format 6 = R32G32B32_FLOAT, packed index 53, stride 12 | swap bit)
        let mut geom = [0u8; 56];
        geom[0..4].copy_from_slice(&0u32.to_le_bytes()); // triangles
        geom[4..8].copy_from_slice(&1u32.to_le_bytes()); // opaque
        geom[8..16].copy_from_slice(&0x9000u64.to_le_bytes()); // transform
        geom[16..20].copy_from_slice(&53u32.to_le_bytes()); // packed index format
        geom[20..24].copy_from_slice(&6u32.to_le_bytes()); // R32G32B32_FLOAT
        geom[24..28].copy_from_slice(&11u32.to_le_bytes()); // indices -> 9 host
        geom[28..32].copy_from_slice(&4u32.to_le_bytes()); // vertices
        geom[32..40].copy_from_slice(&0xA000u64.to_le_bytes());
        geom[40..48].copy_from_slice(&0xB000u64.to_le_bytes());
        geom[48..56].copy_from_slice(&(12u64 | 0x8000).to_le_bytes());
        let d = describe(geom.as_ptr() as u64, 0xDEAD).expect("valid 56-byte geometry");
        assert_eq!(d.index_format, 53);
        assert_eq!(d.vertex_format, 6);
        assert_eq!(d.stride, 12);
        assert!(d.swap);
        assert_eq!(d.transform, 0x9000);
        // SAFETY: triangle geometry desc.
        unsafe {
            assert_eq!(d.desc.Anonymous.Triangles.IndexCount, 9);
            assert_eq!(d.desc.Anonymous.Triangles.Transform3x4, 0xDEAD);
        }
    }
}

#[cfg(test)]
mod read_in_place_tests {
    use super::*;

    #[test]
    fn the_switch_is_on_unless_turned_off() {
        assert!(parse_read_in_place(None));
        assert!(parse_read_in_place(Some("1")));
        assert!(parse_read_in_place(Some("on")));
        for off in ["0", " 0 ", "off", "false", "no"] {
            assert!(!parse_read_in_place(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn a_readable_value_is_read_and_an_unmapped_one_is_none() {
        let value: [u32; 12] = std::array::from_fn(|i| i as u32 * 3 + 1);
        assert_eq!(read::<[u32; 12]>(value.as_ptr() as u64), Some(value));
        // The first page is never mapped: the copy faults into its failure
        // return, and the kernel's read fails too.
        assert_eq!(read::<u64>(0x100), None);
        assert_eq!(read::<u64>(0), None);
    }

    #[test]
    fn prebuild_cache_matches_exact_structure_zero_alloc_and_strips_perform_update() {
        let make_geom = |vfmt: u32, ifmt: u32, vc: u32, ic: u32, stride: u64, xform: u64, vb: u64, ib: u64| {
            D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        Transform3x4: xform,
                        IndexFormat: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(ifmt as i32),
                        VertexFormat: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(vfmt as i32),
                        IndexCount: ic,
                        VertexCount: vc,
                        IndexBuffer: ib,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                            StartAddress: vb,
                            StrideInBytes: stride,
                        },
                    },
                },
            }
        };
        let g1 = [make_geom(6, 57, 128, 300, 12, 0x1000, 0xAAAA, 0xBBBB)];
        // Different GPU addresses (`vb`, `ib`, non-zero `xform`), identical structure -> equal key & hash.
        let g1_same = [make_geom(6, 57, 128, 300, 12, 0x9000, 0xCCCC, 0xDDDD)];
        // Null transform -> distinct key.
        let g1_no_xform = [make_geom(6, 57, 128, 300, 12, 0, 0xAAAA, 0xBBBB)];
        // Different vertex format -> distinct key.
        let g1_other_fmt = [make_geom(2, 57, 128, 300, 12, 0x1000, 0xAAAA, 0xBBBB)];

        let k1 = PrebuildKey::from_inputs(false, 4, 1, &g1).expect("key");
        let k_same = PrebuildKey::from_inputs(false, 4, 1, &g1_same).expect("key");
        // `PERFORM_UPDATE` (`0x20`) stripped so `prebuild()` and `size_job()` share keys.
        let k_with_update = PrebuildKey::from_inputs(false, 4 | PERFORM_UPDATE, 1, &g1_same).expect("key");
        let k_no_xform = PrebuildKey::from_inputs(false, 4, 1, &g1_no_xform).expect("key");
        let k_other_fmt = PrebuildKey::from_inputs(false, 4, 1, &g1_other_fmt).expect("key");
        let k_other_flags = PrebuildKey::from_inputs(false, 5, 1, &g1).expect("key");

        assert_eq!(k1, k_same);
        assert_eq!(k1, k_with_update);
        assert_eq!(k1.key_hash(), k_same.key_hash());
        assert_eq!(k1.key_hash(), k_with_update.key_hash());
        assert_ne!(k1, k_no_xform);
        assert_ne!(k1, k_other_fmt);
        assert_ne!(k1, k_other_flags);

        // Verify 32,768 total capacity (16 shards x 2,048 entries/shard).
        assert_eq!(PREBUILD_SHARDS * PREBUILD_MAX_PER_SHARD, 32_768);

        // Verify sharded RwLock + zero-alloc borrowed lookup (`PrebuildKeyRef`).
        let cache = new_prebuild_cache();
        let info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO {
            ResultDataMaxSizeInBytes: 4096,
            ScratchDataSizeInBytes: 2048,
            UpdateScratchDataSizeInBytes: 512,
        };
        prebuild_cache_insert(&cache, k1, info, PREBUILD_MAX_PER_SHARD);
        let lookup = |flags: u32, geoms: &[D3D12_RAYTRACING_GEOMETRY_DESC]| {
            with_prebuild_key_ref(false, flags, geoms.len() as u32, geoms, |kr| {
                kr.and_then(|r| prebuild_cache_get(&cache, r))
            })
        };
        let got = lookup(4, &g1_same).expect("same structure with different addresses must hit");
        assert_eq!(got.ResultDataMaxSizeInBytes, 4096);
        assert_eq!(got.ScratchDataSizeInBytes, 2048);
        assert_eq!(got.UpdateScratchDataSizeInBytes, 512);
        let got_upd = lookup(4 | PERFORM_UPDATE, &g1_same).expect("PERFORM_UPDATE bit must be stripped on lookup");
        assert_eq!(got_upd.ResultDataMaxSizeInBytes, 4096);
        assert!(lookup(4, &g1_no_xform).is_none());
        assert!(lookup(4, &g1_other_fmt).is_none());
        assert!(lookup(5, &g1).is_none());
    }

    #[test]
    fn prebuild_cache_handles_tlas_inline_8_heap_borrowed_lookup_and_shard_cap() {
        let tlas_k1 = PrebuildKey::from_inputs(true, 0, 64, &[]).expect("tlas key");
        let tlas_k2 = PrebuildKey::from_inputs(true, 0, 65, &[]).expect("tlas key");
        assert_ne!(tlas_k1, tlas_k2);

        let make_list = |n: u32| -> Vec<D3D12_RAYTRACING_GEOMETRY_DESC> {
            (0..n)
                .map(|i| D3D12_RAYTRACING_GEOMETRY_DESC {
                    Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                    Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
                    Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                        Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                            VertexCount: 32 + i,
                            IndexCount: 96,
                            ..Default::default()
                        },
                    },
                })
                .collect()
        };

        // Up to 8 geometries stay inline without heap allocation.
        let eight = make_list(8);
        let k_eight = PrebuildKey::from_inputs(false, 4, 8, &eight).expect("inline 8 key");
        assert!(matches!(k_eight.geoms, PrebuildGeoms::Inline { len: 8, .. }));

        // > 8 geometries uses `PrebuildGeoms::Heap` when stored, and hits via borrowed TLS slice.
        let many = make_list(12);
        let k_many = PrebuildKey::from_inputs(false, 4, 12, &many).expect("heap key");
        assert!(matches!(k_many.geoms, PrebuildGeoms::Heap(_)));
        let k_many_same = PrebuildKey::from_inputs(false, 4 | PERFORM_UPDATE, 12, &many).expect("heap key");
        assert_eq!(k_many, k_many_same);

        let cache = new_prebuild_cache();
        let info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO {
            ResultDataMaxSizeInBytes: 65536,
            ScratchDataSizeInBytes: 16384,
            UpdateScratchDataSizeInBytes: 4096,
        };
        prebuild_cache_insert(&cache, k_many, info, PREBUILD_MAX_PER_SHARD);
        let hit = with_prebuild_key_ref(false, 4 | PERFORM_UPDATE, 12, &many, |kr| {
            kr.and_then(|r| prebuild_cache_get(&cache, r))
        })
        .expect("borrowed lookup must hit heap-stored >8-geometry key");
        assert_eq!(hit.ResultDataMaxSizeInBytes, 65536);

        // Verify per-shard cap & half-eviction never allows unbounded shard growth.
        let small_cache = new_prebuild_cache();
        let cap = 8usize;
        for count in 1u32..=256 {
            let k = PrebuildKey::from_inputs(true, 0, count, &[]).expect("tlas key");
            prebuild_cache_insert(&small_cache, k, info, cap);
        }
        for shard in &small_cache {
            let len = shard.read().unwrap().len();
            assert!(len <= cap, "shard exceeded cap {cap}: {len}");
        }
        let total: usize = small_cache.iter().map(|s| s.read().unwrap().len()).sum();
        assert!(total > 0 && total <= PREBUILD_SHARDS * cap);
    }

    #[test]
    fn top_map_mirror_syncs_tlas_entries_and_avoids_in_place_gen_bump() {
        let mut top_map: Option<crate::host::FastMap<u64, u64>> = None;

        // BLAS insert: TOP_MAP untouched, no gen bump.
        let (disp, bumped) = mirror_top_put(&mut top_map, 0x1000, None, None);
        assert!(disp.is_none());
        assert!(!bumped);
        assert!(top_map.is_none());

        // First TLAS insert: inserted into TOP_MAP, gen bumped.
        let (disp, bumped) = mirror_top_put(&mut top_map, 0x2000, Some((0x2000, 100)), None);
        assert!(disp.is_none());
        assert!(bumped);
        assert_eq!(top_map.as_ref().and_then(|m| m.get(&0x2000)), Some(&100));

        // In-place TLAS update at identical GPU VA: TOP_MAP updated, NO gen bump.
        let (disp, bumped) = mirror_top_put(&mut top_map, 0x2000, Some((0x2000, 101)), Some(0x2000));
        assert_eq!(disp, Some(100));
        assert!(!bumped);
        assert_eq!(top_map.as_ref().and_then(|m| m.get(&0x2000)), Some(&101));

        // TLAS moved to a different GPU VA: gen bumped.
        let (disp, bumped) = mirror_top_put(&mut top_map, 0x2000, Some((0x3000, 102)), Some(0x2000));
        assert_eq!(disp, Some(101));
        assert!(bumped);
        assert_eq!(top_map.as_ref().and_then(|m| m.get(&0x2000)), Some(&102));

        // BLAS overwriting TLAS slot: removed from TOP_MAP, gen bumped.
        let (disp, bumped) = mirror_top_put(&mut top_map, 0x2000, None, Some(0x3000));
        assert_eq!(disp, Some(102));
        assert!(bumped);
        assert!(top_map.as_ref().unwrap().is_empty());

        // TLAS insert then removal via `mirror_top_gone`.
        let _ = mirror_top_put(&mut top_map, 0x4000, Some((0x4000, 200)), None);
        assert_eq!(mirror_top_gone(&mut top_map, 0x4000, false), None);
        assert_eq!(top_map.as_ref().and_then(|m| m.get(&0x4000)), Some(&200));
        assert_eq!(mirror_top_gone(&mut top_map, 0x4000, true), Some(200));
        assert!(top_map.as_ref().unwrap().is_empty());
    }

    #[test]
    fn walks_bound_lock_free_said_filter_deduplicates_and_handles_overflow() {
        let filter = SaidFilter::new();

        // First sighting returns true and populates a non-zero slot in `fast`.
        assert!(filter.first_time("0873f80dd84a3c5c"));
        let h = fx_hash_str("0873f80dd84a3c5c");
        assert_ne!(h, 0);
        let base = (h as usize) & 63;
        assert!((0..4).any(|p| filter.fast[(base + p) & 63].load(Ordering::Relaxed) == h));
        // Repeated sighting hits `fast` lock-free and returns false.
        assert!(!filter.first_time("0873f80dd84a3c5c"));

        // Distinct hashes > 64 entries overflow `fast` gracefully into `FastSet<String>`.
        let hashes: Vec<String> = (0..128).map(|i| format!("{i:016x}")).collect();
        for hash in &hashes {
            assert!(filter.first_time(hash), "first call for {hash} must be true");
        }
        for hash in &hashes {
            assert!(!filter.first_time(hash), "repeat call for {hash} must be false");
        }

        // Public entrypoints remain callable with unchanged signatures.
        walks_bound("deadbeef00000001");
        walks_bound("deadbeef00000001");
        walks_unbuilt("deadbeef00000002");
        walks_unbuilt("deadbeef00000002");
    }

    #[test]
    fn update_compatible_allows_omitting_allow_compaction_but_rejects_adding_it() {
        let sig = 0x1234_5678_9ABC_DEF0u64;
        // Original build had ALLOW_UPDATE | ALLOW_COMPACTION | PREFER_FAST_BUILD.
        let compactable_existing = (false, true, ALLOW_UPDATE | ALLOW_COMPACTION | PREFER_FAST_BUILD, sig);
        // Update omitting ALLOW_COMPACTION (avoiding post-build query) must stay compatible.
        assert!(update_compatible(
            compactable_existing,
            false,
            ALLOW_UPDATE | PERFORM_UPDATE | PREFER_FAST_BUILD,
            sig
        ));
        // Update preserving ALLOW_COMPACTION also stays compatible.
        assert!(update_compatible(
            compactable_existing,
            false,
            ALLOW_UPDATE | ALLOW_COMPACTION | PERFORM_UPDATE | PREFER_FAST_BUILD,
            sig
        ));
        // Original build WITHOUT ALLOW_COMPACTION must reject an update adding ALLOW_COMPACTION.
        let non_compactable = (false, true, ALLOW_UPDATE | PREFER_FAST_BUILD, sig);
        assert!(!update_compatible(
            non_compactable,
            false,
            ALLOW_UPDATE | ALLOW_COMPACTION | PERFORM_UPDATE | PREFER_FAST_BUILD,
            sig
        ));
    }

    #[test]
    fn partition_chunks_caps_decoded_and_scratch_and_isolates_oversized_jobs() {
        assert_eq!(MAX_CHUNK_DECODED, 4 << 20);
        assert_eq!(MAX_CHUNK_SCRATCH, 8 << 20);

        // Fits within caps -> single chunk.
        let small = [(1 << 20, 3 << 20), (2 << 20, 4 << 20)];
        assert_eq!(partition_chunks(&small, MAX_CHUNK_DECODED, MAX_CHUNK_SCRATCH), vec![0..2]);

        // Exceeding decoded cap splits cleanly.
        let dec_heavy = [(2 << 20, 0), (2 << 20, 0), (2 << 20, 0), (1 << 20, 0)];
        assert_eq!(partition_chunks(&dec_heavy, MAX_CHUNK_DECODED, MAX_CHUNK_SCRATCH), vec![0..2, 2..4]);

        // Exceeding scratch cap splits cleanly, and a single oversized job gets its own chunk.
        let scr_heavy = [(0, 5 << 20), (0, 5 << 20), (6 << 20, 12 << 20), (0, 3 << 20)];
        assert_eq!(
            partition_chunks(&scr_heavy, MAX_CHUNK_DECODED, MAX_CHUNK_SCRATCH),
            vec![0..1, 1..2, 2..3, 3..4]
        );
    }
}
