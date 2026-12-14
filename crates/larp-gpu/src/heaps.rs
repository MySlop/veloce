//! Host buffers cut from heaps of ours, for the buffers a frame makes and
//! lets go.
//!
//! A committed buffer is an allocation of the graphics kernel's on
//! Microsoft's runtime (`crate::made`): made and freed every frame by the
//! hundred, they keep the card at paging work. A placed buffer is a piece of
//! a heap that stays: making one maps nothing, and letting it go gives its
//! piece back for the next. vkd3d-proton cuts its buffers so by itself.
//!
//! A piece is whole multiples of 64 KiB, the alignment D3D12 places a
//! buffer on; it is given back when the host destroys the buffer, by a
//! private-data object of the buffer's that the host releases then (as
//! `crate::host`'s `Gone`). The layer lets a buffer go only once the
//! submissions that name it have finished (`crate::host::retire`, a list's
//! reset), so a piece is never taken again while the card may use it.
//!
//! What a piece holds when it is taken again is what the buffer before it
//! held: a committed buffer starts zeroed, a placed one does not. So only
//! buffers whose taker writes every byte it reads later are cut here: upload
//! memory the CPU fills, read-back buffers a copy fills, ray tracing's
//! structures, scratch, decoded inputs, instance arrays and compacted sizes
//! (zeroed by their maker), a list's indirect arguments, and buffer objects'
//! uploaded copies, whose every byte of the object goes up before their
//! first use (`crate::shadow`'s `Shadow::uploaded_copy`). Other host copies
//! of title memory, which are read where nothing was written, stay committed
//! (the fed graphics heap's is placed over a heap of its own, new and
//! zeroed: `Host::uav_buffer_in_heap`).
//!
//! A piece may also be taken with no buffer in it ([`Tiles`]): the memory
//! that tiles of a reserved buffer are mapped to, ray tracing's structure
//! memory and positions' pool (`crate::sparse`), whose takers write every
//! byte before it is read too.
//!
//! **Heaps go back.** A piece is taken from the fullest heap that has room
//! for it, so that pieces gather in few heaps and the others empty. A heap
//! with every piece free is released, but for one spare of each kind kept
//! empty for the next buffers: made and let go every frame, they would
//! otherwise make and release a heap at the boundary, also while the card's
//! use is past the layer's target, where it stays on a small card. So
//! memory the reserved buffers give back is the card's again, but for one
//! heap. A heap's number stays its own while it lives (pieces name it); a released
//! one's number is taken by the next heap made. Releasing is safe once every
//! piece is free: a buffer's piece is given back when the host destroys the
//! buffer, and a [`Tiles`] only once no tile is mapped to it and no
//! submission may use it.
//!
//! **The lock.** `POOLS` protects the table of heaps and their free pieces.
//! The driver call that makes a heap is made with no lock held; the heap is
//! installed under the lock afterwards, its number looked for again there
//! ([`take`]). A heap is released after the lock is let go ([`put_back`]).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// Default heap sizes and maximum placed buffer size (`MOST = 32 MiB`, larger
/// buffers are committed).
/// - `Large` (>= 14 GiB budget, 16-32 GB VRAM): 128 MiB heaps for chunked and
///   transient buckets, 16 MiB for permanent small buffers.
/// - `Mid` (10..14 GiB budget, 12 GB VRAM): right-sized per bucket (8 MiB for
///   256 KiB RT positions and persistent RT buffers, 16 MiB for 64 KiB RT
///   structures and 4 MiB geometry, 4 MiB for persistent, 32 MiB for RT AS
///   slabs/TLASes, transient RT, and large copies) so tail waste and empty
///   spares stay small without forcing committed fallbacks on > 8 MiB TLASes.
/// - `Small` (< 10 GiB budget, <= 8 GB VRAM): 4-16 MiB heaps so permanent and
///   long-lived allocations cannot pin or Swiss-cheese streaming geometry heaps.
const HEAP: u64 = 128 << 20;
const HEAP_UPLOAD: u64 = 64 << 20;
const HEAP_MID: u64 = 32 << 20;
const HEAP_MID_GEOMETRY: u64 = 16 << 20;
const HEAP_MID_CHUNKED: u64 = 16 << 20;
const HEAP_SMALL_CHUNKED: u64 = 8 << 20;
const HEAP_SMALL_TRANSIENT: u64 = 16 << 20;
const HEAP_SMALL_PERSISTENT: u64 = 4 << 20;
const HEAP_LARGE_PERSISTENT: u64 = 16 << 20;
const HEAP_SMALL_COPIES: u64 = 8 << 20;
const COPIES_SMALL_MOST: u64 = 256 << 10;
const MOST: u64 = 32 << 20;
/// Headroom below `cardmem::Figures::target()` within which `Place::Card`
/// empty spare heaps are reclaimed to WDDM immediately (`effective_spare = 0`).
const CARD_PRESSURE_HEADROOM: u64 = 256 << 20;
/// Grace period before an excess empty heap is released by [`sweep_idle`].
const IDLE_GRACE: Duration = Duration::from_secs(15);
/// Shorter grace period under VRAM pressure for hot RT buckets
/// (`CardRtTransient`, `CardRtStructures`) so temporary VRAM blips do not
/// destroy empty heaps between frames and immediately trigger 40-50+ ms
/// synchronous `CreateHeap` stalls on the next frame.
const PRESSURE_RT_GRACE: Duration = Duration::from_secs(6);
/// Hard ceiling on excess empty heaps retained above `spare_limit` inside
/// [`put_back`] so memory cannot grow unbounded between [`sweep_idle`] passes.
const EXCESS_HARD_CAP: usize = 4;

/// The piece a buffer of `size` bytes takes (whole 64 KiB steps); `None`
/// where it is larger than [`MOST`] (the caller commits it).
#[cfg_attr(not(test), allow(dead_code))]
fn piece_len(size: u64) -> Option<u64> {
    let len = size.max(1).next_multiple_of(STEP);
    (len <= MOST).then_some(len)
}
/// What a buffer is placed on (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;

/// Internal sub-pools separating `Kind::Card` allocations by lifetime and
/// granularity so small long-lived/permanent pieces never fragment or pin
/// heaps used by larger streaming or per-frame transient buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Bucket {
    /// 4 MiB streaming geometry tile chunks (`Pool::Geometry`).
    CardGeometry = 0,
    /// 256 KiB RT triangle position pool tile chunks (`Pool::RayTracing`).
    CardRtPositions = 1,
    /// 64 KiB RT acceleration structure tile chunks (`Pool::RayTracing`).
    CardRtStructures = 2,
    /// 1 MiB RT prebuilt BLAS slabs (`Pool::RayTracing`, AS state, > 64 KiB).
    CardRtSlabs = 3,
    /// Per-frame transient RT scratch, decoded inputs, and instance buffers.
    CardRtTransient = 4,
    /// Large long-lived uploaded buffer object copies (`Pool::Copies`, > 256 KiB),
    /// isolated from per-frame `CardRtTransient` and small copies so zone unloads
    /// return full 32 MiB heaps to WDDM.
    CardCopies = 5,
    /// Small long-lived uploaded buffer copies (`Pool::Copies`, <= 256 KiB),
    /// packed tightly in 4-8 MiB heaps so they never pin 32 MiB `CardCopies` heaps.
    CardCopiesSmall = 6,
    /// GPU-detile scratch arenas (`Pool::Streamed`), isolated from per-frame
    /// `CardRtTransient` so cached 8 MiB scratch arenas never pin 32 MiB RT heaps.
    CardStreamScratch = 7,
    /// Permanent small card buffers (`indirect_scratch`, empty RT TLAS).
    CardPersistent = 8,
    Upload = 9,
    ReadBack = 10,
    Shared = 11,
    /// Long-lived RT kept decoded indices and live VRAM BLAS tables, isolated
    /// from per-frame `CardRtTransient` so they never pin 32 MiB transient heaps.
    CardRtPersistent = 12,
}

const BUCKETS: usize = 13;

impl Bucket {
    fn place(self) -> crate::hostmem::Place {
        match self {
            Bucket::Upload | Bucket::ReadBack | Bucket::Shared => crate::hostmem::Place::Pc,
            _ => crate::hostmem::Place::Card,
        }
    }

