//! Upload memory for bytes the CPU sends to buffers in the card's memory.
//! A user cuts a piece of `n` bytes, writes the bytes into it, and queues a
//! copy out of it; the submission that takes the copy marks the piece taken
//! by its number. Pieces are cut from arenas of [`ARENA`] bytes, and an arena
//! is cut from again once nothing waits in it and the highest submission
//! that took a piece of it has finished. A piece of more than
//! [`ARENA_PIECE_MOST`] bytes is an upload buffer of its own, which the
//! caller retires once its copy is on a queue.
//!
//! Each user keeps its own [`Staging`] behind its own lock (the buffer
//! objects' uploads, `crate::shadow`; the fed heap, `crate::heapfeed`): the
//! arenas are written only under it.
//!
//! The lock protects the arenas; the host's call that makes upload memory is
//! made with no lock held, since the submitting thread waits for the users'
//! locks. So [`Staging::cut`] never makes memory: where no arena has room
//! and none is free, or the piece is a buffer of its own, it says what is
//! wanted ([`Want`]). The user lets its lock go, has it made
//! ([`Want::make`]), takes the lock again and cuts the piece from what was
//! made ([`Staging::cut_with`]). An arena made by a thread that another
//! thread's arena overtook meanwhile is a spare. Idle spares go back
//! after the load ([`Staging::trim`]).
//!
//! What the users keep for it: a piece's bytes are read and its copy queued
//! in one section of the user's lock, the cut included, so that a later
//! copy holds later bytes whichever threads make them.

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::host;

/// Bytes of an upload arena.
const ARENA: u64 = 16 << 20;
/// An upload of more than this gets a buffer of its own.
const ARENA_PIECE_MOST: u64 = 4 << 20;
/// Idle grace before excess upload arenas past [`SPARE_ARENAS`] are released.
const IDLE_MS: u64 = 30_000;
/// Recycled 16 MiB upload arenas kept warm alongside `current` (zero VRAM cost
/// on native Windows) so streaming bursts rotate arenas without mid-frame
/// `CreateCommittedResource` / `CreateHeap` stalls.
const SPARE_ARENAS: usize = 4;

/// Highest contiguous submission number whose upload-queue (`copy_queue` /
/// `scatter_queue`, plus any graphics-inline upload) copies have all completed
/// on the GPU. Optional accelerator updated by `crate::host` via
/// [`note_upload_finished`]; defaults to `0` so [`effective_finished`] always
/// falls back soundly to `crate::host::finished()`.
static UPLOAD_FINISHED: AtomicU64 = AtomicU64::new(0);

#[inline]
fn advance_finished(slot: &AtomicU64, submission: u64) {
    slot.fetch_max(submission, Ordering::Release);
}

#[inline]
fn max_finished(host_finished: u64, upload_finished: u64) -> u64 {
    host_finished.max(upload_finished)
}

/// Records that all GPU queues reading staging upload arenas for submissions up
/// to and including `submission` (copy queue, scatter queue, and any inline
/// graphics-queue upload) have completed on the GPU.
///
/// Monotonic: older values are ignored. Safe to leave uncalled (falls back to
/// `crate::host::finished()`).
#[allow(dead_code)]
pub(crate) fn note_upload_finished(submission: u64) {
    advance_finished(&UPLOAD_FINISHED, submission);
}

/// Highest submission number whose staging upload arenas are guaranteed idle
/// across every GPU queue, combining `host_finished` with [`UPLOAD_FINISHED`].
#[inline]
pub(crate) fn effective_finished_submission(host_finished: u64) -> u64 {
    max_finished(host_finished, UPLOAD_FINISHED.load(Ordering::Acquire))
}

#[inline]
fn effective_finished() -> u64 {
    effective_finished_submission(crate::host::finished())
}

/// Upload memory cut for one upload: the CPU writes the piece, and the
/// copy of the submission that takes it reads it.
pub(crate) struct Piece {
    pub(crate) buffer: ID3D12Resource,
    /// Where the piece begins in `buffer`.
    pub(crate) offset: u64,
    /// Where the CPU writes it (`buffer`'s mapping at `offset`).
    pub(crate) data: *mut u8,
    /// The arena it was cut from; none for a buffer of its own.
    pub(crate) arena: Option<usize>,
}

