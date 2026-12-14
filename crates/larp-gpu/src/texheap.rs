//! Host textures for the textures the title places, cut from heaps that
//! stay.
//!
//! A committed texture is an allocation of the graphics kernel's on
//! Microsoft's runtime, and the title places textures by the thousand a
//! second while it streams: a capture of a drive had 171,774 of them in
//! 150 s at 0.31 ms each on the title's render thread, 72% of the time of
//! its long frames. A texture placed in a heap that
//! is there already asks the kernel for nothing.
//!
//! The heaps and their pieces are D3D12 Memory Allocator's (`d3d12ma/`,
//! built by `build.rs`), behind the functions here: heaps of [`BLOCK`]
//! bytes in two pools of the layer's, by what they may hold
//! (`d3d12ma/shim.cpp` has why the pools are the layer's and their heaps of
//! one size), and a piece taken back when the host destroys the texture
//! placed in it (the piece is the texture's private data).
//!
//! Whether a heap may be made for a texture is the budget's word
//! (`crate::cardmem::may_grow`): while the card's use with one more heap is
//! at or under the target, it may; from there a texture takes free space of
//! the heaps there are, which `crate::mips` holds free by dropping kept
//! textures. A texture that finds no room there has a heap made all the
//! same, counted: it is one the title shows. A texture larger than a heap
//! has a heap of its own, counted.
//!
//! A texture that takes 128 KiB or less at the default 64 KiB is placed
//! on 4 KiB instead where the host allows it and it then takes less
//! (`d3d12ma/shim.cpp` `on_4k`): the title streams tens of thousands of
//! textures smaller than 64 KiB, and at the default each takes that. They
//! have heaps of their own, so that their coming and going leaves the
//! larger textures' heaps whole spaces.
//! Counted with the budget's line (`crate::cardmem`).
//!
//! The layer lets a texture go only once the submissions that name
//! it have finished, so a piece is not taken again while the card may use
//! it. A piece holds what the texture before it held: the levels a
//! placement shows are uploaded before they are read
//! (`crate::texevents`).

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::{HRESULT, Interface};

unsafe extern "C" {
    fn larp_d3d12ma_create(
        device: *mut c_void,
        adapter: *mut c_void,
        block: u64,
        best_fit: i32,
        heaps: *mut *mut c_void,
    ) -> HRESULT;
    fn larp_d3d12ma_texture_in(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        grow: i32,
        away: u64,
        more_than: u64,
        immovable: u32,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
        created_block: *mut u8,
    ) -> HRESULT;
    #[cfg(test)]
    fn larp_d3d12ma_texture(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        grow: i32,
        away: u64,
        more_than: u64,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
        created_block: *mut u8,
    ) -> HRESULT;
    fn larp_d3d12ma_set_frame_index(heaps: *mut c_void, frame: u32);
    fn larp_d3d12ma_bytes(heaps: *mut c_void, all: *mut u64, taken: *mut u64);
    fn larp_d3d12ma_movable_bytes(heaps: *const c_void, used: *mut u64, total: *mut u64);
    fn larp_d3d12ma_trim_empty(heaps: *mut c_void, min_age_ms: u64);
    fn larp_d3d12ma_blocks(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_where(
        heaps: *mut c_void,
        texture: *mut c_void,
        heap: *mut u64,
        used: *mut u64,
        size: *mut u64,
        len: *mut u64,
        fuller: *mut i32,
        pool: *mut i32,
    ) -> i32;
    fn larp_d3d12ma_piece(
        heaps: *mut c_void,
        size: u64,
        alignment: u64,
        target: i32,
        small: i32,
        grow: i32,
        piece: *mut *mut c_void,
        heap: *mut *mut c_void,
        offset: *mut u64,
        how: *mut u32,
        created_block: *mut u8,
    ) -> HRESULT;
    fn larp_d3d12ma_attach(piece: *mut c_void, texture: *mut c_void) -> HRESULT;
    fn larp_d3d12ma_let_go(piece: *mut c_void);
}

/// Where a texture placed here lies (`d3d12ma/shim.cpp` `larp_d3d12ma_where`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Where {
    /// Its heap, as a number.
    pub(crate) heap: u64,
    /// The bytes taken in that heap, the heap's size, and its own piece's.
    pub(crate) used: u64,
    pub(crate) size: u64,
    pub(crate) len: u64,
    /// Another heap of its pool holds more and has its piece's room left
    /// (perhaps in pieces).
    pub(crate) fuller: bool,
    /// The pool index (0: non-RT/DS, 1: RT/DS, 2: 4 KiB small), or -1 if unknown.
    pub(crate) pool: i32,
}

/// Where `texture` lies, if in a heap of the pools (not one of its own, nor
/// a texture not placed here); with `fuller`, whether a fuller heap has its
/// room (a pass over the heaps), else that is false.
pub(crate) fn where_is(texture: &ID3D12Resource, fuller: bool) -> Option<Where> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let mut w = Where { heap: 0, used: 0, size: 0, len: 0, fuller: false, pool: -1 };
    let mut found = 0;
    let asked: *mut i32 = if fuller { &mut found } else { std::ptr::null_mut() };
    // SAFETY: the allocator is live for the run; a live texture; the out
    // pointers are ours (`asked` null: no pass).
    let pooled = unsafe {
        larp_d3d12ma_where(
            allocator.0,
            texture.as_raw(),
            &mut w.heap,
            &mut w.used,
            &mut w.size,
            &mut w.len,
            asked,
            &mut w.pool,
        )
    };
    w.fuller = found != 0;
    (pooled != 0).then_some(w)
}

thread_local! {
    /// Textures made on this thread now are placed in the heaps there are
    /// or not at all, and only in a heap fuller than the one named
    /// ([`strict`]): that heap and its bytes taken.
    static STRICT: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
    /// The last texture made under [`strict`] found no fuller heap: its
    /// piece went back before a texture was made ([`not_fuller`]).
    static NOT_FULLER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Non-target textures made on this thread now are placed in Pool 3
    /// (immovable, 16 MiB blocks) or Pool 4 (immovable small, 4 MiB blocks),
    /// isolated from compactable streamed-mip heaps (Pools 0/2).
    static IMMOVABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Textures made on this thread now only allocate from existing D3D12MA
    /// blocks (`ALLOCATION_FLAG_NEVER_ALLOCATE`), returning `None` cleanly
    /// instead of synchronously calling `CreateHeap1`.
    static EXISTING_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with non-target textures routed to immovable Pools 3/4 so loaded
/// textures and non-handle `texevents` textures never mix into streamed-mip
/// Pools 0/2 and never pin `emptiable_heaps()`.
pub(crate) fn immovable<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            IMMOVABLE.with(|flag| flag.set(self.0));
        }
    }
    let prev = IMMOVABLE.with(|flag| flag.replace(true));
    let _restore = Restore(prev);
    f()
}

/// Runs `f` with textures allocated strictly from already-existing D3D12MA heap
/// blocks (`ALLOCATION_FLAG_NEVER_ALLOCATE`): returns `None` cleanly without
/// logging an error whenever a pool would otherwise need `CreateHeap1`.
#[allow(dead_code)] // Consumed by Wave 2 (`host.rs` non-blocking `mips_send`).
pub(crate) fn try_existing_only<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            EXISTING_ONLY.with(|flag| flag.set(self.0));
        }
    }
    let prev = EXISTING_ONLY.with(|flag| flag.replace(true));
    let _restore = Restore(prev);
    f()
}

/// Runs `f` with the textures it makes placed in the heaps there are or not
/// at all: a move of a texture into a fuller heap (`crate::mips` `compact`)
/// must never make a heap. `away` is the heap the texture leaves and the
/// bytes taken in it ([`Where`]): a piece the allocator finds in that heap,
/// or in one holding no more, goes back before a texture is made in it
/// (the allocator walks its heaps in an order it sorts only a step at a
/// time, so the emptier heap left is often the first with room), and
/// [`not_fuller`] says so.
pub(crate) fn strict<R>(away: (u64, u64), f: impl FnOnce() -> R) -> R {
    /// Back to normal placement however `f` ends (a panic too).
    struct Normal;
    impl Drop for Normal {
        fn drop(&mut self) {
            STRICT.with(|s| s.set(None));
        }
    }
    NOT_FULLER.with(|n| n.set(false));
    STRICT.with(|s| s.set(Some(away)));
    let _normal = Normal;
    f()
}

/// Whether the last texture made under [`strict`] on this thread was not
/// made because its piece would have been in no fuller heap.
pub(crate) fn not_fuller() -> bool {
    NOT_FULLER.with(std::cell::Cell::get)
}

/// What the shim answers for a move into no fuller heap (`E_ABORT`).
const NOT_FULLER_HR: HRESULT = HRESULT(0x8000_4004_u32 as i32);