    fn heap_size_for(self, tier: crate::cardmem::VramTier) -> u64 {
        use crate::cardmem::VramTier;
        match self {
            Bucket::CardGeometry => match tier {
                VramTier::Small => HEAP_SMALL_CHUNKED,
                VramTier::Mid => HEAP_MID_GEOMETRY,
                VramTier::Large => HEAP,
            },
            Bucket::CardRtPositions => match tier {
                VramTier::Small | VramTier::Mid => HEAP_SMALL_CHUNKED,
                VramTier::Large => HEAP,
            },
            Bucket::CardRtStructures => match tier {
                VramTier::Small => HEAP_SMALL_CHUNKED,
                VramTier::Mid => HEAP_MID_CHUNKED,
                VramTier::Large => HEAP,
            },
            // Acceleration-structure buffers (`> 64 KiB`, including per-frame
            // TLASes) can exceed 8 MiB; keep 16 MiB on `Small` and 32 MiB on
            // `Mid` so TLAS builds never fall back to `CreateCommittedResource`.
            Bucket::CardRtSlabs => match tier {
                VramTier::Small => HEAP_SMALL_TRANSIENT,
                VramTier::Mid => HEAP_MID,
                VramTier::Large => HEAP,
            },
            Bucket::CardRtTransient => match tier {
                VramTier::Small => HEAP_SMALL_TRANSIENT,
                VramTier::Mid => HEAP_MID,
                VramTier::Large => HEAP,
            },
            Bucket::CardRtPersistent => match tier {
                VramTier::Small | VramTier::Mid => HEAP_SMALL_CHUNKED,
                VramTier::Large => HEAP_LARGE_PERSISTENT,
            },
            // Uploaded buffer copies (`Pool::Copies`) must place every buffer
            // up to `MOST` (32 MiB) across all VRAM tiers (`shadow.rs`), so
            // `Small` and `Mid` both use 32 MiB heaps.
            Bucket::CardCopies => match tier {
                VramTier::Small | VramTier::Mid => HEAP_MID,
                VramTier::Large => HEAP,
            },
            Bucket::CardCopiesSmall => match tier {
                VramTier::Small => HEAP_SMALL_PERSISTENT,
                VramTier::Mid | VramTier::Large => HEAP_SMALL_COPIES,
            },
            Bucket::CardStreamScratch => match tier {
                VramTier::Small => HEAP_SMALL_CHUNKED,
                VramTier::Mid | VramTier::Large => HEAP_LARGE_PERSISTENT,
            },
            Bucket::CardPersistent => match tier {
                VramTier::Small | VramTier::Mid => HEAP_SMALL_PERSISTENT,
                VramTier::Large => HEAP_LARGE_PERSISTENT,
            },
            // Placed upload buffers use 64 MiB system-RAM heaps (zero VRAM cost)
            // so 16 MiB staging arenas pack 4-per-heap with half the `CreateHeap`
            // frequency; ReadBack and Shared stay at 32 MiB (`MOST`).
            Bucket::Upload => HEAP_UPLOAD,
            Bucket::ReadBack | Bucket::Shared => MOST,
        }
    }

    fn heap_size(self) -> u64 {
        self.heap_size_for(crate::cardmem::vram_tier())
    }

    fn most_size_for(self, tier: crate::cardmem::VramTier) -> u64 {
        use crate::cardmem::VramTier;
        match self {
            Bucket::CardGeometry => match tier {
                VramTier::Small => HEAP_SMALL_CHUNKED,
                VramTier::Mid => HEAP_MID_GEOMETRY,
                VramTier::Large => MOST,
            },
            Bucket::CardRtPositions => match tier {
                VramTier::Small | VramTier::Mid => HEAP_SMALL_CHUNKED,
                VramTier::Large => MOST,
            },
            Bucket::CardRtStructures => match tier {
                VramTier::Small => HEAP_SMALL_CHUNKED,
                VramTier::Mid => HEAP_MID_CHUNKED,
                VramTier::Large => MOST,
            },
            Bucket::CardRtSlabs => match tier {
                VramTier::Small => HEAP_SMALL_TRANSIENT,
                VramTier::Mid | VramTier::Large => MOST,
            },
            Bucket::CardRtTransient => match tier {
                VramTier::Small => HEAP_SMALL_TRANSIENT,
                VramTier::Mid | VramTier::Large => MOST,
            },
            Bucket::CardRtPersistent => match tier {
                VramTier::Small | VramTier::Mid => HEAP_SMALL_CHUNKED,
                VramTier::Large => HEAP_LARGE_PERSISTENT,
            },
            Bucket::CardCopies => MOST,
            Bucket::CardCopiesSmall => COPIES_SMALL_MOST,
            Bucket::CardStreamScratch => match tier {
                VramTier::Small => HEAP_SMALL_CHUNKED,
                VramTier::Mid | VramTier::Large => HEAP_LARGE_PERSISTENT,
            },
            Bucket::CardPersistent => match tier {
                VramTier::Small | VramTier::Mid => HEAP_SMALL_PERSISTENT,
                VramTier::Large => HEAP_LARGE_PERSISTENT,
            },
            Bucket::Upload | Bucket::ReadBack | Bucket::Shared => MOST,
        }
    }

    fn most_size(self) -> u64 {
        self.most_size_for(crate::cardmem::vram_tier())
    }

    /// Number of empty spare heaps kept to absorb frame-boundary churn.
    /// System-RAM upload keeps 4 spares (256 MiB, zero VRAM cost) and readback
    /// keeps 2 spares (64 MiB) to eliminate synchronous upload `CreateHeap`
    /// stalls during streaming bursts.
    /// On `Mid`/`Large` (>= 10 GiB) cards, RT buckets keep warm spares
    /// (`CardRtPositions`/`CardRtStructures`/`CardRtSlabs`: 1, `CardRtTransient`: 2)
    /// to eliminate synchronous `CreateHeap` hitches across zone transitions
    /// while keeping `Small` cards unchanged (`0`/`1`). Under VRAM pressure
    /// ([`effective_spare_limit_for`]), non-hot `Place::Card` buckets drop to
    /// `0` while per-frame RT pools retain at most `1` warm spare.
    const fn spare_limit_for(self, tier: crate::cardmem::VramTier) -> usize {
        use crate::cardmem::VramTier;
        match self {
            Bucket::Upload => 4,
            Bucket::ReadBack => 2,
            Bucket::CardGeometry
            | Bucket::CardCopies
            | Bucket::CardCopiesSmall
            | Bucket::CardStreamScratch
            | Bucket::CardRtPersistent
            | Bucket::Shared => 1,
            Bucket::CardRtTransient => match tier {
                VramTier::Small => 1,
                VramTier::Mid | VramTier::Large => 2,
            },
            Bucket::CardRtSlabs
            | Bucket::CardRtPositions
            | Bucket::CardRtStructures => match tier {
                VramTier::Small => 0,
                VramTier::Mid | VramTier::Large => 1,
            },
            Bucket::CardPersistent => 0,
        }
    }

    fn spare_limit(self) -> usize {
        self.spare_limit_for(crate::cardmem::vram_tier())
    }

    /// Effective spare limit during [`sweep_idle`]: under VRAM pressure,
    /// releases all empty spares on bulk/cold `Place::Card` buckets (`0`),
    /// keeps at most `1` warm spare on per-frame hot RT pools
    /// (`CardRtPositions`/`CardRtStructures`/`CardRtTransient`) to prevent
    /// 40+ ms WDDM `CreateHeap` stalls mid-frame, and preserves PC-RAM spares.
    fn effective_spare_limit_for(self, tier: crate::cardmem::VramTier, card_pressure: bool) -> usize {
        if card_pressure && self.place() == crate::hostmem::Place::Card {
            match self {
                Bucket::CardRtPositions | Bucket::CardRtStructures | Bucket::CardRtTransient => {
                    self.spare_limit_for(tier).min(1)
                }
                _ => 0,
            }
        } else {
            self.spare_limit_for(tier)
        }
    }

    /// Idle grace before releasing excess empty heaps during [`sweep_idle`]:
    /// full [`IDLE_GRACE`] (15 s) off pressure; under VRAM pressure, `0 s` for
    /// cold/bulk buckets and [`PRESSURE_RT_GRACE`] (6 s) for hot RT pools
    /// (`CardRtTransient` / `CardRtStructures`) so transient blips do not
    /// destroy empty heaps between frames and immediately stall on `CreateHeap`.
    const fn sweep_grace(self, pressure: bool) -> Duration {
        if !pressure {
            IDLE_GRACE
        } else {
            match self {
                Bucket::CardRtTransient | Bucket::CardRtStructures => PRESSURE_RT_GRACE,
                _ => Duration::ZERO,
            }
        }
    }

    /// WDDM residency priority for newly created heaps of this bucket.
    /// - `Critical` (`HIGH`): RT structures/transient/slabs/positions/persistent,
    ///   persistent buffers, and GPU-detile scratch.
    /// - `Elevated` (above WDDM `NORMAL`, below `Critical`): active geometry
    ///   and uploaded buffer copies so WDDM trims cold streamed textures first
    ///   and never pages hot vertex/index buffers across PCIe into shared RAM.
    /// - `Low`: system-RAM upload, read-back, and shared staging heaps.
    const fn residency_priority(self) -> Option<crate::residency::Priority> {
        use crate::residency::Priority;
        match self {
            Bucket::CardRtTransient
            | Bucket::CardRtStructures
            | Bucket::CardRtSlabs
            | Bucket::CardRtPersistent
            | Bucket::CardPersistent
            | Bucket::CardRtPositions
            | Bucket::CardStreamScratch => Some(Priority::Critical),
            Bucket::CardCopies | Bucket::CardCopiesSmall | Bucket::CardGeometry => Some(Priority::Elevated),
            Bucket::Upload | Bucket::ReadBack | Bucket::Shared => Some(Priority::Low),
        }
    }

    fn properties(self) -> D3D12_HEAP_PROPERTIES {
        match self {
            Bucket::Upload => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            Bucket::ReadBack => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            Bucket::Shared => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
            _ => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        }
    }

    fn for_buffer(kind: Kind, pool: crate::hostmem::Pool, state: D3D12_RESOURCE_STATES, len: u64) -> Self {
        match kind {
            Kind::Upload => Bucket::Upload,
            Kind::ReadBack => Bucket::ReadBack,
            Kind::Shared => Bucket::Shared,
            Kind::Card => match pool {
                crate::hostmem::Pool::Bind => Bucket::CardPersistent,
                crate::hostmem::Pool::Geometry => Bucket::CardGeometry,
                crate::hostmem::Pool::Streamed => Bucket::CardStreamScratch,
                crate::hostmem::Pool::Copies => {
                    if len <= COPIES_SMALL_MOST { Bucket::CardCopiesSmall } else { Bucket::CardCopies }
                }
                crate::hostmem::Pool::RayTracing
                    if state == D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE =>
                {
                    if len > STEP { Bucket::CardRtSlabs } else { Bucket::CardPersistent }
                }
                _ => Bucket::CardRtTransient,
            },
        }
    }