/// Zero-clone variant of [`Piece`] for arena-backed cuts (`arena: Some(i)`
/// leaves `own_buffer: None` so callers avoid per-block COM `AddRef`/`Release`
/// storms and borrow/clone each arena buffer at most once per submission via
/// [`Staging::arena_buffer`]).
pub(crate) struct RawPiece {
    pub(crate) own_buffer: Option<ID3D12Resource>,
    pub(crate) offset: u64,
    pub(crate) data: *mut u8,
    pub(crate) arena: Option<usize>,
}

/// One arena of upload memory.
struct Arena {
    buffer: ID3D12Resource,
    data: *mut u8,
    /// Bytes cut since it was last (re)started.
    used: u64,
    usage: Usage,
}

#[derive(Default)]
struct Usage {
    /// Pieces cut and not yet taken by a submission.
    waiting: u32,
    /// The highest submission that took a piece of it: it is used again
    /// once that one has finished and nothing waits in it.
    sent_in: u64,
    idle_since: Option<u64>,
}

impl Usage {
    fn reusable(&self, finished: u64) -> bool {
        self.waiting == 0 && self.sent_in <= finished
    }

    #[cfg(test)]
    fn expired(&mut self, finished: u64, now: u64) -> bool {
        self.reusable(finished) && now.saturating_sub(*self.idle_since.get_or_insert(now)) >= IDLE_MS
    }
}

/// Selects indices of reusable non-current arenas exceeding `keep_spares`
/// whose idle duration has reached [`IDLE_MS`] (oldest idle first so the
/// freshest `keep_spares` arenas remain warm for reuse).
fn select_expired_spares<'a>(
    usages: impl Iterator<Item = (usize, Option<&'a mut Usage>)>,
    current: Option<usize>,
    finished: u64,
    now: u64,
    keep_spares: usize,
) -> Vec<usize> {
    let mut reusable: Vec<(usize, u64)> = Vec::new();
    for (i, usage) in usages {
        if Some(i) == current {
            continue;
        }
        if let Some(u) = usage
            && u.reusable(finished)
        {
            let since = *u.idle_since.get_or_insert(now);
            reusable.push((i, since));
        }
    }
    if reusable.len() <= keep_spares {
        return Vec::new();
    }
    reusable.sort_unstable_by_key(|&(i, since)| (since, i));
    let excess = reusable.len() - keep_spares;
    reusable
        .into_iter()
        .take(excess)
        .filter_map(|(i, since)| (now.saturating_sub(since) >= IDLE_MS).then_some(i))
        .collect()
}

/// A user's arenas.
pub(crate) struct Staging {
    // Keep indices stable while queued pieces still refer to them.
    arenas: Vec<Option<Arena>>,
    /// The arena pieces are cut from now.
    current: Option<usize>,
    /// The name its arenas are given on the host.
    name: &'static str,
    /// Told of every upload buffer made: whether an arena, and its bytes.
    made: fn(bool, u64),
}

// SAFETY: the arenas' mappings are written only by the holder of the
// `Staging` (each user keeps it behind its own lock); D3D12 objects are
// free-threaded.
unsafe impl Send for Staging {}

impl Staging {
    /// No arenas yet. `name`: what its arenas are called on the host;
    /// `made`: told of each upload buffer made (whether an arena, bytes).
    pub(crate) const fn new(name: &'static str, made: fn(bool, u64)) -> Staging {
        Staging { arenas: Vec::new(), current: None, name, made }
    }

    /// The bytes a cut for `len` bytes holds: pieces lie on 16-byte bounds
    /// ([`Staging::cut_current`]), so a copy of `len` bytes has a pad of
    /// [`Staging::piece`]`(len) - len` bytes in its piece.
    pub(crate) fn piece(len: u64) -> u64 {
        len.max(1).next_multiple_of(16)
    }

    /// Whether a cut of `len` bytes comes from an arena: a piece of more than
    /// [`ARENA_PIECE_MOST`] bytes is an upload buffer of its own.
    pub(crate) fn from_arena(len: u64) -> bool {
        len <= ARENA_PIECE_MOST
    }

    /// Upload memory for `len` bytes: from an arena, or a buffer of its own
    /// over [`ARENA_PIECE_MOST`]. Makes nothing: where that takes upload
    /// memory not yet made, what is wanted, which the caller makes with its
    /// lock let go and cuts from with [`Staging::cut_with`].
    pub(crate) fn cut(&mut self, len: u64) -> Result<Piece, Want> {
        let (name, made) = (self.name, self.made);
        let want = |own| Want { len, own, name, made };
        if len > ARENA_PIECE_MOST {
            return Err(want(true));
        }
        let piece = Self::piece(len);
        if !self.has_room(piece) {
            let finished = effective_finished();
            let free = self
                .arenas
                .iter()
                .position(|a| a.as_ref().is_some_and(|a| a.usage.reusable(finished)));
            let Some(i) = free else {
                return Err(want(false));
            };
            self.arenas[i].as_mut().unwrap().used = 0;
            self.current = Some(i);
        }
        Ok(self.cut_current(piece))
    }