/// The size of a heap of Pools 0/1 on a card of 14 GiB or more: textures of
/// up to this are cut from such heaps (the allocator's own default size for
/// its heaps). Pools 2 (4 KiB small) and 3 (immovable) cap at 16 MiB.
pub(crate) const BLOCK: u64 = 64 << 20;
/// The size of a heap of Pools 0/1 on a card under 14 GiB (including 12 GB
/// GPUs). A heap goes back only when it is empty, and the title's streamed
/// textures come and go in pieces of a few megabytes: half the size leaves
/// half as much stranded in a heap with one texture left, and lets a heap
/// empty twice as soon.
pub(crate) const SMALL_CARD_BLOCK: u64 = 32 << 20;
/// Cards under this have Pools 0/1 heaps of [`SMALL_CARD_BLOCK`] (32 MiB).
const SMALL_CARD: u64 = 14 << 30;

/// The heap size for a card of `dedicated` bytes of its own memory (0:
/// unknown, the default).
pub(crate) fn block_for(dedicated: u64) -> u64 {
    if dedicated != 0 && dedicated < SMALL_CARD { SMALL_CARD_BLOCK } else { BLOCK }
}

/// The heap size chosen at the allocator's making ([`block_for`]).
static CHOSEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(BLOCK);

/// Total D3D12MA heap blocks (and committed own heaps) created since startup,
/// incremented whenever `created_block != 0` so `Host::mips_send` can detect
/// a synchronous block creation and defer remaining unmade ops to `made_ahead`.
static BLOCKS_MADE_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Title SRV textures placed in immovable Pools 3/4 via [`title_piece`]:
/// total placed and small Pool 4 placed.
static TITLE_SRV_PLACED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TITLE_SRV_SMALL_PLACED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Total number of newly created D3D12MA blocks since startup.
pub(crate) fn blocks_made_total() -> u64 {
    BLOCKS_MADE_TOTAL.load(std::sync::atomic::Ordering::Relaxed)
}

/// Total title SRV textures placed in Pools 3/4, and how many landed in small Pool 4.
#[allow(dead_code)] // Consumed by Wave 2 (`perflog.rs`).
pub(crate) fn title_srv_placed_counts() -> (u64, u64) {
    (
        TITLE_SRV_PLACED.load(std::sync::atomic::Ordering::Relaxed),
        TITLE_SRV_SMALL_PLACED.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// Updates D3D12MA's current frame index (`Allocator::SetCurrentFrameIndex`).
/// Safe no-op before the allocator is initialized.
pub(crate) fn set_frame_index(frame: u32) {
    let Some(allocator) = ALLOCATOR.get().and_then(Option::as_ref) else { return };
    // SAFETY: the allocator is live for the run.
    unsafe { larp_d3d12ma_set_frame_index(allocator.0, frame) };
}

/// The heap size of the pools now.
pub(crate) fn block() -> u64 {
    CHOSEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// The allocator and its pools (the shim's `Heaps`), kept for the run.
struct Allocator(*mut c_void);
// SAFETY: D3D12 Memory Allocator's allocator is made for use from any
// thread (its own locks).
unsafe impl Send for Allocator {}
// SAFETY: as above.
unsafe impl Sync for Allocator {}

static ALLOCATOR: OnceLock<Option<Allocator>> = OnceLock::new();

fn allocator(host: &crate::host::Host) -> Option<&'static Allocator> {
    ALLOCATOR
        .get_or_init(|| {
            // SAFETY: plain queries and object creation; the allocator
            // holds the device and the adapter it is given.
            let made = unsafe {
                (|| -> windows::core::Result<Allocator> {
                    let adapter: IDXGIAdapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?
                        .EnumAdapterByLuid(host.device.GetAdapterLuid())?;
                    let dedicated = adapter.GetDesc().map_or(0, |d| d.DedicatedVideoMemory as u64);
                    let block = block_for(dedicated);
                    CHOSEN.store(block, std::sync::atomic::Ordering::Relaxed);
                    let mut allocator = std::ptr::null_mut();
                    // Best fit only with the packer (`LARP_TEX_COMPACT=1`).
                    let best_fit = crate::mips::packer_on().into();
                    larp_d3d12ma_create(host.device.as_raw(), adapter.as_raw(), block, best_fit, &mut allocator)
                        .ok()?;
                    Ok(Allocator(allocator))
                })()
            };
            match made {
                Ok(allocator) => {
                    tracing::info!(
                        "placed textures: host textures cut from D3D12 Memory Allocator's heaps of {} MB in the \
                         layer's pools, a heap made while the card's budget allows",
                        block() >> 20
                    );
                    Some(allocator)
                }
                Err(e) => {
                    tracing::error!(error = %e, "placed textures: no allocator for their host textures: none is made");
                    None
                }
            }
        })
        .as_ref()
}

/// A host texture of `desc` (the host's layout) in `state`, placed in a
/// piece of a heap of the allocator's (module comment: whether one may be
/// made for it). `None`, said once, if the allocator or the host refuses
/// it.
#[track_caller]
pub(crate) fn texture(
    host: &crate::host::Host,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<(ID3D12Resource, u64)> {
    let allocator = allocator(host)?;
    let mut texture = std::ptr::null_mut();
    let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
    let strict = STRICT.with(std::cell::Cell::get);
    let existing_only = strict.is_none() && EXISTING_ONLY.with(std::cell::Cell::get);
    let immovable = strict.is_none() && IMMOVABLE.with(std::cell::Cell::get);
    let grow: i32 = if strict.is_some() {
        2
    } else if existing_only {
        3
    } else {
        crate::cardmem::may_grow(block()).into()
    };
    let (away, more_than) = strict.unwrap_or((0, 0));
    let perf = crate::perflog::is_enabled();
    let t0 = if perf { crate::perflog::rdtsc_now() } else { 0 };
    let mut created_block = 0u8;
    // SAFETY: the allocator and the device are live; `desc` is a whole
    // description the caller holds; the out pointers are ours.
    let made = unsafe {
        larp_d3d12ma_texture_in(
            allocator.0,
            host.device.as_raw(),
            desc,
            state.0,
            grow,
            away,
            more_than,
            u32::from(immovable),
            &mut texture,
            &mut bytes,
            &mut how,
            &mut saved,
            &mut created_block,
        )
    };
    if created_block != 0 {
        BLOCKS_MADE_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if perf {
            let elapsed_us = crate::perflog::rdtsc_delta_ns(t0) / 1000;
            crate::perflog::note_tex_alloc_us(elapsed_us, 1);
        }
    }
    if made.is_err() || texture.is_null() {
        // A move finding no room, or none fuller, is no error ([`strict`]),
        // and a non-blocking attempt finding no existing room is no error
        // ([`try_existing_only`]).
        if grow == 2 {
            NOT_FULLER.with(|n| n.set(made == NOT_FULLER_HR));
            return None;
        }
        if grow == 3 {
            return None;
        }
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                error = %windows::core::Error::from(made),
                bytes,
                "placed textures: a host texture could not be placed in a heap: none is made (said once)"
            );
        });
        return None;
    }
    match how & 3 {
        1 => crate::cardmem::add(crate::cardmem::PAST_TARGET, 1),
        2 => crate::cardmem::add(crate::cardmem::OWN_HEAP, 1),
        _ => {}
    }
    crate::cardmem::add(crate::cardmem::PLACED, 1);
    if how & 4 != 0 {
        crate::cardmem::add(crate::cardmem::PLACED_SMALL, 1);
        crate::cardmem::add(crate::cardmem::PLACED_SMALL_SAVED, saved);
    }
    crate::made::at("texture placed in a heap", bytes);
    // SAFETY: a reference the call gave us.
    Some((unsafe { ID3D12Resource::from_raw(texture) }, bytes))
}

/// Parses `LARP_TITLE_TEXTURES_IN_HEAPS`: defaults **ON** on both Windows and
/// Wine; `0` / `off` / `false` / `no` opts out.
fn title_textures_in_heaps_from(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_TITLE_TEXTURES_IN_HEAPS", value).unwrap_or(true)
}

/// Whether the title's non-target/non-UAV texture objects are placed in
/// immovable Pools 3/4 instead of committed (`CreateCommittedResource3`):
/// default **ON** on both Windows and Wine; `LARP_TITLE_TEXTURES_IN_HEAPS=0`
/// opts out.
pub(crate) fn title_textures_in_heaps() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = title_textures_in_heaps_from(std::env::var_os("LARP_TITLE_TEXTURES_IN_HEAPS").as_deref());
        tracing::info!(
            on,
            wine = crate::host::on_wine(),
            "title textures: non-target/non-UAV texture objects placed in immovable Pools 3/4 \
             (default on; LARP_TITLE_TEXTURES_IN_HEAPS=0 opts out)"
        );
        on
    })
}