    fn for_tiles(kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Self {
        match kind {
            Kind::Upload => Bucket::Upload,
            Kind::ReadBack => Bucket::ReadBack,
            Kind::Shared => Bucket::Shared,
            Kind::Card => match pool {
                crate::hostmem::Pool::Geometry => Bucket::CardGeometry,
                crate::hostmem::Pool::Copies => Bucket::CardCopies,
                crate::hostmem::Pool::RayTracing => {
                    if len >= (256 << 10) { Bucket::CardRtPositions } else { Bucket::CardRtStructures }
                }
                crate::hostmem::Pool::Bind => Bucket::CardPersistent,
                _ => Bucket::CardRtTransient,
            },
        }
    }
}

/// Where a buffer's memory is and how it is reached.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Kind {
    /// The card's memory; shaders may write it.
    Card = 0,
    /// Upload memory, mapped for writing.
    Upload = 1,
    /// Read-back memory.
    ReadBack = 2,
    /// System memory the CPU maps (write-back) and shaders read and write
    /// (`Host::shared_buffer`'s).
    Shared = 3,
}

struct Heap<T = ID3D12Heap> {
    heap: T,
    /// Total heap size in bytes.
    size: u64,
    free: Free,
    /// When this heap became completely empty, for [`sweep_idle`] hysteresis.
    empty_since: Option<Instant>,
}

impl<T> Heap<T> {
    fn empty(&self) -> bool {
        self.free.empty(self.size)
    }
}

/// A heap's free pieces, apart from the heap (no device needed to test them).
struct Free {
    /// Offset to length, none touching another.
    pieces: BTreeMap<u64, u64>,
    /// Their bytes.
    bytes: u64,
}

impl Free {
    /// A new heap of `size` bytes whose first piece, `len` bytes at 0, is taken.
    fn first_taken(size: u64, len: u64) -> Free {
        let mut pieces = BTreeMap::new();
        if size > len {
            pieces.insert(len, size - len);
        }
        Free {
            pieces,
            bytes: size - len,
        }
    }

    /// The first free piece at least `len` long: its offset and length.
    fn fit(&self, len: u64) -> Option<(u64, u64)> {
        self.pieces
            .iter()
            .find(|&(_, &n)| n >= len)
            .map(|(&at, &n)| (at, n))
    }

    /// `len` bytes taken from the front of the free piece of `n` at `at` ([`Free::fit`]'s).
    fn take(&mut self, at: u64, n: u64, len: u64) {
        self.pieces.remove(&at);
        if n > len {
            self.pieces.insert(at + len, n - len);
        }
        self.bytes -= len;
    }

    /// A piece free again: joined with the free pieces beside it.
    fn give_back(&mut self, mut at: u64, mut len: u64) {
        self.bytes += len;
        if let Some((&before, &n)) = self.pieces.range(..at).next_back()
            && before + n == at
        {
            self.pieces.remove(&before);
            at = before;
            len += n;
        }
        if let Some(&n) = self.pieces.get(&(at + len)) {
            self.pieces.remove(&(at + len));
            len += n;
        }
        self.pieces.insert(at, len);
    }

    /// Every piece of a heap of `size` bytes is free.
    fn empty(&self, size: u64) -> bool {
        self.bytes == size
    }
}

/// Give memory pressure time to ease before another 128 MiB allocation.
const HEAP_RETRY_DELAY: Duration = Duration::from_secs(1);

enum HeapCreation {
    Ready(u64),
    Cooling(u64, Instant),
    Retrying(u64),
    Refused,
}

#[derive(Debug, PartialEq, Eq)]
enum CreationNotice {
    OutOfMemory,
    Refused,
}

impl HeapCreation {
    /// Whether acquiring the bucket's grow lock could yield a heap (either by
    /// growing now or by waiting on an in-flight retry to install one).
    fn may_grow(&self, now: impl FnOnce() -> Instant) -> bool {
        match *self {
            Self::Ready(_) | Self::Retrying(_) => true,
            Self::Cooling(_, until) => now() >= until,
            Self::Refused => false,
        }
    }

    /// Open one retry after the cooldown. The caller holds the pool lock.
    fn begin(&mut self, now: impl FnOnce() -> Instant) -> Option<u64> {
        match *self {
            Self::Ready(epoch) => Some(epoch),
            Self::Cooling(epoch, until) if now() >= until => {
                *self = Self::Retrying(epoch);
                Some(epoch)
            }
            _ => None,
        }
    }

    fn failed(
        &mut self,
        attempt: u64,
        error: Option<HRESULT>,
        now: impl FnOnce() -> Instant,
    ) -> Option<CreationNotice> {
        if matches!(self, Self::Refused) {
            return None;
        }
        if error != Some(HRESULT(crate::object::E_OUTOFMEMORY)) {
            *self = Self::Refused;
            return Some(CreationNotice::Refused);
        }
        let notice = match *self {
            Self::Ready(epoch) if epoch == attempt => Some(CreationNotice::OutOfMemory),
            Self::Retrying(epoch) if epoch == attempt => None,
            _ => return None,
        };
        // A new epoch leaves outstanding allocations unable to move the
        // deadline or reopen creation, whichever order they finish in.
        *self = Self::Cooling(attempt.wrapping_add(1), now() + HEAP_RETRY_DELAY);
        notice
    }

    fn succeeded(&mut self, attempt: u64) -> bool {
        if matches!(*self, Self::Retrying(epoch) if epoch == attempt) {
            *self = Self::Ready(attempt);
            true
        } else {
            false
        }
    }
}

struct Pool<T = ID3D12Heap> {
    /// By number; `None`: released, the number free for the next heap made.
    heaps: Vec<Option<Heap<T>>>,
    creation: HeapCreation,
}
// SAFETY: D3D12 heaps are free-threaded; generic test heaps require `T: Send`.
unsafe impl<T: Send> Send for Pool<T> {}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum HeapRequest<T> {
    Existing(T, usize, u64),
    Grow(u64),
}

impl<T: Clone> Pool<T> {
    /// Takes a piece of `len` bytes from an existing heap (fullest non-empty
    /// heap first, then most recently emptied spare so older idle spares age out).
    fn take_existing(&mut self, len: u64) -> Option<(T, usize, u64)> {
        let fullest = self
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let h = h.as_ref()?;
                let (at, n) = h.free.fit(len)?;
                Some((h.empty(), h.free.bytes, std::cmp::Reverse(h.empty_since), i, at, n))
            })
            .min_by_key(|&(empty, free, rev_since, ..)| (empty, free, rev_since));
        if let Some((_, _, _, i, at, n)) = fullest
            && let Some(h) = self.heaps[i].as_mut()
        {
            h.free.take(at, n, len);
            h.empty_since = None;
            return Some((h.heap.clone(), i, at));
        }
        None
    }

    /// Take an existing fit before consulting the growth cooldown.
    fn request(&mut self, len: u64, now: impl FnOnce() -> Instant) -> Option<HeapRequest<T>> {
        if let Some((heap, i, at)) = self.take_existing(len) {
            return Some(HeapRequest::Existing(heap, i, at));
        }
        self.creation.begin(now).map(HeapRequest::Grow)
    }

    /// Installs a newly created heap with its first `len` bytes taken,
    /// returning `(heap_number, recovered_from_retry)`.
    fn install(&mut self, heap: T, heap_bytes: u64, len: u64, attempt: u64) -> (usize, bool) {
        let made = Heap {
            heap,
            size: heap_bytes,
            free: Free::first_taken(heap_bytes, len),
            empty_since: None,
        };
        let number = match self.heaps.iter().position(Option::is_none) {
            Some(i) => {
                self.heaps[i] = Some(made);
                i
            }
            None => {
                self.heaps.push(Some(made));
                self.heaps.len() - 1
            }
        };
        let recovered = self.creation.succeeded(attempt);
        (number, recovered)
    }

    /// Returns a piece to `heap`. Emptied heaps record `empty_since` for
    /// [`sweep_idle`] hysteresis rather than destroying synchronously, except
    /// when empty heaps exceed `spare_limit + EXCESS_HARD_CAP` (runaway guard).
    fn give_back_at(
        &mut self,
        heap: usize,
        at: u64,
        len: u64,
        spare_limit: usize,
        now: impl FnOnce() -> Instant,
    ) -> Option<Heap<T>> {
        let Some(Some(h)) = self.heaps.get_mut(heap) else {
            return None;
        };
        h.free.give_back(at, len);
        if !h.empty() {
            return None;
        }
        h.empty_since = Some(now());
        let empty_count = self
            .heaps
            .iter()
            .filter(|slot| slot.as_ref().is_some_and(Heap::empty))
            .count();
        if empty_count > spare_limit.saturating_add(EXCESS_HARD_CAP) {
            self.heaps[heap].take()
        } else {
            None
        }
    }

    /// Releases excess empty heaps past `spare_limit` once idle for at least
    /// `grace` (oldest idle heaps released first so the freshest spares survive).
    fn sweep_idle_at(&mut self, spare_limit: usize, grace: Duration, now: Instant) -> Vec<Heap<T>> {
        let empty_count = self
            .heaps
            .iter()
            .filter(|slot| slot.as_ref().is_some_and(Heap::empty))
            .count();
        if empty_count <= spare_limit {
            return Vec::new();
        }
        let mut empties: Vec<(usize, Instant)> = self
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                let h = slot.as_ref()?;
                h.empty().then(|| (i, h.empty_since.unwrap_or(now)))
            })
            .collect();
        empties.sort_unstable_by_key(|&(_, since)| since);
        let excess = empties.len().saturating_sub(spare_limit);
        let mut released = Vec::new();
        for (i, since) in empties.into_iter().take(excess) {
            if now.saturating_duration_since(since) >= grace
                && let Some(h) = self.heaps[i].take()
            {
                released.push(h);
            }
        }
        released
    }
}