    /// Upload memory for `len` bytes from `made` (a [`Want`]'s, made with
    /// no lock held): a buffer of its own is the piece; an arena is added
    /// to the arenas, becomes the current one if that has no room for the
    /// piece, and the piece is cut from the current one. `Err(made)`, with
    /// nothing changed, where `made` cannot hold the piece (an arena for a
    /// piece over [`ARENA_PIECE_MOST`], a buffer of its own shorter than
    /// `len`): never for the `len` of the [`Want`] it was made for. The
    /// caller drops it with its lock let go.
    pub(crate) fn cut_with(&mut self, len: u64, made: Made) -> Result<Piece, Made> {
        if made.own {
            if made.len < len {
                return Err(made);
            }
            return Ok(Piece { buffer: made.buffer, offset: 0, data: made.data, arena: None });
        }
        if len > ARENA_PIECE_MOST {
            return Err(made);
        }
        let arena = Some(Arena { buffer: made.buffer, data: made.data, used: 0, usage: Usage::default() });
        let i = self.arenas.iter().position(Option::is_none).unwrap_or(self.arenas.len());
        if i == self.arenas.len() {
            self.arenas.push(arena);
        } else {
            self.arenas[i] = arena;
        }
        let piece = Self::piece(len);
        if !self.has_room(piece) {
            self.current = Some(i);
        }
        Ok(self.cut_current(piece))
    }

    /// [`Staging::cut_with`] of `made` where there is some and it holds the
    /// piece, else [`Staging::cut`]. What of `made` is not used stays in it,
    /// for the caller to drop with its lock let go.
    pub(crate) fn cut_from(&mut self, len: u64, made: &mut Option<Made>) -> Result<Piece, Want> {
        match made.take().map(|m| self.cut_with(len, m)) {
            Some(Ok(piece)) => Ok(piece),
            Some(Err(m)) => {
                *made = Some(m);
                self.cut(len)
            }
            None => self.cut(len),
        }
    }

    /// Like [`Staging::cut_from`], returning a [`RawPiece`] that avoids cloning
    /// the arena `ID3D12Resource` on arena cuts (`own_buffer: None`).
    pub(crate) fn cut_from_raw(&mut self, len: u64, made: &mut Option<Made>) -> Result<RawPiece, Want> {
        match made.take().map(|m| self.cut_with_raw(len, m)) {
            Some(Ok(piece)) => Ok(piece),
            Some(Err(m)) => {
                *made = Some(m);
                self.cut_raw(len)
            }
            None => self.cut_raw(len),
        }
    }

    fn cut_raw(&mut self, len: u64) -> Result<RawPiece, Want> {
        let (name, made) = (self.name, self.made);
        let want = |own| Want { len, own, name, made };
        if len > ARENA_PIECE_MOST {
            return Err(want(true));
        }
        let piece = Self::piece(len);
        if !self.has_room(piece) {
            let finished = effective_finished();
            let free = self
                .arenas
                .iter()
                .position(|a| a.as_ref().is_some_and(|a| a.usage.reusable(finished)));
            let Some(i) = free else {
                return Err(want(false));
            };
            self.arenas[i].as_mut().unwrap().used = 0;
            self.current = Some(i);
        }
        Ok(self.cut_current_raw(piece))
    }

    fn cut_with_raw(&mut self, len: u64, made: Made) -> Result<RawPiece, Made> {
        if made.own {
            if made.len < len {
                return Err(made);
            }
            return Ok(RawPiece { own_buffer: Some(made.buffer), offset: 0, data: made.data, arena: None });
        }
        if len > ARENA_PIECE_MOST {
            return Err(made);
        }
        let arena = Some(Arena { buffer: made.buffer, data: made.data, used: 0, usage: Usage::default() });
        let i = self.arenas.iter().position(Option::is_none).unwrap_or(self.arenas.len());
        if i == self.arenas.len() {
            self.arenas.push(arena);
        } else {
            self.arenas[i] = arena;
        }
        let piece = Self::piece(len);
        if !self.has_room(piece) {
            self.current = Some(i);
        }
        Ok(self.cut_current_raw(piece))
    }