/// A piece of a heap of the pools for a title's texture object, which the
/// caller places in it (`crate::resource` `host_texture`, with the
/// enhanced-barrier layout, clear value and castable formats the title's
/// texture has) and then gives the piece to ([`Piece::attach`]).
///
/// A committed texture's memory is its own, and vkd3d-proton cuts the small
/// ones from chunks of 16 MiB that it frees with their last texture: both go
/// back to the driver when the title releases the texture, and the title
/// reads some of them later (#1181: point-light shadow maps in a chunk, read
/// 51 s after it was freed; a 2048x2048 texture read 8 to 11 s after). On
/// native Windows, placing title SRV textures in immovable Pools 3/4 also
/// avoids hundreds of thousands of `CreateCommittedResource3` kernel calls.
pub(crate) struct Piece {
    piece: *mut c_void,
    heap: windows::Win32::Graphics::Direct3D12::ID3D12Heap,
    offset: u64,
    size: u64,
}

impl Piece {
    pub(crate) fn heap(&self) -> &windows::Win32::Graphics::Direct3D12::ID3D12Heap {
        &self.heap
    }

    pub(crate) fn offset(&self) -> u64 {
        self.offset
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// `texture`, placed in the piece, holds it until the host destroys it.
    /// `false` where it cannot be made to: the caller lets the texture go.
    pub(crate) fn attach(mut self, texture: &ID3D12Resource) -> bool {
        let piece = std::mem::replace(&mut self.piece, std::ptr::null_mut());
        // SAFETY: a piece of ours and a live texture; the call takes our
        // reference on the piece.
        unsafe { larp_d3d12ma_attach(piece, texture.as_raw()) }.is_ok()
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        if !self.piece.is_null() {
            // SAFETY: a piece of ours no texture took.
            unsafe { larp_d3d12ma_let_go(self.piece) };
        }
    }
}

/// A piece for a texture of `desc` (castable to `casts`), where it fits a
/// heap (larger ones stay committed). A small texture that is no target is
/// put on 4 KiB where the host allows that and it then takes less: `desc`
/// then names that alignment, as the placed texture's description must.
pub(crate) fn title_piece(
    host: &crate::host::Host,
    desc: &mut windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC1,
    casts: &[u32],
) -> Option<Piece> {
    if !title_textures_in_heaps() {
        return None;
    }
    let allocator = allocator(host)?;
    let (size, alignment) = if casts.is_empty() {
        // SAFETY: a plain query on a live device.
        let info = unsafe { host.device.GetResourceAllocationInfo(0, &[plain_desc(desc)]) };
        (info.SizeInBytes, info.Alignment)
    } else {
        crate::poolheap::castable_info(host, &plain_desc(desc), casts)?
    };
    piece_for(
        allocator,
        &host.device,
        desc,
        size,
        alignment,
        casts.is_empty(),
        crate::cardmem::may_grow(block()),
    )
}

/// The plain description of `d` (no sampler feedback region), for the size queries.
fn plain_desc(d: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC1) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: d.Dimension,
        Alignment: d.Alignment,
        Width: d.Width,
        Height: d.Height,
        DepthOrArraySize: d.DepthOrArraySize,
        MipLevels: d.MipLevels,
        Format: d.Format,
        SampleDesc: d.SampleDesc,
        Layout: d.Layout,
        Flags: d.Flags,
    }
}

/// Whether a texture of `size` on `alignment` (as the device answered) can
/// be a piece of a heap of `block` bytes, the pools' heap size this run
/// ([`block`]); larger ones stay committed.
fn fits_a_heap(size: u64, alignment: u64, block: u64) -> bool {
    size != u64::MAX && alignment != 0 && size <= block
}

/// Maximum size of a title SRV texture placed in immovable Pool 3 (capped at 16 MiB
/// so `larp_d3d12ma_piece` never spills into `ALLOCATION_FLAG_COMMITTED` / `OWN_HEAP`).
const TITLE_POOL_CAP: u64 = 16 << 20;
/// Size threshold at or below which title SRV textures route to immovable Pool 4 (4 MiB).
const TITLE_SMALL_MAX: u64 = 64 << 10;

/// Effective maximum piece size for title SRV textures placed in Pool 3.
fn title_pool_limit(block: u64) -> u64 {
    block.min(TITLE_POOL_CAP)
}

/// Whether `flags` allow placing a title texture in immovable Pools 3/4:
/// RT (0x1), DS (0x2), and UAV (0x4) stay committed with `Priority::Elevated`.
fn title_flags_placeable(flags: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAGS) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    (flags
        & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
            | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
            | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS))
    .0 == 0
}

/// Whether `desc` satisfies the D3D12 4 KiB small-resource placement tile rule
/// (`<= 16` 4-KiB tiles in mip0, matching `D3D12MemAlloc.cpp` `CanUseSmallAlignment`).
/// Pre-checking this before probing `Alignment = 4096` prevents Debug Layer Error #721
/// (`CREATERESOURCE_INVALIDALIGNMENT`).
fn can_use_small_alignment(desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC1) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE1D, D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_DIMENSION_TEXTURE3D,
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_TEXTURE_LAYOUT_UNKNOWN,
    };
    use windows::Win32::Graphics::Dxgi::Common::*;

    if desc.SampleDesc.Count != 1
        || desc.Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN
        || desc.Width == 0
        || desc.Width > u64::from(u32::MAX)
        || (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0
    {
        return false;
    }

    // (bits_per_pixel, is_compressed); excludes depth/stencil/planar and 96-bpp formats.
    let (bpp, compressed): (u32, bool) = match desc.Format {
        DXGI_FORMAT_R32G32B32A32_TYPELESS
        | DXGI_FORMAT_R32G32B32A32_FLOAT
        | DXGI_FORMAT_R32G32B32A32_UINT
        | DXGI_FORMAT_R32G32B32A32_SINT => (128, false),
        DXGI_FORMAT_R16G16B16A16_TYPELESS
        | DXGI_FORMAT_R16G16B16A16_FLOAT
        | DXGI_FORMAT_R16G16B16A16_UNORM
        | DXGI_FORMAT_R16G16B16A16_UINT
        | DXGI_FORMAT_R16G16B16A16_SNORM
        | DXGI_FORMAT_R16G16B16A16_SINT
        | DXGI_FORMAT_R32G32_TYPELESS
        | DXGI_FORMAT_R32G32_FLOAT
        | DXGI_FORMAT_R32G32_UINT
        | DXGI_FORMAT_R32G32_SINT => (64, false),
        DXGI_FORMAT_R10G10B10A2_TYPELESS
        | DXGI_FORMAT_R10G10B10A2_UNORM
        | DXGI_FORMAT_R10G10B10A2_UINT
        | DXGI_FORMAT_R11G11B10_FLOAT
        | DXGI_FORMAT_R8G8B8A8_TYPELESS
        | DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        | DXGI_FORMAT_R8G8B8A8_UINT
        | DXGI_FORMAT_R8G8B8A8_SNORM
        | DXGI_FORMAT_R8G8B8A8_SINT
        | DXGI_FORMAT_R16G16_TYPELESS
        | DXGI_FORMAT_R16G16_FLOAT
        | DXGI_FORMAT_R16G16_UNORM
        | DXGI_FORMAT_R16G16_UINT
        | DXGI_FORMAT_R16G16_SNORM
        | DXGI_FORMAT_R16G16_SINT
        | DXGI_FORMAT_R32_TYPELESS
        | DXGI_FORMAT_R32_FLOAT
        | DXGI_FORMAT_R32_UINT
        | DXGI_FORMAT_R32_SINT
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8X8_UNORM
        | DXGI_FORMAT_B8G8R8A8_TYPELESS
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        | DXGI_FORMAT_B8G8R8X8_TYPELESS
        | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB => (32, false),
        DXGI_FORMAT_R8G8_TYPELESS
        | DXGI_FORMAT_R8G8_UNORM
        | DXGI_FORMAT_R8G8_UINT
        | DXGI_FORMAT_R8G8_SNORM
        | DXGI_FORMAT_R8G8_SINT
        | DXGI_FORMAT_R16_TYPELESS
        | DXGI_FORMAT_R16_FLOAT
        | DXGI_FORMAT_R16_UNORM
        | DXGI_FORMAT_R16_UINT
        | DXGI_FORMAT_R16_SNORM
        | DXGI_FORMAT_R16_SINT
        | DXGI_FORMAT_B5G6R5_UNORM
        | DXGI_FORMAT_B5G5R5A1_UNORM => (16, false),
        DXGI_FORMAT_R8_TYPELESS
        | DXGI_FORMAT_R8_UNORM
        | DXGI_FORMAT_R8_UINT
        | DXGI_FORMAT_R8_SNORM
        | DXGI_FORMAT_R8_SINT
        | DXGI_FORMAT_A8_UNORM => (8, false),
        DXGI_FORMAT_BC1_TYPELESS
        | DXGI_FORMAT_BC1_UNORM
        | DXGI_FORMAT_BC1_UNORM_SRGB
        | DXGI_FORMAT_BC4_TYPELESS
        | DXGI_FORMAT_BC4_UNORM
        | DXGI_FORMAT_BC4_SNORM => (4, true),
        DXGI_FORMAT_BC2_TYPELESS
        | DXGI_FORMAT_BC2_UNORM
        | DXGI_FORMAT_BC2_UNORM_SRGB
        | DXGI_FORMAT_BC3_TYPELESS
        | DXGI_FORMAT_BC3_UNORM
        | DXGI_FORMAT_BC3_UNORM_SRGB
        | DXGI_FORMAT_BC5_TYPELESS
        | DXGI_FORMAT_BC5_UNORM
        | DXGI_FORMAT_BC5_SNORM
        | DXGI_FORMAT_BC6H_TYPELESS
        | DXGI_FORMAT_BC6H_UF16
        | DXGI_FORMAT_BC6H_SF16
        | DXGI_FORMAT_BC7_TYPELESS
        | DXGI_FORMAT_BC7_UNORM
        | DXGI_FORMAT_BC7_UNORM_SRGB => (8, true),
        _ => return false,
    };

    let (size_x, size_y, size_z, bits_per_unit) = match desc.Dimension {
        D3D12_RESOURCE_DIMENSION_TEXTURE1D => {
            if compressed {
                return false;
            }
            (desc.Width as u32, 1u32, 1u32, bpp)
        }
        D3D12_RESOURCE_DIMENSION_TEXTURE2D => {
            if desc.Height == 0 {
                return false;
            }
            if compressed {
                ((desc.Width as u32).div_ceil(4), desc.Height.div_ceil(4), 1u32, bpp * 16)
            } else {
                (desc.Width as u32, desc.Height, 1u32, bpp)
            }
        }
        D3D12_RESOURCE_DIMENSION_TEXTURE3D => {
            if desc.Height == 0 || desc.DepthOrArraySize == 0 {
                return false;
            }
            if compressed {
                (
                    (desc.Width as u32).div_ceil(4),
                    desc.Height.div_ceil(4),
                    u32::from(desc.DepthOrArraySize),
                    bpp * 16,
                )
            } else {
                (desc.Width as u32, desc.Height, u32::from(desc.DepthOrArraySize), bpp)
            }
        }
        _ => return false,
    };

    let (tile_w, tile_h, tile_d): (u32, u32, u32) = match (desc.Dimension, bits_per_unit) {
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 8) => (4096, 1, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 16) => (2048, 1, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 32) => (1024, 1, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 64) => (512, 1, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 128) => (256, 1, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 8) => (64, 64, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 16) => (64, 32, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 32) => (32, 32, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 64) => (32, 16, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 128) => (16, 16, 1),
        (D3D12_RESOURCE_DIMENSION_TEXTURE3D, 8) => (16, 16, 16),
        (D3D12_RESOURCE_DIMENSION_TEXTURE3D, 16) => (16, 16, 8),
        (D3D12_RESOURCE_DIMENSION_TEXTURE3D, 32) => (16, 8, 8),
        (D3D12_RESOURCE_DIMENSION_TEXTURE3D, 64) => (8, 8, 8),
        (D3D12_RESOURCE_DIMENSION_TEXTURE3D, 128) => (8, 8, 4),
        _ => return false,
    };

    let tiles = u64::from(size_x.div_ceil(tile_w))
        .saturating_mul(u64::from(size_y.div_ceil(tile_h)))
        .saturating_mul(u64::from(size_z.div_ceil(tile_d)));
    tiles <= 16
}