static POOLS: [Mutex<Pool>; BUCKETS] =
    [const { Mutex::new(Pool { heaps: Vec::new(), creation: HeapCreation::Ready(0) }) }; BUCKETS];

/// Per-bucket single-flight growth locks around `CreateHeap`.
/// Strict lock order: `GROW_LOCKS[b]` is ALWAYS acquired outside `POOLS[b]`,
/// and [`put_back`] / [`sweep_idle`] NEVER acquire `GROW_LOCKS`.
static GROW_LOCKS: [Mutex<()>; BUCKETS] = [const { Mutex::new(()) }; BUCKETS];

#[cfg(test)]
pub(crate) static CARD_POOL_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Buffers placed, buffers given back, pieces lost (a buffer that took no
/// private data), heaps released.
static COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn pool(bucket: Bucket) -> std::sync::MutexGuard<'static, Pool> {
    POOLS[bucket as usize].lock().unwrap_or_else(|e| e.into_inner())
}

/// Single-flight allocation core shared by [`take`] and unit tests.
/// Fast path checks `pool_lock` without touching `grow_lock`. When growth is
/// needed, acquires `grow_lock` outside `pool_lock`, re-checks `pool.request`
/// so concurrent waiters immediately take slices from the leader's new heap
/// with zero redundant creations, and runs `create` with `pool_lock` released.
fn take_from_pool<T: Clone>(
    pool_lock: &Mutex<Pool<T>>,
    grow_lock: &Mutex<()>,
    len: u64,
    heap_size: impl FnOnce() -> u64,
    now: impl Fn() -> Instant,
    create: impl FnOnce(u64) -> Result<T, Option<HRESULT>>,
) -> Result<(T, usize, u64, Option<u64>, bool), (Option<CreationNotice>, Option<HRESULT>)> {
    {
        let mut p = pool_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((heap, number, at)) = p.take_existing(len) {
            return Ok((heap, number, at, None, false));
        }
        if !p.creation.may_grow(&now) {
            return Err((None, None));
        }
    }
    let _grow = grow_lock.lock().unwrap_or_else(|e| e.into_inner());
    let attempt = {
        let mut p = pool_lock.lock().unwrap_or_else(|e| e.into_inner());
        match p.request(len, &now) {
            Some(HeapRequest::Existing(heap, number, at)) => return Ok((heap, number, at, None, false)),
            Some(HeapRequest::Grow(attempt)) => attempt,
            None => return Err((None, None)),
        }
    };
    let heap_bytes = heap_size();
    let heap = match create(heap_bytes) {
        Ok(heap) => heap,
        Err(error) => {
            let notice = pool_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .creation
                .failed(attempt, error, &now);
            return Err((notice, error));
        }
    };
    let (number, recovered) = pool_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .install(heap.clone(), heap_bytes, len, attempt);
    Ok((heap, number, 0, Some(heap_bytes), recovered))
}

/// A piece of `len` bytes of a heap of `bucket`: the heap, its number and the
/// offset. Taken from the fullest heap with a free piece that long (module
/// comment, "Heaps go back"), first fit within it; a heap is made when none
/// has room.
///
/// Each bucket has its own pool lock and a per-bucket single-flight grow lock
/// (`GROW_LOCKS`, always acquired outside `POOLS`). `CreateHeap` runs with the
/// pool lock released so [`put_back`] and fast-path takes never stall behind
/// driver allocation, while concurrent growers serialize on `GROW_LOCKS` and
/// re-check the pool first so waiters immediately slice the leader's new heap.
/// Out of memory pauses growth of that bucket and admits one retry at a time.
#[track_caller]
fn take(device: &ID3D12Device, bucket: Bucket, len: u64) -> Option<(ID3D12Heap, usize, u64)> {
    match take_from_pool(
        &POOLS[bucket as usize],
        &GROW_LOCKS[bucket as usize],
        len,
        || bucket.heap_size(),
        Instant::now,
        |heap_bytes| {
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: heap_bytes,
                Properties: bucket.properties(),
                Alignment: 0,
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
            };
            let mut heap: Option<ID3D12Heap> = None;
            let alloc_t0 = crate::perflog::is_enabled().then(Instant::now);
            // SAFETY: plain creation.
            let made = unsafe { device.CreateHeap(&desc, &mut heap) };
            if let Some(t0) = alloc_t0 {
                crate::perflog::note_bucket_alloc_us(
                    bucket as usize,
                    t0.elapsed().as_micros() as u64,
                    u64::from(made.is_ok()),
                );
            }
            let Some(heap) = made.as_ref().ok().and(heap) else {
                return Err(made.err().map(|err| err.code()));
            };
            crate::hostmem::heap_of_pieces(bucket.place(), heap_bytes);
            if let Some(priority) = bucket.residency_priority() {
                crate::residency::set_heap(device, &heap, priority);
            }
            crate::host::name(&heap, || "a heap of placed buffers".into());
            Ok(heap)
        },
    ) {
        Ok((heap, number, at, created_bytes, recovered)) => {
            if let Some(bytes) = created_bytes {
                crate::made::at("heap of placed buffers", bytes);
            }
            if recovered {
                tracing::info!(bucket = bucket as usize, "heap creation for placed buffers resumed");
            }
            Some((heap, number, at))
        }
        Err((notice, error)) => {
            match notice {
                Some(CreationNotice::OutOfMemory) => tracing::warn!(
                    bucket = bucket as usize,
                    cooldown = ?HEAP_RETRY_DELAY,
                    "out of memory creating a heap for placed buffers; pausing heap creation of this bucket"
                ),
                Some(CreationNotice::Refused) => tracing::warn!(
                    bucket = bucket as usize,
                    ?error,
                    "no heap for placed buffers; disabling heap creation of this bucket"
                ),
                None => (),
            }
            None
        }
    }
}

/// Gives a placed buffer's piece back ([`put_back`]), counted.
fn give(bucket: Bucket, heap: usize, at: u64, len: u64) {
    put_back(bucket, heap, at, len);
    COUNT[1].fetch_add(1, Ordering::Relaxed);
}