    fn has_room(&self, piece: u64) -> bool {
        self.current.is_some_and(|i| self.arenas[i].as_ref().unwrap().used + piece <= ARENA)
    }

    /// A piece of `piece` bytes (on 16) from the current arena, which has
    /// room for it.
    fn cut_current(&mut self, piece: u64) -> Piece {
        let i = self.current.expect("an arena with room is current");
        let a = self.arenas[i].as_mut().unwrap();
        let at = a.used;
        a.used += piece;
        a.usage.waiting += 1;
        a.usage.idle_since = None;
        // SAFETY: inside the arena's mapping (`ARENA` bytes).
        Piece { buffer: a.buffer.clone(), offset: at, data: unsafe { a.data.add(at as usize) }, arena: Some(i) }
    }

    /// Like [`Staging::cut_current`], without cloning `a.buffer` (zero COM `AddRef`).
    fn cut_current_raw(&mut self, piece: u64) -> RawPiece {
        let i = self.current.expect("an arena with room is current");
        let a = self.arenas[i].as_mut().unwrap();
        let at = a.used;
        a.used += piece;
        a.usage.waiting += 1;
        a.usage.idle_since = None;
        // SAFETY: inside the arena's mapping (`ARENA` bytes).
        RawPiece { own_buffer: None, offset: at, data: unsafe { a.data.add(at as usize) }, arena: Some(i) }
    }

    /// Borrows the upload buffer backing arena `arena`, if live.
    pub(crate) fn arena_buffer(&self, arena: usize) -> Option<&ID3D12Resource> {
        self.arenas.get(arena)?.as_ref().map(|a| &a.buffer)
    }

    /// A piece cut from arena `arena` (a [`Piece`]'s) is taken by
    /// submission `number`: the arena is used again once that one has
    /// finished. Nothing for a buffer of its own.
    pub(crate) fn taken(&mut self, arena: Option<usize>, number: u64) {
        if let Some(i) = arena {
            let usage = &mut self.arenas[i].as_mut().unwrap().usage;
            usage.waiting = usage.waiting.saturating_sub(1);
            usage.sent_in = usage.sent_in.max(number);
        }
    }

    /// Releases excess spare arenas past [`SPARE_ARENAS`] that have remained
    /// idle for at least [`IDLE_MS`]. Keeps `current` plus up to [`SPARE_ARENAS`]
    /// recycled arenas warm for burst rotation. The caller drops the returned
    /// buffers outside its lock.
    pub(crate) fn trim(&mut self, finished: u64, now: u64) -> Vec<ID3D12Resource> {
        self.trim_keeping(effective_finished_submission(finished), now, SPARE_ARENAS)
    }

    fn trim_keeping(&mut self, finished: u64, now: u64, keep_spares: usize) -> Vec<ID3D12Resource> {
        let expired = select_expired_spares(
            self.arenas
                .iter_mut()
                .enumerate()
                .map(|(i, slot)| (i, slot.as_mut().map(|a| &mut a.usage))),
            self.current,
            finished,
            now,
            keep_spares,
        );
        let mut released = Vec::with_capacity(expired.len());
        for i in expired {
            if let Some(arena) = self.arenas[i].take() {
                released.push(arena.buffer);
            }
        }
        released
    }
}

/// Upload memory a [`Staging::cut`] wants made: an arena, or a buffer of
/// its own of `len` bytes.
pub(crate) struct Want {
    len: u64,
    own: bool,
    name: &'static str,
    made: fn(bool, u64),
}