/// [`title_piece`] past the switch and the size query: a piece of
/// `allocator`'s immovable Pools 3/4 of `size` on `alignment` (what `device`
/// answered for `desc`, with its castable formats where it has any: `uncast`
/// without), a heap made for it if `grow`.
fn piece_for(
    allocator: &Allocator,
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    desc: &mut windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC1,
    mut size: u64,
    mut alignment: u64,
    uncast: bool,
    grow: bool,
) -> Option<Piece> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT, ID3D12Heap};
    // Render targets, depth targets, and UAV textures stay committed with
    // `Priority::Elevated`; only non-target/non-UAV SRV textures <= 16 MiB
    // are placed in immovable Pools 3/4.
    if !title_flags_placeable(desc.Flags) {
        return None;
    }
    if !fits_a_heap(size, alignment, title_pool_limit(block())) {
        return None;
    }
    // Pre-check D3D12 tile eligibility before probing 4 KiB alignment so
    // `LARP_D3D12_DEBUG=1` never emits Error #721 (`CREATERESOURCE_INVALIDALIGNMENT`).
    let mut small = false;
    let mut saved = 0u64;
    if uncast && size <= 128 << 10 && desc.Alignment == 0 && can_use_small_alignment(desc) {
        let mut on = plain_desc(desc);
        on.Alignment = u64::from(D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT);
        // SAFETY: as above.
        let info = unsafe { device.GetResourceAllocationInfo(0, &[on]) };
        if info.SizeInBytes != u64::MAX && info.Alignment == on.Alignment && info.SizeInBytes < size {
            saved = size - info.SizeInBytes;
            (size, alignment, small) = (info.SizeInBytes, info.Alignment, true);
            desc.Alignment = on.Alignment;
        }
    }
    // Route small textures (4 KiB aligned or <= 64 KiB) to Pool 4 (4 MiB, MinBlockCount=1),
    // larger <= 16 MiB textures to Pool 3 (16 MiB).
    let small_pool = small || size <= TITLE_SMALL_MAX;
    let grow_mode: i32 = if EXISTING_ONLY.with(std::cell::Cell::get) { 3 } else { grow.into() };
    let (mut piece, mut heap, mut offset, mut how) = (std::ptr::null_mut(), std::ptr::null_mut(), 0u64, 0u32);
    let perf = crate::perflog::is_enabled();
    let t0 = if perf { crate::perflog::rdtsc_now() } else { 0 };
    let mut created_block = 0u8;
    // SAFETY: the allocator is live; the out pointers are ours.
    let taken = unsafe {
        larp_d3d12ma_piece(
            allocator.0,
            size,
            alignment,
            0,
            small_pool.into(),
            grow_mode,
            &mut piece,
            &mut heap,
            &mut offset,
            &mut how,
            &mut created_block,
        )
    };
    if created_block != 0 {
        BLOCKS_MADE_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if perf {
            let elapsed_us = crate::perflog::rdtsc_delta_ns(t0) / 1000;
            crate::perflog::note_tex_alloc_us(elapsed_us, 1);
        }
    }
    if taken.is_err() || piece.is_null() {
        desc.Alignment = 0;
        return None;
    }
    // SAFETY: the piece's heap, live while the piece is; the clone is a
    // reference of our own.
    let Some(heap) = (unsafe { ID3D12Heap::from_raw_borrowed(&heap) }).cloned() else {
        // SAFETY: a piece of ours.
        unsafe { larp_d3d12ma_let_go(piece) };
        desc.Alignment = 0;
        return None;
    };
    match how & 3 {
        1 => crate::cardmem::add(crate::cardmem::PAST_TARGET, 1),
        2 => crate::cardmem::add(crate::cardmem::OWN_HEAP, 1),
        _ => {}
    }
    crate::cardmem::add(crate::cardmem::PLACED, 1);
    if small {
        crate::cardmem::add(crate::cardmem::PLACED_SMALL, 1);
        crate::cardmem::add(crate::cardmem::PLACED_SMALL_SAVED, saved);
    }
    TITLE_SRV_PLACED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if small_pool {
        TITLE_SRV_SMALL_PLACED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    crate::made::at("title texture placed in a heap", size);
    Some(Piece { piece, heap, offset, size })
}

/// Bytes `(used, total)` across movable pools ONLY (Pools 0 and 2), excluding
/// immovable Pools 3/4 and at most 1 intentionally kept empty hysteresis block
/// per movable pool. Returns `(0, 0)` before the allocator is initialized.
#[allow(dead_code)] // Consumed by Wave 2 (`mips.rs` packer budget).
pub(crate) fn movable_bytes() -> (u64, u64) {
    let Some(allocator) = ALLOCATOR.get().and_then(Option::as_ref) else {
        return (0, 0);
    };
    let (mut used, mut total) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { larp_d3d12ma_movable_bytes(allocator.0, &mut used, &mut total) };
    (used, total)
}

/// Trims aged empty hysteresis blocks across all 5 pools (respecting each
/// pool's `MinBlockCount`, so Pool 4 retains its 1 preallocated 4 MiB block).
/// Safe no-op before the allocator is initialized.
pub(crate) fn trim_empty(min_age_ms: u64) {
    let Some(allocator) = ALLOCATOR.get().and_then(Option::as_ref) else {
        return;
    };
    // SAFETY: the allocator is live for the run.
    unsafe { larp_d3d12ma_trim_empty(allocator.0, min_age_ms) };
}

/// The bytes of the heaps on the card and, of them, those in pieces taken
/// (the allocator's own counts); `None` before the first texture. A piece
/// given back is free space of its heap, for the next texture: the heap
/// itself goes back to the system only when it is empty, so letting
/// textures go lowers the second figure and, as a rule, not the card's
/// memory in use.
pub(crate) fn bytes() -> Option<[u64; 2]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut heaps, mut taken) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { larp_d3d12ma_bytes(allocator.0, &mut heaps, &mut taken) };
    Some([heaps, taken])
}