/// A piece free again: joined with the free pieces beside it. A heap it leaves
/// empty records `empty_since` for [`sweep_idle`] hysteresis rather than
/// destroying synchronously on the hot path, while enforcing a hard runaway
/// ceiling (`spare_limit + EXCESS_HARD_CAP`). Never acquires `GROW_LOCKS`.
fn put_back(bucket: Bucket, heap: usize, at: u64, len: u64) {
    let released = pool(bucket).give_back_at(heap, at, len, bucket.spare_limit(), Instant::now);
    // Dropped outside the lock: the host's release of the heap.
    if let Some(h) = released {
        crate::hostmem::heap_of_pieces_gone(bucket.place(), h.size);
        COUNT[3].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
}

/// Whether card-local empty spares should be reclaimed immediately (`spare = 0`):
/// true when `over_target` is already reported or DXGI VRAM usage is within
/// [`CARD_PRESSURE_HEADROOM`] (256 MiB) of `Figures::target()`.
fn card_under_pressure(over_target: bool, figures: Option<crate::cardmem::Figures>) -> bool {
    over_target || figures.is_some_and(|f| f.used.saturating_add(CARD_PRESSURE_HEADROOM) >= f.target())
}

/// Releases excess empty heaps past each bucket's `spare_limit` once idle for
/// at least [`IDLE_GRACE`] (15 s), or immediately when under VRAM pressure
/// (reclaiming all `Place::Card` empty spares down to `0` when `over_target` or
/// `used + 256 MiB >= target`).
/// Safe to call periodically from the submit/idle maintenance pass; never
/// acquires `GROW_LOCKS` and drops released D3D12 heaps outside `POOLS`.
#[allow(dead_code)]
pub(crate) fn sweep_idle(over_target: bool) {
    const ALL_BUCKETS: [Bucket; BUCKETS] = [
        Bucket::CardGeometry,
        Bucket::CardRtPositions,
        Bucket::CardRtStructures,
        Bucket::CardRtSlabs,
        Bucket::CardRtTransient,
        Bucket::CardCopies,
        Bucket::CardCopiesSmall,
        Bucket::CardStreamScratch,
        Bucket::CardPersistent,
        Bucket::Upload,
        Bucket::ReadBack,
        Bucket::Shared,
        Bucket::CardRtPersistent,
    ];
    let card_pressure = card_under_pressure(over_target, crate::cardmem::last_figures());
    let tier = crate::cardmem::vram_tier();
    let now = Instant::now();
    for bucket in ALL_BUCKETS {
        let is_card = bucket.place() == crate::hostmem::Place::Card;
        let pressure = if is_card { card_pressure } else { over_target };
        let spare = bucket.effective_spare_limit_for(tier, card_pressure);
        let grace = bucket.sweep_grace(pressure);
        let released = match POOLS[bucket as usize].try_lock() {
            Ok(mut p) => p.sweep_idle_at(spare, grace, now),
            Err(_) => continue,
        };
        if !released.is_empty() {
            let place = bucket.place();
            COUNT[3].fetch_add(released.len() as u64, Ordering::Relaxed);
            for h in released {
                crate::hostmem::heap_of_pieces_gone(place, h.size);
                drop(h);
            }
        }
    }
}

/// The piece a placed buffer lies in, given back when the host destroys the
/// buffer: private data of the buffer, a minimal COM object (its first
/// field the table of `IUnknown`'s three methods). Its bytes are counted in
/// `pool` (`crate::hostmem`) while it is taken.
#[repr(C)]
struct Piece {
    methods: &'static Methods,
    refs: AtomicU32,
    pool: crate::hostmem::Pool,
    bucket: Bucket,
    heap: usize,
    at: u64,
    len: u64,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods { query: Piece::query, add_ref: Piece::add_ref, release: Piece::release };

/// The key of a [`Piece`] in a buffer's private data.
const KEY: GUID = GUID::from_u128(0x8f3a_2c51_6d0b_4e7a_9c14_5b2e_71d8_a6f3);

impl Piece {
    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Piece`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Piece::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        unsafe { &*this.cast::<Piece>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        let left = unsafe { &*this.cast::<Piece>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `buffer`.
            let piece = unsafe { Box::from_raw(this.cast::<Piece>()) };
            crate::hostmem::piece_back(piece.pool, piece.bucket.place(), piece.len);
            give(piece.bucket, piece.heap, piece.at, piece.len);
        }
        left
    }
}

/// A buffer of `size` bytes of `kind` for `pool`, placed in a heap of ours,
/// starting in `state` with `flags`; `None` where it is too large for one
/// or no heap can be made (the caller makes a committed one, as before).
/// Its bytes are not zeroed.
#[track_caller]
pub(crate) fn buffer(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    let len = size.max(1).next_multiple_of(STEP);
    let bucket = Bucket::for_buffer(kind, pool, state, len);
    buffer_in_bucket(device, bucket, pool, size, len, state, flags)
}

/// Like [`buffer`], but explicitly places single-frame transient card buffers
/// (e.g. `list::transient_copy_buffer`) into `Bucket::CardRtTransient` instead
/// of `Bucket::CardPersistent`, while preserving their `hostmem::Pool` accounting.
#[track_caller]
pub(crate) fn transient_buffer(
    device: &ID3D12Device,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    let len = size.max(1).next_multiple_of(STEP);
    buffer_in_bucket(device, Bucket::CardRtTransient, pool, size, len, state, flags)
}

/// Like [`buffer`], but explicitly places long-lived ray-tracing card buffers
/// (e.g. kept decoded indices and the live VRAM BLAS table) into
/// `Bucket::CardRtPersistent` instead of `Bucket::CardRtTransient` so they
/// never pin 32 MiB per-frame transient heaps.
#[track_caller]
pub(crate) fn persistent_rt_buffer(
    device: &ID3D12Device,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    let len = size.max(1).next_multiple_of(STEP);
    buffer_in_bucket(device, Bucket::CardRtPersistent, pool, size, len, state, flags)
}

#[track_caller]
fn buffer_in_bucket(
    device: &ID3D12Device,
    bucket: Bucket,
    pool: crate::hostmem::Pool,
    size: u64,
    len: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    if len > bucket.most_size() {
        return None;
    }
    let (heap, number, at) = take(device, bucket, len)?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours and a piece of it nothing else lies in.
    let placed = unsafe { device.CreatePlacedResource(&heap, at, &desc, state, None, &mut made) };
    let Some(buffer) = placed.as_ref().ok().and(made) else {
        give(bucket, number, at, len);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?placed.err(),
                size,
                bucket = bucket as usize,
                "a buffer could not be placed in a heap of ours: committed instead (said once)"
            );
        });
        return None;
    };
    let piece = Box::into_raw(Box::new(Piece {
        methods: &METHODS,
        refs: AtomicU32::new(1),
        pool,
        bucket,
        heap: number,
        at,
        len,
    }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(piece.cast()) };
    // SAFETY: a plain call on a live buffer; the host takes a reference of
    // its own, and releases it when it destroys the buffer.
    if unsafe { buffer.SetPrivateDataInterface(&KEY, &unknown) }.is_err() {
        // The piece is given back when `unknown` goes, right here: keep it
        // out of the heap instead, so that nothing else is placed in it
        // while this buffer lives.
        std::mem::forget(unknown);
        COUNT[2].fetch_add(1, Ordering::Relaxed);
    }
    // Counted while taken; a lost piece stays counted, as it stays taken.
    crate::hostmem::piece(pool, bucket.place(), len);
    COUNT[0].fetch_add(1, Ordering::Relaxed);
    Some(buffer)
}

/// A piece of a heap of ours with no buffer placed in it: memory that tiles of a reserved
/// resource are mapped to (`crate::sparse`). Counted in its pool (`crate::hostmem`) while it is
/// held, and given back when it is dropped: its holder drops it only once no tile is mapped to
/// it and no submission that may use it is running, so a piece is never another buffer's while
/// the card may reach it through a mapping.
/// A piece that was one buffer's is another's only in a later submission: D3D12 needs no
/// aliasing barrier there ("the synchronization definition of ExecuteCommandLists is equivalent
/// to an aliasing barrier", `CreatePlacedResource`), and a buffer needs no initialization.
pub(crate) struct Tiles {
    heap: ID3D12Heap,
    number: usize,
    at: u64,
    len: u64,
    bucket: Bucket,
    pool: crate::hostmem::Pool,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Tiles {}
// SAFETY: as above.
unsafe impl Sync for Tiles {}

impl Tiles {
    /// The heap it lies in.
    pub(crate) fn heap(&self) -> &ID3D12Heap {
        &self.heap
    }

    /// Its offset in the heap, in bytes (on 64 KiB, a tile's size).
    pub(crate) fn at(&self) -> u64 {
        self.at
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        crate::hostmem::piece_back(self.pool, self.bucket.place(), self.len);
        put_back(self.bucket, self.number, self.at, self.len);
    }
}

/// A piece of `len` bytes (whole 64 KiB tiles, at most the largest piece a buffer is cut from)
/// of a heap of `kind` for `pool`, with no buffer in it; `None` where it is larger or no heap
/// has room and none can be made.
pub(crate) fn tiles(device: &ID3D12Device, kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Option<Tiles> {
    let bucket = Bucket::for_tiles(kind, pool, len);
    if len == 0 || !len.is_multiple_of(STEP) || len > bucket.most_size() {
        return None;
    }
    let (heap, number, at) = take(device, bucket, len)?;
    crate::hostmem::piece(pool, bucket.place(), len);
    Some(Tiles { heap, number, at, len, bucket, pool })
}

/// For the line of `crate::made`: buffers placed and given back since the
/// start, pieces lost, heaps held, heaps released since the start.
pub(crate) fn counts() -> [u64; 5] {
    let heaps = POOLS
        .iter()
        .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()).heaps.iter().flatten().count() as u64)
        .sum();
    [
        COUNT[0].load(Ordering::Relaxed),
        COUNT[1].load(Ordering::Relaxed),
        COUNT[2].load(Ordering::Relaxed),
        heaps,
        COUNT[3].load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const OOM: Option<HRESULT> = Some(HRESULT(crate::object::E_OUTOFMEMORY));

    fn unexpected_clock() -> Instant {
        panic!("this creation state should not need the clock");
    }

    #[test]
    fn out_of_memory_allows_one_retry_per_cooldown_until_recovered() {
        let start = Instant::now();
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected_clock).unwrap();
        assert_eq!(creation.begin(unexpected_clock), Some(attempt));
        assert_eq!(
            creation.failed(attempt, OOM, || start),
            Some(CreationNotice::OutOfMemory)
        );

        let due = start + HEAP_RETRY_DELAY;
        assert_eq!(creation.begin(|| due - Duration::from_millis(1)), None);
        let retry = creation.begin(|| due).unwrap();
        assert_eq!(creation.begin(unexpected_clock), None);

        let failed_at = due + HEAP_RETRY_DELAY;
        assert_eq!(creation.failed(retry, OOM, || failed_at), None);
        let next_due = failed_at + HEAP_RETRY_DELAY;
        assert_eq!(creation.begin(|| next_due - Duration::from_millis(1)), None);
        let retry = creation.begin(|| next_due).unwrap();
        assert_eq!(creation.begin(unexpected_clock), None);
        assert!(creation.succeeded(retry));

        let successful = creation.begin(unexpected_clock).unwrap();
        let attempt = creation.begin(unexpected_clock).unwrap();
        assert_eq!(successful, attempt);
        assert!(!creation.succeeded(successful));
        assert_eq!(
            creation.failed(attempt, OOM, || next_due),
            Some(CreationNotice::OutOfMemory)
        );
    }

    #[test]
    fn outstanding_creations_cannot_change_a_newer_retry_epoch() {
        let start = Instant::now();
        let mut creation = HeapCreation::Ready(0);
        let attempt = creation.begin(unexpected_clock).unwrap();
        let early_oom = creation.begin(unexpected_clock).unwrap();
        let early_ok = creation.begin(unexpected_clock).unwrap();
        let late_ok = creation.begin(unexpected_clock).unwrap();
        let late_oom = creation.begin(unexpected_clock).unwrap();
        let after_recovery_oom = creation.begin(unexpected_clock).unwrap();
        assert_eq!(
            creation.failed(attempt, OOM, || start),
            Some(CreationNotice::OutOfMemory)
        );
        assert_eq!(creation.failed(early_oom, OOM, unexpected_clock), None);
        assert!(!creation.succeeded(early_ok));

        let retry = creation.begin(|| start + HEAP_RETRY_DELAY).unwrap();
        assert!(!creation.succeeded(late_ok));
        assert_eq!(creation.failed(late_oom, OOM, unexpected_clock), None);
        assert_eq!(creation.begin(unexpected_clock), None);
        assert!(creation.succeeded(retry));
        assert_eq!(creation.failed(after_recovery_oom, OOM, unexpected_clock), None);
        assert_eq!(creation.begin(unexpected_clock), Some(retry));
    }

    #[test]
    fn a_freed_range_bypasses_growth_during_cooldown_and_retry() {
        let start = Instant::now();
        let mut pool = Pool {
            heaps: vec![Some(Heap {
                heap: 17u8,
                size: HEAP,
                free: Free::first_taken(HEAP, HEAP),
                empty_since: None,
            })],
            creation: HeapCreation::Ready(0),
        };
        let growth = |pool: &mut Pool<u8>, now| match pool.request(STEP, || now) {
            Some(HeapRequest::Grow(epoch)) => epoch,
            _ => panic!("expected to begin a heap creation"),
        };
        let initial_oom = growth(&mut pool, start);
        let old_oom = growth(&mut pool, start);
        let old_success = growth(&mut pool, start);
        assert_eq!(pool.creation.failed(initial_oom, OOM, || start), Some(CreationNotice::OutOfMemory));

        let first_due = start + HEAP_RETRY_DELAY;
        let failed_retry = growth(&mut pool, first_due);
        assert_eq!(pool.creation.failed(failed_retry, OOM, || first_due), None);
        assert_eq!(pool.creation.failed(old_oom, OOM, unexpected_clock), None);

        let reuse = |pool: &mut Pool<u8>| {
            pool.heaps[0].as_mut().unwrap().free.give_back(STEP, STEP);
            assert_eq!(pool.request(STEP, unexpected_clock), Some(HeapRequest::Existing(17, 0, STEP)));
        };
        reuse(&mut pool);
        let next_due = first_due + HEAP_RETRY_DELAY;
        assert_eq!(pool.request(STEP, || next_due - Duration::from_millis(1)), None);
        let active = growth(&mut pool, next_due);
        assert!(!pool.creation.succeeded(old_success));
        reuse(&mut pool);
        assert_eq!(pool.request(STEP, unexpected_clock), None);
        assert!(pool.creation.succeeded(active));
        assert_eq!(pool.request(STEP, unexpected_clock), Some(HeapRequest::Grow(active)));
    }

    #[test]
    fn a_permanent_failure_wins_over_an_outstanding_retry_for_its_kind() {
        let start = Instant::now();
        let invalid = Some(HRESULT(crate::object::E_INVALIDARG));
        for failure in [invalid, None] {
            let [mut creation, mut other_kind] = [HeapCreation::Ready(0), HeapCreation::Ready(0)];
            let attempt = creation.begin(unexpected_clock).unwrap();
            let will_refuse = creation.begin(unexpected_clock).unwrap();
            let second_refusal = creation.begin(unexpected_clock).unwrap();
            assert_eq!(
                creation.failed(attempt, OOM, || start),
                Some(CreationNotice::OutOfMemory)
            );
            let retry = creation.begin(|| start + HEAP_RETRY_DELAY).unwrap();
            assert_eq!(
                creation.failed(will_refuse, failure, unexpected_clock),
                Some(CreationNotice::Refused)
            );
            assert!(!creation.succeeded(retry));
            assert_eq!(creation.failed(second_refusal, failure, unexpected_clock), None);
            assert_eq!(creation.begin(unexpected_clock), None);
            assert_eq!(other_kind.begin(unexpected_clock), Some(0));
        }
    }

    /// A buffer object's uploaded copy (`crate::shadow`'s
    /// `Shadow::uploaded_copy`) as it asks for it: a card-heap piece in the
    /// copies' pool with unordered access, of the asked width, given back
    /// when the host destroys it and then taken by the next one; a copy past
    /// the largest piece is left to the caller, which commits it. Skipped
    /// without a D3D12 device.
    #[test]
    fn uploaded_copies_are_card_heap_pieces_up_to_the_largest() {
        let _card_pool = super::CARD_POOL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON, D3D12CreateDevice,
        };
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("no D3D12 device: skipped");
            return;
        }
        let device = device.expect("a device");
        let copy = |size| {
            buffer(
                &device,
                Kind::Card,
                crate::hostmem::Pool::Copies,
                size,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            )
        };
        for size in [STEP, 3 * STEP, MOST] {
            let placed = copy(size).expect("placed in a card heap");
            // SAFETY: a live buffer.
            let desc = unsafe { placed.GetDesc() };
            assert_eq!(desc.Width, size);
            assert!(desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS));
            // SAFETY: as above.
            let at = unsafe { placed.GetGPUVirtualAddress() };
            drop(placed);
            let again = copy(size).expect("placed again");
            // SAFETY: as above.
            assert_eq!(unsafe { again.GetGPUVirtualAddress() }, at, "the piece given back is taken again");
        }
        assert!(copy(MOST + STEP).is_none(), "past the largest piece: committed by the caller");
    }

    #[test]
    fn a_piece_is_whole_steps_up_to_the_largest() {
        assert_eq!(piece_len(0), Some(STEP));
        assert_eq!(piece_len(STEP + 1), Some(2 * STEP));
        assert_eq!(piece_len(MOST - 1), Some(MOST));
        assert_eq!(piece_len(MOST), Some(MOST));
        // Larger buffers are committed, not placed.
        assert_eq!(piece_len(MOST + 1), None);
    }

    /// A heap as large as its largest piece: that piece fills it and
    /// leaves no free piece behind.
    #[test]
    fn a_heap_filled_by_one_piece_is_empty_once_it_is_back() {
        let mut free = Free::first_taken(MOST, MOST);
        assert!(free.pieces.is_empty());
        assert!(!free.empty(MOST));
        assert_eq!(free.fit(STEP), None);
        free.give_back(0, MOST);
        assert!(free.empty(MOST));
        assert_eq!(free.pieces.iter().collect::<Vec<_>>(), [(&0, &MOST)]);
    }

    #[test]
    fn a_heap_is_empty_only_after_its_last_piece_is_back() {
        let mut free = Free::first_taken(HEAP, STEP);
        let mut taken = vec![(0, STEP)];
        for len in [3 * STEP, 8 * STEP, 100 * STEP] {
            let (at, n) = free.fit(len).expect("room");
            free.take(at, n, len);
            taken.push((at, len));
        }
        // The rest of the heap, so that no byte is free.
        let (at, n) = free.fit(STEP).expect("room");
        free.take(at, n, n);
        taken.push((at, n));
        assert_eq!(free.bytes, 0);
        // Back out of order, the last one between two free pieces.
        for &i in &[0, 2, 4, 1] {
            let (at, len) = taken[i];
            free.give_back(at, len);
            assert!(!free.empty(HEAP));
        }
        let (at, len) = taken[3];
        free.give_back(at, len);
        assert!(free.empty(HEAP));
        assert_eq!(free.pieces.iter().collect::<Vec<_>>(), [(&0, &HEAP)]);
    }

    #[test]
    fn uploaded_copies_are_isolated_from_transient_rt_heaps() {
        assert_eq!(
            Bucket::for_buffer(
                Kind::Card,
                crate::hostmem::Pool::Copies,
                D3D12_RESOURCE_STATE_COMMON,
                STEP,
            ),
            Bucket::CardCopiesSmall,
        );
        assert_eq!(
            Bucket::for_buffer(
                Kind::Card,
                crate::hostmem::Pool::Copies,
                D3D12_RESOURCE_STATE_COMMON,
                512 << 10,
            ),
            Bucket::CardCopies,
        );
        assert_eq!(
            Bucket::for_buffer(
                Kind::Card,
                crate::hostmem::Pool::Streamed,
                D3D12_RESOURCE_STATE_COMMON,
                8 << 20,
            ),
            Bucket::CardStreamScratch,
        );
        assert_eq!(
            Bucket::for_buffer(
                Kind::Card,
                crate::hostmem::Pool::RayTracing,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                STEP,
            ),
            Bucket::CardRtTransient,
        );
        assert_ne!(Bucket::CardCopies, Bucket::CardRtTransient);
        assert_ne!(Bucket::CardCopiesSmall, Bucket::CardCopies);
        assert_ne!(Bucket::CardStreamScratch, Bucket::CardRtTransient);
    }

    #[test]
    fn mid_vram_tier_right_sizes_card_heaps_and_keeps_max_piece_bounded() {
        use crate::cardmem::VramTier;
        const ALL: [Bucket; BUCKETS] = [
            Bucket::CardGeometry,
            Bucket::CardRtPositions,
            Bucket::CardRtStructures,
            Bucket::CardRtSlabs,
            Bucket::CardRtTransient,
            Bucket::CardCopies,
            Bucket::CardCopiesSmall,
            Bucket::CardStreamScratch,
            Bucket::CardPersistent,
            Bucket::Upload,
            Bucket::ReadBack,
            Bucket::Shared,
            Bucket::CardRtPersistent,
        ];
        assert_eq!(Bucket::CardRtPersistent as usize, 12);
        for b in ALL {
            for tier in [VramTier::Small, VramTier::Mid, VramTier::Large] {
                assert!(
                    b.most_size_for(tier) <= b.heap_size_for(tier),
                    "{b:?} {tier:?}: most > heap"
                );
            }
        }
        // Right-sized Mid (12 GB) buckets: 8 MiB RT positions & RT persistent, 16 MiB RT structures & geometry,
        // 32 MiB RT AS slabs/TLASes & transient RT, 4 MiB persistent.
        assert_eq!(Bucket::CardRtPositions.heap_size_for(VramTier::Small), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtPositions.heap_size_for(VramTier::Mid), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtPositions.most_size_for(VramTier::Mid), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtPositions.heap_size_for(VramTier::Large), HEAP);
        assert_eq!(Bucket::CardRtPositions.most_size_for(VramTier::Large), MOST);

        assert_eq!(Bucket::CardRtStructures.heap_size_for(VramTier::Small), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtStructures.most_size_for(VramTier::Small), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtStructures.heap_size_for(VramTier::Mid), HEAP_MID_CHUNKED);
        assert_eq!(Bucket::CardRtStructures.most_size_for(VramTier::Mid), HEAP_MID_CHUNKED);
        assert_eq!(Bucket::CardRtStructures.heap_size_for(VramTier::Large), HEAP);
        assert_eq!(Bucket::CardRtStructures.most_size_for(VramTier::Large), MOST);

        assert_eq!(Bucket::CardRtPersistent.heap_size_for(VramTier::Small), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtPersistent.most_size_for(VramTier::Small), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtPersistent.heap_size_for(VramTier::Mid), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtPersistent.most_size_for(VramTier::Mid), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardRtPersistent.heap_size_for(VramTier::Large), HEAP_LARGE_PERSISTENT);
        assert_eq!(Bucket::CardRtPersistent.most_size_for(VramTier::Large), HEAP_LARGE_PERSISTENT);
        assert_eq!(Bucket::CardRtPersistent.spare_limit_for(VramTier::Small), 1);
        assert_eq!(Bucket::CardRtPersistent.spare_limit_for(VramTier::Mid), 1);
        assert_eq!(Bucket::CardRtPersistent.spare_limit_for(VramTier::Large), 1);
        assert_eq!(Bucket::CardRtSlabs.heap_size_for(VramTier::Small), HEAP_SMALL_TRANSIENT);
        assert_eq!(Bucket::CardRtSlabs.most_size_for(VramTier::Small), HEAP_SMALL_TRANSIENT);
        assert_eq!(Bucket::CardRtSlabs.heap_size_for(VramTier::Mid), HEAP_MID);
        assert_eq!(Bucket::CardRtSlabs.most_size_for(VramTier::Mid), MOST);
        assert_eq!(Bucket::CardRtSlabs.heap_size_for(VramTier::Large), HEAP);
        assert_eq!(Bucket::CardRtSlabs.most_size_for(VramTier::Large), MOST);
        assert_eq!(Bucket::CardGeometry.heap_size_for(VramTier::Mid), HEAP_MID_GEOMETRY);
        assert_eq!(Bucket::CardGeometry.most_size_for(VramTier::Mid), HEAP_MID_GEOMETRY);
        assert_eq!(Bucket::CardGeometry.heap_size_for(VramTier::Large), HEAP);
        assert_eq!(Bucket::CardGeometry.most_size_for(VramTier::Large), MOST);
        for b in [Bucket::CardCopies, Bucket::CardRtTransient] {
            assert_eq!(b.heap_size_for(VramTier::Mid), HEAP_MID, "{b:?}");
            assert_eq!(b.most_size_for(VramTier::Mid), MOST, "{b:?}");
            assert_eq!(b.heap_size_for(VramTier::Large), HEAP, "{b:?}");
            assert_eq!(b.most_size_for(VramTier::Large), MOST, "{b:?}");
        }
        assert_eq!(Bucket::CardCopies.heap_size_for(VramTier::Small), HEAP_MID);
        assert_eq!(Bucket::CardCopies.most_size_for(VramTier::Small), MOST);
        assert_eq!(Bucket::CardCopiesSmall.heap_size_for(VramTier::Small), HEAP_SMALL_PERSISTENT);
        assert_eq!(Bucket::CardCopiesSmall.heap_size_for(VramTier::Mid), HEAP_SMALL_COPIES);
        assert_eq!(Bucket::CardCopiesSmall.most_size_for(VramTier::Mid), COPIES_SMALL_MOST);
        assert_eq!(Bucket::CardStreamScratch.heap_size_for(VramTier::Small), HEAP_SMALL_CHUNKED);
        assert_eq!(Bucket::CardStreamScratch.heap_size_for(VramTier::Mid), HEAP_LARGE_PERSISTENT);
        assert_eq!(Bucket::CardRtTransient.heap_size_for(VramTier::Small), HEAP_SMALL_TRANSIENT);
        assert_eq!(Bucket::CardPersistent.heap_size_for(VramTier::Mid), HEAP_SMALL_PERSISTENT);
        assert_eq!(Bucket::CardPersistent.most_size_for(VramTier::Mid), HEAP_SMALL_PERSISTENT);
        assert_eq!(Bucket::CardPersistent.heap_size_for(VramTier::Large), HEAP_LARGE_PERSISTENT);
        assert_eq!(Bucket::Upload.heap_size_for(VramTier::Small), HEAP_UPLOAD);
        assert_eq!(Bucket::Upload.heap_size_for(VramTier::Mid), HEAP_UPLOAD);
        assert_eq!(Bucket::Upload.heap_size_for(VramTier::Large), HEAP_UPLOAD);
        assert_eq!(Bucket::ReadBack.heap_size_for(VramTier::Mid), MOST);
        assert_eq!(Bucket::Shared.heap_size_for(VramTier::Mid), MOST);
        assert_eq!(Bucket::Upload.spare_limit_for(VramTier::Mid), 4);
        assert_eq!(Bucket::ReadBack.spare_limit_for(VramTier::Mid), 2);
        assert_eq!(Bucket::CardCopies.spare_limit_for(VramTier::Mid), 1);
        assert_eq!(Bucket::CardCopiesSmall.spare_limit_for(VramTier::Mid), 1);
        assert_eq!(Bucket::CardStreamScratch.spare_limit_for(VramTier::Mid), 1);
        assert_eq!(Bucket::CardRtSlabs.spare_limit_for(VramTier::Small), 0);
        assert_eq!(Bucket::CardRtSlabs.spare_limit_for(VramTier::Mid), 1);
        assert_eq!(Bucket::CardRtSlabs.spare_limit_for(VramTier::Large), 1);
        assert_eq!(Bucket::CardRtPositions.spare_limit_for(VramTier::Small), 0);
        assert_eq!(Bucket::CardRtPositions.spare_limit_for(VramTier::Mid), 1);
        assert_eq!(Bucket::CardRtPositions.spare_limit_for(VramTier::Large), 1);
        assert_eq!(Bucket::CardRtStructures.spare_limit_for(VramTier::Small), 0);
        assert_eq!(Bucket::CardRtStructures.spare_limit_for(VramTier::Mid), 1);
        assert_eq!(Bucket::CardRtStructures.spare_limit_for(VramTier::Large), 1);
        assert_eq!(Bucket::CardRtTransient.spare_limit_for(VramTier::Small), 1);
        assert_eq!(Bucket::CardRtTransient.spare_limit_for(VramTier::Mid), 2);
        assert_eq!(Bucket::CardRtTransient.spare_limit_for(VramTier::Large), 2);
        assert_eq!(Bucket::CardPersistent.spare_limit_for(VramTier::Mid), 0);
        // 256 KiB position chunks and 512 KiB..1 MiB BLAS slabs route to their dedicated RT buckets.
        assert_eq!(
            Bucket::for_tiles(Kind::Card, crate::hostmem::Pool::RayTracing, 256 << 10),
            Bucket::CardRtPositions,
        );
        assert_eq!(
            Bucket::for_tiles(Kind::Card, crate::hostmem::Pool::RayTracing, STEP),
            Bucket::CardRtStructures,
        );
        assert_eq!(
            Bucket::for_buffer(
                Kind::Card,
                crate::hostmem::Pool::RayTracing,
                D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
                512 << 10,
            ),
            Bucket::CardRtSlabs,
        );
        assert_eq!(
            Bucket::for_buffer(
                Kind::Card,
                crate::hostmem::Pool::RayTracing,
                D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
                STEP,
            ),
            Bucket::CardPersistent,
        );
    }

    #[test]
    fn spare_limit_for_scales_rt_and_upload_buckets_by_vram_tier() {
        use crate::cardmem::VramTier;
        for tier in [VramTier::Small, VramTier::Mid, VramTier::Large] {
            assert_eq!(Bucket::Upload.heap_size_for(tier), 64 << 20);
            assert_eq!(Bucket::Upload.spare_limit_for(tier), 4);
            assert_eq!(Bucket::CardPersistent.spare_limit_for(tier), 0);
        }
        assert_eq!(Bucket::CardRtPositions.spare_limit_for(VramTier::Small), 0);
        assert_eq!(Bucket::CardRtStructures.spare_limit_for(VramTier::Small), 0);
        assert_eq!(Bucket::CardRtTransient.spare_limit_for(VramTier::Small), 1);
        for tier in [VramTier::Mid, VramTier::Large] {
            assert_eq!(Bucket::CardRtPositions.spare_limit_for(tier), 1);
            assert_eq!(Bucket::CardRtStructures.spare_limit_for(tier), 1);
            assert_eq!(Bucket::CardRtTransient.spare_limit_for(tier), 2);
        }
    }

    #[test]
    fn card_pressure_reclaims_all_card_spares_and_preserves_pc_spares() {
        use crate::cardmem::{Figures, VramTier};
        let budget = 11_050 << 20;
        let base = Figures { budget, system: budget, used: 0 };
        let target = base.target();

        assert!(card_under_pressure(true, None));
        assert!(!card_under_pressure(false, None));
        assert!(!card_under_pressure(
            false,
            Some(Figures { used: target - CARD_PRESSURE_HEADROOM - 1, ..base })
        ));
        assert!(card_under_pressure(
            false,
            Some(Figures { used: target - CARD_PRESSURE_HEADROOM, ..base })
        ));
        assert!(card_under_pressure(
            false,
            Some(Figures { used: target + 1, ..base })
        ));

        for b in [
            Bucket::CardGeometry,
            Bucket::CardRtSlabs,
            Bucket::CardRtPersistent,
            Bucket::CardCopies,
            Bucket::CardCopiesSmall,
            Bucket::CardStreamScratch,
            Bucket::CardPersistent,
        ] {
            assert_eq!(b.effective_spare_limit_for(VramTier::Mid, true), 0, "{b:?}");
            assert_eq!(b.effective_spare_limit_for(VramTier::Large, true), 0, "{b:?}");
            assert_eq!(b.sweep_grace(true), Duration::ZERO, "{b:?}");
            assert_eq!(b.sweep_grace(false), IDLE_GRACE, "{b:?}");
        }
        // Per-frame hot RT pools keep at most 1 warm spare on Mid/Large under pressure.
        for b in [Bucket::CardRtPositions, Bucket::CardRtStructures, Bucket::CardRtTransient] {
            assert_eq!(b.effective_spare_limit_for(VramTier::Mid, true), 1, "{b:?}");
            assert_eq!(b.effective_spare_limit_for(VramTier::Large, true), 1, "{b:?}");
            assert_eq!(b.sweep_grace(false), IDLE_GRACE, "{b:?}");
        }
        assert_eq!(Bucket::CardRtPositions.sweep_grace(true), Duration::ZERO);
        assert_eq!(Bucket::CardRtStructures.sweep_grace(true), PRESSURE_RT_GRACE);
        assert_eq!(Bucket::CardRtTransient.sweep_grace(true), PRESSURE_RT_GRACE);
        assert_eq!(Bucket::CardRtPositions.effective_spare_limit_for(VramTier::Small, true), 0);
        assert_eq!(Bucket::CardRtStructures.effective_spare_limit_for(VramTier::Small, true), 0);
        assert_eq!(Bucket::CardRtTransient.effective_spare_limit_for(VramTier::Small, true), 1);
        assert_eq!(Bucket::Upload.effective_spare_limit_for(VramTier::Mid, true), 4);
        assert_eq!(Bucket::ReadBack.effective_spare_limit_for(VramTier::Mid, true), 2);
        assert_eq!(Bucket::Shared.effective_spare_limit_for(VramTier::Mid, true), 1);

        // Sweeping a bulk Card bucket under pressure with effective spare 0 releases every empty heap immediately.
        let t0 = Instant::now();
        let mut pool: Pool<u32> = Pool { heaps: Vec::new(), creation: HeapCreation::Ready(0) };
        for id in 0..3u32 {
            pool.install(id, HEAP_MID, STEP, 0);
            assert!(pool.give_back_at(id as usize, 0, STEP, 2, || t0).is_none());
        }
        let released = pool.sweep_idle_at(
            Bucket::CardCopies.effective_spare_limit_for(VramTier::Mid, true),
            Bucket::CardCopies.sweep_grace(true),
            t0 + Duration::from_secs(1),
        );
        assert_eq!(released.len(), 3);
        assert!(pool.heaps.iter().flatten().next().is_none());

        // Under pressure, hot RT pools (`CardRtTransient` / `CardRtStructures`) retain excess empty
        // heaps for `PRESSURE_RT_GRACE` (6 s) before releasing down to their pressure spare limit.
        let mut rt_pool: Pool<u32> = Pool { heaps: Vec::new(), creation: HeapCreation::Ready(0) };
        for id in 0..3u32 {
            rt_pool.install(id, HEAP_MID, STEP, 0);
            assert!(rt_pool.give_back_at(id as usize, 0, STEP, 2, || t0).is_none());
        }
        let rt_spare = Bucket::CardRtTransient.effective_spare_limit_for(VramTier::Mid, true);
        let rt_grace = Bucket::CardRtTransient.sweep_grace(true);
        assert_eq!(rt_spare, 1);
        assert_eq!(rt_grace, PRESSURE_RT_GRACE);
        assert!(
            rt_pool
                .sweep_idle_at(rt_spare, rt_grace, t0 + PRESSURE_RT_GRACE - Duration::from_millis(1))
                .is_empty(),
            "hot RT excess must survive transient VRAM blips shorter than PRESSURE_RT_GRACE"
        );
        let released = rt_pool.sweep_idle_at(rt_spare, rt_grace, t0 + PRESSURE_RT_GRACE);
        assert_eq!(released.len(), 2);
        assert_eq!(rt_pool.heaps.iter().flatten().filter(|h| h.empty()).count(), rt_spare);
    }

    #[test]
    fn residency_priority_keeps_copies_and_geometry_elevated_above_normal() {
        use crate::residency::Priority;
        for b in [
            Bucket::CardRtTransient,
            Bucket::CardRtStructures,
            Bucket::CardRtSlabs,
            Bucket::CardRtPersistent,
            Bucket::CardPersistent,
            Bucket::CardRtPositions,
            Bucket::CardStreamScratch,
        ] {
            assert_eq!(b.residency_priority(), Some(Priority::Critical), "{b:?}");
        }
        for b in [Bucket::CardCopies, Bucket::CardCopiesSmall, Bucket::CardGeometry] {
            assert_eq!(
                b.residency_priority(),
                Some(Priority::Elevated),
                "{b:?} should stay Elevated above WDDM NORMAL streamed textures"
            );
        }
        for b in [Bucket::Upload, Bucket::ReadBack, Bucket::Shared] {
            assert_eq!(b.residency_priority(), Some(Priority::Low), "{b:?}");
        }
    }

    #[test]
    fn idle_hysteresis_defers_release_until_grace_or_over_target_and_caps_excess() {
        let t0 = Instant::now();
        let spare_limit = 1;
        let mut pool: Pool<u32> = Pool { heaps: Vec::new(), creation: HeapCreation::Ready(0) };
        // Install 6 heaps with one piece taken each.
        for id in 0..6u32 {
            let (idx, _) = pool.install(id, HEAP_MID, STEP, 0);
            assert_eq!(idx, id as usize);
        }
        // Return pieces for heaps 0..5 (5 empty heaps == spare_limit + EXCESS_HARD_CAP):
        // none should be destroyed synchronously inside `give_back_at`.
        for i in 0..5usize {
            let t = t0 + Duration::from_secs(i as u64);
            assert!(pool.give_back_at(i, 0, STEP, spare_limit, || t).is_none());
            assert_eq!(pool.heaps[i].as_ref().unwrap().empty_since, Some(t));
        }
        // Returning the 6th pushes empty count past `spare_limit + EXCESS_HARD_CAP` -> runaway cap triggers.
        let t5 = t0 + Duration::from_secs(5);
        let runaway = pool.give_back_at(5, 0, STEP, spare_limit, || t5).expect("hard cap releases excess");
        assert_eq!(runaway.heap, 5);
        assert!(pool.heaps[5].is_none());

        // Before `IDLE_GRACE` expires for the oldest heap (t0), normal sweep releases nothing.
        assert!(
            pool.sweep_idle_at(spare_limit, IDLE_GRACE, t0 + IDLE_GRACE - Duration::from_millis(1))
                .is_empty()
        );

        // At `t0 + IDLE_GRACE + 1s`, heaps 0 (age 16s) and 1 (age 15s) expire; heaps 2..5 stay.
        let released = pool.sweep_idle_at(spare_limit, IDLE_GRACE, t0 + IDLE_GRACE + Duration::from_secs(1));
        let ids: Vec<u32> = released.iter().map(|h| h.heap).collect();
        assert_eq!(ids, vec![0, 1]);

        // Taking a piece reuses the freshest empty spare (heap 4) and clears its `empty_since`.
        let (reused, idx, at) = pool.take_existing(STEP).expect("reuses spare");
        assert_eq!((reused, idx, at), (4, 4, 0));
        assert_eq!(pool.heaps[4].as_ref().unwrap().empty_since, None);

        // Over target with zero grace releases excess empty heaps immediately down to `spare_limit` (oldest first: heap 2).
        let released = pool.sweep_idle_at(spare_limit, Duration::ZERO, t0 + Duration::from_secs(6));
        assert_eq!(released.iter().map(|h| h.heap).collect::<Vec<_>>(), vec![2]);
        assert!(pool.heaps[3].as_ref().unwrap().empty());
        assert_eq!(pool.heaps.iter().flatten().filter(|h| h.empty()).count(), spare_limit);
    }

    #[test]
    fn single_flight_grow_deduplicates_concurrent_heap_creations() {
        use std::sync::{Arc, Barrier};
        use std::sync::atomic::AtomicUsize;

        const THREADS: usize = 8;
        let pool_lock = Arc::new(Mutex::new(Pool::<u64> {
            heaps: Vec::new(),
            creation: HeapCreation::Ready(0),
        }));
        let grow_lock = Arc::new(Mutex::new(()));
        let barrier = Arc::new(Barrier::new(THREADS));
        let creates = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            let p = Arc::clone(&pool_lock);
            let g = Arc::clone(&grow_lock);
            let b = Arc::clone(&barrier);
            let c = Arc::clone(&creates);
            handles.push(std::thread::spawn(move || {
                b.wait();
                take_from_pool(
                    &p,
                    &g,
                    STEP,
                    || HEAP_MID,
                    Instant::now,
                    |_| {
                        let id = c.fetch_add(1, Ordering::SeqCst) as u64 + 1;
                        std::thread::sleep(Duration::from_millis(15));
                        Ok(id)
                    },
                )
                .expect("allocation must succeed")
            }));
        }

        let mut results: Vec<(u64, usize, u64, Option<u64>)> = handles
            .into_iter()
            .map(|h| {
                let (heap, num, at, created, _) = h.join().unwrap();
                (heap, num, at, created)
            })
            .collect();

        assert_eq!(creates.load(Ordering::SeqCst), 1, "single-flight must perform exactly 1 CreateHeap");
        assert_eq!(results.iter().filter(|r| r.3.is_some()).count(), 1);
        for r in &results {
            assert_eq!(r.0, 1, "all threads must slice the leader's heap");
            assert_eq!(r.1, 0);
        }
        results.sort_by_key(|r| r.2);
        let offsets: Vec<u64> = results.iter().map(|r| r.2).collect();
        let expected: Vec<u64> = (0..THREADS as u64).map(|i| i * STEP).collect();
        assert_eq!(offsets, expected, "all threads must receive distinct non-overlapping slices");
    }
}