/// Allocates CPU-written, GPU-read staging memory.
///
/// Under Wine/Proton (`on_wine == true`) while local card memory stays within
/// the placeable budget (`within_budget() == true`, i.e. `cardmem::may_place`,
/// `<= 80%` of the active local VRAM budget), prefers a card-mapped buffer
/// (`D3D12_HEAP_TYPE_GPU_UPLOAD` / ReBAR, matching `host::scratch_buffer` and
/// `descriptor::host`) and falls back to a standard `UPLOAD` buffer when
/// unavailable or out of VRAM. In vkd3d-proton (`libs/vkd3d/memory.c`), once
/// any buffer is allocated on `GPU_UPLOAD_HEAP`, automatic `UPLOAD -> ReBAR`
/// promotion is disabled (`has_used_gpu_upload_heap = 1`) and subsequent
/// `UPLOAD` allocations lose `VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT`; requesting
/// `card_mapped_buffer` directly keeps write-only staging arenas in ReBAR VRAM
/// instead of stranding upload reads across PCIe, while the `cardmem::may_place`
/// guard keeps VRAM-constrained (e.g. 8 GiB) adapters on host `UPLOAD` memory
/// once local usage nears budget.
///
/// On native Windows (`on_wine == false`), keeps the existing `UPLOAD` path
/// unchanged until native Windows ReBAR / 8 GiB VRAM behavior is separately
/// verified.
fn allocate_staging<T>(
    on_wine: bool,
    within_budget: impl FnOnce() -> bool,
    try_card: impl FnOnce() -> Option<T>,
    try_upload: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if on_wine && within_budget() {
        try_card().or_else(try_upload)
    } else {
        try_upload()
    }
}

impl Want {
    /// Makes it on the host, with no lock of the user's held (the host's
    /// call may wait). `None` if the host made no upload buffer.
    pub(crate) fn make(self) -> Option<Made> {
        let host = host()?;
        let bytes = if self.own { self.len } else { ARENA };
        let (buffer, data) = allocate_staging(
            crate::host::on_wine(),
            || crate::cardmem::may_place(bytes),
            || host.card_mapped_buffer(crate::hostmem::Pool::Upload, bytes),
            || host.upload_buffer(crate::hostmem::Pool::Upload, bytes),
        )?;
        if !self.own {
            let name = self.name;
            crate::host::name(&buffer, || name.into());
        }
        (self.made)(!self.own, bytes);
        Some(Made { buffer, data, own: self.own, len: bytes })
    }
}

/// Upload memory made for a [`Want`], for [`Staging::cut_with`].
pub(crate) struct Made {
    buffer: ID3D12Resource,
    data: *mut u8,
    own: bool,
    len: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spare_waits_for_every_piece_and_its_last_submission() {
        let mut usage = Usage { waiting: 1, sent_in: 12, idle_since: None };
        assert!(!usage.expired(12, 0));
        assert!(!usage.expired(12, IDLE_MS));
        usage.waiting = 0;
        usage.sent_in = 14;
        assert!(!usage.expired(13, 2 * IDLE_MS));
        let idle_since = 3 * IDLE_MS;
        assert!(!usage.expired(14, idle_since));
        assert!(!usage.expired(14, idle_since + IDLE_MS - 1));
        assert!(usage.expired(14, idle_since + IDLE_MS));
    }

    #[test]
    fn allocate_staging_gates_card_mapped_on_wine_budget_and_falls_back_to_upload() {
        let mut fallback_called = false;
        let got = allocate_staging(
            true,
            || true,
            || Some("card_mapped"),
            || {
                fallback_called = true;
                Some("upload")
            },
        );
        assert_eq!(got, Some("card_mapped"));
        assert!(!fallback_called, "fallback must not run when card-mapped allocation succeeds");

        let got = allocate_staging(true, || true, || None, || Some("upload"));
        assert_eq!(got, Some("upload"));

        let got: Option<&str> = allocate_staging(true, || true, || None, || None);
        assert_eq!(got, None);

        // Over local VRAM budget under Wine: must skip card-mapped and stay on host UPLOAD.
        let mut card_called = false;
        let got = allocate_staging(
            true,
            || false,
            || {
                card_called = true;
                Some("card_mapped")
            },
            || Some("upload"),
        );
        assert_eq!(got, Some("upload"));
        assert!(!card_called, "over-budget Wine path must not try card-mapped allocation");

        // Native Windows: must neither query the Wine budget gate nor try card-mapped.
        let mut budget_called = false;
        let mut card_called = false;
        let got = allocate_staging(
            false,
            || {
                budget_called = true;
                true
            },
            || {
                card_called = true;
                Some("card_mapped")
            },
            || Some("upload"),
        );
        assert_eq!(got, Some("upload"));
        assert!(!budget_called, "native Windows path must not query the Wine budget gate");
        assert!(!card_called, "native Windows path must not try card-mapped allocation");
    }