/// The pools' heaps, their count and bytes, and the bytes of all the
/// allocator's heaps (the rest are heaps of one texture); `None` before
/// the first texture. A pass over the heaps: for a line, not a frame.
pub(crate) fn blocks() -> Option<[u64; 3]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut count, mut pooled, mut all, mut taken) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe {
        larp_d3d12ma_blocks(allocator.0, &mut count, &mut pooled);
        larp_d3d12ma_bytes(allocator.0, &mut all, &mut taken);
    }
    Some([count, pooled, all])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_placement_holds_only_inside_and_only_on_its_thread() {
        assert_eq!(STRICT.with(std::cell::Cell::get), None);
        let inside = strict((7, 9), || {
            // Another thread making textures now may still make a heap.
            let other = std::thread::spawn(|| STRICT.with(std::cell::Cell::get)).join().unwrap();
            (STRICT.with(std::cell::Cell::get), other)
        });
        assert_eq!(inside, (Some((7, 9)), None));
        assert_eq!(STRICT.with(std::cell::Cell::get), None, "back to normal placement after");
        // A panic inside leaves it normal too.
        assert!(std::panic::catch_unwind(|| strict((7, 9), || panic!("making failed"))).is_err());
        assert_eq!(STRICT.with(std::cell::Cell::get), None, "back to normal placement after a panic");
        // A new strict call starts with no "not fuller" left from the one before.
        NOT_FULLER.with(|n| n.set(true));
        strict((7, 9), || assert!(!not_fuller()));
    }

    unsafe extern "C" {
        fn larp_d3d12ma_test_count_fault() -> i32;
        fn larp_d3d12ma_test_lands_fuller() -> i32;
        fn larp_d3d12ma_test_counted() -> i32;
        fn larp_d3d12ma_test_over_count() -> i32;
    }

    /// A heap's count past its size (one that stayed after its heap went,
    /// counted again for a later heap at the same address) is never read
    /// as room, nor as a fuller heap to move to: `d3d12ma/shim.cpp`
    /// `has_room`, which does not subtract unchecked.
    #[test]
    fn a_count_past_a_heaps_size_is_no_room_and_no_fuller_heap() {
        let _one = counts();
        // SAFETY: a test function of the shim's with no arguments, no device.
        // A bit a case: no wrap past the size; room to the byte; the stale
        // heap counted again is no fuller heap; a rightly counted one beside
        // it is; a move's piece may land in that one only.
        assert_eq!(unsafe { larp_d3d12ma_test_over_count() }, 0b1_1111);
    }

    /// The shim's heap counts are the process's: the tests that put heaps
    /// in them, or look at how many there are, run one at a time.
    static COUNTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn counts() -> std::sync::MutexGuard<'static, ()> {
        COUNTS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Without the packer (`LARP_TEX_COMPACT` unset: `best_fit` 0) a
    /// texture placed and let go leaves the heaps' counts empty all along:
    /// nothing is counted, so nothing takes their lock. With it, the heap
    /// is counted while the texture lives and not after. On the software
    /// adapter (WARP), so it needs no graphics card; where no device can
    /// be made on it, it says so and checks nothing.
    #[test]
    fn without_the_packer_a_placed_texture_is_not_counted() {
        use super::{larp_d3d12ma_create, larp_d3d12ma_texture, larp_d3d12ma_where};
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter};
        use windows::Win32::Graphics::Dxgi::IDXGIFactory4;
        use windows::core::Interface;

        let _one = counts();
        // SAFETY: plain DXGI and D3D12 calls with valid out pointers.
        let made = unsafe {
            (|| -> windows::core::Result<(IDXGIAdapter, ID3D12Device)> {
                let adapter: IDXGIAdapter =
                    CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?.EnumWarpAdapter()?;
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
                Ok((adapter, device.expect("a device")))
            })()
        };
        let (adapter, device) = match made {
            Ok(made) => made,
            Err(e) => {
                eprintln!("no device on the software adapter ({e}): not checked here");
                return;
            }
        };
        // 256 KiB of levels: over what is placed on 4 KiB, under a heap.
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        // SAFETY: a test function of the shim's with no arguments.
        let counted = || unsafe { larp_d3d12ma_test_counted() };
        assert_eq!(counted(), 0, "no heap is counted before");
        for (best_fit, while_alive) in [(0, 0), (1, 1)] {
            let mut heaps = std::ptr::null_mut();
            // SAFETY: the device and the adapter are live; the allocator made
            // holds them (it is not let go: a test's, with the process).
            unsafe { larp_d3d12ma_create(device.as_raw(), adapter.as_raw(), super::BLOCK, best_fit, &mut heaps) }
                .ok()
                .expect("an allocator");
            let mut texture = std::ptr::null_mut();
            let (mut bytes, mut how, mut saved, mut created_block) = (0u64, 0u32, 0u64, 0u8);
            // SAFETY: as `super::texture`'s call; a heap may be made (`grow` 1).
            unsafe {
                larp_d3d12ma_texture(
                    heaps,
                    device.as_raw(),
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON.0,
                    1,
                    0,
                    0,
                    &mut texture,
                    &mut bytes,
                    &mut how,
                    &mut saved,
                    &mut created_block,
                )
            }
            .ok()
            .expect("a texture");
            assert_eq!(how & 3, 0, "placed in a pool's heap (best_fit {best_fit})");
            assert_eq!(created_block, 1, "first texture in fresh pool creates a block (best_fit {best_fit})");
            // SAFETY: a reference the call gave us.
            let texture = unsafe { ID3D12Resource::from_raw(texture) };
            assert_eq!(counted(), while_alive, "heaps counted while the texture lives (best_fit {best_fit})");
            let (mut heap, mut used, mut size, mut len, mut pool) = (0u64, 0u64, 0u64, 0u64, -1i32);
            // SAFETY: the allocator and the texture are live; the out pointers are ours.
            let pooled = unsafe {
                let no_pass = std::ptr::null_mut();
                larp_d3d12ma_where(
                    heaps,
                    texture.as_raw(),
                    &mut heap,
                    &mut used,
                    &mut size,
                    &mut len,
                    no_pass,
                    &mut pool,
                )
            };
            assert_eq!(pooled, while_alive, "the packer finds it only where it is counted (best_fit {best_fit})");
            if best_fit == 1 {
                assert_eq!((used, size, pool), (bytes, super::BLOCK, 0), "its heap holds its bytes alone");
            }
            drop(texture);
            // (Up to 2 s: a host may destroy a texture a little after its last reference goes.)
            let gone = (0..200).any(|_| {
                let gone = counted() == 0;
                if !gone {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                gone
            });
            assert!(gone, "no heap is counted after the texture went (best_fit {best_fit}): {}", counted());
        }
    }

    /// Pool 3 isolates immovable textures into 16 MiB blocks excluded from
    /// compaction (`USE` / `larp_d3d12ma_where`), Pool 4 preallocates 1 4 MiB
    /// block (`MinBlockCount = 1`) for immovable small textures, Pool 2 caps
    /// 4 KiB small textures at 16 MiB blocks, existing-block reuses report
    /// `created_block == 0` via the `NEVER_ALLOCATE` fast path, `grow == 3`
    /// never creates a new block, `movable_bytes` excludes Pools 3/4 and empty
    /// hysteresis spare blocks, and `trim_empty` reclaims empty blocks while
    /// keeping Pool 4's minimum block.
    #[test]
    fn immovable_pool3_small_pool2_and_never_allocate_fast_path() {
        use super::{
            larp_d3d12ma_blocks, larp_d3d12ma_bytes, larp_d3d12ma_create, larp_d3d12ma_movable_bytes,
            larp_d3d12ma_set_frame_index, larp_d3d12ma_texture_in, larp_d3d12ma_trim_empty, larp_d3d12ma_where,
        };
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
        use windows::core::Interface;

        let _one = counts();
        // SAFETY: plain DXGI and D3D12 calls with valid out pointers.
        let made = unsafe {
            (|| -> windows::core::Result<(IDXGIAdapter, ID3D12Device)> {
                let adapter: IDXGIAdapter =
                    CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?.EnumWarpAdapter()?;
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
                Ok((adapter, device.expect("a device")))
            })()
        };
        let (adapter, device) = match made {
            Ok(made) => made,
            Err(e) => {
                eprintln!("no device on the software adapter ({e}): not checked here");
                return;
            }
        };
        let mut heaps = std::ptr::null_mut();
        // SAFETY: device and adapter live for this test.
        unsafe { larp_d3d12ma_create(device.as_raw(), adapter.as_raw(), super::BLOCK, 1, &mut heaps) }
            .ok()
            .expect("an allocator");
        // SAFETY: live allocator.
        unsafe { larp_d3d12ma_set_frame_index(heaps, 42) };

        // Pool 4 starts with MinBlockCount = 1 (4 MiB), excluded from movable_bytes.
        let (mut init_blocks, mut init_block_bytes, mut mov_used, mut mov_total) = (0u64, 0u64, 0u64, 0u64);
        // SAFETY: live allocator.
        unsafe {
            larp_d3d12ma_blocks(heaps, &mut init_blocks, &mut init_block_bytes);
            larp_d3d12ma_movable_bytes(heaps, &mut mov_used, &mut mov_total);
        }
        assert_eq!(init_blocks, 1, "Pool 4 starts with MinBlockCount = 1");
        assert_eq!(init_block_bytes, 4 << 20, "Pool 4 preallocated block is 4 MiB");
        assert_eq!((mov_used, mov_total), (0, 0), "Pool 4 excluded from movable_bytes");

        let desc_256 = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };

        // 0. Non-blocking `grow == 3` fails cleanly when Pool 3 has no block yet.
        let (mut raw_nb, mut bytes_nb, mut how_nb, mut saved_nb, mut created_nb) =
            (std::ptr::null_mut(), 0u64, 0u32, 0u64, 0u8);
        // SAFETY: live allocator and device.
        let nb_hr = unsafe {
            larp_d3d12ma_texture_in(
                heaps,
                device.as_raw(),
                &desc_256,
                D3D12_RESOURCE_STATE_COMMON.0,
                3,
                0,
                0,
                1,
                &mut raw_nb,
                &mut bytes_nb,
                &mut how_nb,
                &mut saved_nb,
                &mut created_nb,
            )
        };
        assert!(nb_hr.is_err(), "grow == 3 must fail without creating a Pool 3 block");
        assert_eq!(created_nb, 0);

        // 1. Immovable texture -> Pool 3 (16 MiB block), excluded from `USE` / `where` / `movable_bytes`.
        let (mut raw_imm, mut bytes_imm, mut how_imm, mut saved_imm, mut created_imm) =
            (std::ptr::null_mut(), 0u64, 0u32, 0u64, 0u8);
        // SAFETY: live allocator and device.
        unsafe {
            larp_d3d12ma_texture_in(
                heaps,
                device.as_raw(),
                &desc_256,
                D3D12_RESOURCE_STATE_COMMON.0,
                1,
                0,
                0,
                1,
                &mut raw_imm,
                &mut bytes_imm,
                &mut how_imm,
                &mut saved_imm,
                &mut created_imm,
            )
        }
        .ok()
        .expect("immovable texture");
        assert_eq!(created_imm, 1, "first Pool 3 texture creates a 16 MiB block");
        // SAFETY: reference returned by the call.
        let tex_imm = unsafe { ID3D12Resource::from_raw(raw_imm) };
        // SAFETY: shim test query.
        assert_eq!(unsafe { larp_d3d12ma_test_counted() }, 0, "Pool 3 is excluded from packer USE map");
        let (mut heap, mut used, mut size, mut len, mut pool) = (0u64, 0u64, 0u64, 0u64, -1i32);
        // SAFETY: live allocator and texture.
        let pooled_imm = unsafe {
            larp_d3d12ma_where(
                heaps,
                tex_imm.as_raw(),
                &mut heap,
                &mut used,
                &mut size,
                &mut len,
                std::ptr::null_mut(),
                &mut pool,
            )
        };
        assert_eq!(pooled_imm, 0, "Pool 3 texture is non-compactable in larp_d3d12ma_where");
        let (mut block_count, mut block_bytes, mut all_bytes, mut taken_bytes) = (0u64, 0u64, 0u64, 0u64);
        // SAFETY: live allocator.
        unsafe {
            larp_d3d12ma_blocks(heaps, &mut block_count, &mut block_bytes);
            larp_d3d12ma_bytes(heaps, &mut all_bytes, &mut taken_bytes);
            larp_d3d12ma_movable_bytes(heaps, &mut mov_used, &mut mov_total);
        }
        assert_eq!(block_count, 2, "Pool 4 (4 MiB) + Pool 3 (16 MiB) blocks");
        assert_eq!(block_bytes, 20 << 20, "Pool 4 (4 MiB) + Pool 3 (16 MiB) block bytes");
        assert_eq!(all_bytes, 20 << 20, "Pool 4 + Pool 3 block bytes included in allocator total");
        assert_eq!(taken_bytes, bytes_imm, "Pool 3 allocation bytes included in allocator taken");
        assert_eq!((mov_used, mov_total), (0, 0), "Pool 3 excluded from movable_bytes");

        // 2. Second immovable texture with `grow == 3` reuses existing Pool 3 block -> created_block == 0!
        let (mut raw_imm2, mut bytes_imm2, mut how_imm2, mut saved_imm2, mut created_imm2) =
            (std::ptr::null_mut(), 0u64, 0u32, 0u64, 1u8);
        // SAFETY: live allocator and device.
        unsafe {
            larp_d3d12ma_texture_in(
                heaps,
                device.as_raw(),
                &desc_256,
                D3D12_RESOURCE_STATE_COMMON.0,
                3,
                0,
                0,
                1,
                &mut raw_imm2,
                &mut bytes_imm2,
                &mut how_imm2,
                &mut saved_imm2,
                &mut created_imm2,
            )
        }
        .ok()
        .expect("second immovable texture via grow == 3");
        assert_eq!(created_imm2, 0, "existing-block reuse via NEVER_ALLOCATE reports created_block == 0");
        // SAFETY: reference returned by the call.
        let tex_imm2 = unsafe { ID3D12Resource::from_raw(raw_imm2) };

        // 3. Movable small texture: if WARP allows 4 KiB placement (how & 4 != 0), Pool 2 block size is 16 MiB.
        let desc_small = D3D12_RESOURCE_DESC { Width: 32, Height: 32, ..desc_256 };
        let (mut raw_small, mut bytes_small, mut how_small, mut saved_small, mut created_small) =
            (std::ptr::null_mut(), 0u64, 0u32, 0u64, 0u8);
        // SAFETY: live allocator and device.
        unsafe {
            larp_d3d12ma_texture_in(
                heaps,
                device.as_raw(),
                &desc_small,
                D3D12_RESOURCE_STATE_COMMON.0,
                1,
                0,
                0,
                0,
                &mut raw_small,
                &mut bytes_small,
                &mut how_small,
                &mut saved_small,
                &mut created_small,
            )
        }
        .ok()
        .expect("small movable texture");
        // SAFETY: reference returned by the call.
        let tex_small = unsafe { ID3D12Resource::from_raw(raw_small) };
        // Movable texture IS reflected in `movable_bytes`.
        // SAFETY: live allocator.
        unsafe { larp_d3d12ma_movable_bytes(heaps, &mut mov_used, &mut mov_total) };
        assert_eq!(mov_used, bytes_small, "movable texture counted in movable_bytes used");
        assert!(mov_total >= (16 << 20), "movable pool block counted in movable_bytes total");
        if how_small & 4 != 0 {
            let (mut s_heap, mut s_used, mut s_size, mut s_len, mut s_pool) = (0u64, 0u64, 0u64, 0u64, -1i32);
            // SAFETY: live allocator and texture.
            let pooled_small = unsafe {
                larp_d3d12ma_where(
                    heaps,
                    tex_small.as_raw(),
                    &mut s_heap,
                    &mut s_used,
                    &mut s_size,
                    &mut s_len,
                    std::ptr::null_mut(),
                    &mut s_pool,
                )
            };
            assert_eq!(pooled_small, 1);
            assert_eq!((s_pool, s_size), (2, 16 << 20), "Pool 2 reports 16 MiB block size");
        }

        drop((tex_small, tex_imm2, tex_imm));
        let gone = (0..200).any(|_| {
            // SAFETY: shim test queries.
            let counted = unsafe { larp_d3d12ma_test_counted() };
            unsafe { larp_d3d12ma_movable_bytes(heaps, &mut mov_used, &mut mov_total) };
            let gone = counted == 0 && mov_used == 0 && mov_total == 0;
            if !gone {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            gone
        });
        assert!(
            gone,
            "all counted heaps cleared and kept empty hysteresis block excluded from movable_bytes \
             (mov_used={mov_used}, mov_total={mov_total})"
        );
        // Immediate trim reclaims empty Pool 0/2/3 blocks while Pool 4 retains MinBlockCount = 1 (4 MiB).
        // SAFETY: live allocator.
        unsafe {
            larp_d3d12ma_trim_empty(heaps, 0);
            larp_d3d12ma_blocks(heaps, &mut block_count, &mut block_bytes);
        }
        assert_eq!((block_count, block_bytes), (1, 4 << 20), "trim_empty keeps Pool 4's 1 block");
    }

    /// Which heaps a move's piece may land in (`d3d12ma/shim.cpp`
    /// `lands_fuller`): only another heap of the same pool holding more
    /// than the one left.
    #[test]
    fn a_move_lands_only_in_a_fuller_other_heap_of_its_pool() {
        let _one = counts();
        // SAFETY: a test function of the shim's with no arguments, no device.
        // A bit a case: fuller other heap of the pool yes; the heap left,
        // an emptier one, one with nothing counted, a fuller heap of another
        // pool (the only fuller one) and a piece in another pool than the
        // heap left no.
        assert_eq!(unsafe { larp_d3d12ma_test_lands_fuller() }, 0b11_1111);
    }

    /// The shim's heap counts when their allocation fails (fault injected in
    /// `d3d12ma/shim.cpp`): no exception leaves the C++ side, nothing is
    /// counted, and the counts work again after.
    #[test]
    fn a_failing_heap_count_returns_cleanly_and_counts_nothing() {
        let _one = counts();
        // SAFETY: a test function of the shim's with no arguments, no device.
        // A bit a step: failed, nothing counted, counts again, taken off.
        assert_eq!(unsafe { larp_d3d12ma_test_count_fault() }, 0b1111);
    }

    #[test]
    fn immovable_placement_holds_only_inside_and_only_on_its_thread() {
        assert!(!IMMOVABLE.with(std::cell::Cell::get));
        let inside = immovable(|| {
            let other = std::thread::spawn(|| IMMOVABLE.with(std::cell::Cell::get)).join().unwrap();
            let nested = immovable(|| IMMOVABLE.with(std::cell::Cell::get));
            (IMMOVABLE.with(std::cell::Cell::get), nested, other)
        });
        assert_eq!(inside, (true, true, false));
        assert!(!IMMOVABLE.with(std::cell::Cell::get), "restored after scope");
        assert!(std::panic::catch_unwind(|| immovable(|| panic!("making failed"))).is_err());
        assert!(!IMMOVABLE.with(std::cell::Cell::get), "restored after panic");
        // Calling set_frame_index before allocator init is a safe no-op.
        set_frame_index(1);
    }

    #[test]
    fn try_existing_only_holds_only_inside_and_only_on_its_thread() {
        assert!(!EXISTING_ONLY.with(std::cell::Cell::get));
        let inside = try_existing_only(|| {
            let other = std::thread::spawn(|| EXISTING_ONLY.with(std::cell::Cell::get)).join().unwrap();
            let nested = try_existing_only(|| EXISTING_ONLY.with(std::cell::Cell::get));
            (EXISTING_ONLY.with(std::cell::Cell::get), nested, other)
        });
        assert_eq!(inside, (true, true, false));
        assert!(!EXISTING_ONLY.with(std::cell::Cell::get), "restored after scope");
        assert!(std::panic::catch_unwind(|| try_existing_only(|| panic!("making failed"))).is_err());
        assert!(!EXISTING_ONLY.with(std::cell::Cell::get), "restored after panic");
    }

    #[test]
    fn title_textures_in_heaps_defaults_on_and_opts_out() {
        use std::ffi::OsStr;
        assert!(title_textures_in_heaps_from(None));
        assert!(title_textures_in_heaps_from(Some(OsStr::new(""))));
        for on in ["1", "on", "true", "yes", " 1 "] {
            assert!(title_textures_in_heaps_from(Some(OsStr::new(on))), "{on:?}");
        }
        for off in ["0", "off", "false", "no", " 0 ", "\"0\""] {
            assert!(!title_textures_in_heaps_from(Some(OsStr::new(off))), "{off:?}");
        }
    }

    #[test]
    fn can_use_small_alignment_matches_d3d12_tile_rules() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;

        let make = |dim, w, h, d, mips, fmt, flags, samples| D3D12_RESOURCE_DESC1 {
            Dimension: dim,
            Width: w,
            Height: h,
            DepthOrArraySize: d,
            MipLevels: mips,
            Format: fmt,
            SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: flags,
            ..Default::default()
        };

        // 256x1x1 m=1 fmt=2 (R32G32B32A32_FLOAT): 1D = 1 tile, 2D = 16 tiles -> both pass.
        assert!(can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE1D, 256, 1, 1, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        assert!(can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 256, 1, 1, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        // 32x32 m=1 fmt=2 (R32G32B32A32_FLOAT): 4 tiles -> pass.
        assert!(can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 32, 32, 1, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        // 256x256 m=9 BC1 (8 tiles), BC3_SRGB (16 tiles), BC7_SRGB (16 tiles) -> all pass.
        assert!(can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 256, 256, 1, 9, DXGI_FORMAT_BC1_UNORM, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        assert!(can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 256, 256, 1, 9, DXGI_FORMAT_BC3_UNORM_SRGB, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        assert!(can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 256, 256, 1, 9, DXGI_FORMAT_BC7_UNORM_SRGB, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        // 256x128 RGBA8: 32 tiles > 16 -> MUST reject (prevents Debug Layer Error #721).
        assert!(!can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 256, 128, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        // 512x512 BC1: 32 tiles > 16 -> reject.
        assert!(!can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 512, 512, 1, 10, DXGI_FORMAT_BC1_UNORM, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        // RT / DS / MSAA / Buffer / Depth format -> reject.
        assert!(!can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 32, 32, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1,
        )));
        assert!(!can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 32, 32, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, 1,
        )));
        assert!(!can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 32, 32, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE, 4,
        )));
        assert!(!can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_BUFFER, 256, 1, 1, 1, DXGI_FORMAT_UNKNOWN, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
        assert!(!can_use_small_alignment(&make(
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, 32, 32, 1, 1, DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_NONE, 1,
        )));
    }

    #[test]
    fn piece_for_rejects_rt_ds_uav_and_over_16mib() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
        use windows::core::Interface;

        // Pure eligibility checks always run even without WARP.
        assert!(title_flags_placeable(D3D12_RESOURCE_FLAG_NONE));
        assert!(title_flags_placeable(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE));
        assert!(!title_flags_placeable(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET));
        assert!(!title_flags_placeable(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL));
        assert!(!title_flags_placeable(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS));
        assert_eq!(title_pool_limit(BLOCK), 16 << 20);
        assert_eq!(title_pool_limit(SMALL_CARD_BLOCK), 16 << 20);
        assert!(!fits_a_heap((16 << 20) + (64 << 10), 64 << 10, title_pool_limit(BLOCK)));
        assert!(fits_a_heap(16 << 20, 64 << 10, title_pool_limit(BLOCK)));

        // SAFETY: plain DXGI and D3D12 calls on WARP.
        let made = unsafe {
            (|| -> windows::core::Result<(IDXGIAdapter, ID3D12Device)> {
                let adapter: IDXGIAdapter =
                    CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?.EnumWarpAdapter()?;
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
                Ok((adapter, device.expect("a device")))
            })()
        };
        let Ok((adapter, device)) = made else {
            return;
        };
        let mut raw = std::ptr::null_mut();
        // SAFETY: device and adapter live for this test.
        unsafe { larp_d3d12ma_create(device.as_raw(), adapter.as_raw(), BLOCK, 0, &mut raw) }
            .ok()
            .expect("an allocator");
        let allocator = Allocator(raw);
        let base = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        };
        for flag in [
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ] {
            let mut d = D3D12_RESOURCE_DESC1 { Flags: flag, ..base };
            assert!(
                piece_for(&allocator, &device, &mut d, 64 << 10, 64 << 10, true, true).is_none(),
                "piece_for must reject flags {flag:?}"
            );
        }
        let mut big = base;
        assert!(
            piece_for(&allocator, &device, &mut big, (16 << 20) + (64 << 10), 64 << 10, true, true).is_none(),
            "piece_for must reject textures larger than Pool 3's 16 MiB cap"
        );
    }

    #[test]
    fn small_cards_get_smaller_heaps() {
        assert_eq!(block_for(6 << 30), SMALL_CARD_BLOCK);
        assert_eq!(block_for(8 << 30), SMALL_CARD_BLOCK);
        assert_eq!(block_for(12 << 30), SMALL_CARD_BLOCK);
        assert_eq!(block_for(14 << 30), BLOCK);
        assert_eq!(block_for(16 << 30), BLOCK);
        assert_eq!(block_for(0), BLOCK);
        assert_eq!(SMALL_CARD_BLOCK & 0xFFFF, 0);
    }

    /// A title texture is a piece only where it fits a heap of this run's
    /// size: on a <=12 GB card's 32 MB heaps a 48 MB one stays committed.
    #[test]
    fn a_title_piece_fits_the_heaps_of_this_card() {
        let big = 48 << 20;
        assert!(!fits_a_heap(big, 64 << 10, block_for(8 << 30)));
        assert!(!fits_a_heap(big, 64 << 10, block_for(12 << 30)));
        assert!(fits_a_heap(big, 64 << 10, block_for(16 << 30)));
        assert!(fits_a_heap(SMALL_CARD_BLOCK, 64 << 10, SMALL_CARD_BLOCK));
        assert!(!fits_a_heap(u64::MAX, 64 << 10, BLOCK));
        assert!(!fits_a_heap(4096, 0, BLOCK));
    }

    /// #1181: the title reads some textures after it releases them. A title
    /// texture placed in a piece gives the piece back when the host destroys
    /// it, while its heap stays as long as another texture has a piece of it
    /// (so a late read lands in mapped memory); the next texture takes the
    /// freed space with no new heap; once every texture is gone the heaps go
    /// back by the allocator's own rule (at most one empty heap a pool),
    /// nothing held past it; and a piece no texture took goes back. With the
    /// debug layer, where there is one: no warning or error, and the device
    /// stays.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn title_pieces_are_taken_again_and_their_heaps_go_back_by_the_allocators_rule() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_BARRIER_LAYOUT_COMMON, D3D12_INFO_QUEUE_FILTER, D3D12_INFO_QUEUE_FILTER_DESC,
            D3D12_MESSAGE_SEVERITY, D3D12_MESSAGE_SEVERITY_INFO, D3D12_MESSAGE_SEVERITY_MESSAGE,
            D3D12_RESOURCE_DESC1, D3D12_RESOURCE_DIMENSION_TEXTURE1D, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            D3D12_RESOURCE_FLAG_NONE, D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12CreateDevice, D3D12GetDebugInterface,
            ID3D12Debug, ID3D12Device, ID3D12Device10, ID3D12InfoQueue, ID3D12Resource,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_BC3_UNORM, DXGI_FORMAT_BC3_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC,
        };
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4,
        };
        use windows::core::Interface;
        // The debug layer removes the devices the process made before it
        // (descriptor::host's test): a process of its own.
        const CHILD: &str = "LARP_TEST_DEBUG_LAYER_CHILD";
        const NAME: &str =
            "texheap::tests::title_pieces_are_taken_again_and_their_heaps_go_back_by_the_allocators_rule";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
                .args(["--exact", NAME, "--ignored", "--test-threads=1", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .expect("the test binary started again");
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("1 passed;"), "{said}");
            return;
        }
        // SAFETY: plain D3D12 calls on objects made here; the allocator is
        // made on this device and outlives every piece taken of it.
        unsafe {
            let mut debug: Option<ID3D12Debug> = None;
            if D3D12GetDebugInterface(&mut debug).is_ok()
                && let Some(debug) = &debug
            {
                debug.EnableDebugLayer();
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("a device");
            let device = device.expect("a device");
            let queue: Option<ID3D12InfoQueue> = device.cast().ok();
            println!("debug layer: {}", if queue.is_some() { "on" } else { "none on this host" });
            if let Some(queue) = &queue {
                let mut deny: [D3D12_MESSAGE_SEVERITY; 2] =
                    [D3D12_MESSAGE_SEVERITY_INFO, D3D12_MESSAGE_SEVERITY_MESSAGE];
                let filter = D3D12_INFO_QUEUE_FILTER {
                    DenyList: D3D12_INFO_QUEUE_FILTER_DESC {
                        NumSeverities: deny.len() as u32,
                        pSeverityList: deny.as_mut_ptr(),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                queue.PushStorageFilter(&filter).expect("a storage filter");
                queue.ClearStoredMessages();
            }
            let placer: ID3D12Device10 = device.cast().expect("CreatePlacedResource2 (ID3D12Device10)");
            let adapter: IDXGIAdapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|f| f.EnumAdapterByLuid(device.GetAdapterLuid()))
                .expect("the device's adapter");
            let mut raw = std::ptr::null_mut();
            larp_d3d12ma_create(device.as_raw(), adapter.as_raw(), BLOCK, 0, &mut raw).ok().expect("the allocator");
            let allocator = Allocator(raw);
            let heaps = || {
                let (mut count, mut bytes) = (0u64, 0u64);
                larp_d3d12ma_blocks(raw, &mut count, &mut bytes);
                count
            };
            let taken = || {
                let (mut all, mut taken) = (0u64, 0u64);
                larp_d3d12ma_bytes(raw, &mut all, &mut taken);
                taken
            };
            let quiet = |what: &str| {
                if let Some(queue) = &queue {
                    let n = queue.GetNumStoredMessages();
                    assert_eq!(n, 0, "{what}: {n} warnings or errors from the debug layer");
                }
                device.GetDeviceRemovedReason().expect(what);
            };
            // The report's texture: 2048x2048 BC3 with its levels, read 8 to
            // 11 s after the title released it.
            let bc3 = D3D12_RESOURCE_DESC1 {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 2048,
                Height: 2048,
                DepthOrArraySize: 1,
                MipLevels: 12,
                Format: DXGI_FORMAT_BC3_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                ..Default::default()
            };
            let size = device.GetResourceAllocationInfo(0, &[plain_desc(&bc3)]).SizeInBytes;
            let place_desc = |template: D3D12_RESOURCE_DESC1| -> (usize, ID3D12Resource, u64) {
                let mut desc = template;
                let info = device.GetResourceAllocationInfo(0, &[plain_desc(&desc)]);
                let piece = piece_for(&allocator, &device, &mut desc, info.SizeInBytes, info.Alignment, true, true)
                    .expect("a piece");
                let heap = piece.heap().as_raw() as usize;
                let piece_size = piece.size();
                let mut texture: Option<ID3D12Resource> = None;
                placer
                    .CreatePlacedResource2(
                        piece.heap(),
                        piece.offset(),
                        &desc,
                        D3D12_BARRIER_LAYOUT_COMMON,
                        None,
                        None,
                        &mut texture,
                    )
                    .expect("a texture placed in the piece");
                let texture = texture.expect("a texture placed in the piece");
                assert!(piece.attach(&texture), "the texture holds its piece");
                (heap, texture, piece_size)
            };
            let place = || -> (usize, ID3D12Resource) {
                let (h, t, _) = place_desc(bc3);
                (h, t)
            };

            // Pool 4 starts with 1 preallocated 4 MiB block (`MinBlockCount = 1`).
            assert_eq!(heaps(), 1, "Pool 4 starts with MinBlockCount = 1");

            // Place title SRV shapes including 256x1x1 fmt=2 (1D & 2D), 256x256 m=9 fmt=78
            // (BC3_UNORM_SRGB), and 256x128 fmt=28 (R8G8B8A8_UNORM: invalid for 4 KiB alignment,
            // must skip 4 KiB probe and emit 0 Debug Layer Error #721 messages).
            let srv_shapes = [
                D3D12_RESOURCE_DESC1 {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE1D,
                    Width: 256,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                    ..Default::default()
                },
                D3D12_RESOURCE_DESC1 {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: 256,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                    ..Default::default()
                },
                D3D12_RESOURCE_DESC1 {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: 256,
                    Height: 256,
                    DepthOrArraySize: 1,
                    MipLevels: 9,
                    Format: DXGI_FORMAT_BC3_UNORM_SRGB,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                    ..Default::default()
                },
                D3D12_RESOURCE_DESC1 {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: 256,
                    Height: 128,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                    ..Default::default()
                },
            ];
            {
                let placed_srvs: Vec<_> = srv_shapes.into_iter().map(place_desc).collect();
                quiet("title SRV shapes placed (256x1 fmt=2, 256x256 m=9 fmt=78, 256x128 fmt=28)");
                drop(placed_srvs);
                larp_d3d12ma_trim_empty(raw, 0);
                assert_eq!(taken(), 0);
                assert_eq!(heaps(), 1, "Pool 4 retains its 1 preallocated block after trim");
            }

            let (heap_a, a) = place();
            let (heap_b, b) = place();
            assert_eq!(heap_a, heap_b, "two textures of this size share a Pool 3 heap");
            assert_eq!(heaps(), 2, "Pool 4 (1 block) + Pool 3 (1 block)");
            let held = taken();
            assert_eq!(held, 2 * size);
            quiet("two textures placed");

            // The title releases one: its piece goes back, its heap stays
            // while the other has a piece of it.
            drop(a);
            assert_eq!(taken(), held - size, "the released texture's piece went back to the allocator");
            assert_eq!(heaps(), 2, "the heap stays while another texture has a piece of it");

            // The next texture takes free space of that heap: no new heap.
            let (heap_c, c) = place();
            assert_eq!(heap_c, heap_a, "the next texture is placed in the heap there is");
            assert_eq!(heaps(), 2, "no heap made for it");
            assert_eq!(taken(), held);

            // A piece no texture took goes back.
            let mut desc = bc3;
            let piece = piece_for(&allocator, &device, &mut desc, size, 64 << 10, true, true).expect("a piece");
            assert_eq!(taken(), held + size);
            drop(piece);
            assert_eq!(taken(), held, "a piece no texture took went back");

            // Several heaps' worth, then every texture gone: the heaps go
            // back by the allocator's rule (at most one empty Pool 3 heap kept
            // plus Pool 4's MinBlockCount=1), and trim_empty frees Pool 3's.
            let many: Vec<_> = (0..2 * ((16 << 20) / size) + 1).map(|_| place()).collect();
            assert!(heaps() >= 3, "{} heaps for {} textures", heaps(), many.len() + 2);
            quiet("several heaps of textures placed");
            drop((b, c, many));
            assert_eq!(taken(), 0, "every piece went back");
            assert!(heaps() <= 2, "{} empty heaps kept (at most 1 Pool 3 + Pool 4 MinBlockCount=1)", heaps());
            larp_d3d12ma_trim_empty(raw, 0);
            assert_eq!(heaps(), 1, "trim_empty frees Pool 3's empty block while keeping Pool 4's");
            quiet("every texture released");
        }
    }
}