    #[test]
    #[ignore = "requires D3D12 upload buffers"]
    fn trimming_a_spare_preserves_the_indices_of_queued_uploads() {
        let mut staging = Staging::new("test upload", |_, _| {});
        let make = || Want { len: ARENA_PIECE_MOST, own: false, name: "test upload", made: |_, _| {} }.make().unwrap();
        let first = staging.cut_with(ARENA_PIECE_MOST, make()).ok().unwrap();
        for _ in 1..ARENA / ARENA_PIECE_MOST {
            let piece = staging.cut(ARENA_PIECE_MOST).ok().unwrap();
            staging.taken(piece.arena, 7);
        }
        let active = staging.cut_with(ARENA_PIECE_MOST, make()).ok().unwrap();
        assert_eq!(first.arena, Some(0));
        assert_eq!(active.arena, Some(1));

        assert!(staging.trim_keeping(7, IDLE_MS, 0).is_empty());
        staging.taken(first.arena, 8);
        assert!(staging.trim_keeping(7, IDLE_MS * 2, 0).is_empty());
        assert!(staging.trim_keeping(8, IDLE_MS * 3, 0).is_empty());
        let released = staging.trim_keeping(8, IDLE_MS * 4, 0);
        assert_eq!(released.as_slice(), &[first.buffer]);
        assert!(staging.arenas[0].is_none());
        staging.taken(active.arena, 9);
        let _ = staging.cut_with(ARENA_PIECE_MOST, make()).ok().unwrap();
        assert_eq!(staging.arenas.len(), 2);
        assert_eq!(staging.arenas[1].as_ref().unwrap().usage.sent_in, 9);
    }

    #[test]
    fn trim_keeps_warm_spares_and_releases_only_expired_excess() {
        assert_eq!(SPARE_ARENAS, 4);
        // 7 arenas: index 6 is current; indices 0..6 are non-current (5 reusable + 1 in use).
        let mut usages = vec![
            Some(Usage { waiting: 0, sent_in: 5, idle_since: Some(0) }),
            Some(Usage { waiting: 0, sent_in: 6, idle_since: Some(5_000) }),
            Some(Usage { waiting: 0, sent_in: 7, idle_since: Some(10_000) }),
            Some(Usage { waiting: 0, sent_in: 8, idle_since: Some(15_000) }),
            Some(Usage { waiting: 0, sent_in: 9, idle_since: Some(20_000) }),
            Some(Usage { waiting: 1, sent_in: 10, idle_since: None }), // still in use
            Some(Usage { waiting: 0, sent_in: 11, idle_since: None }), // current
        ];
        // Before `IDLE_MS` for oldest excess (index 0): nothing expires.
        assert!(
            select_expired_spares(
                usages.iter_mut().enumerate().map(|(i, u)| (i, u.as_mut())),
                Some(6),
                12,
                IDLE_MS - 1,
                SPARE_ARENAS,
            )
            .is_empty()
        );
        // At `IDLE_MS`: 5 reusable spares (0..5) > SPARE_ARENAS (4) -> oldest (0) expires.
        let expired = select_expired_spares(
            usages.iter_mut().enumerate().map(|(i, u)| (i, u.as_mut())),
            Some(6),
            12,
            IDLE_MS,
            SPARE_ARENAS,
        );
        assert_eq!(expired, vec![0]);
        usages[0] = None;

        // Remaining 4 reusable spares (1..5) == SPARE_ARENAS -> kept warm indefinitely.
        assert!(
            select_expired_spares(
                usages.iter_mut().enumerate().map(|(i, u)| (i, u.as_mut())),
                Some(6),
                12,
                IDLE_MS * 10,
                SPARE_ARENAS,
            )
            .is_empty()
        );
    }

    #[test]
    fn upload_finished_watermark_advances_monotonically_and_falls_back_to_host() {
        let slot = AtomicU64::new(0);
        // Before any upload-fence update, falls back strictly to `host_finished`.
        assert_eq!(max_finished(42, slot.load(Ordering::Acquire)), 42);

        // Upload fence ahead of graphics submission lets finished upload arenas recycle early.
        advance_finished(&slot, 50);
        assert_eq!(max_finished(42, slot.load(Ordering::Acquire)), 50);

        // Stale/older values never move the watermark backwards.
        advance_finished(&slot, 45);
        assert_eq!(slot.load(Ordering::Acquire), 50);

        // Host graphics completion past upload watermark still wins.
        assert_eq!(max_finished(60, slot.load(Ordering::Acquire)), 60);

        // Arena waiting on submission 48 is reusable once upload watermark reaches 50.
        let usage = Usage { waiting: 0, sent_in: 48, idle_since: None };
        assert!(!usage.reusable(42));
        assert!(usage.reusable(max_finished(42, slot.load(Ordering::Acquire))));
    }
}
