//! Streamed mip levels held on the card only, under handles.
//!
//! The title's mip streaming kept the address of a range of its memory in a
//! texture's memory field (+0x18) and in a job entry, read the levels' bytes
//! into that range and made its views at the address. Its functions that did
//! so are replaced whole (`apps/larp` `mips.rs`) and ask this module for a
//! handle where they asked the pager for a range: the levels' bytes pass
//! through a buffer of this module's for the time of their read, are detiled
//! into upload memory and copied into a host texture, and the title's views
//! of the texture are host views of the handle's texture.
//!
//! A mip handle is one range of the title's: a level set the title loads whole
//! into a range of its own ([`Kind::Whole`]: one handle per load), or a
//! texture's in-place memory from its first in-place residency to its
//! release ([`Kind::InPlace`]: the handle stays while the level set changes
//! under it, [`set_levels`]). A piece of a range is named by its offset from
//! the value the title's memory field held for the range; nothing is added
//! to a handle.
//!
//! Every function here may be called on any thread and takes no lock of the
//! title's; none calls into the title. The title's mip functions call them
//! on the stream tick's thread under `g_tex_mip_lock`, the view writers on
//! whatever thread makes or views a texture.
//!
//! **Handles.** Bit 62 ([`HANDLE`]), a generation of 16 bits and an index of
//! 24 bits (bits 24-39 and 0-23); the bits between are 0, as a view's
//! record carries the 40 below them where a placed view has its address
//! (`crate::descriptor` `MIP`). An index goes back to the end of a queue at
//! its handle's release and its generation moves on (never to 0), so a
//! handle used after its release names no record (counted), and generation
//! 0 names none ever: a value of another shape is recorded so.
//!
//! **Changes.** A handle's level set changes only through a change: the
//! hand-out's (the levels from `first`), or one [`set_levels`] opens. Each
//! has a host texture of its own (`crate::texevents::Hosted`, made by the
//! first that needs it) of the levels from its first on, and the new levels
//! (those the handle did not hold before it: all of a hand-out's). A read
//! of the change ([`read_into`]) gets a buffer of the read's size; when all
//! its bytes have landed, the levels of the change whose bytes lie whole in
//! it (by the class layout's offsets, slice after slice) are detiled into
//! upload memory and their uploads into the change's texture queued, on the
//! thread that landed the last bytes. A change is complete when it was
//! [`issued`] and all its buffers are detiled, and the changes of a handle
//! complete in the order they were opened (the first waits for none; a
//! later one for the one before): at completion the levels it keeps are
//! copied on the card from the texture the handle shows (the one before
//! it), its texture becomes the handle's (the registry's entry at the
//! handle, `crate::texevents::handle_shows`), and the slots showing the
//! handle are made again at the next drain, after its copies.
//!
//! A texture per change, where the console mapped pages into one range: a
//! host texture whose levels come and go in place would be a reserved
//! (tiled) one, which Direct3D 12 guarantees at this layer's floor only for
//! a single 2D texture (an array or cube with a full chain needs tier 4, a
//! volume tier 3; vkd3d-proton refuses the same). One path serves every
//! kind. The bytes are detiled on the CPU: detiling on the card would save
//! the CPU's second pass over them, not the buffer.
//!
//! **Completion.** A buffer's bytes land in pieces (a read is cut into
//! requests that finish on several workers in any order): each request
//! that names memory in a buffer says so when it ends ([`landed`], with the
//! bytes of its destination), and the buffer is complete when every byte of
//! it has landed. A byte two requests bring (requests that overlap, or one
//! said twice) counts once, and is said: the sizes said adding up to the
//! buffer's is no completion, as bytes no request has written yet would be
//! detiled. The storage queue writes a request's status entry after that
//! call, so a change is complete, and its copies queued, before the title's
//! poll can see its reads done.
//!
//! **Order.** The uploads, card copies and exchanges are one list in the
//! order they were queued (`Host::texture_send`, ahead of the submission's
//! lists): a change's uploads come before its completion, which comes after
//! the completion of the change before it, so a card copy follows its
//! source's uploads. Until the drain that sends a new texture's copies, a
//! making of a slot showing the handle finds the texture before it
//! (`crate::texevents::handle_shows`), whose copies are ahead of every list
//! sent since; a slot made again is held on its old texture until the
//! new one's copies run before every list that can read it
//! (`crate::texevents::hold`).
//!
//! **Locks.** One lock over the handles and their buffers, taken before the
//! registry's and the upload queue's, never under either. The detiling runs
//! with no lock; what it made is queued under the handles' lock, with the
//! completion that may follow.
//!
//! **Release.** The record goes, and the entry with it
//! (`crate::texevents::handle_released`): the slots showing its texture keep
//! it until their lists have finished (`crate::texevents::linger`), and the
//! texture is retired when no list, slot or queued copy holds it
//! (`crate::host::retire`). Buffers of a released handle are kept until
//! their bytes have landed, and dropped then.
//!
//! A buffer's memory is not dropped with the buffer: what holds it is the
//! buffer (until every byte has landed) and each storage request that names
//! memory in it, from the request's enqueue, where its destination is asked
//! ([`destination`], a [`Hold`]), to its end ([`landed`], or the request
//! dropped unrun). It is freed with the last of them, so a request still to
//! start or still writing never writes memory that is gone, whatever the
//! bytes said landed; and while a request holds it no other buffer is made
//! at its address, so a request's end names its own buffer.
//!
//! **Kept textures.** A mip handle's texture is named by its content
//! ([`Name`]): the hash of its mip file's path (the file record's +36), the
//! texinfo's index in that file, and the first title level it holds; what
//! names the bytes of a level set for the whole run.
//! Not the file's index or the texinfo's address (reused
//! after an unregister), not the texture's key alone (two files may hold
//! it). The name has no kind: a level's texels on the card are the same
//! whichever read brought them, whole or in place, shifted or not (the
//! host texture of a description and first level is one shape,
//! `crate::texevents::handle_shape`; the kind and `shifted` change only
//! where the read's bytes lie, which the detiling undoes). That is a
//! premise, checked by `LARP_KEPT_CHECK` ([`kept_check`]).
//!
//! The store ([`Store`], under the handles' lock) indexes every complete
//! such texture on the card by its name, with its users: the handles that
//! show it and the open changes that took it. A texture enters it when a
//! change that made it completes with every piece of its levels in it (its
//! own reads and the card copies of the levels it keeps, from a texture
//! that was whole too); one of a name whose texture a handle shows already
//! is shown, not indexed, and retired as before. A texture whose users are
//! gone is kept (the kept side): where it was retired before, at its
//! handle's release and when a completed change puts another texture in
//! its place. One the host never made is not kept; one the title's CPU
//! reads (`cpu_read`) is never named. Loaded handles have no name.
//!
//! Where a change is opened ([`hand_out`], [`set_levels`]) the store is
//! asked for the name at the change's first level. Found (shown, or kept:
//! the kept one goes back to the shown side), the change takes that
//! texture as a user: no buffer, no read, no detiling, no upload, no card
//! copy, and it is complete when it is [`issued`] (in its turn among the
//! handle's changes, as a drop in place is). The front end asks
//! ([`wants_reads`]) and makes no storage read for such a change; the
//! job's stamp, lists and the pool's count stay the title's. Not found, the
//! change is as before.
//!
//! The order that makes a found texture safe to show: a texture is in the
//! store only once the change that made it completed, and that change
//! queued every op that writes the texture (its uploads, the card copies
//! into it) before its own exchange, under the queue's lock; nothing writes
//! a texture after that. The found change's exchange is queued after them,
//! so the drain sends the texture's copies (if they are still queued: a
//! texture shown, or kept, before its first drain) ahead of the exchange
//! and of the slots it makes again; the texture's `sent` is its first
//! drain's, kept (`crate::texevents::Hosted::set_sent`), so a slot made
//! to show a texture drained long ago is not held, and one drained in the
//! same submission is held until that submission's lists are behind it, as
//! any new texture. A texture shown by two handles is two registry entries
//! of one `Hosted` (`crate::texevents::handle_shows`): the `Arc` is the
//! card resource and its drain state, shared; what is per entry (its
//! slots, their holds and lingers) is the registry's, by handle.
//!
//! **The limit.** The kept textures are a cache of the card's budget
//! (`crate::cardmem`): they may hold what the target leaves. While the
//! card's use is far under the target nothing is dropped, and the host
//! textures' heaps grow as they fill (`crate::texheap`). Near it they stop
//! growing, and the kept side is dropped least recently kept first until
//! the heaps' free space is the budget's reserve and what the use is past
//! the target less the reserve: `free >= use + reserve - target`, so that
//! what is in use and not free space fits under the target with the
//! reserve, which the next textures take. With the use past the target
//! from other pools that asks for more free space than the reserve, down
//! to nothing kept: a heap all of whose textures went is given back to the
//! system by the allocator. The measure is the heaps' free space and not
//! the system's figure alone, because a dropped texture's piece goes back
//! to its heap and the heap stays while a texture is in it: the memory in
//! use does not fall at once, and dropping while it is above a limit
//! emptied the store (in a driven run with a limit of 15 GB, 3.4 GB of kept
//! textures went in six seconds with the use unchanged, and nothing was
//! kept after). Looked
//! at once a frame, where a texture is kept or a submission is sent
//! ([`submission`]); the bytes dropped count as free until their textures
//! can have gone. Nothing a user holds is dropped. The title's pool count never holds a kept texture: the release
//! counts as before.
//!
//! **Loaded handles.** A third kind beside the two above: a loaded
//! texture's (one whose place constructor is `tex_init_loaded_q`, replaced
//! whole in the front end), from its place to its release. Its bytes come
//! with its resource's physical chunk, read into the arena before the place,
//! so the handle is handed out with them ([`hand_out_loaded`]): they are
//! detiled there, on the placing thread, by the full layout of the
//! description, its upload queued with the handle's exchange, and the handle
//! is complete at once and never changes its level set (the mip handles'
//! calls refuse it, counted). Its views are the handle's as for the other
//! kinds. Its texture rests in the shader-read and copy-source states
//! (`crate::texevents::Hosted::for_loaded`): a view and a copy out of it
//! both read it there with no move.
//!
//! The handle lives while the texture's memory field or a resource object
//! of the layer's names it: the field by the front end's word
//! ([`field_names`]: once `tex_create_d3d_resource` returned, and at the
//! replaced `tex_release`), an object from its making at the handle
//! ([`object_asked`], `crate::resource` `at_handle`: its texture is the
//! handle's, which a list moves for a use its resting state does not hold
//! and back before it closes, `HostList::own_use`) to its last Release
//! ([`object_gone`]). One that nothing names when the field is first said
//! is released there, counted.
//!
//! A CPU reader's image of a level ([`level_image`]) is made when it
//! asks, since which textures are read is known only then: from the
//! upload memory while the upload has not gone to the queue, else by a copy
//! on the card into a read-back buffer that the asking thread waits for. A
//! texture with an object is refused there (said): its state between lists
//! is the title's lists' to change.
//!
//! The arena pages that hold nothing but loaded textures' bytes are given
//! up at the end of the place ([`placed_pages`], `crate::streamed::placed`):
//! the ranges handed out on the placing thread are noted until then.
//!
//! **Premises.** What the design takes from the title and could be wrong is
//! counted and said once per kind in every build, with the counts in the
//! periodic line ([`line`]): a handle not known, or used after its release;
//! a view or object of another description than the handle's; bytes
//! landing past a buffer, at a handle, or twice in a buffer (requests that
//! overlap); a buffer never completed (a view naming levels whose
//! reads have not landed, a release with reads still to land, a read that
//! failed); a level's place in the layout disagreeing with a read's or a
//! loaded texture's bytes or size; a read with no change open; a handle of
//! one kind used as the other; an object at a loaded handle in a layout
//! that writes, or mapped; a texture view or object in a resource's chunk
//! of the streaming arena;
//! a CPU reader's texture with an object; a level not read back; pages the
//! system would not take back; of the kept textures: a mip texture with no
//! name; a name found with another description than the change's (the name
//! does not name one texture); a read made for a change answered from the
//! store; levels detiled again that differ from what filled the found
//! texture (`LARP_KEPT_CHECK`); no budget reported for the card.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::View;
use crate::texevents::{Hosted, Shape};

/// The bit every handle has set and no address has.
pub const HANDLE: u64 = 1 << 62;

/// Whether `value`, read where the title keeps a texture's memory, is a
/// handle (of this module's making or not: [`view`] and the others count one
/// they do not know).
pub const fn is_handle(value: u64) -> bool {
    value & HANDLE != 0
}

/// Bits of a handle's index, and of its generation above it.
const INDEX_BITS: u32 = 24;
const GENERATION_BITS: u32 = 16;
/// The bits of a handle a view's record carries (`crate::descriptor`).
pub(crate) const RECORD_BITS: u32 = INDEX_BITS + GENERATION_BITS;
const RECORD_MASK: u64 = (1 << RECORD_BITS) - 1;

fn handle_of(index: u32, generation: u16) -> u64 {
    HANDLE | u64::from(generation) << INDEX_BITS | u64::from(index)
}

/// The index and generation of `value`, if it has a handle's shape.
fn parts(value: u64) -> Option<(u32, u16)> {
    if !is_handle(value) || value & !(HANDLE | RECORD_MASK) != 0 {
        return None;
    }
    Some(((value & ((1 << INDEX_BITS) - 1)) as u32, (value >> INDEX_BITS) as u16))
}

/// The bits a view's record carries for `value` (a handle where a view's
/// address was): a value of another shape is recorded with generation 0,
/// which no handle has.
pub(crate) fn to_record(value: u64) -> u64 {
    match parts(value) {
        Some(_) => value & RECORD_MASK,
        None => value & ((1 << INDEX_BITS) - 1),
    }
}

/// The handle a view's record names by [`to_record`]'s bits.
pub(crate) fn from_record(bits: u64) -> u64 {
    HANDLE | bits & RECORD_MASK
}

/// What a handle stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A level set read whole into a range of its own (the title's fresh
    /// range): the levels from `first` on, laid out from offset 0.
    Whole,
    /// A texture's in-place memory: every level at its place in the full
    /// layout, per slice, of which the levels from `first` on are resident.
    InPlace,
}

/// A range the title asks for.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub kind: Kind,
    /// The title's texinfo (its address: a name for the diagnostics).
    pub texinfo: usize,
    /// The class's key (the class table entry's first qword).
    pub class: u64,
    /// The console description of the class's full texture, as the title's
    /// `tex_desc_to_d3d_desc_thunk(class + 8, bind 8, allow_swizzle 1)`
    /// writes it and as the title's views of the texture carry it.
    pub desc: [u32; 14],
    /// The first title level (of `desc`'s levels) the range will hold when
    /// its reads have landed.
    pub first: u32,
    /// The bytes the title asked its allocator for.
    pub size: u64,
    /// The title's CPU reads this texture's finest level
    /// ([`cpu_image`]): a plain image of level 0 is kept when it is detiled.
    pub cpu_read: bool,
    /// A whole range whose bytes are the image of the description shifted
    /// to start at `first` (width and height halved `first` times, `first`
    /// levels fewer), not a prefix of the full description's image: the
    /// title's cube view of a whole range (`desc_rewrite_texture_srv_mip_range`
    /// 0x144ECC6C6), whose faces lie one such image apart.
    pub shifted: bool,
    /// What names its content but the first level ([`Name`]); none where
    /// the front end found no file record for the texinfo.
    pub content: Option<Content>,
}

/// A mip texture's content but its first level: the hash of its mip file's
/// path (the file record's +36) and the texinfo's index in that file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Content {
    pub path: u32,
    pub index: u32,
}

/// What names a mip handle's texture: its content and the first title level
/// it holds (module comment, "Kept textures").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Name {
    path: u32,
    index: u32,
    first: u32,
}

/// With [`kept_check`]: a hash of the detiled bytes of each (level, slice)
/// piece of a texture, with the kind and `shifted` of the handle whose read
/// brought it.
type Hashes = BTreeMap<(u32, u32), (u64, Kind, bool)>;

/// Total incomplete mip changes across all handles, incremented in
/// [`open_change`] and decremented when [`Change`] drops, so [`compact`] checks
/// quietness lock-free before acquiring [`MIPS`].
static OPEN_CHANGES: AtomicUsize = AtomicUsize::new(0);

/// Last timestamp (ms + 1; 0 = never busy) when mip changes were active,
/// updated lock-free on `0 -> 1` / `1 -> 0` transitions of [`OPEN_CHANGES`] and
/// by [`packer_is_quiet`], so even short bursts completing between 1 s packer
/// ticks enforce the quiet window without locking [`MIPS`].
static BUSY_AT_MS: AtomicU64 = AtomicU64::new(0);

/// A finer texture in [`Store`] whose tail subresources `(first..mips)` satisfy
/// a coarser change on the GPU via `Op::Copy` with zero disk I/O.
struct DerivedSource {
    name: Name,
    shape: Arc<Shape>,
    hosted: Arc<Hosted>,
    hashes: Option<Arc<Hashes>>,
}

/// A change of a handle's level set ([`hand_out`], [`set_levels`]).
struct Change {
    /// Its number in the handle's changes.
    id: u64,
    /// The first title level the handle holds once it is complete.
    first: u32,
    /// The title levels it brings, `[from, to)`: those the handle did not
    /// hold before it (none for a drop).
    new: (u32, u32),
    /// The texture of its levels; none where the layout library does not
    /// know the description, or the host makes no such texture.
    shape: Option<Arc<Shape>>,
    hosted: Option<Arc<Hosted>>,
    /// Its buffers not yet landed and detiled.
    open: u32,
    issued: bool,
    /// The new levels' pieces detiled from its buffers, (level, slice).
    done: BTreeSet<(u32, u32)>,
    /// The name of its texture, if the handle's content has one.
    name: Option<Name>,
    /// Its texture was found in the store ([`Store::find`]): the change is
    /// one of its users and reads nothing (but with [`kept_check`]); with
    /// the texture's hashes.
    found: bool,
    found_hashes: Option<Arc<Hashes>>,
    /// A finer texture in the store ([`Store::find_finer`]) whose tail
    /// subresources `(first..mips)` are copied on the GPU to satisfy this
    /// change without disk I/O.
    derived: Option<DerivedSource>,
    /// With [`kept_check`]: the hashes of the pieces its reads brought.
    hashes: Hashes,
    /// Detiled CPU/GPU upload ops accumulated as this change's buffers land;
    /// flushed atomically into `OPS` together with `Op::Copy` + `Op::Shows`
    /// inside [`complete`] -> [`exchange`] so partial multi-buffer reads never
    /// create orphan Pass A uploads or set `URGENT_HINT` spuriously.
    pending_ops: Vec<QueuedOp>,
}

impl Drop for Change {
    fn drop(&mut self) {
        if OPEN_CHANGES.fetch_sub(1, Relaxed) == 1 {
            BUSY_AT_MS.fetch_max(crate::host::now_ms().saturating_add(1), Relaxed);
        }
    }
}

/// A handle's record.
struct Record {
    range: Range,
    /// `range.desc` as the views' descriptions are compared
    /// (`crate::resource::placed_desc_key`).
    key: [u32; 14],
    /// The texture the handle shows (the registry's entry at the handle):
    /// its first title level, shape and texture. None before the first
    /// change is complete.
    shown: Option<(u32, Arc<Shape>, Arc<Hosted>)>,
    /// The name under which the store has the texture shown, if it is the
    /// store's (the handle is one of its users); whether it holds every
    /// piece of its levels; with [`kept_check`], its pieces' hashes.
    shown_name: Option<Name>,
    shown_whole: bool,
    shown_hashes: Option<Arc<Hashes>>,
    /// The first level of the last change opened.
    target: u32,
    /// Changes not complete, oldest first.
    changes: VecDeque<Change>,
    next_change: u64,
    /// With `range.cpu_read`: level 0's slices detiled so far, and the
    /// image once they all are.
    cpu_slices: BTreeMap<u32, Vec<u8>>,
    cpu_image: Option<CpuImage>,
    /// A loaded handle's own ([`hand_out_loaded`]); none for a mip handle.
    /// A loaded handle's `range` is its texture as one load: the texture
    /// object for the texinfo, no class, kind [`Kind::Whole`] from level 0,
    /// its bytes' size; it has no changes, and shows its one texture from
    /// its hand-out on.
    loaded: Option<Box<Loading>>,
}

/// A transient buffer: the destination of one read of a handle.
struct Buffer {
    handle: u64,
    /// The change it was asked for; none: its bytes are dropped (a handle
    /// not known, or with no change open).
    change: Option<u64>,
    /// Its place in the range's image (from the value of the memory field).
    offset: u64,
    /// Its bytes: the map's reference, given up when every byte has landed
    /// (module comment, "Release").
    memory: Arc<Memory>,
    /// The pieces said landed ([`landed`]): disjoint ranges from its start,
    /// start to end, those that meet or touch joined; the bytes they cover;
    /// whether a request into it failed.
    landed: BTreeMap<usize, usize>,
    covered: usize,
    failed: bool,
    /// With [`kept_check`], a read of a change answered from the store:
    /// what its bytes are compared with.
    check: Option<Box<Check>>,
}

/// Bounded pool of reusable staging buffers for [`Memory`] so streaming bursts
/// reuse warm physical pages instead of triggering `VirtualAlloc` + tens of
/// thousands of zero page faults + `VirtualFree` on every mip wave.
const MEMORY_POOL_MAX_BYTES: usize = 192 << 20;
const MEMORY_POOL_MAX_ENTRY: usize = 48 << 20;
const MEMORY_POOL_IDLE_MS: u64 = 15_000;

struct MemoryPool {
    entries: Vec<(Vec<std::mem::MaybeUninit<u8>>, u64)>,
    bytes: usize,
}

impl MemoryPool {
    const fn new() -> Self {
        Self { entries: Vec::new(), bytes: 0 }
    }

    fn take(&mut self, len: usize) -> Option<Vec<std::mem::MaybeUninit<u8>>> {
        let max_cap = len.saturating_mul(2).max(len.saturating_add(64 << 10));
        let idx = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, (b, _))| b.capacity() >= len && b.capacity() <= max_cap)
            .min_by_key(|(_, (b, _))| b.capacity())
            .map(|(i, _)| i)?;
        let (buf, _) = self.entries.swap_remove(idx);
        self.bytes = self.bytes.saturating_sub(buf.capacity());
        Some(buf)
    }

    fn put(&mut self, buf: Vec<std::mem::MaybeUninit<u8>>, now_ms: u64) -> Vec<Vec<std::mem::MaybeUninit<u8>>> {
        let cap = buf.capacity();
        if cap == 0 || cap > MEMORY_POOL_MAX_ENTRY {
            return vec![buf];
        }
        let mut evicted = Vec::new();
        while self.bytes.saturating_add(cap) > MEMORY_POOL_MAX_BYTES && !self.entries.is_empty() {
            // Evict oldest returned buffer first.
            let oldest = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(i, _)| i)
                .unwrap_or(0);
            let (old, _) = self.entries.swap_remove(oldest);
            self.bytes = self.bytes.saturating_sub(old.capacity());
            evicted.push(old);
        }
        if self.bytes.saturating_add(cap) <= MEMORY_POOL_MAX_BYTES {
            self.bytes += cap;
            self.entries.push((buf, now_ms));
        } else {
            evicted.push(buf);
        }
        evicted
    }

    fn trim(&mut self, now_ms: u64) -> Vec<Vec<std::mem::MaybeUninit<u8>>> {
        let mut evicted = Vec::new();
        let mut i = 0;
        while i < self.entries.len() {
            if now_ms.saturating_sub(self.entries[i].1) >= MEMORY_POOL_IDLE_MS {
                let (old, _) = self.entries.swap_remove(i);
                self.bytes = self.bytes.saturating_sub(old.capacity());
                evicted.push(old);
            } else {
                i += 1;
            }
        }
        evicted
    }
}

static MEMORY_POOL: Mutex<MemoryPool> = Mutex::new(MemoryPool::new());

/// Drops pooled mip staging buffers that have been idle for at least
/// [`MEMORY_POOL_IDLE_MS`]. Called from `host::sweep()`.
pub(crate) fn trim_memory_pool(now_ms: u64) {
    let evicted = MEMORY_POOL.lock().unwrap_or_else(|e| e.into_inner()).trim(now_ms);
    drop(evicted);
}

/// A transient buffer's bytes, freed (or returned to [`MEMORY_POOL`]) with the
/// last reference to them: the map's, and one per storage request that names
/// memory in them, from the request's enqueue to its end ([`Hold`]).
struct Memory {
    at: *mut u8,
    len: usize,
    cap: usize,
}

// SAFETY: plain heap memory, written by the storage workers through their
// requests' destinations (each request its own bytes) and read by the
// detiling once every byte has landed.
unsafe impl Send for Memory {}
unsafe impl Sync for Memory {}

impl Memory {
    /// `len` bytes of uninitialized staging memory, recycled from [`MEMORY_POOL`]
    /// when a warm buffer of compatible capacity is available, else allocated
    /// uninitialized via `Vec::<MaybeUninit<u8>>::with_capacity(len)` so the
    /// title thread avoids serial zero-page-fault storms under `g_tex_mip_lock`.
    /// DirectStorage workers initialize every byte in `[0..len)` before
    /// [`Memory::bytes`] is ever called (`!b.failed && b.covered == len`).
    fn pooled(len: usize) -> Arc<Memory> {
        let buf = MEMORY_POOL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(len)
            .unwrap_or_else(|| Vec::<std::mem::MaybeUninit<u8>>::with_capacity(len));
        let cap = buf.capacity();
        let mut buf = std::mem::ManuallyDrop::new(buf);
        let at = buf.as_mut_ptr().cast::<u8>();
        Arc::new(Memory { at, len, cap })
    }

    /// The bytes, to read.
    ///
    /// # Safety
    /// Every byte in `[0..self.len)` has landed successfully (`!b.failed &&
    /// b.covered == self.len` in [`landed`]), initializing the full slice, and
    /// no concurrent writer modifies it.
    unsafe fn bytes(&self) -> &[u8] {
        // SAFETY: `pooled`'s allocation (`len <= cap`), live while `self` is;
        // caller guarantees every byte in `[0..self.len)` was written before read.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: `pooled` allocated a `Vec<MaybeUninit<u8>>` with capacity
        // `self.cap` and transferred ownership via `ManuallyDrop`; `len = 0`
        // preserves the allocation without assuming any byte is initialized.
        let buf = unsafe { Vec::from_raw_parts(self.at.cast::<std::mem::MaybeUninit<u8>>(), 0, self.cap) };
        let evicted = MEMORY_POOL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(buf, crate::host::now_ms());
        drop(evicted);
    }
}

/// What a storage request whose destination lies in a transient buffer
/// holds, from its enqueue ([`destination`]) to its end ([`landed`], or the
/// request dropped unrun): the buffer's memory, and the bytes of it the
/// request writes, `[from, from + len)` from its start.
pub struct Hold {
    memory: Arc<Memory>,
    from: usize,
    len: usize,
}

/// A read made only for [`kept_check`]: the found texture and what filled
/// it, and what the read brings had the change not been found.
struct Check {
    name: Name,
    key: [u32; 14],
    kind: Kind,
    shifted: bool,
    first: u32,
    new: (u32, u32),
    shape: Arc<Shape>,
    hosted: Arc<Hosted>,
    expected: Option<Arc<Hashes>>,
}

/// An index of handles: its next handle's generation and its record.
struct Slot {
    generation: u16,
    record: Option<Record>,
}

#[derive(Default)]
struct Mips {
    slots: Vec<Slot>,
    free: VecDeque<u32>,
    /// By the address of their bytes.
    buffers: BTreeMap<usize, Buffer>,
    store: Store,
}

static MIPS: Mutex<Option<Mips>> = Mutex::new(None);

fn with_mips<R>(f: impl FnOnce(&mut Mips) -> R) -> R {
    let mut g = MIPS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Mips::default))
}

/// Buffers registered and not landed: with none, a request's destination
/// is title memory, with no look at the map ([`destination`]).
static BUFFERS: AtomicU64 = AtomicU64::new(0);

/// What a drain puts on the queue for the handles (`Host::texture_send`),
/// in the order queued.
pub(crate) enum Op {
    /// Detiled levels into a change's texture: per subresource, the
    /// footprint of its bytes in `buffer`.
    Upload { into: Arc<Hosted>, buffer: ID3D12Resource, copies: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> },
    /// Raw tiled bytes detiled by compute into a copy-ready footprint.
    GpuUpload { into: Arc<Hosted>, subresource: u32, prepared: crate::detile_gpu::Prepared },
    /// Levels a change keeps, from the texture the handle showed into the
    /// change's: (source subresource, destination subresource).
    Copy { from: Arc<Hosted>, into: Arc<Hosted>, subresources: Vec<(u32, u32)> },
    /// `hosted` is the handle's texture from now on: the copies before
    /// this go ahead of the submission whose drain has it, and the slots
    /// showing the handle are made again after them. `loaded` is true only for
    /// `hand_out_loaded` handles so `Host::mips_send` skips `mips::sent` for
    /// streamed mip handles.
    Shows { handle: u64, hosted: Arc<Hosted>, loaded: bool },
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Op {}

/// Internal queue entry carrying pacing metadata alongside an [`Op`] so
/// `Op`'s public shape stays unchanged for `Host::mips_send`.
struct QueuedOp {
    op: Op,
    /// Estimated GPU copy bytes for [`take_paced`] budgeting.
    bytes: u64,
    /// Meaningful on [`Op::Shows`]: true for streamed mip handles (including
    /// `Kind::Whole`, first-residency `Kind::InPlace`, upgrades, drops, and
    /// packer moves) that pace under [`take_paced`]; false only for `loaded: true`.
    deferrable: bool,
}

static OPS: Mutex<Vec<QueuedOp>> = Mutex::new(Vec::new());
/// True when `OPS` may contain a strictly urgent change (`loaded: true`,
/// `!deferrable` `Op::Shows`, or an incomplete orphan write without `Shows`).
/// Always updated under `OPS` so submits after frame budget exhaustion can
/// skip locking/scanning `OPS` in O(1) without race conditions.
static URGENT_HINT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Last observed count of deferred changes sitting in `OPS`, for O(1) backlog
/// checks and fast-path returns.
static LAST_DEFERRED: AtomicUsize = AtomicUsize::new(0);

/// Prepends `front` ahead of the existing elements in `queue`, preserving order
/// of both slices.
fn prepend_vec<T>(queue: &mut Vec<T>, mut front: Vec<T>) {
    if front.is_empty() {
        return;
    }
    let existing = std::mem::take(queue);
    front.extend(existing);
    *queue = front;
}

/// Re-queues un-drained `ops` at the front of `OPS` (preserving their original
/// FIFO and `Copy` dependency order ahead of any already-deferred or newly
/// arrived ops) and kicks any unmade `Hosted` textures in `ops` to
/// [`made_ahead`] / [`made_ahead_loaded`] outside the `OPS` lock so the
/// background maker thread creates them before the next submission.
pub(crate) fn push_back_ops(ops: Vec<Op>) {
    if ops.is_empty() {
        return;
    }
    let mut loaded_ptrs = crate::host::FastSet::default();
    for op in &ops {
        if let Op::Shows { hosted, loaded: true, .. } = op {
            loaded_ptrs.insert(Arc::as_ptr(hosted) as usize);
        }
    }
    let mut seen = crate::host::FastSet::default();
    let mut kick = |h: &Arc<Hosted>| {
        let ptr = Arc::as_ptr(h) as usize;
        if h.made().is_none() && !h.unmade() && seen.insert(ptr) {
            if loaded_ptrs.contains(&ptr) {
                made_ahead_loaded(h);
            } else {
                made_ahead(h);
            }
        }
    };
    let mut requeued = Vec::with_capacity(ops.len());
    let mut pushed_shows = 0u64;
    let mut has_urgent = false;
    for op in ops {
        let (bytes, deferrable) = match &op {
            Op::Upload { into, .. } => {
                kick(into);
                (into.bytes_estimate(), false)
            }
            Op::GpuUpload { into, .. } => {
                kick(into);
                (into.bytes_estimate(), false)
            }
            Op::Copy { from, into, .. } => {
                kick(from);
                kick(into);
                (into.bytes_estimate(), false)
            }
            Op::Shows { hosted, loaded, .. } => {
                kick(hosted);
                pushed_shows += 1;
                if *loaded {
                    has_urgent = true;
                }
                (0, !*loaded)
            }
        };
        requeued.push(QueuedOp { op, bytes, deferrable });
    }
    if pushed_shows == 0 {
        has_urgent = true;
    }
    let total_deferred = {
        let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
        prepend_vec(&mut queued, requeued);
        if has_urgent {
            URGENT_HINT.store(true, std::sync::atomic::Ordering::Release);
        }
        let shows = queued.iter().filter(|q| matches!(q.op, Op::Shows { .. })).count();
        let total = shows.max(pushed_shows as usize);
        LAST_DEFERRED.store(total, Relaxed);
        total as u64
    };
    crate::perflog::note_mip_deferred(total_deferred);
}

/// What waits for the submission about to start, in order.
#[allow(dead_code)]
pub(crate) fn take() -> Vec<Op> {
    let _zone = larp_tracy::zone_fine!("mips: take queued operations");
    let queued = {
        let mut guard = OPS.lock().unwrap_or_else(|e| e.into_inner());
        URGENT_HINT.store(false, std::sync::atomic::Ordering::Release);
        LAST_DEFERRED.store(0, Relaxed);
        std::mem::take(&mut *guard)
    };
    queued.into_iter().map(|q| q.op).collect()
}

/// Lightweight per-op descriptor for [`select_paced`].
#[derive(Clone, Copy, Debug)]
struct PaceItem {
    /// Identity of the destination/published `Hosted` texture (`Arc::as_ptr`).
    target: usize,
    /// For `Op::Copy`, identity of the source `Hosted` texture.
    copy_from: Option<usize>,
    /// For `Op::Shows`, the handle being published.
    shows_handle: Option<u64>,
    /// True only if this op is strictly urgent (`loaded: true` `Op::Shows`).
    urgent: bool,
    /// True for `Op::GpuUpload`: prioritized ahead of CPU uploads within the
    /// `(max_deferred_changes, max_deferred_bytes)` budget so `detile_gpu`'s
    /// 16 MiB 2-arena scratch pool recycles every submission.
    gpu_priority: bool,
    /// Estimated GPU copy bytes for this op.
    bytes: u64,
}

/// Decides which ops in `items` drain now versus defer to the next submission,
/// splitting ONLY on complete `(Upload/GpuUpload/Copy..., Shows)` change
/// boundaries while preserving:
/// 1. Immediate draining of strictly urgent changes (`loaded: true` and
///    incomplete orphan uploads without a `Shows` yet) plus their dependencies.
/// 2. Priority draining of `Op::GpuUpload` groups (plus dependencies) within
///    `(max_deferred_changes, max_deferred_bytes)` so `detile_gpu`'s 16 MiB
///    scratch pool recycles promptly every submission.
/// 3. Paced FIFO draining of remaining streamed mip waves (`Kind::Whole`,
///    first-residency `Kind::InPlace`, upgrades, drops, packer moves) within
///    the remaining `(max_deferred_changes, max_deferred_bytes)` budget.
/// 4. Strict per-handle FIFO order (`Op::Shows` on the same handle) and
///    `Op::Copy` `from -> into` / shared-`Hosted` (`Store::find`) ordering.
///
/// Returns `(take_mask, remaining_deferred_changes)`.
#[cfg_attr(not(test), allow(dead_code))]
fn select_paced(items: &[PaceItem], max_deferred_changes: usize, max_deferred_bytes: u64) -> (Vec<bool>, usize) {
    let (mask, remaining, _, _) = select_paced_usage(items, max_deferred_changes, max_deferred_bytes, true);
    (mask, remaining)
}

/// Core pacing selector returning `(take_mask, remaining_deferred_changes,
/// taken_deferrable_changes, taken_deferrable_bytes)`.
/// When `allow_oversize_first` is true (the first deferrable op of a frame), a
/// single texture larger than `max_deferred_bytes` still drains to guarantee
/// forward progress; subsequent submits within the same frame set it to false
/// so multi-submit frames cannot creep past the per-frame byte budget.
fn select_paced_usage(
    items: &[PaceItem],
    max_deferred_changes: usize,
    max_deferred_bytes: u64,
    allow_oversize_first: bool,
) -> (Vec<bool>, usize, usize, u64) {
    if items.is_empty() {
        return (Vec::new(), 0, 0, 0);
    }
    struct Group {
        copy_froms: Vec<usize>,
        deps: Vec<usize>,
        urgent: bool,
        gpu_priority: bool,
        bytes: u64,
        take: bool,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut first_show_of_target: crate::host::FastMap<usize, (usize, usize)> = crate::host::FastMap::default();
    let mut show_groups_of_target: Vec<(usize, usize)> = Vec::new();
    let mut last_handle_group: crate::host::FastMap<u64, usize> = crate::host::FastMap::default();
    let mut group_of_op = vec![usize::MAX; items.len()];

    // Pass 1: every `Op::Shows` opens a change group in completion order,
    // preserving per-handle FIFO (`prev_h < g_idx`). Do NOT register read-only
    // `Store::find` `Op::Shows` as writers of `item.target`; only actual write
    // ops in Pass 2 register `writer_group`, preventing `Copy::from -> later
    // Op::Shows` dependency cycles.
    for (idx, item) in items.iter().enumerate() {
        if let Some(handle) = item.shows_handle {
            let g_idx = groups.len();
            let mut deps = Vec::new();
            if let Some(&prev_h) = last_handle_group.get(&handle) {
                deps.push(prev_h);
            }
            groups.push(Group {
                copy_froms: Vec::new(),
                deps,
                urgent: item.urgent,
                gpu_priority: item.gpu_priority,
                bytes: item.bytes,
                take: false,
            });
            first_show_of_target.entry(item.target).or_insert((idx, g_idx));
            show_groups_of_target.push((item.target, g_idx));
            last_handle_group.insert(handle, g_idx);
            group_of_op[idx] = g_idx;
        }
    }

    // Pass 2: attach `Upload` / `GpuUpload` / `Copy` write ops at `idx` to the
    // first `Op::Shows` of `item.target` strictly after `idx` (or to an urgent
    // orphan group if no `Op::Shows` follows `idx`), recording `writer_group`
    // ONLY for `Hosted` targets that actually have a write in `items`.
    let mut writer_group: crate::host::FastMap<usize, usize> = crate::host::FastMap::default();
    let mut orphan_group: crate::host::FastMap<usize, usize> = crate::host::FastMap::default();
    for (idx, item) in items.iter().enumerate() {
        if item.shows_handle.is_some() {
            continue;
        }
        let g_idx = if let Some(&(show_idx, show_g)) = first_show_of_target.get(&item.target)
            && show_idx > idx
        {
            writer_group.entry(item.target).or_insert(show_g);
            show_g
        } else {
            let og = *orphan_group.entry(item.target).or_insert_with(|| {
                let g_idx = groups.len();
                groups.push(Group {
                    copy_froms: Vec::new(),
                    deps: Vec::new(),
                    urgent: true,
                    gpu_priority: false,
                    bytes: 0,
                    take: false,
                });
                g_idx
            });
            writer_group.entry(item.target).or_insert(og);
            og
        };
        let g = &mut groups[g_idx];
        g.bytes = g.bytes.saturating_add(item.bytes);
        g.urgent |= item.urgent;
        g.gpu_priority |= item.gpu_priority;
        if let Some(from) = item.copy_from {
            g.copy_froms.push(from);
        }
        group_of_op[idx] = g_idx;
    }

    // Wire `Store::find` reshow dependencies: any `Op::Shows` of `target`
    // coming strictly after the group that writes `target` depends on it.
    for (target, g_idx) in show_groups_of_target {
        if let Some(&w) = writer_group.get(&target)
            && w != g_idx
            && (groups[w].urgent || w < g_idx)
            && !groups[g_idx].deps.contains(&w)
        {
            groups[g_idx].deps.push(w);
        }
    }

    // Resolve `Copy::from` edges strictly against actual writers (`writer_group`)
    // that precede `g_idx` (or urgent orphan writers), guaranteeing a DAG
    // (`dep < g_idx` for every non-urgent dependency).
    for g_idx in 0..groups.len() {
        let copy_froms = std::mem::take(&mut groups[g_idx].copy_froms);
        for from in copy_froms {
            if let Some(&dep) = writer_group.get(&from)
                && dep != g_idx
                && (groups[dep].urgent || dep < g_idx)
                && !groups[g_idx].deps.contains(&dep)
            {
                groups[g_idx].deps.push(dep);
            }
        }
        debug_assert!(
            groups[g_idx].urgent || groups[g_idx].deps.iter().all(|&d| d < g_idx || groups[d].urgent),
            "select_paced_usage: non-urgent group {g_idx} has non-DAG dependency {:?}",
            groups[g_idx].deps,
        );
    }

    // Pass A: drain strictly urgent groups (`loaded: true`, incomplete orphan
    // uploads) plus their entire transitive dependency closure unconditionally.
    let mut stack = Vec::new();
    for i in 0..groups.len() {
        if groups[i].urgent && !groups[i].take {
            stack.push(i);
            while let Some(u) = stack.pop() {
                if groups[u].take {
                    continue;
                }
                groups[u].take = true;
                for &dep in &groups[u].deps {
                    if !groups[dep].take {
                        stack.push(dep);
                    }
                }
            }
        }
    }

    let mut taken_deferrable_changes = 0usize;
    let mut taken_deferrable_bytes = 0u64;

    // Pass B: prioritize `Op::GpuUpload` groups (and any untaken transitive
    // dependencies) within `(max_deferred_changes, max_deferred_bytes)` so
    // `detile_gpu`'s 16 MiB scratch arenas recycle promptly every submit.
    for i in 0..groups.len() {
        if !groups[i].gpu_priority || groups[i].take {
            continue;
        }
        let mut chain = Vec::new();
        let mut in_chain = crate::host::FastSet::default();
        stack.clear();
        stack.push(i);
        while let Some(u) = stack.pop() {
            if groups[u].take || !in_chain.insert(u) {
                continue;
            }
            chain.push(u);
            for &dep in &groups[u].deps {
                if !groups[dep].take {
                    stack.push(dep);
                }
            }
        }
        let chain_changes = chain.len();
        let chain_bytes = chain.iter().fold(0u64, |acc, &u| acc.saturating_add(groups[u].bytes));
        let budget_ok = if max_deferred_changes == 0 || (chain_bytes > 0 && max_deferred_bytes == 0) {
            false
        } else if allow_oversize_first && taken_deferrable_bytes == 0 {
            true
        } else {
            taken_deferrable_changes.saturating_add(chain_changes) <= max_deferred_changes
                && taken_deferrable_bytes.saturating_add(chain_bytes) <= max_deferred_bytes
        };
        if budget_ok {
            for u in chain {
                groups[u].take = true;
            }
            taken_deferrable_changes += chain_changes;
            taken_deferrable_bytes = taken_deferrable_bytes.saturating_add(chain_bytes);
        }
    }

    // Pass C: drain remaining streamed mip groups in FIFO order within the
    // remaining `(max_deferred_changes, max_deferred_bytes)` budget, blocking
    // any group whose dependency was deferred.
    let mut pass_c_oversize_used = false;
    for i in 0..groups.len() {
        if groups[i].take {
            continue;
        }
        let blocked = groups[i].deps.iter().any(|&dep| !groups[dep].take);
        let bytes = groups[i].bytes;
        let oversize_progress = allow_oversize_first
            && !pass_c_oversize_used
            && bytes > max_deferred_bytes
            && taken_deferrable_changes < max_deferred_changes
            && taken_deferrable_bytes < max_deferred_bytes;
        let budget_ok = if max_deferred_changes == 0 || (bytes > 0 && max_deferred_bytes == 0) {
            false
        } else if oversize_progress {
            // Guarantee forward progress for a single oversized texture (> max_deferred_bytes)
            // while remaining budget is still non-zero, so 0-byte `Shows` ops or a small
            // Pass B `GpuUpload` cannot starve it across frames, without exceeding an already
            // exhausted byte budget.
            true
        } else {
            taken_deferrable_changes < max_deferred_changes
                && taken_deferrable_bytes.saturating_add(bytes) <= max_deferred_bytes
        };
        if !blocked && budget_ok {
            if oversize_progress {
                pass_c_oversize_used = true;
            }
            groups[i].take = true;
            taken_deferrable_changes += 1;
            taken_deferrable_bytes = taken_deferrable_bytes.saturating_add(bytes);
        }
    }

    let remaining_changes = groups.iter().filter(|g| !g.take).count();
    let mask = group_of_op.into_iter().map(|g_idx| groups[g_idx].take).collect();
    (mask, remaining_changes, taken_deferrable_changes, taken_deferrable_bytes)
}

/// Per-frame deferrable mip-upload budget trackers, reset once per presented
/// frame by [`begin_frame`] so multi-submit frames (10-15 submits/frame) share
/// a single frame budget rather than draining `N * max_submit` changes at once.
static FRAME_DEFERRED_CHANGES: AtomicUsize = AtomicUsize::new(0);
static FRAME_DEFERRED_BYTES: AtomicU64 = AtomicU64::new(0);

/// Resets the per-frame deferrable mip-upload budget at each present boundary.
pub(crate) fn begin_frame() {
    FRAME_DEFERRED_CHANGES.store(0, Relaxed);
    FRAME_DEFERRED_BYTES.store(0, Relaxed);
}

/// Refunds deferrable changes and bytes pushed back to `OPS` when `Host::mips_send`
/// cuts a submission after a synchronous `texheap` block creation.
#[allow(dead_code)]
pub(crate) fn refund_frame_budget(changes: usize, bytes: u64) {
    if changes > 0 {
        let _ = FRAME_DEFERRED_CHANGES.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(changes)));
    }
    if bytes > 0 {
        let _ = FRAME_DEFERRED_BYTES.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(bytes)));
    }
}

/// Pauses further deferrable mip drains for the remainder of the current frame
/// (reset at [`begin_frame`]), without blocking strictly urgent `loaded: true`
/// ops. Called when `Host::mips_send` defers on a busy or `NEVER_ALLOCATE`
/// streamed texture so submits #2..#N in the same frame take the O(1) fast path
/// instead of re-scanning and prepending `OPS`.
pub(crate) fn pause_frame_deferrable() {
    FRAME_DEFERRED_CHANGES.store(usize::MAX, Relaxed);
    FRAME_DEFERRED_BYTES.store(u64::MAX, Relaxed);
}

/// Maximum number of unique unmade `Hosted` textures collected from the front
/// of `OPS` per rolling lookahead re-kick.
const LOOKAHEAD_LIMIT: usize = 384;

/// Collects up to `limit` unique unmade `(Hosted, loaded)` targets from the
/// front of `queued` while `OPS` is held; caller kicks them outside `OPS`.
fn collect_lookahead(queued: &[QueuedOp], limit: usize) -> Vec<(Arc<Hosted>, bool)> {
    let mut loaded_ptrs = crate::host::FastSet::default();
    for q in queued.iter().take(limit.saturating_mul(3)) {
        if let Op::Shows { hosted, loaded: true, .. } = &q.op {
            loaded_ptrs.insert(Arc::as_ptr(hosted) as usize);
        }
    }
    let mut seen = crate::host::FastSet::default();
    let mut out = Vec::new();
    let mut push = |h: &Arc<Hosted>| -> bool {
        if out.len() >= limit {
            return true;
        }
        let ptr = Arc::as_ptr(h) as usize;
        if h.made().is_none() && !h.unmade() && seen.insert(ptr) {
            out.push((h.clone(), loaded_ptrs.contains(&ptr)));
        }
        out.len() >= limit
    };
    for q in queued {
        let full = match &q.op {
            Op::Upload { into, .. } | Op::GpuUpload { into, .. } => push(into),
            Op::Copy { from, into, .. } => push(from) || push(into),
            Op::Shows { hosted, .. } => push(hosted),
        };
        if full {
            break;
        }
    }
    out
}

fn kick_collected_lookahead(items: Vec<(Arc<Hosted>, bool)>) {
    for (hosted, loaded) in items {
        if loaded {
            made_ahead_loaded(&hosted);
        } else {
            made_ahead(&hosted);
        }
    }
}

/// Re-kicks up to [`LOOKAHEAD_LIMIT`] unmade `Hosted` textures from the front
/// of `OPS` to `larp-mips-textures` once `UNDRAINED` has VRAM headroom, so
/// textures past the initial streaming wave are never permanently abandoned.
pub(crate) fn kick_lookahead() {
    if LAST_DEFERRED.load(Relaxed) == 0 || crate::texevents::early_undrained().bytes >= early_bytes_most() {
        return;
    }
    let items = {
        let queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
        if queued.is_empty() {
            return;
        }
        collect_lookahead(&queued, LOOKAHEAD_LIMIT)
    };
    kick_collected_lookahead(items);
}

/// Last observed number of deferred mip changes in `OPS` (O(1) lock-free read).
pub(crate) fn deferred_count() -> usize {
    LAST_DEFERRED.load(Relaxed)
}

/// Paced drain of queued mip operations (`Host::mips_send`): enforces both a
/// per-frame ceiling `(max_frame_changes, max_frame_bytes)` across all submits
/// of the current frame and a per-submit ceiling `(max_submit_changes,
/// max_submit_bytes)`, while always draining strictly urgent changes (`loaded:
/// true` and incomplete orphan multi-buffer uploads) unconditionally.
pub(crate) fn take_paced_frame(
    max_frame_changes: usize,
    max_frame_bytes: u64,
    max_submit_changes: usize,
    max_submit_bytes: u64,
) -> (Vec<Op>, usize) {
    let used_changes = FRAME_DEFERRED_CHANGES.load(Relaxed);
    let used_bytes = FRAME_DEFERRED_BYTES.load(Relaxed);
    let rem_changes = max_frame_changes.saturating_sub(used_changes).min(max_submit_changes);
    let rem_bytes = max_frame_bytes.saturating_sub(used_bytes).min(max_submit_bytes);
    let (ops, remaining, took_changes, took_bytes) =
        take_paced_inner(rem_changes, rem_bytes, used_bytes == 0);
    if took_changes > 0 {
        FRAME_DEFERRED_CHANGES.fetch_add(took_changes, Relaxed);
    }
    if took_bytes > 0 {
        FRAME_DEFERRED_BYTES.fetch_add(took_bytes, Relaxed);
    }
    (ops, remaining)
}

/// Paced drain of queued mip operations with explicit per-call budgets.
#[allow(dead_code)]
pub(crate) fn take_paced(max_deferred_changes: usize, max_deferred_bytes: u64) -> (Vec<Op>, usize) {
    let (ops, remaining, _, _) = take_paced_inner(max_deferred_changes, max_deferred_bytes, true);
    (ops, remaining)
}

fn take_paced_inner(
    max_deferred_changes: usize,
    max_deferred_bytes: u64,
    allow_oversize_first: bool,
) -> (Vec<Op>, usize, usize, u64) {
    // O(1) lock-free fast path for submits #2..#N after the frame's deferrable
    // budget is spent and no urgent/orphan ops were queued since the last drain.
    if (max_deferred_changes == 0 || max_deferred_bytes == 0)
        && !URGENT_HINT.load(std::sync::atomic::Ordering::Acquire)
    {
        return (Vec::new(), LAST_DEFERRED.load(Relaxed), 0, 0);
    }
    let _zone = larp_tracy::zone_fine!("mips: take paced queued operations");
    let (taken, remaining, took_changes, took_bytes, lookahead) = {
        let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
        if queued.is_empty() {
            URGENT_HINT.store(false, std::sync::atomic::Ordering::Release);
            LAST_DEFERRED.store(0, Relaxed);
            (Vec::new(), 0, 0, 0, Vec::new())
        } else {
            let items: Vec<PaceItem> = queued
                .iter()
                .map(|q| match &q.op {
                    Op::Upload { into, .. } => PaceItem {
                        target: Arc::as_ptr(into) as usize,
                        copy_from: None,
                        shows_handle: None,
                        urgent: false,
                        gpu_priority: false,
                        bytes: q.bytes,
                    },
                    Op::GpuUpload { into, .. } => PaceItem {
                        target: Arc::as_ptr(into) as usize,
                        copy_from: None,
                        shows_handle: None,
                        urgent: false,
                        gpu_priority: true,
                        bytes: q.bytes,
                    },
                    Op::Copy { from, into, .. } => PaceItem {
                        target: Arc::as_ptr(into) as usize,
                        copy_from: Some(Arc::as_ptr(from) as usize),
                        shows_handle: None,
                        urgent: false,
                        gpu_priority: false,
                        bytes: q.bytes,
                    },
                    Op::Shows { handle, hosted, loaded } => PaceItem {
                        target: Arc::as_ptr(hosted) as usize,
                        copy_from: None,
                        shows_handle: Some(*handle),
                        urgent: *loaded || !q.deferrable,
                        gpu_priority: false,
                        bytes: q.bytes,
                    },
                })
                .collect();
            let (mask, remaining, took_changes, took_bytes) =
                select_paced_usage(&items, max_deferred_changes, max_deferred_bytes, allow_oversize_first);
            let all = std::mem::take(&mut *queued);
            let mut taken = Vec::with_capacity(all.len());
            let mut deferred = Vec::new();
            for (q, take_now) in all.into_iter().zip(mask) {
                if take_now {
                    taken.push(q.op);
                } else {
                    deferred.push(q);
                }
            }
            *queued = deferred;
            // Pass A unconditionally drains every urgent and orphan group in `OPS`.
            URGENT_HINT.store(false, std::sync::atomic::Ordering::Release);
            LAST_DEFERRED.store(remaining, Relaxed);
            let lookahead = if remaining > 0
                && crate::texevents::early_undrained().bytes < early_bytes_most()
            {
                collect_lookahead(&queued, LOOKAHEAD_LIMIT)
            } else {
                Vec::new()
            };
            (taken, remaining, took_changes, took_bytes, lookahead)
        }
    };
    if !lookahead.is_empty() {
        kick_collected_lookahead(lookahead);
    }
    crate::perflog::note_mip_deferred(remaining as u64);
    (taken, remaining, took_changes, took_bytes)
}

/// The record of `handle`, or the premise its use breaks: not of a
/// handle's shape or never handed out ([`UNKNOWN`]), released ([`STALE`]).
fn record(m: &mut Mips, handle: u64) -> Result<&mut Record, usize> {
    record_in(&mut m.slots, handle)
}

/// [`record`], in the handles' slots alone (beside the store).
fn record_in(slots: &mut [Slot], handle: u64) -> Result<&mut Record, usize> {
    let (index, generation) = parts(handle).ok_or(UNKNOWN)?;
    let slot = slots.get_mut(index as usize).ok_or(UNKNOWN)?;
    if generation == 0 {
        return Err(UNKNOWN);
    }
    if slot.generation != generation {
        return Err(STALE);
    }
    slot.record.as_mut().ok_or(STALE)
}

/// Opens a change of `r` to the levels from `first` on, bringing `new`:
/// with the store's texture of its name if it has one (no read), else a
/// GPU-derived tail-mip copy from a finer stored texture of the same content
/// if one covers `first..mips` (no read), else a texture of its own. Returns
/// the newly created `Hosted` when it should be queued to [`made_ahead`]
/// outside the `MIPS` lock.
fn open_change(store: &mut Store, r: &mut Record, first: u32, new: (u32, u32)) -> Option<Arc<Hosted>> {
    let shape = crate::texevents::handle_shape(&r.key, first);
    let name = r.range.content.filter(|_| !r.range.cpu_read).map(|c| Name { path: c.path, index: c.index, first });
    let found = match (&shape, name) {
        (Some(_), Some(name)) => store.find(name, &r.key, r.range.texinfo),
        _ => None,
    };
    let (hosted, found, found_hashes, derived) = match found {
        Some((hosted, hashes)) => (Some(hosted), true, hashes, None),
        None => {
            let hosted = shape.as_deref().and_then(Hosted::for_handle);
            let derived = match (&shape, &hosted, name) {
                (Some(shape), Some(hosted), Some(name)) if first > 0 && new.0 < new.1 => {
                    store.find_finer(name, &r.key, shape, hosted)
                }
                _ => None,
            };
            (hosted, false, None, derived)
        }
    };
    let ahead = if !found { hosted.clone() } else { None };
    if shape.is_none() {
        premise(PLACE, || {
            format!(
                "the layout library knows no console layout of texinfo {:#x}'s description (class {:#x}): its levels \
                 are not uploaded",
                r.range.texinfo, r.range.class
            )
        });
    }
    let id = r.next_change;
    r.next_change += 1;
    r.target = first;
    if OPEN_CHANGES.fetch_add(1, Relaxed) == 0 {
        BUSY_AT_MS.fetch_max(crate::host::now_ms().saturating_add(1), Relaxed);
    }
    r.changes.push_back(Change {
        id,
        first,
        new,
        shape,
        hosted,
        open: 0,
        issued: false,
        done: BTreeSet::new(),
        name,
        found,
        found_hashes,
        derived,
        hashes: Hashes::new(),
        pending_ops: Vec::new(),
    });
    ahead
}

/// The levels of `r`'s description.
fn levels_of(r: &Record) -> u32 {
    crate::texevents::handle_shape(&r.key, 0).map_or(0, |s| s.layout().desc.mips)
}

/// A handle for `range`, with a host texture of its levels being filled: the
/// change is open until [`issued`]. Never 0.
pub fn hand_out(range: &Range) -> u64 {
    add(if range.kind == Kind::Whole { HANDED_WHOLE } else { HANDED_IN_PLACE }, 1);
    let key = crate::resource::placed_desc_key(&range.desc);
    if range.content.is_none() && !range.cpu_read {
        let texinfo = range.texinfo;
        premise(KEPT_UNNAMED, || format!("texinfo {texinfo:#x} handed out with no name: its textures are not kept"));
    }
    let mut record = Record {
        range: *range,
        key,
        shown: None,
        shown_name: None,
        shown_whole: false,
        shown_hashes: None,
        target: range.first,
        changes: VecDeque::new(),
        next_change: 0,
        cpu_slices: BTreeMap::new(),
        cpu_image: None,
        loaded: None,
    };
    let mips = levels_of(&record);
    let (handle, ahead) = with_mips(|m| {
        let ahead = open_change(&mut m.store, &mut record, range.first, (range.first, mips.max(range.first)));
        (insert(m, record), ahead)
    });
    if let Some(hosted) = ahead {
        made_ahead(&hosted);
    }
    handle
}

/// `record` under a handle of its own: [`HANDLE`] (no record's) when every
/// index is in use.
fn insert(m: &mut Mips, record: Record) -> u64 {
    let index = match m.free.pop_front() {
        Some(i) => i,
        None if m.slots.len() < 1 << INDEX_BITS => {
            m.slots.push(Slot { generation: 1, record: None });
            m.slots.len() as u32 - 1
        }
        None => {
            premise(UNKNOWN, || "every handle index is in use: a handle of no record is handed out".into());
            let_go(&mut m.store, &record);
            return HANDLE;
        }
    };
    let slot = &mut m.slots[index as usize];
    slot.record = Some(record);
    handle_of(index, slot.generation)
}

/// The record of a mip handle, or the premise its use breaks ([`record`]'s,
/// or [`OTHER_KIND`] for a loaded handle).
fn mip_record(m: &mut Mips, handle: u64) -> Result<&mut Record, usize> {
    record(m, handle).and_then(|r| if r.loaded.is_some() { Err(OTHER_KIND) } else { Ok(r) })
}

/// `handle`'s record goes and its index is free: a handle used from now on
/// names no record. Its registry entry leaves with it
/// (`crate::texevents::handle_released`, under the handles' lock: a change
/// that completes on a worker finds the record gone, and shows nothing at
/// the handle again).
fn free(m: &mut Mips, handle: u64) {
    let Some((index, _)) = parts(handle) else { return };
    let Some(slot) = m.slots.get_mut(index as usize) else { return };
    slot.record = None;
    slot.generation = slot.generation.wrapping_add(1).max(1);
    m.free.push_back(index);
    crate::texevents::handle_released(handle);
}

/// The in-place handle's level set becomes the levels from `first` on
/// (fewer than it holds: a growth, whose new levels' reads follow; more: a
/// drop, with no read). The change is open until [`issued`]; the handle
/// shows its levels as before until the change is complete. A change may be
/// opened while an earlier one of the handle still waits for its reads: they
/// complete in the order they were opened.
pub fn set_levels(handle: u64, first: u32) {
    let ahead = with_mips(|m| {
        if let Err(kind) = mip_record(m, handle).map(|_| ()) {
            premise(kind, || format!("set_levels({handle:#x}, {first})"));
            return None;
        }
        let Ok(r) = record_in(&mut m.slots, handle) else { return None };
        let before = r.target;
        add(if first < before { GROWN } else { SHRUNK }, 1);
        let ahead = open_change(&mut m.store, r, first, (first, before.max(first)));
        // Skip pre-making for no-op level changes (`first == before`) which
        // `complete()` discards without creating a texture.
        (first != before).then_some(ahead).flatten()
    });
    if let Some(hosted) = ahead {
        made_ahead(&hosted);
    }
}

/// Whether the front end makes the storage reads of the handle's open
/// change: not for one whose texture was found in the store or derived on the
/// GPU from a finer stored texture (but with [`kept_check`], which reads it to
/// compare). A handle not known reads, as before ([`read_into`] counts it).
pub fn wants_reads(handle: u64) -> bool {
    with_mips(|m| match mip_record(m, handle) {
        Ok(r) => kept_check() || !r.changes.back().is_some_and(|c| !c.issued && (c.found || c.derived.is_some())),
        Err(_) => true,
    })
}

/// The front end made no read of `len` bytes for a change answered from
/// the store (counted).
pub fn not_read(len: u64) {
    add(READS_SAVED, 1);
    add(READ_BYTES_SAVED, len);
}

/// The destination of one read of the handle's open change: real memory of
/// `len` bytes, for the bytes the title's memory held from `offset` (from
/// the value of the memory field) on. The title's read is issued with this
/// address; the bytes that land in it are this module's. Never null: for a
/// handle not known, or with no open change, the bytes are dropped when they
/// have landed (counted, said once).
pub fn read_into(handle: u64, offset: u64, len: u64) -> *mut u8 {
    if len == 0 {
        return std::ptr::NonNull::<u8>::dangling().as_ptr();
    }
    add(READS, 1);
    add(READ_BYTES, len);
    crate::perflog::note_mip_upload(1, len);
    // Acquire a warm staging buffer outside the global `MIPS` mutex so
    // large streaming bursts (36-162 MB) do not stall dstorage workers or
    // submission preparation while faulting/zeroing pages.
    let memory = Memory::pooled(len as usize);
    let at = memory.at;
    with_mips(|m| {
        let mut check = None;
        let change = match mip_record(m, handle) {
            Err(kind) => {
                premise(kind, || format!("read_into({handle:#x}, {offset:#x}, {len:#x})"));
                None
            }
            Ok(r) => {
                if offset.saturating_add(len) > r.range.size {
                    let size = r.range.size;
                    premise(PLACE, || {
                        format!("a read {offset:#x}+{len:#x} of handle {handle:#x} runs past its range of {size:#x} bytes")
                    });
                }
                let (key, kind, shifted) = (r.key, r.range.kind, r.range.shifted);
                match r.changes.back_mut().filter(|c| !c.issued) {
                    // A change answered from the store (exact or GPU-derived):
                    // read only for the check, which the change does not wait for.
                    Some(c) if c.found || c.derived.is_some() => {
                        let expected = if c.found {
                            c.found_hashes.clone()
                        } else {
                            c.derived.as_ref().and_then(|src| src.hashes.clone())
                        };
                        if let (true, Some(name), Some(shape), Some(hosted)) =
                            (kept_check(), c.name, c.shape.clone(), c.hosted.clone())
                        {
                            check = Some(Box::new(Check {
                                name,
                                key,
                                kind,
                                shifted,
                                first: c.first,
                                new: c.new,
                                shape,
                                hosted,
                                expected,
                            }));
                        } else {
                            premise(KEPT_READ, || {
                                format!("read_into({handle:#x}, {offset:#x}, {len:#x}) of a change answered from the store")
                            });
                        }
                        None
                    }
                    Some(c) => {
                        c.open += 1;
                        Some(c.id)
                    }
                    None => {
                        premise(NO_CHANGE, || format!("read_into({handle:#x}, {offset:#x}, {len:#x}) with no change open"));
                        None
                    }
                }
            }
        };
        m.buffers.insert(
            at as usize,
            Buffer { handle, change, offset, memory, landed: BTreeMap::new(), covered: 0, failed: false, check },
        );
        BUFFERS.fetch_add(1, Relaxed);
        at
    })
}

/// Every read of the handle's open change has been asked for
/// ([`read_into`]): the change is complete when they have all landed, at
/// once if there is none.
pub fn issued(handle: u64) {
    with_mips(|m| {
        if let Err(kind) = mip_record(m, handle).map(|_| ()) {
            return premise(kind, || format!("issued({handle:#x})"));
        }
        let Ok(r) = record_in(&mut m.slots, handle) else { return };
        match r.changes.iter_mut().rev().find(|c| !c.issued) {
            Some(c) => c.issued = true,
            None => return premise(NO_CHANGE, || format!("issued({handle:#x}) with no change open")),
        }
        advance(&mut m.store, handle, r);
    });
}

/// Whether a read into the handle is still to land (the title's question
/// before it releases or drops: `tex_mip_release_ready_q`,
/// `tex_mip_drop_ready_q` are true when this is false).
pub fn reads_pending(handle: u64) -> bool {
    with_mips(|m| match mip_record(m, handle) {
        Ok(r) => r.changes.iter().any(|c| c.open > 0),
        Err(kind) => {
            premise(kind, || format!("reads_pending({handle:#x})"));
            false
        }
    })
}

/// The handle is the title's no longer. Its texture is freed when no
/// submission in flight can read it and no slot shows it.
pub fn release(handle: u64) {
    with_mips(|m| {
        let pending = match mip_record(m, handle) {
            Ok(r) => r.changes.iter().any(|c| c.open > 0),
            Err(kind) => return premise(kind, || format!("release({handle:#x})")),
        };
        if pending {
            premise(UNLANDED, || format!("handle {handle:#x} released with reads still to land (dropped as they land)"));
        }
        add(RELEASED, 1);
        if let Ok(r) = record_in(&mut m.slots, handle) {
            let_go(&mut m.store, r);
        }
        free(m, handle);
    });
}

/// The store's textures `r` uses (its found or derived changes', the one it
/// shows) are let go: those no other user holds are kept ([`Store::release`]).
fn let_go(store: &mut Store, r: &Record) {
    for c in &r.changes {
        if c.found {
            if let (Some(name), Some(hosted)) = (c.name, &c.hosted) {
                store.release(name, hosted);
            }
        } else if let Some(src) = &c.derived {
            store.release(src.name, &src.hosted);
        }
    }
    if let (Some(name), Some((_, _, hosted))) = (r.shown_name, &r.shown) {
        store.release(name, hosted);
    }
}

/// The title's view write for a texture whose memory field is a handle: the
/// arguments of the console's device method 0x230 as the title's view writer
/// built them (`resource` the texture's description, `desc` the view's, with
/// the handle where the address was: words 10 and 11), and the slot. The
/// slot is made at the next submission after the texture's copies; a handle
/// with no texture yet, or not known, gets a null slot.
///
/// # Safety
/// `resource` and `desc` are readable for the call; `slot` is a descriptor
/// slot the title owns, or 0.
pub unsafe extern "system" fn view(resource: *const [u32; 14], desc: *const [u32; 16], slot: u64) {
    if resource.is_null() || desc.is_null() {
        premise(UNKNOWN, || "a view of a handle with no description".into());
        return;
    }
    // SAFETY: the caller's descriptions.
    let (resource, desc) = unsafe { (resource.read_unaligned(), desc.read_unaligned()) };
    view_of(&resource, &desc, slot, false);
}

/// [`view`], also for device method 0x230 called with a handle
/// (`via_device`: a view writer the front end does not replace; counted).
pub(crate) fn view_of(resource: &[u32; 14], desc: &[u32; 16], slot: u64, via_device: bool) {
    let _zone = larp_tracy::zone_fine!("mips: a view of a handle");
    let handle = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    add(if via_device { VIEWS_DEVICE } else { VIEWS }, 1);
    let first = crate::resource::first_mip(desc);
    with_mips(|m| match record(m, handle) {
        Err(kind) => premise(kind, || format!("a view of {handle:#x} at slot {slot:#x}")),
        Ok(r) => {
            if crate::resource::placed_desc_key(resource) != r.key {
                let (texinfo, class) = (r.range.texinfo, r.range.class);
                premise(OTHER_DESC, || {
                    format!(
                        "a view of handle {handle:#x} (texinfo {texinfo:#x}, class {class:#x}) with description \
                         {resource:x?}, not the handle's {:x?}",
                        r.key
                    )
                });
            }
            // Levels below those shown that a change still on its way
            // brings: the title swapped them in before their reads landed.
            if let Some((shown, ..)) = r.shown
                && first < shown
                && r.changes.iter().any(|c| c.first <= first)
            {
                premise(UNLANDED, || {
                    format!("a view of handle {handle:#x} from level {first}, whose reads have not all landed (shown from {shown})")
                });
            }
        }
    });
    if slot != 0 {
        crate::descriptor::write_mip_view(slot, View::Placed(false, *resource, *desc));
    }
}


/// Where a storage request's destination `[at, at + len)` lies.
pub enum Destination {
    /// In title memory (none of this module's).
    Title,
    /// Inside a transient buffer ([`read_into`]): written there, in the
    /// memory the hold keeps until the request has ended ([`landed`]).
    Buffer(Hold),
    /// At a handle, or partly inside a buffer: no memory to write (counted,
    /// said once).
    Refused,
}

/// Where the storage queue writes a request's bytes, asked when the request
/// is enqueued and kept with it to its end (`larp_hle` dstorage
/// `enqueue_request`, `into_destination`, [`landed`]): from then on the
/// request names the memory, so a buffer's memory is held from then on.
pub fn destination(at: usize, len: usize) -> Destination {
    if is_handle(at as u64) {
        premise(OUTSIDE, || format!("a read names {at:#x}+{len:#x}: a handle, as its destination"));
        return Destination::Refused;
    }
    if BUFFERS.load(Relaxed) == 0 {
        return Destination::Title;
    }
    let end = at.saturating_add(len);
    let found = with_mips(|m| {
        let before = m.buffers.range(..=at).next_back().filter(|&(&a, b)| a + b.memory.len > at);
        let after = m.buffers.range(at..end).next().filter(|&(&a, _)| a > at);
        match (before, after) {
            (Some((&a, b)), None) if end <= a + b.memory.len => {
                Some(Destination::Buffer(Hold { memory: b.memory.clone(), from: at - a, len }))
            }
            (None, None) => Some(Destination::Title),
            _ => None,
        }
    });
    found.unwrap_or_else(|| {
        premise(OUTSIDE, || format!("a read into {at:#x}+{len:#x} runs past a mip handle's buffer"));
        Destination::Refused
    })
}

/// Adds `[from, to)` to `landed` (a buffer's pieces landed: disjoint ranges,
/// start to end), joined with those it meets or touches: the bytes it adds
/// to those covered, and whether it meets bytes already landed.
fn cover(landed: &mut BTreeMap<usize, usize>, from: usize, to: usize) -> (usize, bool) {
    let joined: Vec<(usize, usize)> =
        landed.range(..=to).rev().take_while(|&(_, &end)| end >= from).map(|(&s, &e)| (s, e)).collect();
    let (mut start, mut end, mut before, mut twice) = (from, to, 0, false);
    for (s, e) in joined {
        landed.remove(&s);
        twice |= s < to && e > from;
        before += e - s;
        start = start.min(s);
        end = end.max(e);
    }
    landed.insert(start, end);
    (end - start - before, twice)
}

/// A storage request into `into` ended, `ok` or failed (`larp_hle`
/// dstorage, on the worker, before the status entry after it is written).
/// If that lies in a transient buffer, the bytes it names are landed; the
/// buffer whose every byte has then landed is detiled here and its uploads
/// queued, and the changes this completes are completed here. The request's
/// hold on the buffer's memory goes at the end.
pub fn landed(into: Destination, ok: bool) {
    let Destination::Buffer(hold) = into else { return };
    if hold.len == 0 {
        return;
    }
    // The buffer, once all its bytes have landed, with what its change
    // needs for the detiling (or, a read for the check, the found texture).
    enum Work {
        Change { id: u64, shape: Arc<Shape>, hosted: Arc<Hosted>, new: (u32, u32), cpu: bool, image: Image, origin: (Kind, bool) },
        Check(Box<Check>, Image),
    }
    type Image = Option<(Option<larp_formats::texture::Layout>, u32)>;
    let complete = with_mips(|m| {
        // The hold keeps the memory, so no other buffer starts at its
        // address: the entry there, if any, is the hold's buffer. None: every
        // byte of it had landed before, all this request's among them.
        let start = hold.memory.at as usize;
        let (from, len) = (hold.from, hold.len);
        let Some(b) = m.buffers.get_mut(&start) else {
            premise(OUTSIDE, || {
                format!("a request of {len:#x} bytes at {from:#x} of a buffer at {start:#x} landed after all its bytes had")
            });
            return None;
        };
        let size = b.memory.len;
        if from + len > size {
            // (Not by `destination`, which refuses it: its bytes are not
            // counted.)
            let handle = b.handle;
            premise(OUTSIDE, || {
                format!("a request of {len:#x} bytes at {from:#x} of handle {handle:#x}'s buffer of {size:#x} runs past it")
            });
            return None;
        }
        let (added, twice) = cover(&mut b.landed, from, from + len);
        b.covered += added;
        b.failed |= !ok;
        if twice {
            let handle = b.handle;
            premise(OUTSIDE, || {
                format!(
                    "a request of {len:#x} bytes at {from:#x} of handle {handle:#x}'s buffer of {size:#x} brings bytes \
                     that had landed (requests that overlap): counted once"
                )
            });
        }
        if b.covered < size {
            return None;
        }
        let mut b = m.buffers.remove(&start)?;
        BUFFERS.fetch_sub(1, Relaxed);
        let handle = b.handle;
        if b.failed {
            premise(UNLANDED, || format!("a read into handle {handle:#x}'s buffer failed: its levels are not uploaded"));
        }
        // A read for the check alone: compared whether the handle lives or
        // not, with no change to wait for it.
        if let Some(check) = b.check.take() {
            if b.failed {
                return None;
            }
            let image = (check.shifted && check.first > 0).then(|| (shifted_layout(&check.key, check.first), check.first));
            return Some((b, Work::Check(check, image)));
        }
        let Ok(r) = record_in(&mut m.slots, handle) else { return None };
        let id = b.change?;
        let cpu = r.range.cpu_read;
        let origin = (r.range.kind, r.range.shifted);
        let c = r.changes.iter_mut().find(|c| c.id == id)?;
        if let (Some(shape), Some(hosted), false) = (c.shape.clone(), c.hosted.clone(), b.failed) {
            let image = (r.range.shifted && c.first > 0).then(|| (shifted_layout(&r.key, c.first), c.first));
            return Some((b, Work::Change { id, shape, hosted, new: c.new, cpu, image, origin }));
        }
        // (Nothing to detile: the change goes on without it.)
        c.open -= 1;
        advance(&mut m.store, handle, r);
        None
    });
    let Some((b, work)) = complete else { return };
    let handle = b.handle;
    let shifted_image = |image: Image| match image {
        Some((Some(layout), first)) => Some((layout, first)),
        Some((None, first)) => {
            premise(PLACE, || {
                format!(
                    "the layout library knows no console layout of handle {handle:#x}'s description shifted to level \
                     {first}: its read is detiled by the full one"
                )
            });
            None
        }
        None => None,
    };
    // SAFETY: every byte of it has landed.
    let bytes = unsafe { b.memory.bytes() };
    let (id, d, shape, new, origin) = match work {
        Work::Check(check, image) => {
            let image = shifted_image(image);
            let d = detile(&check.shape, &check.hosted, check.new, b.offset, bytes, false, image.as_ref(), DETILED_BYTES, true, false);
            // (Its upload is not queued: the found texture stays as it is.)
            compare(&check, handle, &d.hashes);
            return;
        }
        Work::Change { id, shape, hosted, new, cpu, image, origin } => {
            let image = shifted_image(image);
            let d = detile(&shape, &hosted, new, b.offset, bytes, cpu, image.as_ref(), DETILED_BYTES, kept_check(), true);
            if d.upload.is_some() || !d.gpu.is_empty() {
                made_ahead(&hosted);
            }
            (id, d, shape, new, origin)
        }
    };
    if d.misplaced {
        let (offset, size) = (b.offset, b.memory.len);
        premise(PLACE, || {
            format!(
                "a read {offset:#x}+{size:#x} of handle {handle:#x} does not hold whole the levels {}..{} it brings where \
                 the layout puts them (size {:#x}, slice size {:#x}, {} slices, {:?}, thick {}, {} samples): what it \
                 does not hold whole is not uploaded",
                new.0,
                new.1,
                shape.layout().size,
                shape.layout().slice_size,
                shape.layout().slices,
                shape.layout().desc.dimension,
                shape.layout().thick,
                shape.layout().desc.samples,
            )
        });
    }
    // The buffer goes here, its bytes in upload memory: the map's reference
    // to its memory with it, which the memory outlives while a request still
    // holds it.
    drop(b);
    with_mips(|m| {
        let Ok(r) = record_in(&mut m.slots, handle) else { return };
        for (slice, image) in d.cpu {
            r.cpu_slices.insert(slice, image);
        }
        if r.range.cpu_read && r.cpu_image.is_none() {
            r.cpu_image = cpu_image_of(r, &shape);
        }
        let Some(c) = r.changes.iter_mut().find(|c| c.id == id) else { return };
        // Hold upload ops on the Change until `complete()` -> `exchange()` flushes
        // them atomically with `Op::Copy` + `Op::Shows` under one `OPS` lock.
        if let Some(upload) = d.upload {
            c.pending_ops.push(upload);
        }
        c.pending_ops.extend(d.gpu);
        c.done.extend(d.done);
        c.hashes.extend(d.hashes.into_iter().map(|(piece, hash)| (piece, (hash, origin.0, origin.1))));
        c.open -= 1;
        advance(&mut m.store, handle, r);
    });
}

/// Help the drain resolve large bursts without waiting for a single
/// worker to create every texture. The drain visits ops front to back,
/// so the helpers work from the back. `Hosted::texture` uses a `OnceLock`.
/// The drain still resolves every reference and owns the command order.
/// Adapted from larpcity/larp#5698 and skuza-oss/vodka (`bc10254c`).
pub(crate) fn prepare_burst(ops: &[Op]) {
    const MIN_BATCH: usize = 64;
    if ops.len() < MIN_BATCH {
        return;
    }
    let mut seen = crate::host::FastSet::default();
    let mut pending = Vec::new();
    let mut note = |h: &Arc<Hosted>| {
        if h.made().is_none() && !h.unmade() && seen.insert(Arc::as_ptr(h) as usize) {
            pending.push(h.clone());
        }
    };
    for op in ops.iter().rev() {
        match op {
            Op::Copy { from, into, .. } => {
                note(into);
                note(from);
            }
            Op::GpuUpload { into, .. } | Op::Upload { into, .. } => note(into),
            Op::Shows { hosted, .. } => note(hosted),
        }
    }
    if pending.len() < MIN_BATCH {
        return;
    }

    // One bounded queue per helper. On a small CPU, a full queue or a
    // failed thread start, normal inline resolution covers the remainder.
    static HELPERS: OnceLock<Vec<Ahead<Vec<Arc<Hosted>>>>> = OnceLock::new();
    let helpers = HELPERS.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        (0..burst_workers(cpus))
            .filter_map(|_| {
                Ahead::start("larp-mips-burst", 4, |batch: Vec<Arc<Hosted>>| {
                    for h in batch {
                        let _ = h.texture(crate::texevents::Maker::Drain);
                    }
                })
            })
            .collect()
    });
    if helpers.is_empty() {
        return;
    }
    let share = pending.len().div_ceil(helpers.len() + 1);
    for (helper, chunk) in helpers.iter().zip(pending.chunks(share)) {
        let _ = helper.give(chunk.to_vec());
    }
}

fn burst_workers(cpus: usize) -> usize {
    (cpus / 2).saturating_sub(1).min(3)
}

/// Monotonic release-build telemetry counters for `larp-mips-textures`
/// (exposed to `perflog` via [`early_stats`]).
static EARLY_MADE_TOTAL: AtomicU64 = AtomicU64::new(0);
static EARLY_HELD_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Returns `(mip_precreated, mip_early_held)` cumulative counters since startup.
pub(crate) fn early_stats() -> (u64, u64) {
    (EARLY_MADE_TOTAL.load(Relaxed), EARLY_HELD_TOTAL.load(Relaxed))
}

/// Dual-lane bounded queue feeding `larp-mips-textures`: `priority` (`for_loaded`
/// / `loaded: true` textures, bypassing the streamed `EARLY_BYTES` VRAM cap) is
/// always drained before `normal` (streamed mip textures). Holds `Weak<Hosted>`
/// so released textures are never kept alive while waiting in the queue.
struct EarlyQueue {
    priority: VecDeque<std::sync::Weak<Hosted>>,
    normal: VecDeque<std::sync::Weak<Hosted>>,
    cap: usize,
    stopped: bool,
}

impl EarlyQueue {
    fn new(cap: usize) -> Self {
        Self {
            priority: VecDeque::new(),
            normal: VecDeque::new(),
            cap,
            stopped: false,
        }
    }

    fn push(&mut self, item: std::sync::Weak<Hosted>, priority: bool) -> Given {
        if self.stopped {
            return Given::Stopped;
        }
        let lane = if priority { &mut self.priority } else { &mut self.normal };
        if lane.len() >= self.cap {
            return Given::Full;
        }
        lane.push_back(item);
        Given::Queued
    }

    fn pop(&mut self) -> Option<(std::sync::Weak<Hosted>, bool)> {
        if let Some(w) = self.priority.pop_front() {
            return Some((w, true));
        }
        self.normal.pop_front().map(|w| (w, false))
    }
}

struct EarlyMaker {
    shared: Arc<(Mutex<EarlyQueue>, std::sync::Condvar)>,
    stop_said: std::sync::atomic::AtomicBool,
}

impl EarlyMaker {
    fn start() -> Option<Self> {
        let name = "larp-mips-textures";
        let shared = Arc::new((Mutex::new(EarlyQueue::new(EARLY_MOST as usize)), std::sync::Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        let run = move || {
            crate::host::background_thread();
            larp_tracy::thread_name(name);
            let mut panics = 0u64;
            let (lock, ready) = &*worker_shared;
            loop {
                let (weak, priority) = {
                    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(next) = q.pop() {
                            break next;
                        }
                        if q.stopped {
                            return;
                        }
                        q = ready.wait(q).unwrap_or_else(|e| e.into_inner());
                    }
                };
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make_early(weak, priority))).is_err() {
                    panics += 1;
                    if panics == 1 {
                        tracing::error!("{name}: its work panicked; it goes on with the next (said once; counted)");
                    }
                    add(EARLY_PANICKED, 1);
                }
            }
        };
        match std::thread::Builder::new().name(name.into()).spawn(run) {
            Ok(_) => Some(Self {
                shared,
                stop_said: Default::default(),
            }),
            Err(e) => {
                tracing::warn!(error = %e, "{name}: no thread of its own: its work is left undone");
                None
            }
        }
    }

    fn give(&self, weak: std::sync::Weak<Hosted>, priority: bool) -> Given {
        let (lock, ready) = &*self.shared;
        let given = {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            q.push(weak, priority)
        };
        match given {
            Given::Queued => {
                ready.notify_one();
                Given::Queued
            }
            Given::Full => Given::Full,
            Given::Stopped => {
                if !self.stop_said.swap(true, Relaxed) {
                    tracing::error!(
                        "larp-mips-textures: its thread stopped: its work is left undone from here on (said once)"
                    );
                }
                Given::Stopped
            }
        }
    }
}

fn early_maker() -> Option<&'static EarlyMaker> {
    static MAKER: OnceLock<Option<EarlyMaker>> = OnceLock::new();
    MAKER.get_or_init(EarlyMaker::start).as_ref()
}

/// True when the dedicated `larp-mips-textures` background maker thread is
/// running (starts it eagerly if not yet started).
pub(crate) fn early_worker_active() -> bool {
    early_maker().is_some()
}

fn made_ahead_in(hosted: &Arc<Hosted>, priority: bool) {
    if hosted.made().is_some() || hosted.unmade() || !hosted.give_early() {
        return;
    }
    let given = early_maker().map_or(Given::Stopped, |maker| maker.give(Arc::downgrade(hosted), priority));
    if given != Given::Queued {
        add(if given == Given::Full { EARLY_FULL } else { EARLY_NO_THREAD }, 1);
        hosted.not_given_early();
    }
}

/// Has `hosted`'s host texture made ahead of the drain that records its
/// upload (`Host::mips_send`), which would otherwise make it on the submit
/// thread in the middle of recording its list: tens of microseconds each,
/// thousands at once while the city streams in. Made on one CCD1-pinned thread
/// of its own (`larp-mips-textures`), not here: the threads that detile reads
/// are the storage threads, sixteen of them, and all making textures at once
/// they wait on the allocator's lock (`crate::texheap`) about five times as
/// long as one alone.
///
/// Each is given once via `Weak<Hosted>`, and at most [`EARLY_MOST`] wait in
/// the queue; streamed textures stay bounded by `UNDRAINED`'s `EARLY_BYTES`
/// VRAM cap while [`made_ahead_loaded`] uses the priority lane.
pub(crate) fn made_ahead(hosted: &Arc<Hosted>) {
    made_ahead_in(hosted, false);
}

/// Priority lane of [`made_ahead`] for `for_loaded` (`loaded: true`) district
/// textures: drained ahead of normal streamed textures and bypasses the
/// streamed `EARLY_BYTES` VRAM cap so urgent loaded textures are always
/// pre-created off-thread.
pub(crate) fn made_ahead_loaded(hosted: &Arc<Hosted>) {
    made_ahead_in(hosted, true);
}

/// Makes the texture of one given to [`made_ahead`] / [`made_ahead_loaded`], on
/// its thread.
fn make_early(weak: std::sync::Weak<Hosted>, priority: bool) {
    use crate::texevents::MadeEarly;
    let Some(hosted) = weak.upgrade() else {
        add(EARLY_UNHELD, 1);
        return;
    };
    // Priority (`for_loaded`) textures bypass the streamed `EARLY_BYTES` cap so
    // urgent district loads are never starved behind a large streamed backlog.
    if !priority {
        let room = crate::texevents::early_has_room(hosted.bytes_estimate(), EARLY_MOST, early_bytes_most());
        if !room {
            let full = crate::texevents::early_undrained().count >= EARLY_MOST;
            add(if full { EARLY_HELD_BACK } else { EARLY_HELD_BYTES }, 1);
            EARLY_HELD_TOTAL.fetch_add(1, Relaxed);
            hosted.not_given_early();
            return;
        }
    }
    let made = hosted.make_early();
    if made == MadeEarly::Made {
        EARLY_MADE_TOTAL.fetch_add(1, Relaxed);
    }
    add(
        match made {
            MadeEarly::Made => EARLY_MADE,
            MadeEarly::NotMade => EARLY_NOT_MADE,
            MadeEarly::Already => EARLY_ALREADY,
        },
        1,
    );
    hosted.early_dealt_with();
}

/// Textures that wait to be made early, or made early wait for their
/// drain, at most ([`made_ahead`]): sized to absorb full district/zone bursts
/// (up to 16,384 `Weak<Hosted>` entries) while `UNDRAINED`'s `EARLY_BYTES` cap
/// keeps streamed VRAM bounded.
const EARLY_MOST: u64 = 16384;

/// Bytes of textures made early and waiting for their drain, at most
/// ([`made_ahead`]): tiered by VRAM budget so 250+ MiB zone-load bursts stay
/// off the submit thread on 12 GB (`Mid`) and 16+ GB (`Large`) GPUs.
const EARLY_BYTES_SMALL: u64 = 192 << 20;
const EARLY_BYTES_MID: u64 = 320 << 20;
const EARLY_BYTES_LARGE: u64 = 512 << 20;

fn early_bytes_most() -> u64 {
    match crate::cardmem::vram_tier() {
        crate::cardmem::VramTier::Small => EARLY_BYTES_SMALL,
        crate::cardmem::VramTier::Mid => EARLY_BYTES_MID,
        crate::cardmem::VramTier::Large => EARLY_BYTES_LARGE,
    }
}

/// What [`Ahead::give`] did with a thing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Given {
    /// It is done after what was given before it.
    Queued,
    /// As many as the queue holds wait already: not taken.
    Full,
    /// The thread is not running: not taken.
    Stopped,
}

/// Work given from any thread and done on one thread of its own, in the
/// order given, with at most a set number waiting ([`made_ahead`]).
struct Ahead<T> {
    to: std::sync::mpsc::SyncSender<T>,
    name: &'static str,
    /// It was said that the thread stopped.
    stop_said: std::sync::atomic::AtomicBool,
}

impl<T: Send + 'static> Ahead<T> {
    /// The thread, named `name`, doing `work` with each thing given, at
    /// most `most` waiting; `None`, said once, if it could not be started.
    /// A panic in `work` is said once and counted, and the thread goes on
    /// to the next thing.
    fn start(name: &'static str, most: usize, work: impl Fn(T) + Send + 'static) -> Option<Ahead<T>> {
        let (to, from) = std::sync::mpsc::sync_channel::<T>(most);
        let run = move || {
            larp_tracy::thread_name(name);
            let mut panics = 0u64;
            while let Ok(thing) = from.recv() {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(thing))).is_err() {
                    panics += 1;
                    if panics == 1 {
                        tracing::error!("{name}: its work panicked; it goes on with the next (said once; counted)");
                    }
                    add(EARLY_PANICKED, 1);
                }
            }
        };
        match std::thread::Builder::new().name(name.into()).spawn(run) {
            Ok(_) => Some(Ahead { to, name, stop_said: Default::default() }),
            Err(e) => {
                tracing::warn!(error = %e, "{name}: no thread of its own: its work is left undone");
                None
            }
        }
    }

    /// `thing` is done after what was given before it, if it was taken.
    fn give(&self, thing: T) -> Given {
        match self.to.try_send(thing) {
            Ok(()) => Given::Queued,
            Err(std::sync::mpsc::TrySendError::Full(_)) => Given::Full,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                if !self.stop_said.swap(true, Relaxed) {
                    let name = self.name;
                    tracing::error!("{name}: its thread stopped: its work is left undone from here on (said once)");
                }
                Given::Stopped
            }
        }
    }
}

/// `D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT`.
const PLACEMENT: u64 = 512;

/// What a buffer's detiling made.
struct Detiled {
    upload: Option<QueuedOp>,
    gpu: Vec<QueuedOp>,
    /// The upload memory's mapping, from the start of its buffer (the
    /// footprints' offsets are from there): null with no upload.
    base: *const u8,
    /// The pieces detiled, (level, slice).
    done: Vec<(u32, u32)>,
    /// A level the change brings lies partly in the buffer, or none whole.
    misplaced: bool,
    /// Level 0's slices as plain images, for [`cpu_image`].
    cpu: Vec<(u32, Vec<u8>)>,
    /// Asked for ([`kept_check`]): a hash of each piece detiled, (level,
    /// slice).
    hashes: Vec<((u32, u32), u64)>,
}

/// A hash of a piece detiled into upload memory at `data` (its footprint's
/// offset from there): the bytes of its rows, not the rows' padding.
///
/// # Safety
/// `data` holds the footprint.
unsafe fn piece_hash(data: *const u8, f: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT, rows: u32, row_bytes: u64) -> u64 {
    let mut h = blake3::Hasher::new();
    let (rows, pitch) = (rows as usize, f.Footprint.RowPitch as usize);
    for row in 0..f.Footprint.Depth as usize * rows {
        // SAFETY: the caller's.
        h.update(unsafe { std::slice::from_raw_parts(data.add(f.Offset as usize + row * pitch), row_bytes as usize) });
    }
    let bytes = h.finalize();
    u64::from_le_bytes(bytes.as_bytes()[..8].try_into().expect("eight bytes"))
}

/// The console layout of the description `key` shifted to start at level
/// `first`, as the title shifts it (`desc_rewrite_texture_srv_mip_range`
/// 0x144ECC6C6: the width and the height shifted right by `first`, `first`
/// levels fewer).
fn shifted_layout(key: &[u32; 14], first: u32) -> Option<larp_formats::texture::Layout> {
    let mut k = *key;
    let width = ((u64::from(k[5]) << 32) | u64::from(k[4])) >> (first & 0x3F);
    k[4] = width as u32;
    k[5] = (width >> 32) as u32;
    k[6] >>= first & 0x1F;
    let levels = ((k[7] >> 16) as u16).wrapping_sub(first as u16);
    k[7] = (k[7] & 0xFFFF) | (u32::from(levels) << 16);
    crate::resource::placed_layout(&k)
}

/// Where the layout puts level `level` of slice `slice` in the range's
/// image: `[start, end)`.
fn place(layout: &larp_formats::texture::Layout, level: u32, slice: u32) -> (u64, u64) {
    let m = &layout.mips[level as usize];
    let start = u64::from(slice) * layout.slice_size + m.offset;
    let extent = match m.tail {
        Some(_) => layout.alignment,
        None => u64::from(m.pitch) * u64::from(m.rows) * u64::from(layout.desc.element_bytes),
    };
    (start, start + extent)
}

/// Pure subresource-index calculation for title `(level, slice)` in a host
/// texture whose mip 0 is title level `base`, holding levels from `held` on,
/// with `mips` mip levels and `slices` array slices.
fn subresource_of(base: u32, held: u32, mips: u32, slices: u32, level: u32, slice: u32) -> Option<u32> {
    if level < held.max(base) {
        return None;
    }
    (level - base < mips && slice < slices).then_some(slice * mips + level - base)
}

/// The subresource of `hosted` (of `shape`) that holds title level `level`
/// of slice `slice`, if it holds it.
fn subresource(shape: &Shape, hosted: &Hosted, level: u32, slice: u32) -> Option<u32> {
    let (base, held) = shape.levels();
    let d = hosted.desc();
    let mips = u32::from(d.MipLevels).max(1);
    let slices = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize).max(1) };
    subresource_of(base, held, mips, slices, level, slice)
}

/// The footprint of subresource `sub` of a texture of description `d`, its
/// rows, the bytes of a row with no padding, and its bytes.
fn footprint(d: &D3D12_RESOURCE_DESC, sub: u32) -> Option<(D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32, u64, u64)> {
    let host = crate::host::host()?;
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let (mut rows, mut row_bytes, mut bytes) = (0u32, 0u64, 0u64);
    // SAFETY: outputs for one subresource.
    unsafe {
        host.device.GetCopyableFootprints(
            d,
            sub,
            1,
            0,
            Some(&mut footprint),
            Some(&mut rows),
            Some(&mut row_bytes),
            Some(&mut bytes),
        );
    }
    (bytes != u64::MAX && bytes > 0).then_some((footprint, rows, row_bytes, bytes))
}

/// `layout` with the levels `pieces` names of slice `slice` placed where they
/// lie in a buffer that holds the range's image from `offset`, `len` bytes:
/// one slice of the buffer's size, those levels at their offsets in it (the
/// others at 0, never detiled from it). Its detiling of a level reads the
/// level's bytes where the full layout's would read them in the image.
fn relocated(
    layout: &larp_formats::texture::Layout,
    slice: u32,
    offset: u64,
    len: u64,
    pieces: &[(u32, u32)],
    shift: u32,
) -> larp_formats::texture::Layout {
    let mut r = layout.clone();
    r.slices = 1;
    r.slice_size = len;
    r.size = len;
    for (level, m) in r.mips.iter_mut().enumerate() {
        m.offset = if pieces.contains(&(level as u32 + shift, slice)) { place(layout, level as u32, slice).0 - offset } else { 0 };
    }
    r
}

/// Detiles the levels of `new` whose bytes lie whole in a buffer holding the
/// range's image from `offset` (`bytes`) into upload memory, as uploads into
/// `hosted`, of `shape`. A buffer that holds the whole image is detiled by
/// the layout as it is, whatever its kind (a volume's one level set, read
/// whole). A buffer that holds a part of it is cut by the levels' places,
/// for which the layout's slices must be the title's: one after the other,
/// every level of a slice in it (not 3D, thick or several samples).
///
/// `image`: the layout the range's bytes are in and the title level its
/// level 0 is, where that is not the texture's own ([`Range::shifted`]).
/// The bytes detiled are counted in `count`. With `hashes`, each piece
/// detiled is hashed ([`Detiled::hashes`]).
#[allow(clippy::too_many_arguments)]
fn detile(
    shape: &Shape,
    hosted: &Arc<Hosted>,
    new: (u32, u32),
    offset: u64,
    bytes: &[u8],
    cpu: bool,
    image: Option<&(larp_formats::texture::Layout, u32)>,
    count: usize,
    hashes: bool,
    gpu: bool,
) -> Detiled {
    let _zone = larp_tracy::zone!("mips: detile a read");
    let mut d = Detiled {
        upload: None,
        gpu: Vec::new(),
        base: std::ptr::null(),
        done: Vec::new(),
        misplaced: false,
        cpu: Vec::new(),
        hashes: Vec::new(),
    };
    let (layout, shift) = match image {
        Some((layout, shift)) => (layout, *shift),
        None => (shape.layout(), 0),
    };
    let three_d = layout.desc.dimension == larp_formats::texture::Dimension::Tex3d;
    let len = bytes.len() as u64;
    let end = offset + len;
    let whole = offset == 0 && len >= layout.size;
    if !whole && (layout.thick || three_d || layout.desc.samples != 1) {
        d.misplaced = true;
        return d;
    }
    let slices = if three_d { 1 } else { layout.slices };
    let mut pieces = Vec::new();
    for level in new.0.max(shift)..new.1.min(layout.desc.mips + shift) {
        for slice in 0..slices {
            if whole {
                pieces.push((level, slice));
                continue;
            }
            let (a, b) = place(layout, level - shift, slice);
            if a >= offset && b <= end {
                pieces.push((level, slice));
            } else if a < end && b > offset {
                d.misplaced = true;
            }
        }
    }
    if pieces.is_empty() {
        d.misplaced = true;
        return d;
    }
    // Each piece's footprint in the upload memory, from its start.
    let mut parts = Vec::with_capacity(pieces.len());
    let mut total = 0u64;
    for &(level, slice) in &pieces {
        let Some(sub) = subresource(shape, hosted, level, slice) else {
            d.misplaced = true;
            continue;
        };
        let Some((mut f, rows, row_bytes, n)) = footprint(hosted.desc(), sub) else {
            d.misplaced = true;
            continue;
        };
        total = total.next_multiple_of(PLACEMENT);
        f.Offset = total;
        total += n;
        parts.push((level, slice, sub, f, rows, row_bytes, n));
    }
    if parts.is_empty() {
        return d;
    }
    // Loaded textures retain CPU pointers into their upload buffer. Streamed
    // changes need those pointers only for CPU reads or kept-texture hashes.
    let mut cpu_parts = Vec::new();
    for (level, slice, sub, f, rows, row_bytes, n) in parts {
        let source = (|| {
            if !gpu || cpu || hashes { return None }
            let m = &layout.mips[(level - shift) as usize];
            if rows != m.height || row_bytes != u64::from(m.width) * u64::from(layout.desc.element_bytes)
                || f.Footprint.Depth != 1
            {
                return None;
            }
            let (start, end) = place(layout, level - shift, slice);
            let start = usize::try_from(start.checked_sub(offset)?).ok()?;
            let end = usize::try_from(end.checked_sub(offset)?).ok()?;
            let source = bytes.get(start..end)?;
            crate::detile_gpu::prepare(layout, level - shift, source, f, n)
        })();
        if let Some(prepared) = source {
            d.done.push((level, slice));
            add(count, u64::from(f.Footprint.RowPitch) * u64::from(rows) * u64::from(f.Footprint.Depth));
            d.gpu.push(QueuedOp {
                op: Op::GpuUpload { into: hosted.clone(), subresource: sub, prepared },
                bytes: n,
                deferrable: false,
            });
        } else {
            cpu_parts.push((level, slice, sub, f, rows, row_bytes, n));
        }
    }
    if cpu_parts.is_empty() {
        return d;
    }
    total = 0;
    for p in &mut cpu_parts {
        total = total.next_multiple_of(PLACEMENT);
        p.3.Offset = total;
        total += p.6;
    }
    let Some((buffer, at, data)) = crate::texevents::upload_memory(total) else {
        add(NO_UPLOAD, 1);
        return d;
    };
    let mut copies = Vec::with_capacity(cpu_parts.len());
    let slices: BTreeSet<u32> = cpu_parts.iter().map(|p| p.1).collect();
    for slice in slices {
        // (The title's slice in the layout as it is; the one slice of a
        // relocated one.)
        // Whole reads already use the full layout. Borrow it instead of
        // cloning its mip metadata once per array/cube slice.
        let relocated_layout;
        let (r, in_layout) = if whole {
            (layout, slice)
        } else {
            relocated_layout = relocated(layout, slice, offset, len, &pieces, shift);
            (&relocated_layout, 0)
        };
        let these: Vec<&(u32, u32, u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32, u64, u64)> =
            cpu_parts.iter().filter(|p| p.1 == slice).collect();
        let detile_parts: Vec<crate::texture::Part> = these
            .iter()
            .map(|&&(mip, _, _, footprint, rows, _, _)| crate::texture::Part { mip: mip - shift, slice: in_layout, footprint, rows })
            .collect();
        if !crate::texture::detile_into(r, bytes, data, &detile_parts) {
            add(NOT_DETILED, 1);
            continue;
        }
        for &&(level, slice, sub, f, rows, row_bytes, _) in &these {
            d.done.push((level, slice));
            if hashes {
                // SAFETY: the upload memory holds the footprint, written by
                // the detiling just now.
                d.hashes.push(((level, slice), unsafe { piece_hash(data, &f, rows, row_bytes) }));
            }
            add(count, u64::from(f.Footprint.RowPitch) * u64::from(rows) * u64::from(f.Footprint.Depth));
            let mut f = f;
            f.Offset += at;
            copies.push((sub, f));
        }
        // The title's CPU reads level 0: a plain image of it, tight rows.
        if cpu && these.iter().any(|p| p.0 == 0) {
            let m = &layout.mips[0];
            let row_bytes = m.width as usize * layout.desc.element_bytes as usize;
            let mut image = vec![0u8; row_bytes * m.height as usize];
            let slice_bytes = image.len();
            if r.detile(bytes, 0, in_layout, &mut image, row_bytes, slice_bytes).is_ok() {
                d.cpu.push((slice, image));
            }
        }
    }
    if !copies.is_empty() {
        d.upload = Some(QueuedOp {
            op: Op::Upload { into: hosted.clone(), buffer, copies },
            bytes: total,
            deferrable: false,
        });
        d.base = data.wrapping_sub(at as usize).cast_const();
    }
    d
}

/// The plain image of level 0 of `r` (of `shape`'s layout), once each of its
/// slices was detiled.
fn cpu_image_of(r: &mut Record, shape: &Shape) -> Option<CpuImage> {
    let layout = shape.layout();
    if (r.cpu_slices.len() as u32) < layout.slices {
        return None;
    }
    let m = layout.mips.first()?;
    let slices = std::mem::take(&mut r.cpu_slices);
    let bytes: Vec<u8> = slices.into_values().flatten().collect();
    Some(CpuImage {
        bytes: bytes.into(),
        width: layout.desc.width,
        height: layout.desc.height,
        depth: layout.slices,
        row_bytes: m.width * layout.desc.element_bytes,
        rows: m.height,
    })
}

/// Completes `r`'s changes that are complete, oldest first: each only once
/// the one before it is.
fn advance(store: &mut Store, handle: u64, r: &mut Record) {
    while r.changes.front().is_some_and(|c| c.issued && c.open == 0) {
        let Some(c) = r.changes.pop_front() else { break };
        complete(store, handle, r, c);
    }
}

/// The change `c` of `handle` is complete: the levels it keeps are copied on
/// the card from the texture the handle shows into its own, which the
/// handle shows from now on, and the drain makes the slots showing the
/// handle again after those copies. Its texture enters the store if it
/// holds every piece of its levels; the texture shown before is let go
/// ([`Store::release`]). A change found in the store shows its texture with
/// no copy (module comment, "Kept textures": the order).
fn complete(store: &mut Store, handle: u64, r: &mut Record, mut c: Change) {
    let (Some(shape), Some(hosted)) = (c.shape.take(), c.hosted.take()) else {
        if let Some(src) = c.derived.take() {
            store.release(src.name, &src.hosted);
        }
        return;
    };
    if c.found {
        let Some(name) = c.name else { return };
        // The texture it shows already: the change's hold is let go.
        if r.shown.as_ref().is_some_and(|(_, _, h)| Arc::ptr_eq(h, &hosted)) {
            store.release(name, &hosted);
            return;
        }
        // Streamed mip handles (including first-residency `Kind::Whole` and
        // `Kind::InPlace`) pace under `take_paced`; `texevents::hold`/`lookup`
        // safely hold views while `sent == 0`.
        exchange(handle, r, c.first, shape.clone(), hosted.clone(), Vec::new(), true);
        if let (Some(old_name), Some((_, _, old))) = (r.shown_name, &r.shown) {
            store.release(old_name, old);
        }
        r.shown = Some((c.first, shape, hosted));
        (r.shown_name, r.shown_whole, r.shown_hashes) = (Some(name), true, c.found_hashes.take());
        return;
    }
    if let Some(src) = c.derived.take() {
        // Zero-read GPU tail-mip derivation: copy `(c.first..mips, 0..slices)`
        // directly from the finer texture already resident/kept in `store`.
        let layout = shape.layout();
        let slices = if layout.desc.dimension == larp_formats::texture::Dimension::Tex3d { 1 } else { layout.slices };
        let mut subresources = Vec::new();
        let mut lacking = 0;
        let mut hashes = Hashes::new();
        #[cfg(feature = "diagnostics")]
        let mut bytes = 0u64;
        for level in c.first..layout.desc.mips {
            for slice in 0..slices {
                match (subresource(&src.shape, &src.hosted, level, slice), subresource(&shape, &hosted, level, slice)) {
                    (Some(from), Some(to)) => {
                        subresources.push((from, to));
                        #[cfg(feature = "diagnostics")]
                        {
                            bytes += footprint(hosted.desc(), to).map_or(0, |f| f.3);
                        }
                        if let Some(&h) = src.hashes.as_ref().and_then(|h| h.get(&(level, slice))) {
                            hashes.insert((level, slice), h);
                        }
                    }
                    _ => lacking += 1,
                }
            }
        }
        let whole = lacking == 0 && !subresources.is_empty();
        if lacking > 0 {
            premise(PLACE, || {
                format!("handle {handle:#x}: {lacking} pieces of the levels derived from {:?} are not in its texture", src.name)
            });
        }
        add(CARD_COPIES, subresources.len() as u64);
        #[cfg(feature = "diagnostics")]
        add(CARD_BYTES, bytes);
        let mut ops = Vec::new();
        if !subresources.is_empty() {
            ops.push(QueuedOp {
                op: Op::Copy { from: src.hosted.clone(), into: hosted.clone(), subresources },
                bytes: hosted.bytes_estimate(),
                deferrable: false,
            });
        }
        exchange(handle, r, c.first, shape.clone(), hosted.clone(), ops, true);
        let hashes = kept_check().then(|| Arc::new(hashes));
        let indexed = match c.name {
            Some(name) if whole => store.enter(name, r.key, shape.clone(), &hosted, hashes.clone()).then_some(name),
            _ => None,
        };
        // Release our temporary store user pin on the finer source; `Op::Copy`
        // keeps its own `Arc<Hosted>` alive until GPU retirement.
        store.release(src.name, &src.hosted);
        if let (Some(old_name), Some((_, _, old))) = (r.shown_name, &r.shown) {
            store.release(old_name, old);
        }
        r.shown = Some((c.first, shape, hosted));
        (r.shown_name, r.shown_whole, r.shown_hashes) = (indexed, whole, hashes);
        return;
    }
    let layout = shape.layout();
    let slices = if layout.desc.dimension == larp_formats::texture::Dimension::Tex3d { 1 } else { layout.slices };
    let missing = (c.new.0..c.new.1.min(layout.desc.mips))
        .flat_map(|level| (0..slices).map(move |slice| (level, slice)))
        .filter(|p| !c.done.contains(p))
        .count();
    if missing > 0 {
        premise(PLACE, || {
            format!(
                "handle {handle:#x}: {missing} of the (level, slice) pieces of levels {}..{} it brings were in no read \
                 whole: not uploaded",
                c.new.0, c.new.1
            )
        });
    }
    // The levels it holds already, with nothing brought: no change.
    if c.new.0 == c.new.1 && r.shown.as_ref().is_some_and(|(first, ..)| *first == c.first) {
        return;
    }
    // Whether it will hold every piece of its levels, and their hashes.
    let mut whole = missing == 0;
    let mut hashes = std::mem::take(&mut c.hashes);
    let mut ops = std::mem::take(&mut c.pending_ops);
    let kept: Vec<u32> = (c.first..layout.desc.mips).filter(|l| !(c.new.0..c.new.1).contains(l)).collect();
    if !kept.is_empty() {
        match &r.shown {
            Some((_, old_shape, old)) => {
                whole &= r.shown_whole;
                let mut subresources = Vec::new();
                let mut lacking = 0;
                #[cfg(feature = "diagnostics")]
                let mut bytes = 0u64;
                for &level in &kept {
                    for slice in 0..slices {
                        match (subresource(old_shape, old, level, slice), subresource(&shape, &hosted, level, slice)) {
                            (Some(from), Some(to)) => {
                                subresources.push((from, to));
                                #[cfg(feature = "diagnostics")]
                                {
                                    bytes += footprint(hosted.desc(), to).map_or(0, |f| f.3);
                                }
                                if let Some(&h) = r.shown_hashes.as_ref().and_then(|h| h.get(&(level, slice))) {
                                    hashes.insert((level, slice), h);
                                }
                            }
                            _ => lacking += 1,
                        }
                    }
                }
                if lacking > 0 {
                    whole = false;
                    premise(PLACE, || format!("handle {handle:#x}: {lacking} pieces of the levels it keeps are not in its texture"));
                }
                add(CARD_COPIES, subresources.len() as u64);
                #[cfg(feature = "diagnostics")]
                add(CARD_BYTES, bytes);
                if !subresources.is_empty() {
                    ops.push(QueuedOp {
                        op: Op::Copy { from: old.clone(), into: hosted.clone(), subresources },
                        bytes: hosted.bytes_estimate(),
                        deferrable: false,
                    });
                }
            }
            None => {
                whole = false;
                premise(PLACE, || {
                    format!("handle {handle:#x} keeps levels {kept:?} it never held (its first change brought none): not uploaded")
                });
            }
        }
    }
    exchange(handle, r, c.first, shape.clone(), hosted.clone(), ops, true);
    let hashes = kept_check().then(|| Arc::new(hashes));
    let indexed = match c.name {
        Some(name) if whole => store.enter(name, r.key, shape.clone(), &hosted, hashes.clone()).then_some(name),
        _ => None,
    };
    if let (Some(old_name), Some((_, _, old))) = (r.shown_name, &r.shown) {
        store.release(old_name, old);
    }
    r.shown = Some((c.first, shape, hosted));
    (r.shown_name, r.shown_whole, r.shown_hashes) = (indexed, whole, hashes);
}

/// `hosted` (of `shape`, from title level `first`) is `handle`'s texture
/// from now on, after `ops`: the registry's entry and the ops under the
/// queue's lock, so a drain takes both or neither (its making of the
/// handle's slots finds the new entry). A texture no drain has sent waits
/// behind the handle's entry until the drain that takes these ops has
/// sent them (`crate::texevents::handle_shows`, `handle_sent`): that drain
/// finds it waiting, as the registry has it before the ops are queued.
fn exchange(
    handle: u64,
    r: &Record,
    first: u32,
    shape: Arc<Shape>,
    hosted: Arc<Hosted>,
    mut ops: Vec<QueuedOp>,
    deferrable: bool,
) {
    ops.push(QueuedOp {
        op: Op::Shows { handle, hosted: hosted.clone(), loaded: false },
        bytes: 0,
        deferrable,
    });
    add(EXCHANGED, 1);
    let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
    crate::texevents::handle_shows(handle, r.key, first, shape, hosted);
    if !deferrable {
        URGENT_HINT.store(true, std::sync::atomic::Ordering::Release);
    } else {
        LAST_DEFERRED.fetch_add(1, Relaxed);
    }
    queued.extend(ops);
}

/// A plain image of a texture's level ([`cpu_image`]: level 0;
/// [`level_image`]: the level asked for): tight rows (of blocks for a
/// block-compressed format), slices in order.
#[derive(Clone, Debug)]
pub struct CpuImage {
    pub bytes: std::sync::Arc<[u8]>,
    /// The level's width and height in texels, and its depth (a volume's)
    /// or slices.
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// The bytes of one row (of blocks) in `bytes`, and the rows of a slice.
    pub row_bytes: u32,
    pub rows: u32,
}

/// The plain image of level 0 kept for a handle handed out with
/// [`Range::cpu_read`]; none while level 0 has not been detiled for it.
pub fn cpu_image(handle: u64) -> Option<CpuImage> {
    with_mips(|m| match mip_record(m, handle) {
        Ok(r) => r.cpu_image.clone(),
        Err(kind) => {
            premise(kind, || format!("cpu_image({handle:#x})"));
            None
        }
    })
}

// ---------------------------------------------------------------------------
// Kept textures (module comment).

/// Frames after a drop when its bytes are taken to be free space of the
/// heaps by the allocator's own count: the slots that showed the texture keep it for up to
/// `crate::texevents`' two frames of linger, and its memory goes when the
/// submissions running at the drop have finished (`crate::host::retire`).
const GOING_FRAMES: u64 = 3;

/// A texture of the store.
struct Stored {
    hosted: Arc<Hosted>,
    /// The shape of `hosted`, kept for zero-lock GPU tail-mip derivation.
    shape: Arc<Shape>,
    /// The description it is of: a name found with another is not taken.
    key: [u32; 14],
    /// The handles that show it and the open changes that took it; none:
    /// kept, at `since` in [`Store::kept`], of `bytes`.
    users: u32,
    since: u64,
    bytes: u64,
    /// With [`kept_check`]: its pieces' hashes.
    hashes: Option<Arc<Hashes>>,
}

/// Up to 4 finer candidate `first` levels `< first` to probe in `Store::by_name`,
/// checking closest finer levels first and always including full-resolution `0`.
fn finer_levels(first: u32) -> ([u32; 4], usize) {
    let mut out = [0u32; 4];
    let mut n = 0usize;
    for f in (0..first).rev() {
        if n < 3 || (n == 3 && f == 0) {
            out[n] = f;
            n += 1;
            if n == 4 {
                break;
            }
        }
    }
    (out, n)
}

/// Every complete mip texture on the card by its name (module comment,
/// "Kept textures"). Under the handles' lock.
#[derive(Default)]
struct Store {
    by_name: HashMap<Name, Stored>,
    /// The kept side, least recently kept first: by when, the name.
    kept: BTreeMap<u64, Name>,
    tick: u64,
    kept_bytes: u64,
    /// Bytes dropped that the system may count still: submissions started
    /// and the frame at the drop, the bytes.
    going: VecDeque<(u64, u64, u64)>,
    /// The frame of the last look at the card's memory ([`Store::trim`]).
    looked: Option<u64>,
    /// The kept-side ceiling at that look (zero without a budget).
    limit: u64,
}

impl Store {
    /// The texture of `name` for a change of a handle of description `key`
    /// (texinfo `texinfo`, for the premise), now one of its users, with its
    /// hashes; none: not on the card (counted).
    fn find(&mut self, name: Name, key: &[u32; 14], texinfo: usize) -> Option<(Arc<Hosted>, Option<Arc<Hashes>>)> {
        let Some(s) = self.by_name.get_mut(&name) else {
            add(NOT_FOUND, 1);
            return None;
        };
        if s.key != *key {
            let other = s.key;
            premise(KEPT_OTHER_DESC, || {
                format!("{name:?} (texinfo {texinfo:#x}) asked for with description {key:x?}; the store's is of {other:x?}")
            });
            add(NOT_FOUND, 1);
            return None;
        }
        if s.hosted.unmade() {
            add(NOT_FOUND, 1);
            return None;
        }
        if s.users == 0 {
            self.kept.remove(&s.since);
            self.kept_bytes = self.kept_bytes.saturating_sub(s.bytes);
            add(FROM_KEPT, 1);
        } else {
            add(FROM_SHOWN, 1);
        }
        s.users += 1;
        Some((s.hosted.clone(), s.hashes.clone()))
    }

    /// Probes up to 4 finer mip levels (`f < name.first`) of `(name.path,
    /// name.index)` in `by_name` for a live or kept texture matching `key`
    /// whose subresources cover all of `(name.first..mips, 0..slices)`. When
    /// found, pins it as a user (`users += 1`, removing from `kept` if needed)
    /// until `complete()` emits `Op::Copy` and calls `release()`.
    fn find_finer(
        &mut self,
        name: Name,
        key: &[u32; 14],
        dst_shape: &Shape,
        dst_hosted: &Hosted,
    ) -> Option<DerivedSource> {
        let layout = dst_shape.layout();
        let mips = layout.desc.mips;
        if name.first == 0 || name.first >= mips {
            return None;
        }
        let slices = if layout.desc.dimension == larp_formats::texture::Dimension::Tex3d { 1 } else { layout.slices };
        if slices == 0 {
            return None;
        }
        let dst_desc = dst_hosted.desc();
        let (levels, count) = finer_levels(name.first);
        for &f in &levels[..count] {
            let finer_name = Name { path: name.path, index: name.index, first: f };
            let Some(s) = self.by_name.get_mut(&finer_name) else {
                continue;
            };
            if s.key != *key || s.hosted.unmade() {
                continue;
            }
            let src_desc = s.hosted.desc();
            if src_desc.Format != dst_desc.Format || src_desc.Dimension != dst_desc.Dimension {
                continue;
            }
            let covers_all = (name.first..mips).all(|level| {
                (0..slices).all(|slice| {
                    subresource(&s.shape, &s.hosted, level, slice).is_some()
                        && subresource(dst_shape, dst_hosted, level, slice).is_some()
                })
            });
            if !covers_all {
                continue;
            }
            if s.users == 0 {
                self.kept.remove(&s.since);
                self.kept_bytes = self.kept_bytes.saturating_sub(s.bytes);
            }
            s.users += 1;
            add(FROM_DERIVED, 1);
            return Some(DerivedSource {
                name: finer_name,
                shape: s.shape.clone(),
                hosted: s.hosted.clone(),
                hashes: s.hashes.clone(),
            });
        }
        None
    }

    /// `hosted`, a complete texture of `name` that a handle shows from now
    /// on, made by a change that was not found: the store's, with that
    /// handle its user, unless a texture of the name has users already (it
    /// was read again while another was on its way: shown, not indexed). A
    /// kept one of the name is dropped for it.
    fn enter(
        &mut self,
        name: Name,
        key: [u32; 14],
        shape: Arc<Shape>,
        hosted: &Arc<Hosted>,
        hashes: Option<Arc<Hashes>>,
    ) -> bool {
        if let Some(s) = self.by_name.get(&name) {
            if s.users > 0 {
                add(NOT_INDEXED, 1);
                return false;
            }
            self.kept.remove(&s.since);
            self.kept_bytes = self.kept_bytes.saturating_sub(s.bytes);
            add(SUPERSEDED, 1);
        }
        self.by_name.insert(name, Stored { hosted: hosted.clone(), shape, key, users: 1, since: 0, bytes: 0, hashes });
        true
    }

    /// One user of `name`'s texture `hosted` lets it go (a handle released,
    /// another texture shown in its place, a found change discarded). With
    /// none left it is kept, if the host made it; else it leaves the store.
    fn release(&mut self, name: Name, hosted: &Arc<Hosted>) {
        let Some(s) = self.by_name.get_mut(&name).filter(|s| Arc::ptr_eq(&s.hosted, hosted)) else { return };
        s.users = s.users.saturating_sub(1);
        if s.users > 0 {
            return;
        }
        let Some(bytes) = s.hosted.bytes() else {
            self.by_name.remove(&name);
            return;
        };
        self.tick += 1;
        (s.since, s.bytes) = (self.tick, bytes);
        self.kept.insert(self.tick, name);
        self.kept_bytes += bytes;
        add(KEPT_ENTERED, 1);
        self.trim();
    }

    /// Drops kept textures, least recently kept first, until the host
    /// textures' heaps have the free space the card's budget asks for
    /// (module comment, "The limit"; the bytes dropped whose textures may
    /// not have gone yet count as free). With no budget reported, nothing
    /// is kept. The card is queried once a frame. The ceiling is enforced
    /// at every keep because a frame can release tens of textures.
    fn trim(&mut self) {
        let frame = crate::frame::current();
        if self.kept.is_empty() {
            if self.looked != Some(frame) {
                let finished = crate::host::finished();
                self.going.retain(|&(started, at, _)| finished < started || frame < at + GOING_FRAMES);
            }
            return;
        }
        if self.looked == Some(frame) {
            self.trim_to_limit(frame);
            return;
        }
        self.looked = Some(frame);
        let finished = crate::host::finished();
        self.going.retain(|&(started, at, _)| finished < started || frame < at + GOING_FRAMES);
        let figures = {
            let _zone = larp_tracy::zone_fine!("mips: check card memory budget");
            crate::cardmem::figures()
        };
        let Some(f) = figures else {
            premise(KEPT_NO_BUDGET, || {
                "the system reports no budget for the card's memory: nothing is kept, or up to LARP_KEPT_MIPS_MB if set"
                    .into()
            });
            self.limit = kept_limit(None, kept_cap());
            self.trim_to_limit(frame);
            return;
        };
        self.limit = kept_limit(Some(f.target()), kept_cap());
        self.trim_to_limit(frame);
        let going: u64 = self.going.iter().map(|g| g.2).sum();
        let heap_bytes = {
            let _zone = larp_tracy::zone_fine!("mips: check texture heap usage");
            crate::texheap::bytes()
        };
        let Some([heaps, taken]) = heap_bytes else { return };
        let free = heaps.saturating_sub(taken) + going;
        let (max_drop, floor) = trim_plan(f.used, f.target(), f.reserve(), free);
        let mut dropped = 0u64;
        if max_drop > 0 && self.kept_bytes > floor && f.used > f.target() && packer_on() {
            // Over VRAM target: prioritize kept mips sitting in sparse blocks
            // (oldest first) so D3D12MA can empty and release whole blocks.
            let mut sparse_since = Vec::new();
            let mut planned = 0u64;
            let budget = max_drop.min(self.kept_bytes.saturating_sub(floor));
            for (&since, &name) in &self.kept {
                if planned >= budget {
                    break;
                }
                if let Some(s) = self.by_name.get(&name)
                    && let Some(w) = s.hosted.made().and_then(|t| crate::texheap::where_is(t, false))
                    && is_sparse_heap(w.used, w.size, true)
                {
                    sparse_since.push(since);
                    planned = planned.saturating_add(s.bytes);
                }
            }
            for since in sparse_since {
                if dropped >= max_drop || self.kept_bytes <= floor {
                    break;
                }
                if let Some(bytes) = self.drop_kept(frame, since) {
                    dropped += bytes;
                }
            }
        }
        while dropped < max_drop && self.kept_bytes > floor {
            let Some(bytes) = self.drop_oldest(frame) else { break };
            dropped += bytes;
        }
    }

    fn trim_to_limit(&mut self, frame: u64) {
        while self.limit == 0 || self.kept_bytes > self.limit {
            if self.drop_oldest(frame).is_none() {
                break;
            }
        }
    }

    /// Drops the kept texture with key `since` from the store (counted).
    fn drop_kept(&mut self, frame: u64, since: u64) -> Option<u64> {
        let name = self.kept.remove(&since)?;
        let s = self.by_name.remove(&name)?;
        self.kept_bytes = self.kept_bytes.saturating_sub(s.bytes);
        self.going.push_back((crate::host::started(), frame, s.bytes));
        add(DROPPED, 1);
        add(DROPPED_BYTES, s.bytes);
        crate::cardmem::add(crate::cardmem::KEPT_DROPPED, 1);
        crate::cardmem::add(crate::cardmem::KEPT_DROPPED_BYTES, s.bytes);
        Some(s.bytes)
    }

    /// The least recently kept texture leaves the store (counted): its
    /// bytes, none with nothing kept.
    fn drop_oldest(&mut self, frame: u64) -> Option<u64> {
        let since = *self.kept.keys().next()?;
        self.drop_kept(frame, since)
    }
}

/// An explicit launch limit takes precedence over the target-based ceiling,
/// with a budget for the card's memory (`target`) or without one (then
/// nothing is kept unless the limit asks for it).
fn kept_limit(target: Option<u64>, cap: Option<u64>) -> u64 {
    match (cap, target) {
        (Some(cap), _) => cap,
        (None, Some(target)) => (target / 24).clamp(128 << 20, 512 << 20),
        (None, None) => 0,
    }
}

/// `LARP_KEPT_MIPS_MB=<n>`: an optional override of [`kept_limit`], in MiB.
fn kept_cap() -> Option<u64> {
    static CAP: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        let cap = parse_kept_cap(std::env::var("LARP_KEPT_MIPS_MB").ok().as_deref());
        if let Some(bytes) = cap {
            tracing::info!(mb = bytes >> 20, "kept mip levels: no more than this kept (LARP_KEPT_MIPS_MB)");
        }
        cap
    })
}

fn parse_kept_cap(value: Option<&str>) -> Option<u64> {
    let mb: u64 = value?.trim().parse().ok()?;
    Some(mb.min(1 << 20) << 20)
}

/// Proactive under-target trim bounds: while `used <= target`, trim gently
/// at most 64 MiB per frame and keep a 64 MiB cache floor so transient spikes
/// never wipe the entire kept-mip store in a few frames.
const TRIM_GENTLE_FRAME: u64 = 64 << 20;
const TRIM_UNDER_TARGET_FLOOR: u64 = 64 << 20;

/// Returns `(max_drop_bytes, kept_floor_bytes)` for one [`Store::trim`] pass.
/// - Under/at target (`used <= target`): trims gently at most 64 MiB/frame down
///   to a 64 MiB floor only while texheap free space is below the requested ask.
/// - Over target (`used > target`): when texheap free space is below `reserve`,
///   evicts `reserve - free_with_going` down to floor 0; when texheap already
///   holds `>= reserve` fragmented free space, still evicts up to 64 MiB/frame
///   down to a 64 MiB kept floor so kept mips do not permanently pin sparse
///   blocks while VRAM remains over target.
fn trim_plan(used: u64, target: u64, reserve: u64, free_with_going: u64) -> (u64, u64) {
    if used <= target {
        let asked = used.saturating_add(reserve).saturating_sub(target).min(reserve);
        if asked == 0 || free_with_going >= asked {
            return (0, 0);
        }
        let shortfall = asked - free_with_going;
        (shortfall.min(TRIM_GENTLE_FRAME), TRIM_UNDER_TARGET_FLOOR)
    } else if free_with_going < reserve {
        (reserve - free_with_going, 0)
    } else {
        let over = used - target;
        (over.min(TRIM_GENTLE_FRAME), TRIM_UNDER_TARGET_FLOOR)
    }
}

#[cfg(test)]
mod trim_plan_tests {
    use super::{TRIM_GENTLE_FRAME, TRIM_UNDER_TARGET_FLOOR, trim_plan};

    #[test]
    fn under_target_trim_is_gentle_and_preserves_floor() {
        let target = 10_360 << 20;
        let reserve = 256 << 20;
        // Well below target - reserve: no trimming.
        assert_eq!(trim_plan(9_900 << 20, target, reserve, 0), (0, 0));
        // Near target (10,166 MiB) with 376 MiB free in texheap: asked = 62 MiB <= 376 -> 0 drop.
        assert_eq!(trim_plan(10_166 << 20, target, reserve, 376 << 20), (0, 0));
        // Near target (10,300 MiB) with 50 MiB free: asked = 196, shortfall = 146 -> capped at 64 MiB, floor 64 MiB.
        assert_eq!(
            trim_plan(10_300 << 20, target, reserve, 50 << 20),
            (TRIM_GENTLE_FRAME, TRIM_UNDER_TARGET_FLOOR)
        );
    }

    #[test]
    fn over_target_trim_unblocks_pinned_sparse_blocks_while_preserving_floor() {
        let target = 10_360 << 20;
        let reserve = 256 << 20;
        // 800 MiB over target with low free space (100 MiB < 256 MiB): drop shortfall to floor 0.
        assert_eq!(trim_plan(11_160 << 20, target, reserve, 100 << 20), (156 << 20, 0));
        // 800 MiB over target even with >= reserve free in texheap (260 MiB):
        // still evicts up to 64 MiB/frame down to 64 MiB floor to unpin sparse blocks!
        assert_eq!(
            trim_plan(11_160 << 20, target, reserve, 260 << 20),
            (TRIM_GENTLE_FRAME, TRIM_UNDER_TARGET_FLOOR)
        );
        // Small overshoot (20 MiB over target) with ample free space: capped to overshoot (20 MiB), floor 64 MiB.
        assert_eq!(
            trim_plan(target + (20 << 20), target, reserve, 350 << 20),
            (20 << 20, TRIM_UNDER_TARGET_FLOOR)
        );
    }
}

#[cfg(test)]
mod ahead_tests {
    use super::{Ahead, Given};
    use std::sync::{Arc, Mutex, mpsc};

    /// What threads give is done on the one thread, each giver's in the
    /// order it gave them, none lost: the storage threads hand the mip
    /// handles' textures to be made there, off the allocator's lock they
    /// would otherwise all wait on at once.
    #[test]
    fn work_given_from_many_threads_is_done_on_one_in_each_givers_order() {
        let done: Arc<Mutex<Vec<(std::thread::ThreadId, usize, usize)>>> = Arc::default();
        let (finished, all_done) = mpsc::channel();
        let ahead = {
            let done = done.clone();
            Ahead::start("ahead-test", 16 * 500, move |(giver, n): (usize, usize)| {
                let mut done = done.lock().unwrap();
                done.push((std::thread::current().id(), giver, n));
                if done.len() == 16 * 500 {
                    finished.send(()).unwrap();
                }
            })
            .expect("a thread")
        };
        let ahead = Arc::new(ahead);
        let givers: Vec<_> = (0..16)
            .map(|giver| {
                let ahead = ahead.clone();
                std::thread::spawn(move || {
                    for n in 0..500 {
                        assert_eq!(ahead.give((giver, n)), Given::Queued);
                    }
                    std::thread::current().id()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        all_done.recv_timeout(std::time::Duration::from_secs(10)).expect("all done");
        let done = done.lock().unwrap();
        assert_eq!(done.len(), 16 * 500);
        let worker = done[0].0;
        assert!(done.iter().all(|&(t, _, _)| t == worker), "all on one thread");
        assert!(!givers.contains(&worker) && worker != std::thread::current().id(), "not a giver's thread");
        for giver in 0..16 {
            let order: Vec<usize> = done.iter().filter(|d| d.1 == giver).map(|d| d.2).collect();
            assert_eq!(order, (0..500).collect::<Vec<_>>(), "giver {giver} in order");
        }
    }

    /// No more than the most given wait: past that a thing is not taken
    /// (the drain makes its texture), and what was taken is still done.
    #[test]
    fn past_the_most_waiting_a_thing_is_not_taken() {
        let (go, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let (done, all_done) = mpsc::channel();
        let ahead = Ahead::start("ahead-test-most", 2, move |n: u32| {
            wait.lock().unwrap().recv().unwrap();
            done.send(n).unwrap();
        })
        .expect("a thread");
        let given: Vec<Given> = (0..8).map(|n| ahead.give(n)).collect();
        // One may be taken off the queue already: at most 3 in all.
        let queued = given.iter().filter(|&&g| g == Given::Queued).count();
        assert!((2..=3).contains(&queued), "{given:?}");
        assert!(given[queued..].iter().all(|&g| g == Given::Full), "{given:?}");
        for _ in 0..queued {
            go.send(()).unwrap();
        }
        let ten = std::time::Duration::from_secs(10);
        let got: Vec<u32> = (0..queued).map(|_| all_done.recv_timeout(ten).unwrap()).collect();
        assert_eq!(got, (0..queued as u32).collect::<Vec<_>>());
    }

    /// A panic in the work is not the thread's end: it goes on with the
    /// next thing, and takes more.
    #[test]
    fn a_panic_in_the_work_does_not_stop_the_thread() {
        let (done, all_done) = mpsc::channel();
        let ahead = Ahead::start("ahead-test-panic", 4, move |n: u32| {
            if n == 0 {
                panic!("the work panics");
            }
            done.send(n).unwrap();
        })
        .expect("a thread");
        assert_eq!(ahead.give(0), Given::Queued);
        assert_eq!(ahead.give(1), Given::Queued);
        assert_eq!(all_done.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), 1);
        assert_eq!(ahead.give(2), Given::Queued);
        assert_eq!(all_done.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), 2);
    }
}

#[cfg(test)]
mod kept_cap_tests {
    use super::{kept_limit, parse_kept_cap};

    #[test]
    fn the_mip_ceiling_scales_with_the_target_and_honours_explicit_limits() {
        assert_eq!(kept_limit(Some(0), None), 128 << 20);
        assert_eq!(kept_limit(Some(7680 << 20), None), 320 << 20);
        assert_eq!(kept_limit(Some(u64::MAX), None), 512 << 20);
        assert_eq!(kept_limit(Some(7680 << 20), Some(0)), 0);
        assert_eq!(kept_limit(Some(7680 << 20), Some(1024 << 20)), 1024 << 20);
    }

    #[test]
    fn with_no_card_budget_only_an_explicit_limit_keeps_anything() {
        assert_eq!(kept_limit(None, None), 0);
        // LARP_KEPT_MIPS_MB still takes precedence (#2470 item 7).
        assert_eq!(kept_limit(None, Some(256 << 20)), 256 << 20);
        assert_eq!(kept_limit(None, Some(0)), 0);
    }

    #[test]
    fn the_cap_is_megabytes_and_unset_or_unreadable_is_no_cap() {
        assert_eq!(parse_kept_cap(None), None);
        assert_eq!(parse_kept_cap(Some("")), None);
        assert_eq!(parse_kept_cap(Some("lots")), None);
        assert_eq!(parse_kept_cap(Some("-1")), None);
        assert_eq!(parse_kept_cap(Some(" 512 ")), Some(512 << 20));
        assert_eq!(parse_kept_cap(Some("0")), Some(0));
        // Never overflows.
        assert_eq!(parse_kept_cap(Some("18446744073709551615")), Some(1 << 40));
    }
}
/// The bytes of the kept textures (`crate::hostmem`'s line), under the
/// handles' lock.
pub(crate) fn kept_bytes() -> u64 {
    with_mips(|m| m.store.kept_bytes)
}

// ---------------------------------------------------------------------------
// Moves: packing the streamed textures' heaps.

/// Since the start: handles' textures moved into fuller heaps and their
/// bytes; tries that found no room in a heap there is; moves given up as the
/// heap found was no fuller: skipped before a texture was made (3: no fuller
/// heap with its room, or the piece the allocator found was in no fuller
/// heap and went back) and made, then thrown away (4, a heap's count that
/// changed between the piece and the texture).
static MOVES: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// [`MOVES`], for the packer's line.
pub(crate) fn moves() -> [u64; 5] {
    std::array::from_fn(|i| MOVES[i].load(Relaxed))
}

/// Lock-free quiet gate for [`compact`]:
/// - When `max_open == 0` (normal headroom): requires `open_changes == 0` and
///   at least `quiet_ms` milliseconds elapsed since open changes were last seen.
/// - When `max_open > 0` (VRAM or fragmentation pressure: `over_target ||
///   stream_free > 256 MiB`, allowing `OPEN_CHANGES <= 16`): proceeds whenever
///   `open_changes <= max_open` (safe because `compact()` skips handles with
///   open changes and re-verifies under lock at swap), pausing only during
///   large streaming waves (`open_changes > max_open`).
fn packer_is_quiet(
    open_changes: usize,
    busy_at_ms: &AtomicU64,
    now_ms: u64,
    quiet_ms: u64,
    max_open: usize,
) -> bool {
    if open_changes > max_open {
        busy_at_ms.fetch_max(now_ms.saturating_add(1), Relaxed);
        return false;
    }
    if max_open > 0 {
        return true;
    }
    let last = busy_at_ms.load(Relaxed);
    last == 0 || now_ms.saturating_sub(last - 1) >= quiet_ms
}

/// Sparse heap fill threshold for [`compact`]: `<= 35%` under normal VRAM
/// headroom, relaxed to `<= 45%` when at/above VRAM target or when streamed
/// heap free space exceeds 384 MiB (prevents 32 MiB block churn).
fn is_sparse_heap(used: u64, size: u64, pressured: bool) -> bool {
    if size == 0 {
        return false;
    }
    if pressured {
        used.saturating_mul(100) <= size.saturating_mul(45)
    } else {
        used.saturating_mul(100) <= size.saturating_mul(35)
    }
}

/// Returns the set of heaps whose `used` bytes are completely accounted for by
/// movable candidates plus kept textures. Any heap with
/// `movable_bytes + kept_bytes < used` is pinned by at least one immovable
/// texture (`loaded`, `texevents`, shared, or open-change) and is skipped to
/// eliminate the un-emptiable-heap compaction treadmill.
fn emptiable_heaps(candidates: &[(u64, u64, u64)], kept: &[(u64, u64, u64)]) -> crate::host::FastSet<u64> {
    let mut by_heap: crate::host::FastMap<u64, (u64, u64)> = crate::host::FastMap::default();
    for &(heap, len, used) in candidates.iter().chain(kept.iter()) {
        let e = by_heap.entry(heap).or_insert((0, used));
        e.0 = e.0.saturating_add(len);
        e.1 = e.1.max(used);
    }
    by_heap
        .into_iter()
        .filter(|&(_, (accounted, used))| used > 0 && accounted >= used)
        .map(|(heap, _)| heap)
        .collect()
}

/// Moves the textures of handles that lie in sparse heaps of the streamed
/// textures (`<= 30%` full, or `<= 40%` when at/above VRAM target) into fuller
/// heaps, the emptiest emptiable heaps first, up to `most` bytes (capped at
/// `MAX_PASS_BYTES` = 8 MiB and `TRIES` = 8): a heap goes back only once empty,
/// and heaps pinned by immovable textures (`movable_bytes + kept_bytes < used`)
/// are skipped up front. A move is a change of the handle with no new level
/// ([`complete`]'s path): a texture of the same shape, placed only in a fuller
/// heap there is ([`crate::texheap::strict`]), all of its levels copied on the
/// card from the one shown, then shown in its place ([`exchange`]); the one
/// shown before goes once no list, slot or copy holds it, and with it, at last,
/// its heap. Only a handle with no change open, whose texture has had a drain
/// and is no other handle's too.
///
/// On its own thread ([`packer`]), checking [`OPEN_CHANGES`] and [`BUSY_AT_MS`]
/// lock-free first so nothing acquires [`MIPS`] while the title streams or
/// within `QUIET_MS` after, then in three steps: candidates under the lock;
/// placement, emptiability filtering, and new textures without it; exchanges
/// under it, each only if the handle still shows the texture picked and has no
/// change open. A kept texture of a sparse heap is dropped only when the moves
/// leave its heap with nothing else ([`emptied`]): then the heap goes.
pub(crate) fn compact(most: u64) {
    use crate::texheap::{strict, where_is};
    /// The most candidates a call tries (normal / under pressure).
    const TRIES: usize = 6;
    const TRIES_PRESSURE: usize = 10;
    /// Single-pass compaction burst cap (normal 8 MiB, pressured 12 MiB);
    /// `take_paced_frame` keeps per-frame GPU copy bursts smooth.
    const MAX_PASS_BYTES: u64 = 8 << 20;
    const MAX_PASS_BYTES_PRESSURE: u64 = 12 << 20;
    const QUIET_MS: u64 = 1_000;
    const PRESSURE_MAX_OPEN_CHANGES: usize = 4;
    /// Where the last pass stopped in its sorted candidates: the next one
    /// starts after it ([`pass`]).
    static CURSOR: Mutex<Option<(u64, u64)>> = Mutex::new(None);
    let stream_free = crate::texheap::bytes().map_or(0, |[heaps, taken]| heaps.saturating_sub(taken));
    let over_target = crate::cardmem::last_figures().is_some_and(|f| f.used >= f.target());
    let max_open = if over_target { PRESSURE_MAX_OPEN_CHANGES } else { 0 };
    // 0. Lock-free quiet check BEFORE acquiring `MIPS` or cloning any `Arc<Hosted>`.
    if !packer_is_quiet(OPEN_CHANGES.load(Relaxed), &BUSY_AT_MS, crate::host::now_ms(), QUIET_MS, max_open) {
        return;
    }
    let under_pressure = over_target || stream_free > 384 << 20;
    let max_pass_bytes = if under_pressure { MAX_PASS_BYTES_PRESSURE } else { MAX_PASS_BYTES };
    let tries = if under_pressure { TRIES_PRESSURE } else { TRIES };
    let most = most.min(max_pass_bytes);
    if most == 0 {
        return;
    }
    let sparse = |w: &crate::texheap::Where| w.pool != 3 && is_sparse_heap(w.used, w.size, under_pressure);
    // 1. Under the lock: kept textures, and the handles that may move.
    let (kept, candidates) = with_mips(|m| {
        let kept: Vec<(u64, Name, Arc<Hosted>)> =
            m.store.kept.iter().filter_map(|(&since, &name)| Some((since, name, m.store.by_name.get(&name)?.hosted.clone()))).collect();
        let mut candidates: Vec<(u64, Arc<Hosted>)> = Vec::new();
        for (index, slot) in m.slots.iter().enumerate() {
            let Some(r) = &slot.record else { continue };
            if !r.changes.is_empty() {
                continue;
            }
            if r.loaded.is_some() {
                continue;
            }
            let Some((_, _, old)) = &r.shown else { continue };
            if !old.ready() {
                continue;
            }
            if let Some(name) = r.shown_name
                && m.store.by_name.get(&name).is_some_and(|s| s.users != 1 || !Arc::ptr_eq(&s.hosted, old))
            {
                continue;
            }
            candidates.push((handle_of(index as u32, slot.generation), old.clone()));
        }
        (kept, candidates)
    });
    // 2. Without the lock: query where they lie, skip heaps pinned by immovable
    // textures, and allocate replacement textures in fuller heaps.
    let sparse_kept_all: Vec<(u64, Name, Arc<Hosted>, crate::texheap::Where)> = kept
        .into_iter()
        .filter_map(|(since, name, h)| {
            let w = h.made().and_then(|t| where_is(t, false))?;
            sparse(&w).then_some((since, name, h, w))
        })
        .collect();
    let sparse_cands_all: Vec<(u64, Arc<Hosted>, crate::texheap::Where)> = candidates
        .into_iter()
        .filter_map(|(handle, old)| {
            let w = old.made().and_then(|t| where_is(t, false))?;
            sparse(&w).then_some((handle, old, w))
        })
        .collect();
    let cand_summary: Vec<(u64, u64, u64)> = sparse_cands_all.iter().map(|(_, _, w)| (w.heap, w.len, w.used)).collect();
    let kept_summary: Vec<(u64, u64, u64)> = sparse_kept_all.iter().map(|(_, _, _, w)| (w.heap, w.len, w.used)).collect();
    let emptiable = emptiable_heaps(&cand_summary, &kept_summary);
    let sparse_kept: Vec<(u64, Name, Arc<Hosted>)> = sparse_kept_all
        .into_iter()
        .filter(|(_, _, _, w)| emptiable.contains(&w.heap))
        .map(|(since, name, h, _)| (since, name, h))
        .collect();
    let mut made: Vec<(u64, Arc<Hosted>, Arc<Hosted>, u64, u64)> = Vec::new();
    let mut picks: Vec<((u64, u64), (Arc<Hosted>, crate::texheap::Where))> = sparse_cands_all
        .into_iter()
        .filter(|(_, _, w)| emptiable.contains(&w.heap))
        .map(|(handle, old, w)| ((w.used * 1000 / w.size, handle), (old, w)))
        .collect();
    picks.sort_unstable_by_key(|p| p.0);
    // Per-pool failure pruning within this pass: once a candidate of size `len`
    // fails `NOT_FULLER` (from heap usage `used`) or `NoRoom` (used = 0) in a
    // pool, skip any candidate `>= len` (and `>= used`) in that pool for the
    // remainder of the pass.
    let mut failed_in_pool: [Vec<(u64, u64)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let from_key = *CURSOR.lock().unwrap_or_else(|e| e.into_inner());
    let next = pass(&picks, from_key, tries, most, |&(_, handle), (old, initial_w)| {
        let init_pool = usize::try_from(initial_w.pool).ok().filter(|&p| p < 3);
        if let Some(p) = init_pool
            && failed_in_pool[p].iter().any(|&(fail_len, fail_used)| initial_w.len >= fail_len && initial_w.used >= fail_used)
        {
            return Tried::Passed;
        }
        let Some(from) = old.made().and_then(|t| where_is(t, true)) else { return Tried::Passed };
        let pool_idx = usize::try_from(from.pool).ok().filter(|&p| p < 3);
        if let Some(p) = pool_idx
            && failed_in_pool[p].iter().any(|&(fail_len, fail_used)| from.len >= fail_len && from.used >= fail_used)
        {
            return Tried::Passed;
        }
        // No heap of its pool fuller with its room (in all, perhaps in
        // pieces): none to make.
        if !from.fuller {
            MOVES[3].fetch_add(1, Relaxed);
            if let Some(p) = pool_idx {
                failed_in_pool[p].push((from.len, from.used));
            }
            return Tried::Passed;
        }
        let Some(shape) = with_mips(|m| {
            let r = record_in(&mut m.slots, handle).ok()?;
            r.shown.as_ref().filter(|(_, _, h)| Arc::ptr_eq(h, old)).map(|(_, s, _)| s.clone())
        }) else {
            return Tried::Passed;
        };
        let Some(new) = Hosted::for_handle(&shape) else { return Tried::Passed };
        // No room in a heap there is, for this one: the next may be of
        // another pool, or smaller.
        let Some(texture) = strict((from.heap, from.used), || new.texture(crate::texevents::Maker::Drain).cloned()) else {
            // The piece found was in the heap it leaves or one no fuller:
            // given back before a texture was made in it.
            if crate::texheap::not_fuller() {
                MOVES[3].fetch_add(1, Relaxed);
                if let Some(p) = pool_idx {
                    failed_in_pool[p].push((from.len, from.used));
                }
                return Tried::Passed;
            }
            MOVES[2].fetch_add(1, Relaxed);
            if let Some(p) = pool_idx {
                failed_in_pool[p].push((from.len, 0));
            }
            return Tried::NoRoom;
        };
        let Some(to) = where_is(&texture, false) else { return Tried::Passed };
        // The heap it went to held more than the one it leaves (before it).
        if to.heap == from.heap || to.used.saturating_sub(to.len) <= from.used {
            MOVES[4].fetch_add(1, Relaxed);
            return Tried::Passed;
        }
        made.push((handle, old.clone(), new, from.len, from.heap));
        Tried::Moved(from.len)
    });
    *CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = next;
    if sparse_kept.is_empty() && made.is_empty() {
        return;
    }
    // 3. Under the lock: the exchanges; then the kept ones of the heaps
    // that are then empty.
    let (moved_this_pass, bytes_this_pass) = with_mips(|m| {
        let frame = crate::frame::current();
        let mut moved_out: HashMap<u64, u64> = HashMap::new();
        let mut moved_count = 0u64;
        let mut moved_bytes = 0u64;
        for (handle, old, new, bytes, from_heap) in made {
            let Ok(r) = record_in(&mut m.slots, handle) else { continue };
            if !r.changes.is_empty() {
                continue;
            }
            let Some((first, shape, shown)) = r.shown.clone() else { continue };
            if !Arc::ptr_eq(&shown, &old) {
                continue;
            }
            if let Some(name) = r.shown_name
                && m.store.by_name.get(&name).is_some_and(|s| s.users != 1 || !Arc::ptr_eq(&s.hosted, &old))
            {
                continue;
            }
            let Some(texture) = new.made() else { continue };
            // SAFETY: a plain query of a live texture.
            let d = unsafe { texture.GetDesc() };
            let slices = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize) };
            let subresources: Vec<(u32, u32)> = (0..u32::from(d.MipLevels) * slices).map(|s| (s, s)).collect();
            exchange(
                handle,
                r,
                first,
                shape.clone(),
                new.clone(),
                vec![QueuedOp {
                    op: Op::Copy { from: old.clone(), into: new.clone(), subresources },
                    bytes,
                    deferrable: false,
                }],
                true,
            );
            if let Some(name) = r.shown_name
                && let Some(s) = m.store.by_name.get_mut(&name)
                && Arc::ptr_eq(&s.hosted, &old)
            {
                s.hosted = new.clone();
            }
            r.shown = Some((first, shape, new));
            *moved_out.entry(from_heap).or_default() += bytes;
            moved_count += 1;
            moved_bytes += bytes;
            MOVES[0].fetch_add(1, Relaxed);
            MOVES[1].fetch_add(bytes, Relaxed);
        }
        // A kept texture is dropped only where that lets its heap go: of the
        // textures still kept, where their heaps stand now (after this
        // pass's new textures were placed, some perhaps in those heaps),
        // the heap's other pieces all moved out.
        let still: Vec<(u64, Name, crate::texheap::Where)> = sparse_kept
            .into_iter()
            .filter(|(since, name, hosted)| {
                m.store.kept.get(since) == Some(name) && m.store.by_name.get(name).is_some_and(|s| Arc::ptr_eq(&s.hosted, hosted))
            })
            .filter_map(|(since, name, hosted)| Some((since, name, hosted.made().and_then(|t| where_is(t, false))?)))
            .collect();
        let pieces: Vec<(u64, u64, u64)> = still.iter().map(|(_, _, w)| (w.heap, w.len, w.used)).collect();
        let empty = emptied(&pieces, &moved_out);
        let store = &mut m.store;
        for (since, name, w) in still {
            if !empty.contains(&w.heap) {
                continue;
            }
            store.kept.remove(&since);
            let Some(s) = store.by_name.remove(&name) else { continue };
            store.kept_bytes = store.kept_bytes.saturating_sub(s.bytes);
            store.going.push_back((crate::host::started(), frame, s.bytes));
            add(DROPPED, 1);
            add(DROPPED_BYTES, s.bytes);
        }
        (moved_count, moved_bytes)
    });
    if moved_this_pass > 0 {
        crate::perflog::note_packer_move(moved_this_pass, bytes_this_pass);
    }
}

/// What a try to move one candidate came to ([`pass`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tried {
    /// Moved: its bytes.
    Moved(u64),
    /// No heap there is had room for it.
    NoRoom,
    /// Not moved for another reason (no fuller heap, changed meanwhile).
    Passed,
}

/// One pass of [`compact`] over its `picks` (sorted by key), from just
/// after the key `after` (where the pass before stopped) round to the
/// front: up to `tries` tries, until `most` bytes moved. A candidate with
/// no room ends nothing: the next may be of another pool, or smaller.
/// The key to start after next time; `None` when every pick was tried.
fn pass<K: Ord + Copy, T>(
    picks: &[(K, T)],
    after: Option<K>,
    tries: usize,
    most: u64,
    mut try_one: impl FnMut(&K, &T) -> Tried,
) -> Option<K> {
    let start = after.map_or(0, |k| picks.partition_point(|p| p.0 <= k));
    let mut moved = 0u64;
    let mut last = None;
    for (n, (key, pick)) in picks[start..].iter().chain(&picks[..start]).enumerate() {
        if n == tries || moved >= most {
            return last;
        }
        last = Some(*key);
        if let Tried::Moved(bytes) = try_one(key, pick) {
            moved += bytes;
        }
    }
    None
}

/// The heaps that a pass leaves empty once their kept textures go:
/// `kept` is each kept texture's (heap, piece, heap's bytes taken after
/// the pass placed its new textures), `moved_out` the bytes moved out of
/// each heap.
fn emptied(kept: &[(u64, u64, u64)], moved_out: &HashMap<u64, u64>) -> BTreeSet<u64> {
    let mut by_heap: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
    for &(heap, len, used) in kept {
        let e = by_heap.entry(heap).or_insert((0, used));
        e.0 += len;
    }
    by_heap
        .into_iter()
        .filter(|&(heap, (kept_len, used))| kept_len + moved_out.get(&heap).copied().unwrap_or(0) >= used)
        .map(|(heap, _)| heap)
        .collect()
}

#[cfg(test)]
mod packer_tests {
    use super::{HashMap, Tried, emptied, pass};

    #[test]
    fn a_pool_with_no_room_does_not_stop_the_pass() {
        // Pool A is full: its candidate finds no room. The next, of pool B,
        // moves all the same.
        let picks = [((1u64, 10u64), 'A'), ((2, 11), 'B')];
        let mut moved = Vec::new();
        let next = pass(&picks, None, 32, u64::MAX, |_, &pool| {
            if pool == 'A' {
                Tried::NoRoom
            } else {
                moved.push(pool);
                Tried::Moved(1 << 20)
            }
        });
        assert_eq!(moved, ['B']);
        assert_eq!(next, None, "all tried: the next pass starts at the front");
    }

    #[test]
    fn the_next_pass_starts_after_the_last_tried() {
        let picks: Vec<(u64, u64)> = (0..10).map(|k| (k, k)).collect();
        let mut tried = Vec::new();
        // Three tries a pass, none moving: the first pass tries 0..3.
        let next = pass(&picks, None, 3, u64::MAX, |&k, _| {
            tried.push(k);
            Tried::NoRoom
        });
        assert_eq!((tried.clone(), next), (vec![0, 1, 2], Some(2)));
        // The next one goes on from 3, not the same three again.
        tried.clear();
        let next = pass(&picks, next, 3, u64::MAX, |&k, _| {
            tried.push(k);
            Tried::Passed
        });
        assert_eq!((tried.clone(), next), (vec![3, 4, 5], Some(5)));
        // Near the end it goes round to the front.
        tried.clear();
        let next = pass(&picks, Some(8), 3, u64::MAX, |&k, _| {
            tried.push(k);
            Tried::Passed
        });
        assert_eq!((tried, next), (vec![9, 0, 1], Some(1)));
    }

    #[test]
    fn a_pass_stops_at_its_bytes() {
        let picks: Vec<(u64, u64)> = (0..10).map(|k| (k, k)).collect();
        let mut tried = 0;
        let next = pass(&picks, None, 32, 2 << 20, |_, _| {
            tried += 1;
            Tried::Moved(1 << 20)
        });
        assert_eq!((tried, next), (2, Some(1)));
    }

    #[test]
    fn kept_textures_go_only_where_their_heap_then_empties() {
        let mb = 1u64 << 20;
        // Heap 1: 10 MB taken, 4 kept, 6 moved out: empties.
        // Heap 2: 10 MB taken, 4 kept, nothing moved: stays (kept stay too).
        // Heap 3: only kept textures (3 + 2 of 5): empties.
        let kept = [(1, 4 * mb, 10 * mb), (2, 4 * mb, 10 * mb), (3, 3 * mb, 5 * mb), (3, 2 * mb, 5 * mb)];
        let moved_out = HashMap::from([(1, 6 * mb)]);
        assert_eq!(emptied(&kept, &moved_out).into_iter().collect::<Vec<_>>(), [1, 3]);
    }

    #[test]
    fn a_kept_only_heap_that_receives_a_move_keeps_its_mips() {
        let mb = 1u64 << 20;
        // Heap 1 held only 12 MB of kept mips; the pass moved a 4 MB live
        // texture into it from heap 2. Counted after the placement, heap 1
        // holds 16 MB: it stays, and so do its mips.
        let kept = [(1, 8 * mb, 16 * mb), (1, 4 * mb, 16 * mb)];
        let moved_out = HashMap::from([(2, 4 * mb)]);
        assert!(emptied(&kept, &moved_out).is_empty());
        // Counted before it (the old way), the mips would have gone.
        let before = [(1, 8 * mb, 12 * mb), (1, 4 * mb, 12 * mb)];
        assert_eq!(emptied(&before, &moved_out).into_iter().collect::<Vec<_>>(), [1]);
    }
}

/// `LARP_TEX_COMPACT=1`: the packer ([`packer`]) runs, and the allocator
/// places pooled textures best fit (`texheap`). Unset, neither changes
/// anything.
pub(crate) fn packer_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_TEX_COMPACT").as_deref() == Ok("1"))
}

/// How many bytes the texture packer should compact this tick given `free`
/// bytes in streamed texture heaps and the latest VRAM `figures`.
/// - Comfortably below target (`used + 512 MiB < target`): completely silent
///   up to 384 MiB free, `8 MiB` above 384 MiB (eliminates idle compaction
///   churn when VRAM has ample headroom).
/// - Approaching target (`used + 512 MiB >= target && used < target`):
///   `8 MiB` above 256 MiB free.
/// - At or above target (`used >= target`): `8 MiB` above 192 MiB free,
///   `12 MiB` above 384 MiB free.
fn packer_budget(free: u64, figures: Option<crate::cardmem::Figures>) -> u64 {
    const PASS_CAP: u64 = 8 << 20;
    const PRESSURE_PASS_CAP: u64 = 12 << 20;
    let Some(f) = figures else {
        return if free > 256 << 20 { PASS_CAP } else { 0 };
    };
    let target = f.target();
    if f.used >= target {
        if free > 384 << 20 {
            PRESSURE_PASS_CAP
        } else if free > 192 << 20 {
            PASS_CAP
        } else {
            0
        }
    } else if f.used.saturating_add(512 << 20) >= target {
        if free > 256 << 20 { PASS_CAP } else { 0 }
    } else if free > 384 << 20 {
        PASS_CAP
    } else {
        0
    }
}

/// Packer sleep interval between passes: `750 ms` when fragmented free space
/// exceeds 512 MiB, else `1_000 ms`.
fn packer_sleep_ms(free: u64) -> u64 {
    if free > 512 << 20 { 750 } else { 1_000 }
}

/// Starts the thread that packs the streamed textures' heaps ([`compact`])
/// periodically when VRAM headroom and heap fragmentation warrant it
/// ([`packer_budget`]); once a run. Opt-in until measured on more cards:
/// `LARP_TEX_COMPACT=1`.
pub(crate) fn packer() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if !packer_on() {
            return;
        }
        tracing::info!("texture packer: on, VRAM-gated, pooled textures placed best fit (LARP_TEX_COMPACT=1)");
        let spawned = std::thread::Builder::new().name("larp texture packer".into()).spawn(|| {
            let mut said = [0u64; 5];
            let mut last_log_ms = crate::host::now_ms();
            let mut sleep_ms = 1_000u64;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                sleep_ms = 1_000;
                let (used, total) = crate::texheap::movable_bytes();
                if total > 0 {
                    let free = total.saturating_sub(used);
                    let budget = packer_budget(free, crate::cardmem::last_figures());
                    if budget > 0 {
                        compact(budget);
                    }
                    sleep_ms = packer_sleep_ms(free);
                }
                // A line a minute while it moves.
                let now_ms = crate::host::now_ms();
                if now_ms.saturating_sub(last_log_ms) >= 60_000 {
                    last_log_ms = now_ms;
                    let now = moves();
                    if now != said {
                        said = now;
                        tracing::info!(
                            moved = now[0],
                            moved_mb = now[1] >> 20,
                            no_room = now[2],
                            skipped_no_fuller = now[3],
                            thrown_away = now[4],
                            "texture packer: streamed textures moved out of sparse heaps since the start"
                        );
                    }
                }
            }
        });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "texture packer: no thread: the streamed textures' heaps are not packed");
        }
    });
}

/// The latest title frame checked by a submission, plus one. Zero means
/// no submission has checked the store yet.
static SUBMISSION_TRIMMED: AtomicU64 = AtomicU64::new(0);

/// Check the store at the first submission of each title frame. New kept
/// textures enforce the same limit in `Store::release`. The caller holds
/// the host submission lock, so repeated submissions take the fast path.
pub(crate) fn submission() {
    if SUBMISSION_TRIMMED.load(Relaxed) <= crate::frame::current() {
        trim_store_for_submission(&MIPS, &SUBMISSION_TRIMMED, crate::frame::current, Store::trim);
    }
}

fn trim_store_for_submission(
    mips: &Mutex<Option<Mips>>,
    trimmed: &AtomicU64,
    frame: impl FnOnce() -> u64,
    trim: impl FnOnce(&mut Store),
) {
    let mut mips = {
        let _wait = larp_tracy::zone_fine!("mips: acquire store for submission");
        mips.lock().unwrap_or_else(|e| e.into_inner())
    };
    // The frame may have advanced while we waited for the store.
    let checked = frame() + 1;
    if trimmed.load(Relaxed) < checked {
        let store = &mut mips.get_or_insert_with(Mips::default).store;
        let _zone = larp_tracy::zone_fine!("mips: trim retained textures for submission");
        trim(store);
        trimmed.store(checked, Relaxed);
    }
}

#[test]
fn mip_submissions_in_the_same_title_frame_skip_rechecking_the_store() {
    let mips = Mutex::new(None);
    let trimmed = AtomicU64::new(0);
    let mut checks = 0;
    for frame in [0, 0, 0, 1, 1, 3, 2, 3] {
        trim_store_for_submission(&mips, &trimmed, || frame, |_| checks += 1);
    }
    assert_eq!(checks, 3);
}

#[test]
fn concurrent_mip_submissions_recheck_under_the_store_lock() {
    let mips = Mutex::new(None);
    let trimmed = AtomicU64::new(0);
    let frame = AtomicU64::new(0);
    let checks = AtomicU64::new(0);
    let ready = std::sync::Barrier::new(3);
    let wait = std::sync::Barrier::new(3);

    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                // Both callers miss the fast path in frame zero.
                assert!(trimmed.load(Relaxed) <= frame.load(Relaxed));
                ready.wait();
                wait.wait();
                trim_store_for_submission(&mips, &trimmed, || frame.load(Relaxed), |_| {
                    checks.fetch_add(1, Relaxed);
                });
            });
        }
        ready.wait();
        frame.store(1, Relaxed);
        wait.wait();
    });

    assert_eq!(checks.load(Relaxed), 1);
    assert_eq!(trimmed.load(Relaxed), 2);
}

/// Diagnostics builds with `LARP_KEPT_CHECK=1` (read once): a change
/// answered from the store is still read and detiled as before, and the
/// hash of each piece it detiles is compared with the hash of what filled
/// the found texture there ([`Stored::hashes`], made at its fill and
/// carried through the card copies of the levels a change keeps). The
/// found texture is the one shown all the same.
fn kept_check() -> bool {
    #[cfg(feature = "diagnostics")]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("LARP_KEPT_CHECK").is_some_and(|v| v.to_str().is_some_and(|s| s.trim() == "1")))
    }
    #[cfg(not(feature = "diagnostics"))]
    false
}

/// How many differences [`compare`] says, each with its piece.
const DIFFERENCES_SAID: u64 = 8;
static DIFFERENCES: AtomicU64 = AtomicU64::new(0);

/// The pieces a read for the check detiled (`hashes`) against what filled
/// the found texture: counted compared and different, the first few said.
fn compare(check: &Check, handle: u64, hashes: &[((u32, u32), u64)]) {
    for &((level, slice), hash) in hashes {
        let Some(&(expected, kind, shifted)) = check.expected.as_ref().and_then(|e| e.get(&(level, slice))) else {
            add(CHECK_UNCOMPARED, 1);
            continue;
        };
        add(CHECK_COMPARED, 1);
        if expected == hash {
            continue;
        }
        add(CHECK_DIFFERENT, 1);
        let what = || {
            format!(
                "{:?}: level {level} slice {slice} read by handle {handle:#x} ({:?}, shifted {}) differs from what filled \
                 the found texture there (read by a handle {kind:?}, shifted {shifted})",
                check.name, check.kind, check.shifted
            )
        };
        if DIFFERENCES.fetch_add(1, Relaxed) < DIFFERENCES_SAID {
            tracing::debug!("kept mip textures: the check: {}", what());
        }
        premise(KEPT_DIFFERENT, what);
    }
}

// ---------------------------------------------------------------------------
// Loaded handles.

/// A loaded texture at its place (`tex_init_loaded_q`, replaced whole in
/// the front end): what [`hand_out_loaded`] takes.
#[derive(Clone, Copy, Debug)]
pub struct Loaded {
    /// The title's texture object (its address: a name for the
    /// diagnostics).
    pub texture: usize,
    /// The console description as it stands when the title creates the
    /// texture's resource (the level count cut to what its bytes hold).
    pub desc: [u32; 14],
    /// The texture's bytes in title memory, whole there (a resource's
    /// chunks are read before its place), and their size.
    pub memory: usize,
    pub size: u64,
    /// Maximum prefix the title's CPU row reader can address for this width.
    pub row_prefix_len: usize,
}

/// A loaded handle's own part of its record.
struct Loading {
    /// The texture's memory field names the handle ([`field_names`]), and
    /// whether the front end has said so once (before that the handle lives
    /// whatever names it: the title is creating its resource).
    field: bool,
    told: bool,
    /// The layer's resource objects at the handle that live
    /// (`crate::resource` `at_handle`).
    objects: u32,
    /// Original bytes, including tile padding that no GPU readback can supply.
    /// Discarded when a resource object can start changing the texture.
    row_prefix: Option<Arc<[u8]>>,
    /// Its upload while the drain has not sent it ([`sent`]): where
    /// [`level_image`] reads its levels; and whether the drain has sent its
    /// upload and exchange (its texture is in its resting state from then).
    unsent: Option<Unsent>,
    sent: bool,
}

/// A loaded handle's upload memory, kept until its upload is on the queue.
struct Unsent {
    /// Keeps the memory mapped.
    buffer: ID3D12Resource,
    /// The mapping's start: the footprints' offsets are from there.
    base: *const u8,
    copies: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
}
// SAFETY: detiling finishes before publication. The upload allocation is
// dedicated or cut from an append-only arena, and the card only reads it.
unsafe impl Send for Unsent {}

thread_local! {
    /// The loaded textures handed out on this thread since its last place
    /// ended ([`placed_pages`]): handle, memory, bytes.
    static NOTES: std::cell::RefCell<Vec<(u64, usize, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A handle for loaded texture `l`, its texture complete at once: the bytes
/// at `l.memory` are detiled here, on the calling thread, into upload
/// memory by the full layout of `l.desc` (the levels and places the texture
/// events take for the description, `crate::texevents::handle_shape`), and
/// their upload is queued for the next submission's drain; the handle shows
/// that texture from now on, and its level set never changes. The texture
/// rests in the shader-read and copy-source states
/// (`crate::texevents::Hosted::for_loaded`). Its range is noted for this
/// thread's place ([`placed_pages`]). Never 0.
pub fn hand_out_loaded(l: &Loaded) -> u64 {
    let _zone = larp_tracy::zone!("mips: a loaded texture handed out");
    add(LOADED_HANDED, 1);
    let key = crate::resource::placed_desc_key(&l.desc);
    let shape = crate::texevents::handle_shape(&key, 0);
    let hosted = shape.as_deref().and_then(Hosted::for_loaded);
    let texture = l.texture;
    let bytes: &[u8] = if l.memory == 0 || l.size == 0 {
        &[]
    } else {
        // SAFETY: the title's storage read filled this range before placement.
        unsafe { std::slice::from_raw_parts(l.memory as *const u8, l.size as usize) }
    };
    let prefix_len = l.row_prefix_len.min(bytes.len());
    let row_prefix = (prefix_len != 0).then(|| Arc::from(&bytes[..prefix_len]));
    let range = Range {
        kind: Kind::Whole,
        texinfo: l.texture,
        class: 0,
        desc: l.desc,
        first: 0,
        size: l.size,
        cpu_read: false,
        shifted: false,
        content: None,
    };
    let mut record = Record {
        range,
        key,
        shown: None,
        shown_name: None,
        shown_whole: false,
        shown_hashes: None,
        target: 0,
        changes: VecDeque::new(),
        next_change: 0,
        cpu_slices: BTreeMap::new(),
        cpu_image: None,
        loaded: Some(Box::new(Loading { field: false, told: false, objects: 0, row_prefix, unsent: None, sent: false })),
    };
    let mut ops = Vec::new();
    match (&shape, &hosted) {
        (Some(shape), Some(hosted)) if !bytes.is_empty() => {
            let mips = shape.layout().desc.mips;
            let d = detile(shape, hosted, (0, mips), 0, bytes, false, None, LOADED_BYTES, false, false);
            if d.upload.is_some() || !d.gpu.is_empty() {
                made_ahead_loaded(hosted);
            }
            let layout = shape.layout();
            let slices = if layout.desc.dimension == larp_formats::texture::Dimension::Tex3d { 1 } else { layout.slices };
            let missing = (mips * slices) as usize - d.done.len().min((mips * slices) as usize);
            if d.misplaced || missing > 0 {
                premise(PLACE, || {
                    format!(
                        "loaded texture {texture:#x}: {missing} of its (level, slice) pieces are not in its {:#x} bytes \
                         where the layout puts them (size {:#x}): not uploaded",
                        l.size, layout.size
                    )
                });
            }
            if let Some(QueuedOp { op: Op::Upload { buffer, copies, .. }, .. }) = &d.upload
                && let Some(loading) = record.loaded.as_mut()
            {
                loading.unsent = Some(Unsent { buffer: buffer.clone(), base: d.base, copies: copies.clone() });
            }
            ops.extend(d.upload);
            ops.push(QueuedOp {
                op: Op::Shows { handle: 0, hosted: hosted.clone(), loaded: true },
                bytes: 0,
                deferrable: false,
            });
            record.shown = Some((0, shape.clone(), hosted.clone()));
        }
        _ => premise(PLACE, || {
            format!(
                "the layout library knows no console layout of loaded texture {texture:#x}'s description, or it has \
                 no bytes: it is not uploaded"
            )
        }),
    }
    let handle = with_mips(|m| {
        let handle = insert(m, record);
        if handle == HANDLE {
            return handle;
        }
        // The entry and the ops under the queue's lock, as at a change's
        // completion: a drain takes both or neither.
        if let (Some(shape), Some(hosted)) = (&shape, &hosted)
            && let Some(QueuedOp { op: Op::Shows { handle: h, .. }, .. }) = ops.last_mut()
        {
            *h = handle;
            let mut queued = OPS.lock().unwrap_or_else(|e| e.into_inner());
            crate::texevents::handle_shows(handle, key, 0, shape.clone(), hosted.clone());
            URGENT_HINT.store(true, std::sync::atomic::Ordering::Release);
            queued.extend(ops);
        }
        handle
    });
    if handle != HANDLE {
        NOTES.with(|n| n.borrow_mut().push((handle, l.memory, l.size as usize)));
    }
    handle
}

/// Whether `handle` is a loaded handle that lives.
pub fn is_loaded(handle: u64) -> bool {
    with_mips(|m| record(m, handle).is_ok_and(|r| r.loaded.is_some()))
}

/// Whether the texture's memory field names loaded handle `handle`: true
/// when `tex_create_d3d_resource` has returned and kept it there, false
/// when it has not (it kept 0, or took a committed way) and from the
/// replaced `tex_release`. The handle is released when neither the field
/// nor an object of the layer's names it any more; one that nothing names
/// when the front end first says is counted. Idempotent; a handle of the
/// other kind, or one not known, is left alone.
pub fn field_names(handle: u64, names: bool) {
    with_mips(|m| {
        let Ok(r) = record(m, handle) else { return };
        let Some(l) = r.loaded.as_mut() else { return };
        let first = !l.told;
        l.told = true;
        l.field = names;
        if l.field || l.objects > 0 {
            return;
        }
        if first {
            add(UNNAMED, 1);
        }
        add(LOADED_RELEASED, 1);
        free(m, handle);
    });
}

/// The answer to an object asked for at a handle (`crate::resource`
/// `create_at_address`, device method 0x428).
pub(crate) enum AtHandle {
    /// A mip handle, or one not known: success with no object, as before.
    Mip,
    /// A loaded handle: an object whose texture is this one, in this
    /// resting state (a host resource state).
    Loaded(ID3D12Resource, u32),
    /// Refused (said).
    Refused,
}

/// An object of description `words` in initial layout `layout` (the title's
/// barrier layout) asked for at `handle`. At a loaded handle the object
/// names the handle from here until [`object_gone`] (also when its texture
/// cannot be made: then it is gone here).
pub(crate) fn object_asked(handle: u64, words: &[u32; 14], layout: u32) -> AtHandle {
    let hosted = with_mips(|m| {
        let r = match record(m, handle) {
            Ok(r) => r,
            Err(kind) => {
                add(OBJECTS_ASKED, 1);
                premise(kind, || format!("a resource object asked for at {handle:#x}"));
                return Err(AtHandle::Mip);
            }
        };
        if r.loaded.is_none() {
            add(OBJECTS_ASKED, 1);
            return Err(AtHandle::Mip);
        }
        let texinfo = r.range.texinfo;
        // The description's layout word (11) names how the memory at the
        // address is tiled. The title leaves it 0 where the place named
        // one, in the place's own tracked path (`tex_create_d3d_resource`,
        // its description made with no swizzle allowed, 0x14193E066) and in
        // the promotion of a placed texture
        // (`tex_ensure_d3d_resource_at_address` 0x1456F7FC0): the object is
        // of the same texels, which the handle's texture holds detiled, so
        // a 0 there is the handle's own.
        let mut asked = crate::resource::placed_desc_key(words);
        if asked[11] == 0 {
            asked[11] = r.key[11];
        }
        if asked != r.key {
            premise(OTHER_DESC, || {
                format!(
                    "a resource object asked for at loaded handle {handle:#x} (texture {texinfo:#x}) with description \
                     {words:x?}, not the handle's {:x?}: refused",
                    r.key
                )
            });
            return Err(AtHandle::Refused);
        }
        // The layouts that write: render target, unordered access, depth
        // write, copy and resolve destination, and the queue-specific
        // unordered access and copy destination ones.
        const WRITES: [u32; 9] = [2, 3, 4, 8, 10, 20, 23, 26, 29];
        if WRITES.contains(&layout) {
            premise(LAYOUT, || {
                format!(
                    "a resource object asked for at loaded handle {handle:#x} (texture {texinfo:#x}) in layout {layout}, \
                     which writes"
                )
            });
        }
        let Some((_, _, hosted)) = r.shown.clone() else {
            premise(PLACE, || format!("a resource object asked for at loaded handle {handle:#x}, which has no texture: refused"));
            return Err(AtHandle::Refused);
        };
        if let Some(l) = r.loaded.as_mut() {
            l.objects += 1;
        }
        Ok(hosted)
    });
    let hosted = match hosted {
        Ok(hosted) => hosted,
        Err(answer) => return answer,
    };
    // Made outside the handles' lock (the object names the handle already,
    // so it lives meanwhile).
    match hosted.texture(crate::texevents::Maker::Slot) {
        Some(texture) => {
            // The reference acquired above pins the record. Invalidate before
            // publishing the object, even if it starts in a read-only layout.
            with_mips(|m| {
                if let Ok(r) = record(m, handle)
                    && let Some(l) = r.loaded.as_mut()
                {
                    l.row_prefix = None;
                }
            });
            add(OBJECTS_MADE, 1);
            AtHandle::Loaded(texture.clone(), hosted.rest().0 as u32)
        }
        None => {
            premise(PLACE, || format!("a resource object asked for at loaded handle {handle:#x}, whose texture the host did not make: refused"));
            object_gone(handle);
            AtHandle::Refused
        }
    }
}

/// The layer's object at loaded handle `handle` is gone (the title's last
/// Release landed, or the object was refused): it names the handle no
/// more.
pub(crate) fn object_gone(handle: u64) {
    with_mips(|m| {
        let Ok(r) = record(m, handle) else { return };
        let Some(l) = r.loaded.as_mut() else { return };
        l.objects = l.objects.saturating_sub(1);
        if !l.told || l.field || l.objects > 0 {
            return;
        }
        add(LOADED_RELEASED, 1);
        free(m, handle);
    });
}

/// The title mapped the layer's object at loaded handle `handle`: it is
/// given the handle, which faults where it is used as an address.
pub(crate) fn object_mapped(handle: u64) {
    premise(MAPPED, || format!("the resource object at loaded handle {handle:#x} was mapped: given the handle"));
}

/// A texture view (`view`) or object of the title's, of description `desc`,
/// at `address` in the streaming arena. A resource's texture there is a
/// loaded texture, at its handle; the title's kind-3 external allocations
/// are in the arena too and hold textures of their own at their address
/// (the video planes, the composed sets, the render targets made in them),
/// which no place
/// covers. So the premise is broken by a texture in a resource's physical
/// chunk: one already placed (a streamed final range,
/// `crate::streamed::placed`), or one this thread's place is making, which
/// is known only at its end ([`placed_arena_textures`]): the texture is
/// noted for this thread until then.
pub(crate) fn arena_texture(address: u64, view: bool, desc: &[u32; 14]) {
    if crate::finals::in_class(crate::finals::Class::Streamed, address as usize) {
        in_chunk(address, view, desc);
        return;
    }
    ARENA_NOTES.with(|n| {
        let mut n = n.borrow_mut();
        if n.len() == ARENA_NOTED {
            n.pop_front();
        }
        n.push_back((address, view, *desc));
    });
}

/// At the end of a place on this thread (`crate::streamed::placed`, with
/// the place's physical chunks): the arena textures noted on this thread
/// since its last place that lie in one of them break the premise; the
/// notes go, whatever they were.
pub(crate) fn placed_arena_textures(chunks: &[(usize, usize)]) {
    let notes = ARENA_NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    for (address, view, desc) in notes {
        let at = address as usize;
        if chunks.iter().any(|&(c, n)| at >= c && at - c < n) {
            in_chunk(address, view, &desc);
        }
    }
}

/// A texture of the title's in a resource's chunk ([`arena_texture`]).
/// Beside the premise's count, each kind and description is said the first
/// time it is seen, so a run names what the title makes there (the first
/// [`ARENA_SAID`] of them).
fn in_chunk(address: u64, view: bool, desc: &[u32; 14]) {
    let kind = if view { "view" } else { "object" };
    premise(ARENA, || format!("a texture {kind} at {address:#x}, in a resource's chunk, of description {desc:x?}"));
    let mut seen = ARENA_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < ARENA_SAID && seen.insert((view, *desc)) {
        tracing::debug!(
            "mip handles: a texture {kind} in a resource's chunk of a description not seen there before \
             (number {} of at most {ARENA_SAID} said): at {address:#x}, description {desc:x?}",
            seen.len()
        );
    }
}

/// How many distinct textures in a resource's chunk [`in_chunk`] says.
const ARENA_SAID: usize = 64;
static ARENA_SEEN: Mutex<BTreeSet<(bool, [u32; 14])>> = Mutex::new(BTreeSet::new());

/// The arena textures a thread notes at most until its next place ends:
/// the oldest go first (a thread that never places, a view writer, holds
/// no more).
const ARENA_NOTED: usize = 256;

thread_local! {
    /// The arena textures not in a placed chunk made on this thread since
    /// its last place ended ([`arena_texture`]): address, view, description.
    static ARENA_NOTES: std::cell::RefCell<VecDeque<(u64, bool, [u32; 14])>> =
        const { std::cell::RefCell::new(VecDeque::new()) };
}

/// Marks all loaded handles in `handles` as sent under a single [`MIPS`] mutex
/// lock (`Host::mips_send`, after its list is on the graphics queue): a loaded
/// handle's levels are read on the card from here on ([`level_image`]), and its
/// upload memory goes.
pub(crate) fn sent_batch(handles: &[u64]) {
    if handles.is_empty() {
        return;
    }
    with_mips(|m| {
        for &handle in handles {
            if let Ok(r) = record(m, handle)
                && let Some(l) = r.loaded.as_mut()
            {
                l.unsent = None;
                l.sent = true;
            }
        }
    });
}

/// A reader's plain image of title level `level` of loaded handle
/// `handle`'s texture: tight rows (of blocks), slices in order. From its
/// upload memory while the drain has not sent its upload; else copied on
/// the card into a read-back buffer by a list of the layer's own on the
/// graphics queue, behind the upload, with a fence of its own, which this
/// thread waits for (`Host::read_now`). The texture is in its resting
/// state, which a copy reads, as no list moves a texture with no object.
/// None, with the premise said: not a live loaded handle, a texture with a
/// resource object (its state is the title's lists'), a level not held.
pub fn level_image(handle: u64, level: u32) -> Option<CpuImage> {
    let _zone = larp_tracy::zone!("mips: a loaded level's image");
    enum Got {
        Upload(ID3D12Resource, *const u8, Plan),
        Card(Arc<Hosted>, Plan),
    }
    let got = with_mips(|m| {
        let r = match record(m, handle) {
            Ok(r) => r,
            Err(kind) => {
                premise(kind, || format!("level_image({handle:#x}, {level})"));
                return None;
            }
        };
        let texinfo = r.range.texinfo;
        let Some(l) = r.loaded.as_ref() else {
            premise(OTHER_KIND, || format!("level_image({handle:#x}, {level}) of a mip handle"));
            return None;
        };
        if l.objects > 0 {
            premise(READ_OBJECT, || {
                format!("level {level} of loaded texture {texinfo:#x} (handle {handle:#x}) asked for: it has a resource object")
            });
            return None;
        }
        let Some((_, shape, hosted)) = r.shown.clone() else {
            premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} asked for: it has no texture"));
            return None;
        };
        let Some(mut plan) = plan(&shape, &hosted, level) else {
            premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} asked for: it does not hold it"));
            return None;
        };
        match &l.unsent {
            Some(u) => {
                if let Err(sub) = upload_footprints(&mut plan.parts, &u.copies) {
                    premise(NOT_READ, || {
                        format!("level {level} of loaded handle {handle:#x} asked for: subresource {sub} was not detiled")
                    });
                    return None;
                }
                Some(Got::Upload(u.buffer.clone(), u.base, plan))
            }
            None if l.sent => Some(Got::Card(hosted, plan)),
            None => {
                premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} asked for: it had no upload memory"));
                None
            }
        }
    })?;
    let (hosted, plan) = match got {
        Got::Upload(buffer, base, plan) => {
            // SAFETY: the cloned resource keeps the mapping alive even if
            // the handle is sent or released. The footprints name an
            // immutable upload cut; the drain can read it concurrently.
            let bytes = unsafe { tight_upload(base, &plan.parts, plan.rows, plan.row_bytes) };
            drop(buffer);
            add(IMAGES_UPLOAD, 1);
            return Some(plan.image(bytes));
        }
        Got::Card(hosted, plan) => (hosted, plan),
    };
    let began = std::time::Instant::now();
    let read = crate::host::host()
        .zip(hosted.made())
        .and_then(|(host, texture)| host.read_now(texture, &plan.parts, plan.total));
    add(WAIT_US, began.elapsed().as_micros() as u64);
    let Some(bytes) = read else {
        premise(NOT_READ, || format!("level {level} of loaded handle {handle:#x} could not be read back from the card"));
        return None;
    };
    add(IMAGES_CARD, 1);
    // SAFETY: the read-back buffer's bytes hold each footprint.
    let bytes = unsafe { tight(bytes.as_ptr(), &plan.parts, plan.rows, plan.row_bytes) };
    Some(plan.image(bytes))
}

/// Share the original row prefix if it covers the request (or the entire
/// placement, for a short texture). A resource object permanently invalidates
/// this snapshot even after its last Release. Readers keep their own reference.
pub fn placed_row_prefix(handle: u64, len: usize) -> Option<Arc<[u8]>> {
    with_mips(|m| {
        let r = record(m, handle).ok()?;
        let bytes = r.loaded.as_ref()?.row_prefix.as_ref()?;
        (bytes.len() >= len.min(r.range.size as usize)).then(|| bytes.clone())
    })
}

/// The first `len` bytes of loaded handle `handle`'s memory as the title
/// placed them (fewer where the texture is smaller), for title code that
/// reads a texture's memory itself, with no layout object (`apps/larp`
/// `mips.rs` `rows_from_memory`): the plain images ([`level_image`]) of the
/// levels that begin there, each put back by the layout the bytes came in
/// (`larp_formats::texture::Layout::tile`). What the layout leaves
/// between levels is zero. None, with the premise said: not a live loaded
/// handle, a level's image not to be had, a layout with no address for an
/// element.
pub fn memory_start(handle: u64, len: usize) -> Option<Vec<u8>> {
    let _zone = larp_tracy::zone!("mips: a loaded texture's memory rebuilt");
    let layout = with_mips(|m| match record(m, handle) {
        Ok(r) if r.loaded.is_some() => r.shown.as_ref().map(|(_, shape, _)| shape.layout().clone()),
        _ => None,
    });
    let Some(layout) = layout else {
        premise(NOT_READ, || format!("the memory of loaded handle {handle:#x} asked for: it has no texture"));
        return None;
    };
    let len = len.min(layout.size as usize);
    let three_d = layout.desc.dimension == larp_formats::texture::Dimension::Tex3d;
    let slices = if three_d { 1 } else { layout.slices };
    let mut tiled = vec![0u8; layout.size as usize];
    for level in 0..layout.desc.mips.min(layout.mips.len() as u32) {
        let mut image = None;
        for slice in 0..slices {
            if place(&layout, level, slice).0 >= len as u64 {
                continue;
            }
            if image.is_none() {
                image = Some(level_image(handle, level)?);
            }
            let i = image.as_ref()?;
            let slice_bytes = i.row_bytes as usize * i.rows as usize;
            let rows = if three_d { i.bytes.get(..) } else { i.bytes.get(slice as usize * slice_bytes..) };
            let put = rows.map(|rows| layout.tile(&mut tiled, level, slice, rows, i.row_bytes as usize, slice_bytes));
            if !matches!(put, Some(Ok(()))) {
                premise(NOT_READ, || {
                    format!("the memory of loaded handle {handle:#x} asked for: level {level} of slice {slice} is not put back by its layout ({put:?})")
                });
                return None;
            }
        }
    }
    tiled.truncate(len);
    Some(tiled)
}

/// A level's subresources, one per slice, and their footprints packed in a
/// read-back buffer of `total` bytes; the rows of each depth slice of a
/// subresource and the bytes of a row with no padding; the level's size.
struct Plan {
    parts: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
    total: u64,
    rows: u32,
    row_bytes: u32,
    width: u32,
    height: u32,
    depth: u32,
}

impl Plan {
    fn image(&self, bytes: Vec<u8>) -> CpuImage {
        CpuImage {
            bytes: bytes.into(),
            width: self.width,
            height: self.height,
            depth: self.depth,
            row_bytes: self.row_bytes,
            rows: self.rows,
        }
    }
}

/// The [`Plan`] of title level `level` of `hosted` (of `shape`).
fn plan(shape: &Shape, hosted: &Hosted, level: u32) -> Option<Plan> {
    let host = crate::host::host()?;
    let d = hosted.desc();
    let three_d = d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    let slices = if three_d { 1 } else { u32::from(d.DepthOrArraySize).max(1) };
    let (base, _) = shape.levels();
    let mut parts = Vec::with_capacity(slices as usize);
    let (mut total, mut rows, mut row_bytes) = (0u64, 0u32, 0u64);
    for slice in 0..slices {
        let sub = subresource(shape, hosted, level, slice)?;
        let mut f = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut bytes = 0u64;
        total = total.next_multiple_of(PLACEMENT);
        // SAFETY: outputs for one subresource.
        unsafe {
            host.device.GetCopyableFootprints(d, sub, 1, total, Some(&mut f), Some(&mut rows), Some(&mut row_bytes), Some(&mut bytes));
        }
        if bytes == u64::MAX || bytes == 0 {
            return None;
        }
        total += bytes;
        parts.push((sub, f));
    }
    let host_level = level.checked_sub(base)?;
    let depth = if three_d { (u32::from(d.DepthOrArraySize) >> host_level).max(1) } else { slices };
    Some(Plan {
        parts,
        total,
        rows,
        row_bytes: u32::try_from(row_bytes).ok()?,
        width: u32::try_from((d.Width >> host_level).max(1)).ok()?,
        height: (d.Height >> host_level).max(1),
        depth,
    })
}

/// Substitute the detiler's offsets and pitches without changing slice order.
fn upload_footprints(
    parts: &mut [(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)],
    copies: &[(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)],
) -> Result<(), u32> {
    for (sub, footprint) in parts {
        *footprint = copies.iter().find(|c| c.0 == *sub).ok_or(*sub)?.1;
    }
    Ok(())
}

/// Packs unsent rows directly from the write-combined upload mapping.
///
/// # Safety
/// `base` holds every footprint in `parts`, the rows are immutable for the
/// duration of the read, and the upload producer's writes are ordered before
/// this call.
unsafe fn tight_upload(
    base: *const u8,
    parts: &[(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)],
    rows: u32,
    row_bytes: u32,
) -> Vec<u8> {
    #[cfg(target_arch = "x86_64")]
    if row_bytes >= 32
        && std::arch::is_x86_feature_detected!("avx2")
        && parts.iter().all(|(_, f)| {
            base.wrapping_add(f.Offset as usize).addr().is_multiple_of(32)
                && f.Footprint.RowPitch.is_multiple_of(32)
        })
    {
        // SAFETY: AVX2 is available and every row starts on a 32-byte boundary.
        return unsafe { tight_upload_avx2(base, parts, rows, row_bytes) };
    }
    // SAFETY: the caller guarantees every footprint is mapped and immutable.
    unsafe { tight(base, parts, rows, row_bytes) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn tight_upload_avx2(
    base: *const u8,
    parts: &[(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)],
    rows: u32,
    row_bytes: u32,
) -> Vec<u8> {
    use std::arch::x86_64::{_mm_mfence, _mm256_storeu_si256, _mm256_stream_load_si256};

    let (rows, row_bytes) = (rows as usize, row_bytes as usize);
    let capacity = parts
        .iter()
        .map(|(_, f)| f.Footprint.Depth as usize * rows * row_bytes)
        .sum();
    let mut out = Vec::with_capacity(capacity);

    // SAFETY: the MIPS lock hand-off orders the producer's writes; MFENCE
    // drains pending write-combined stores before MOVNTDQA reads them.
    // Each aligned vector stays within its row; the scalar tail completes it.
    unsafe {
        _mm_mfence();
        for (_, f) in parts {
            let pitch = f.Footprint.RowPitch as usize;
            for row in 0..f.Footprint.Depth as usize * rows {
                let src = base.add(f.Offset as usize + row * pitch);
                let end = row_bytes - row_bytes % 32;
                let dst = out.spare_capacity_mut().as_mut_ptr().cast::<u8>();
                for at in (0..end).step_by(32) {
                    _mm256_storeu_si256(
                        dst.add(at).cast(),
                        _mm256_stream_load_si256(src.add(at).cast()),
                    );
                }
                std::ptr::copy_nonoverlapping(src.add(end), dst.add(end), row_bytes - end);
                out.set_len(out.len() + row_bytes);
            }
        }
        _mm_mfence();
    }
    out
}

/// The pieces `parts` (footprints from `base`) as one plain image: per
/// piece, per depth slice, `rows` rows of `row_bytes`.
///
/// # Safety
/// `base` holds every footprint.
unsafe fn tight(base: *const u8, parts: &[(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)], rows: u32, row_bytes: u32) -> Vec<u8> {
    let (rows, row_bytes) = (rows as usize, row_bytes as usize);
    let mut out = Vec::with_capacity(parts.iter().map(|(_, f)| f.Footprint.Depth as usize * rows * row_bytes).sum());
    for (_, f) in parts {
        let pitch = f.Footprint.RowPitch as usize;
        for row in 0..f.Footprint.Depth as usize * rows {
            // SAFETY: the caller's.
            let from = unsafe { std::slice::from_raw_parts(base.add(f.Offset as usize + row * pitch), row_bytes) };
            out.extend_from_slice(from);
        }
    }
    out
}

#[cfg(test)]
mod upload_row_tests {
    use super::*;

    #[test]
    fn upload_rows_keep_slice_order_and_exclude_padding() {
        #[repr(align(32))]
        struct Mapped([u8; 512]);
        let mapped = Mapped(std::array::from_fn(|i| (i ^ (i >> 4)) as u8));
        for (offset, pitch) in [(32, 96), (33, 96), (32, 97)] {
            let footprint = |at| D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: at as u64,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    RowPitch: pitch as u32,
                    Depth: 2,
                    ..Default::default()
                },
                ..Default::default()
            };
            let parts = [(5, footprint(256 + offset)), (1, footprint(offset))];
            for width in [31, 32, 49, 64, 81] {
                // SAFETY: both footprints hold two rows wholly inside the mapping.
                let got = unsafe { tight_upload(mapped.0.as_ptr(), &parts, 1, width) };
                let expected: Vec<_> = [
                    256 + offset,
                    256 + offset + pitch,
                    offset,
                    offset + pitch,
                ]
                .into_iter()
                .flat_map(|at| {
                    let at = at as usize;
                    mapped.0[at..at + width as usize].iter().copied()
                })
                .collect();
                assert_eq!(
                    got,
                    expected,
                    "offset={offset}, pitch={pitch}, width={width}"
                );

                #[cfg(target_arch = "x86_64")]
                if offset == 32
                    && pitch == 96
                    && width == 81
                    && std::arch::is_x86_feature_detected!("avx2")
                {
                    // SAFETY: the CPU supports AVX2 and the mapped rows are 32-byte aligned.
                    let avx2 = unsafe { tight_upload_avx2(mapped.0.as_ptr(), &parts, 1, width) };
                    assert_eq!(avx2, expected);
                }
            }
        }
    }
}

#[cfg(test)]
mod upload_image_tests {
    use super::*;

    #[test]
    fn unsent_image_uses_upload_footprints_in_level_order() {
        let footprint = |offset, pitch| D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: offset,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { RowPitch: pitch, Depth: 1, ..Default::default() },
        };
        let mut level = [(2, footprint(0, 2)), (6, footprint(4, 2))];
        let copies = [(6, footprint(0, 3)), (2, footprint(8, 4))];
        upload_footprints(&mut level, &copies).unwrap();

        let mapped = [21, 22, 0, 23, 24, 0, 0, 0, 11, 12, 0, 0, 13, 14];
        // SAFETY: both remapped footprints are within `mapped`.
        let image = unsafe { tight(mapped.as_ptr(), &level, 2, 2) };
        assert_eq!(image, [11, 12, 13, 14, 21, 22, 23, 24]);
        assert_eq!(upload_footprints(&mut level, &copies[..1]), Err(2));
    }
}

/// At the end of a place on this thread (`crate::streamed::placed`, with
/// the place's chunks, title addresses and bytes): the 4 KiB pages of the
/// streaming arena that lie wholly inside the ranges of the loaded
/// textures handed out on this thread since its last place, ranges that
/// touch taken as one, sorted and apart. A range is taken only while its
/// handle lives and when it lies inside one of the chunks and the arena;
/// the thread's notes go here whatever they were.
pub(crate) fn placed_pages(chunks: &[(usize, usize)]) -> Vec<(usize, usize)> {
    const SMALL: usize = 4096;
    let notes = NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    if notes.is_empty() {
        return Vec::new();
    }
    let live: Vec<bool> = with_mips(|m| notes.iter().map(|&(h, ..)| record(m, h).is_ok_and(|r| r.loaded.is_some())).collect());
    let mut ranges = Vec::with_capacity(notes.len());
    for (&(_, at, len), live) in notes.iter().zip(live) {
        if !crate::pager::in_arena(at, len.max(1)) {
            add(OUTSIDE_ARENA, 1);
            add(OUTSIDE_BYTES, len as u64);
            continue;
        }
        if !live || !chunks.iter().any(|&(c, n)| at >= c && at + len <= c + n) {
            add(NOTES_UNUSED, 1);
            continue;
        }
        ranges.push((at, at + len));
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let noted: usize = merged.iter().map(|&(a, b)| b - a).sum();
    let pages: Vec<(usize, usize)> = merged
        .into_iter()
        .filter_map(|(a, b)| {
            let (a, b) = (a.next_multiple_of(SMALL), b / SMALL * SMALL);
            (a < b).then_some((a, b))
        })
        .collect();
    let given: usize = pages.iter().map(|&(a, b)| b - a).sum();
    add(SHARED_BYTES, (noted - given) as u64);
    pages
}

/// Bytes of loaded textures' pages given up since the start ([`given_up`]),
/// in every build.
static GIVEN_UP: AtomicU64 = AtomicU64::new(0);

/// The pages [`placed_pages`] gave were given up to the system: `discarded`
/// bytes by `DiscardVirtualMemory`, `reset` by `MEM_RESET`, `refused` by
/// neither (said once).
pub(crate) fn given_up(discarded: u64, reset: u64, refused: u64) {
    GIVEN_UP.fetch_add(discarded + reset, Relaxed);
    add(DISCARDED_BYTES, discarded);
    add(RESET_BYTES, reset);
    if refused > 0 {
        premise(NOT_GIVEN, || format!("{refused:#x} bytes of loaded textures' pages the system would not take back"));
    }
}

/// [`GIVEN_UP`].
pub(crate) fn given_up_bytes() -> u64 {
    GIVEN_UP.load(Relaxed)
}

/// The premises ([`premise`]): a handle not known (not of a handle's
/// shape, or never handed out); used after its release; a view or object
/// of another description than the handle's; bytes landing past a
/// buffer, at a handle, or twice in a buffer (requests that overlap); a
/// buffer never completed; a level's place in the layout disagreeing with a read
/// or a loaded texture's bytes; a read or issue with no change open; a
/// handle of one kind used as the other; an object at a loaded handle in a
/// layout that writes; a loaded handle's object mapped; a texture view or
/// object in the streaming arena; a CPU reader's texture with an object; a
/// level not read back; pages the system would not take back; of the kept
/// textures (module comment): a mip texture with no name; a name found
/// with another description; a read of a change answered from the store; a
/// piece detiled again that differs from what filled the found texture; no
/// budget reported for the card.
const UNKNOWN: usize = 0;
const STALE: usize = 1;
const OTHER_DESC: usize = 2;
const OUTSIDE: usize = 3;
const UNLANDED: usize = 4;
const PLACE: usize = 5;
const NO_CHANGE: usize = 6;
const OTHER_KIND: usize = 7;
const LAYOUT: usize = 8;
const MAPPED: usize = 9;
const ARENA: usize = 10;
const READ_OBJECT: usize = 11;
const NOT_READ: usize = 12;
const NOT_GIVEN: usize = 13;
const KEPT_UNNAMED: usize = 14;
const KEPT_OTHER_DESC: usize = 15;
const KEPT_READ: usize = 16;
const KEPT_DIFFERENT: usize = 17;
const KEPT_NO_BUDGET: usize = 18;
const PREMISES: usize = 19;
const PREMISE_NAMES: [&str; PREMISES] = [
    "a handle not known",
    "a handle used after its release",
    "a view or an object of another description than the handle's",
    "bytes landing past a transient buffer, at a handle, or twice in a buffer",
    "a buffer never completed (a view of levels whose reads have not landed, a release with reads to land, a failed read)",
    "a level's place in the layout disagreeing with a read's or a loaded texture's bytes or size",
    "a read or an issue with no change open",
    "a handle of one kind used as the other (a mip handle's call with a loaded handle, or the reverse)",
    "a resource object at a loaded handle asked for in a layout that writes",
    "a loaded handle's resource object mapped",
    "a texture view or object in a resource's chunk of the streaming arena (must be none: loaded textures are at their handles)",
    "a CPU reader's loaded texture with a resource object (its state is the title's lists')",
    "a loaded texture's level not read back",
    "loaded textures' pages the system would not take back",
    "a mip texture with no name (no file record for its texinfo, or the texinfo before its file's table): never kept",
    "a name found in the store with another description than the change's (the name does not name one texture)",
    "a read made for a change answered from the store",
    "a piece of a found texture detiled again differs from what filled it (LARP_KEPT_CHECK; expected 0)",
    "no budget reported for the card's memory (nothing is kept)",
];
/// Since the start, in every build.
static WRONG: [AtomicU64; PREMISES] = [const { AtomicU64::new(0) }; PREMISES];

/// A premise of the design found wrong: counted, said once per kind (with
/// `what`), in every build.
fn premise(kind: usize, what: impl FnOnce() -> String) {
    if WRONG[kind].fetch_add(1, Relaxed) == 0 {
        tracing::warn!(
            "mip handles: a premise is wrong: {}: {} (said once; counted in the line \"mip handles: premises\")",
            PREMISE_NAMES[kind],
            what()
        );
    }
}

// Per-frame counts (diagnostics builds).
const HANDED_WHOLE: usize = 0;
const HANDED_IN_PLACE: usize = 1;
const GROWN: usize = 2;
const SHRUNK: usize = 3;
const RELEASED: usize = 4;
const READS: usize = 5;
const READ_BYTES: usize = 6;
const DETILED_BYTES: usize = 7;
const CARD_COPIES: usize = 8;
#[cfg(feature = "diagnostics")]
const CARD_BYTES: usize = 9;
const VIEWS: usize = 10;
const VIEWS_DEVICE: usize = 11;
const EXCHANGED: usize = 12;
const SLOTS_REMADE: usize = 13;
const OBJECTS_ASKED: usize = 14;
const NO_UPLOAD: usize = 15;
const NOT_DETILED: usize = 16;
const LOADED_HANDED: usize = 17;
const LOADED_RELEASED: usize = 18;
const LOADED_BYTES: usize = 19;
const UNNAMED: usize = 20;
const OBJECTS_MADE: usize = 21;
const IMAGES_UPLOAD: usize = 22;
const IMAGES_CARD: usize = 23;
const WAIT_US: usize = 24;
const DISCARDED_BYTES: usize = 25;
const RESET_BYTES: usize = 26;
const SHARED_BYTES: usize = 27;
const OUTSIDE_ARENA: usize = 28;
const OUTSIDE_BYTES: usize = 29;
const NOTES_UNUSED: usize = 30;
const FROM_SHOWN: usize = 31;
const FROM_KEPT: usize = 32;
const NOT_FOUND: usize = 33;
const READS_SAVED: usize = 34;
const READ_BYTES_SAVED: usize = 35;
const KEPT_ENTERED: usize = 36;
const DROPPED: usize = 37;
const DROPPED_BYTES: usize = 38;
const SUPERSEDED: usize = 39;
const NOT_INDEXED: usize = 40;
const CHECK_COMPARED: usize = 41;
const CHECK_DIFFERENT: usize = 42;
const CHECK_UNCOMPARED: usize = 43;
const EARLY_MADE: usize = 44;
const EARLY_NOT_MADE: usize = 45;
const EARLY_ALREADY: usize = 46;
const EARLY_UNHELD: usize = 47;
const EARLY_HELD_BACK: usize = 48;
const EARLY_FULL: usize = 49;
const EARLY_NO_THREAD: usize = 50;
const EARLY_PANICKED: usize = 51;
const EARLY_HELD_BYTES: usize = 52;
const FROM_DERIVED: usize = 53;
const COUNTS: usize = 54;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

#[inline]
fn add(i: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    FRAME[i].fetch_add(n, Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (i, n, &FRAME);
}

/// The drain made `n` slots showing a handle again (`Host::texture_send`).
pub(crate) fn remade(n: u64) {
    add(SLOTS_REMADE, n);
}

/// The periodic line, beside the allocator's (`crate::host`): in a
/// diagnostics build the handles' counts per frame; in every build the
/// premises found wrong since the start, when one of the counts moved since
/// the line last said them.
pub(crate) fn line(frames: f64) {
    #[cfg(feature = "diagnostics")]
    {
        let c: [f64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed) as f64 / frames);
        let mb = |i: usize| c[i] / 1e6;
        if c.iter().any(|&n| n > 0.0) {
            let (live, buffers) = with_mips(|m| (m.slots.iter().filter(|s| s.record.is_some()).count(), m.buffers.len()));
            tracing::debug!(
                "mip handles per frame: handed out {:.2} whole, {:.2} in place; level sets grown {:.2}, shrunk {:.2}; \
                 released {:.2}; reads into transient buffers {:.2}, {:.2} MB; detiled {:.2} MB (reads with no upload \
                 memory {:.2}, slices not detiled {:.2}); card copies {:.1} subresources, {:.2} MB; views of handles \
                 {:.1}, through device 0x230 {:.2}; textures exchanged {:.2}, slots made again {:.1}; resource \
                 objects asked for at a handle {:.2}; now {live} handles, {buffers} buffers waiting for bytes",
                c[HANDED_WHOLE],
                c[HANDED_IN_PLACE],
                c[GROWN],
                c[SHRUNK],
                c[RELEASED],
                c[READS],
                mb(READ_BYTES),
                mb(DETILED_BYTES),
                c[NO_UPLOAD],
                c[NOT_DETILED],
                c[CARD_COPIES],
                mb(CARD_BYTES),
                c[VIEWS],
                c[VIEWS_DEVICE],
                c[EXCHANGED],
                c[SLOTS_REMADE],
                c[OBJECTS_ASKED],
            );
            let images = c[IMAGES_CARD].max(f64::MIN_POSITIVE);
            tracing::debug!(
                "loaded handles per frame: handed out {:.2}, released {:.2} ({:.2} named by nothing when made); detiled at the place {:.2} MB; resource objects made at a handle {:.2}; level images from upload memory {:.2}, read back from the card {:.2} (waited {:.3} ms each); pages given up {:.3} MB (discarded {:.3}, reset {:.3}); texture bytes on shared pages {:.3} MB; textures outside the arena {:.2} ({:.3} MB); noted textures not taken (released, or outside the place's chunks) {:.2}",
                c[LOADED_HANDED],
                c[LOADED_RELEASED],
                c[UNNAMED],
                mb(LOADED_BYTES),
                c[OBJECTS_MADE],
                c[IMAGES_UPLOAD],
                c[IMAGES_CARD],
                c[WAIT_US] / 1e3 / images,
                mb(DISCARDED_BYTES) + mb(RESET_BYTES),
                mb(DISCARDED_BYTES),
                mb(RESET_BYTES),
                mb(SHARED_BYTES),
                c[OUTSIDE_ARENA],
                mb(OUTSIDE_BYTES),
                c[NOTES_UNUSED],
            );
        }
        let [waits, wait_ns, wait_most_ns] = crate::texevents::early_waits();
        if (EARLY_MADE..=EARLY_HELD_BYTES).any(|i| c[i] > 0.0) || waits > 0 {
            let u = crate::texevents::early_undrained();
            tracing::debug!(
                "mip handles' textures made early per frame: made {:.2}, the host had no memory for {:.2} (left to the \
                 drain), made already {:.2}, held by nothing {:.2}; not made early: {EARLY_MOST} made early waiting \
                 for their drain {:.2}, {} MB of them {:.2}, the queue full {:.2}, no thread {:.2}; panics {:.2}; made \
                 early and not drained now {} ({:.1} MB), at most {} and {:.1} MB; drains that waited for one being \
                 made early {:.3} ({waits} in all, {:.1} us each, at most {:.1} us)",
                c[EARLY_MADE],
                c[EARLY_NOT_MADE],
                c[EARLY_ALREADY],
                c[EARLY_UNHELD],
                c[EARLY_HELD_BACK],
                early_bytes_most() >> 20,
                c[EARLY_HELD_BYTES],
                c[EARLY_FULL],
                c[EARLY_NO_THREAD],
                c[EARLY_PANICKED],
                u.count,
                u.bytes as f64 / 1048576.0,
                u.count_most,
                u.bytes_most as f64 / 1048576.0,
                waits as f64 / frames,
                wait_ns as f64 / 1e3 / waits.max(1) as f64,
                wait_most_ns as f64 / 1e3,
            );
        }
        let (kept, kept_bytes, stored) = with_mips(|m| (m.store.kept.len(), m.store.kept_bytes, m.store.by_name.len()));
        let found = [FROM_SHOWN, FROM_KEPT, FROM_DERIVED, NOT_FOUND, KEPT_ENTERED, DROPPED, CHECK_COMPARED, CHECK_UNCOMPARED];
        if kept > 0 || found.iter().any(|&i| c[i] > 0.0) {
            let card = crate::cardmem::figures().map_or("not reported".to_owned(), |f| {
                let heaps = crate::texheap::bytes().map_or(String::new(), |[heaps, taken]| {
                    format!(
                        "; the host textures' heaps: {} MB, {} MB of them free ({} MB asked free by the budget now)",
                        heaps >> 20,
                        heaps.saturating_sub(taken) >> 20,
                        (f.used + f.reserve()).saturating_sub(f.target()) >> 20
                    )
                });
                format!(
                    "{} MB in use against a target of {} MB (a budget of {} MB, the reserve {} MB){heaps}",
                    f.used >> 20,
                    f.target() >> 20,
                    f.budget >> 20,
                    f.reserve() >> 20
                )
            });
            tracing::debug!(
                "kept mip textures per frame: changes answered from a shown texture {:.2}, from a kept one {:.2}, \
                 derived on GPU {:.2}, not found {:.2}; reads not made {:.2}, {:.2} MB; textures kept {:.2}, dropped \
                 for the limit {:.2} ({:.2} MB), kept ones replaced by a new texture of their name {:.2}, new textures \
                 of a name shown elsewhere (not indexed) {:.2}; the check: pieces compared {:.1}, different {:.2} \
                 (expected 0), with nothing to compare {:.1}; now {kept} kept textures, {:.1} MB, {} shown; the card: \
                 {card}",
                c[FROM_SHOWN],
                c[FROM_KEPT],
                c[FROM_DERIVED],
                c[NOT_FOUND],
                c[READS_SAVED],
                mb(READ_BYTES_SAVED),
                c[KEPT_ENTERED],
                c[DROPPED],
                mb(DROPPED_BYTES),
                c[SUPERSEDED],
                c[NOT_INDEXED],
                c[CHECK_COMPARED],
                c[CHECK_DIFFERENT],
                c[CHECK_UNCOMPARED],
                kept_bytes as f64 / 1e6,
                stored - kept,
            );
        }
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = frames;
    // Said when a count moved since the line last said them: the counts
    // only rise, so their sum tells.
    static SAID: AtomicU64 = AtomicU64::new(0);
    let wrong: [u64; PREMISES] = std::array::from_fn(|i| WRONG[i].load(Relaxed));
    let sum: u64 = wrong.iter().sum();
    if sum != SAID.swap(sum, Relaxed) {
        let all: Vec<String> =
            wrong.iter().zip(PREMISE_NAMES).filter(|(n, _)| **n > 0).map(|(n, name)| format!("{name} {n}")).collect();
        tracing::warn!("mip handles: premises found wrong since the start (each said once): {}", all.join("; "));
    }
}

#[cfg(test)]
mod round3_tests {
    use super::*;

    #[test]
    fn packer_respects_vram_headroom_gate() {
        // 11.1 GiB budget -> target ~10.4 GiB (~10,656 MiB).
        let budget = 11_366 << 20;
        let comfortable = crate::cardmem::Figures { budget, system: budget, used: 9_000 << 20 };
        let near = crate::cardmem::Figures { budget, system: budget, used: 10_500 << 20 };
        let over = crate::cardmem::Figures { budget, system: budget, used: 10_800 << 20 };

        // Comfortably below target (`used + 512 MiB < target`): silent up to 384 MiB free,
        // 8 MiB above 384 MiB.
        assert_eq!(packer_budget(300 << 20, Some(comfortable)), 0);
        assert_eq!(packer_budget(384 << 20, Some(comfortable)), 0);
        assert_eq!(packer_budget(385 << 20, Some(comfortable)), 8 << 20);

        // Within 512 MiB of target: silent up to 256 MiB free, 8 MiB above 256 MiB.
        assert_eq!(packer_budget(256 << 20, Some(near)), 0);
        assert_eq!(packer_budget(257 << 20, Some(near)), 8 << 20);
        assert_eq!(packer_budget(400 << 20, Some(near)), 8 << 20);

        // At or above target: silent up to 192 MiB, 8 MiB above 192 MiB, 12 MiB above 384 MiB.
        assert_eq!(packer_budget(192 << 20, Some(over)), 0);
        assert_eq!(packer_budget(200 << 20, Some(over)), 8 << 20);
        assert_eq!(packer_budget(384 << 20, Some(over)), 8 << 20);
        assert_eq!(packer_budget(385 << 20, Some(over)), 12 << 20);

        // No DXGI figures yet: fallback (> 256 MiB -> 8 MiB).
        assert_eq!(packer_budget(256 << 20, None), 0);
        assert_eq!(packer_budget(257 << 20, None), 8 << 20);

        // Sleep cadence scales down to 750 ms only when fragmented free space exceeds 512 MiB.
        assert_eq!(packer_sleep_ms(512 << 20), 1_000);
        assert_eq!(packer_sleep_ms(513 << 20), 750);
    }

    #[test]
    fn memory_pool_recycles_and_trims_under_cap() {
        let mut pool = MemoryPool::new();
        let a = Vec::<std::mem::MaybeUninit<u8>>::with_capacity(2 << 20);
        let b = Vec::<std::mem::MaybeUninit<u8>>::with_capacity(4 << 20);
        assert!(pool.put(a, 1_000).is_empty());
        assert!(pool.put(b, 2_000).is_empty());
        assert_eq!(pool.bytes, 6 << 20);

        // Best-fit reuse avoids handing a 4 MiB buffer to a tiny 64 KiB read.
        assert!(pool.take(64 << 10).is_none());
        let reused = pool.take(1_500_000).expect("2 MiB buffer fits 1.5 MB");
        assert_eq!(reused.capacity(), 2 << 20);
        assert_eq!(pool.bytes, 4 << 20);
        assert!(pool.put(reused, 6_000).is_empty());

        // Idle trim drops only buffers idle >= MEMORY_POOL_IDLE_MS.
        let evicted = pool.trim(2_000 + MEMORY_POOL_IDLE_MS);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].capacity(), 4 << 20);
        assert_eq!(pool.bytes, 2 << 20);

        // Pool enforces MEMORY_POOL_MAX_BYTES (192 MiB) cap by evicting oldest buffers.
        for i in 0..8u64 {
            let big = Vec::<std::mem::MaybeUninit<u8>>::with_capacity(32 << 20);
            let _ = pool.put(big, 10_000 + i * 100);
            assert!(pool.bytes <= MEMORY_POOL_MAX_BYTES);
        }

        // Uninitialized Memory::pooled buffer accepts full write and reads back exact bytes.
        let mem = Memory::pooled(4096);
        assert_eq!(mem.len, 4096);
        assert!(mem.cap >= 4096);
        // SAFETY: `mem.at` points to `mem.len` writable bytes; every byte is written before `bytes()`.
        unsafe {
            for i in 0..mem.len {
                mem.at.add(i).write((i as u8).wrapping_mul(37).wrapping_add(11));
            }
            let slice = mem.bytes();
            assert_eq!(slice.len(), 4096);
            assert_eq!(slice[0], 11);
            assert_eq!(slice[4095], (4095usize as u8).wrapping_mul(37).wrapping_add(11));
        }
    }

    #[test]
    fn burst_workers_leave_capacity_for_gameplay_and_the_drain() {
        assert_eq!(burst_workers(1), 0);
        assert_eq!(burst_workers(2), 0);
        assert_eq!(burst_workers(4), 1);
        assert_eq!(burst_workers(6), 2);
        assert_eq!(burst_workers(12), 3);
        assert_eq!(burst_workers(64), 3);
    }
}

#[cfg(test)]
mod round4_tests {
    use super::*;

    #[test]
    fn tail_mip_derivation_probes_closest_levels_and_maps_subresources() {
        assert_eq!(&finer_levels(0).0[..finer_levels(0).1], &[]);
        assert_eq!(&finer_levels(1).0[..finer_levels(1).1], &[0]);
        assert_eq!(&finer_levels(2).0[..finer_levels(2).1], &[1, 0]);
        assert_eq!(&finer_levels(3).0[..finer_levels(3).1], &[2, 1, 0]);
        assert_eq!(&finer_levels(4).0[..finer_levels(4).1], &[3, 2, 1, 0]);
        // Deep drops probe the 3 closest finer levels plus full-res level 0 (<= 4 lookups).
        assert_eq!(&finer_levels(6).0[..finer_levels(6).1], &[5, 4, 3, 0]);
        assert_eq!(&finer_levels(10).0[..finer_levels(10).1], &[9, 8, 7, 0]);

        // 2D 10-mip texture derived from finer f=0 (base=0, mips=10) to first=2 (base=2, mips=8).
        let pairs_2d: Vec<(u32, u32)> = (2..10)
            .map(|lvl| (subresource_of(0, 0, 10, 1, lvl, 0).unwrap(), subresource_of(2, 2, 8, 1, lvl, 0).unwrap()))
            .collect();
        assert_eq!(pairs_2d, vec![(2, 0), (3, 1), (4, 2), (5, 3), (6, 4), (7, 5), (8, 6), (9, 7)]);

        // 6-slice cube/array texture derived from f=1 (base=1, mips=9) to first=3 (base=3, mips=7).
        for slice in 0..6 {
            for lvl in 3..10 {
                let from = subresource_of(1, 1, 9, 6, lvl, slice).unwrap();
                let to = subresource_of(3, 3, 7, 6, lvl, slice).unwrap();
                assert_eq!(from, slice * 9 + (lvl - 1));
                assert_eq!(to, slice * 7 + (lvl - 3));
            }
        }
        // Unaligned-block fallback (dst base=0, held=8, mips=10) rejects levels < held.
        assert_eq!(subresource_of(0, 8, 10, 1, 7, 0), None);
        assert_eq!(subresource_of(0, 8, 10, 1, 8, 0), Some(8));
        assert_eq!(subresource_of(0, 8, 10, 1, 9, 0), Some(9));
    }

    #[test]
    fn take_paced_drains_urgent_immediately_and_paces_deferrable() {
        let mb = 1u64 << 20;
        let items = vec![
            // Group 0: strictly urgent loaded handle (H1, tex 101)
            PaceItem { target: 101, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 4 * mb },
            PaceItem { target: 101, copy_from: None, shows_handle: Some(1), urgent: true, gpu_priority: false, bytes: 0 },
            // Group 1: deferrable streamed mip (H2, tex 102, 6 MiB)
            PaceItem { target: 102, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 6 * mb },
            PaceItem { target: 102, copy_from: None, shows_handle: Some(2), urgent: false, gpu_priority: false, bytes: 0 },
            // Group 2: deferrable streamed mip (H3, tex 103, 6 MiB)
            PaceItem { target: 103, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 6 * mb },
            PaceItem { target: 103, copy_from: None, shows_handle: Some(3), urgent: false, gpu_priority: false, bytes: 0 },
            // Group 3: GpuUpload change on H4 (tex 104, 2 MiB) -> prioritized ahead of CPU uploads within budget!
            PaceItem { target: 104, copy_from: None, shows_handle: None, urgent: false, gpu_priority: true, bytes: 2 * mb },
            PaceItem { target: 104, copy_from: None, shows_handle: Some(4), urgent: false, gpu_priority: false, bytes: 0 },
            // Orphan incomplete Upload (tex 105, no Shows yet) -> strictly urgent!
            PaceItem { target: 105, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 1 * mb },
        ];
        // Budget 0: only strictly urgent groups (loaded H1, orphan) drain; deferrable & GpuUpload stay deferred.
        let (mask0, rem0) = select_paced(&items, 0, 0);
        assert_eq!(mask0, vec![true, true, false, false, false, false, false, false, true]);
        assert_eq!(rem0, 3);

        // Budget (4 changes, 8 MiB): GpuUpload H4 (2 MiB) takes priority first, then Group 1 (6 MiB, total 8 MiB) fits,
        // Group 2 (+6 = 14 MiB > 8 MiB) defers.
        let (mask1, rem1) = select_paced(&items, 4, 8 * mb);
        assert_eq!(mask1, vec![true, true, true, true, false, false, true, true, true]);
        assert_eq!(rem1, 1);

        // Tight budget (4 changes, 2 MiB): GpuUpload H4 (2 MiB) drains first; CPU Groups 1 & 2 (6 MiB each) defer!
        let (mask2, rem2) = select_paced(&items, 4, 2 * mb);
        assert_eq!(mask2, vec![true, true, false, false, false, false, true, true, true]);
        assert_eq!(rem2, 2);

        // Oversized single deferrable change (no GpuUpload): still makes forward progress when budget > 0.
        let single_big = vec![
            PaceItem { target: 102, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 6 * mb },
            PaceItem { target: 102, copy_from: None, shows_handle: Some(2), urgent: false, gpu_priority: false, bytes: 0 },
        ];
        let (mask3, rem3) = select_paced(&single_big, 4, 2 * mb);
        assert_eq!(mask3, vec![true, true]);
        assert_eq!(rem3, 0);
    }

    #[test]
    fn take_paced_preserves_fifo_copy_dependencies_and_change_boundaries() {
        let mb = 1u64 << 20;
        // Interleaved multi-buffer Upload for B (Change 2 on H1) arrives BEFORE Change 1 (A on H1),
        // followed by Copy(A -> B) + Shows(H1, B), plus a derived Copy(B -> C) on H2.
        let items = vec![
            PaceItem { target: 202, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 2 * mb }, // Upload(B)
            PaceItem { target: 201, copy_from: Some(200), shows_handle: None, urgent: false, gpu_priority: false, bytes: 4 * mb }, // Copy(Old->A)
            PaceItem { target: 201, copy_from: None, shows_handle: Some(10), urgent: false, gpu_priority: false, bytes: 0 }, // Shows(H1, A)
            PaceItem { target: 202, copy_from: Some(201), shows_handle: None, urgent: false, gpu_priority: false, bytes: 2 * mb }, // Copy(A->B)
            PaceItem { target: 202, copy_from: None, shows_handle: Some(10), urgent: false, gpu_priority: false, bytes: 0 }, // Shows(H1, B)
            PaceItem { target: 203, copy_from: Some(202), shows_handle: None, urgent: false, gpu_priority: false, bytes: 1 * mb }, // Copy(B->C)
            PaceItem { target: 203, copy_from: None, shows_handle: Some(11), urgent: false, gpu_priority: false, bytes: 0 }, // Shows(H2, C)
        ];
        // Cap 1 change: takes ALL of A (indices 1, 2) and defers ALL of B (0, 3, 4) and dependent C (5, 6)!
        let (mask, rem) = select_paced(&items, 1, 16 * mb);
        assert_eq!(mask, vec![false, true, true, false, false, false, false]);
        assert_eq!(rem, 2);

        // Reverse urgency propagation: if H2's C is strictly urgent, A and B must pull in too!
        let mut items_urgent = items.clone();
        items_urgent[6].urgent = true;
        let (mask_u, rem_u) = select_paced(&items_urgent, 0, 0);
        assert_eq!(mask_u, vec![true; 7]);
        assert_eq!(rem_u, 0);

        // GpuUpload priority respects transitive dependencies: if B has GpuUpload, it pulls in A together
        // (costing 2 changes, 8 MiB) rather than draining B ahead of A!
        let mut items_gpu = items.clone();
        items_gpu[0].gpu_priority = true;
        // Budget 2 changes / 10 MiB -> pulls A + B (indices 0..=4), defers C (5, 6).
        let (mask_g, rem_g) = select_paced(&items_gpu, 2, 10 * mb);
        assert_eq!(mask_g, vec![true, true, true, true, true, false, false]);
        assert_eq!(rem_g, 1);

        // Transitive dependency: if A (H1) is deferred because budget=0, later reshow of A on urgent H3 pulls A in.
        let reshow_items = vec![
            PaceItem { target: 301, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 4 * mb },
            PaceItem { target: 301, copy_from: None, shows_handle: Some(20), urgent: false, gpu_priority: false, bytes: 0 },
            PaceItem { target: 301, copy_from: None, shows_handle: Some(21), urgent: true, gpu_priority: false, bytes: 0 },
        ];
        let (mask_r, rem_r) = select_paced(&reshow_items, 0, 0);
        assert_eq!(mask_r, vec![true, true, true]);
        assert_eq!(rem_r, 0);
    }

    #[test]
    fn unemptiable_heaps_are_skipped_and_sparse_thresholds_relaxed() {
        let mb = 1u64 << 20;
        // Heap 1: 6 MiB movable + 4 MiB kept == 10 MiB used -> emptiable.
        // Heap 2: 8 MiB movable + 1 MiB kept < 10 MiB used (pinned by 1 MiB immovable texture) -> skipped.
        // Heap 3: 0 movable + 5 MiB kept == 5 MiB used -> emptiable.
        let cands = [(1, 6 * mb, 10 * mb), (2, 8 * mb, 10 * mb)];
        let kept = [(1, 4 * mb, 10 * mb), (2, 1 * mb, 10 * mb), (3, 5 * mb, 5 * mb)];
        let ok = emptiable_heaps(&cands, &kept);
        assert!(ok.contains(&1));
        assert!(!ok.contains(&2));
        assert!(ok.contains(&3));

        // Sparse threshold: <= 35% normally, <= 45% when over_target or stream_free > 384 MiB.
        assert!(is_sparse_heap(35, 100, false));
        assert!(!is_sparse_heap(36, 100, false));
        assert!(is_sparse_heap(45, 100, true));
        assert!(!is_sparse_heap(46, 100, true));
        assert!(!is_sparse_heap(0, 0, true));
    }

    #[test]
    fn packer_quiet_check_is_lock_free_and_enforces_quiet_window() {
        let busy_at = AtomicU64::new(0);
        // Never busy yet and 0 open changes -> quiet immediately.
        assert!(packer_is_quiet(0, &busy_at, 1_000, 250, 0));
        // Any open change under normal headroom (max_open = 0) -> not quiet, records busy timestamp.
        assert!(!packer_is_quiet(1, &busy_at, 5_000, 250, 0));
        // Open changes back to 0, still within 250 ms quiet window -> not quiet.
        assert!(!packer_is_quiet(0, &busy_at, 5_249, 250, 0));
        // At 250 ms after last busy -> quiet again.
        assert!(packer_is_quiet(0, &busy_at, 5_250, 250, 0));
        // Under pressure (max_open = 16): allows <= 16 open changes, pauses during > 16 burst.
        assert!(packer_is_quiet(1, &busy_at, 5_251, 250, 16));
        assert!(packer_is_quiet(16, &busy_at, 5_251, 250, 16));
        assert!(!packer_is_quiet(17, &busy_at, 5_251, 250, 16));
    }
}

#[cfg(test)]
mod round5_tests {
    use super::*;

    #[test]
    fn large_whole_and_first_residency_wave_is_paced_with_gpu_upload_priority() {
        let kb = 1u64 << 10;
        let mb = 1u64 << 20;
        // Simulate a 600-texture zone-transition wave: 590 CPU-uploaded Kind::Whole /
        // first-residency streamed mips (each 64 KiB, deferrable) + 10 late GpuUpload
        // textures (each 1 MiB) + 2 urgent loaded textures.
        let mut items = Vec::new();
        for i in 0..590u64 {
            let tex = 10_000 + i as usize;
            items.push(PaceItem { target: tex, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 64 * kb });
            items.push(PaceItem { target: tex, copy_from: None, shows_handle: Some(100 + i), urgent: false, gpu_priority: false, bytes: 0 });
        }
        for i in 0..10u64 {
            let tex = 20_000 + i as usize;
            items.push(PaceItem { target: tex, copy_from: None, shows_handle: None, urgent: false, gpu_priority: true, bytes: mb });
            items.push(PaceItem { target: tex, copy_from: None, shows_handle: Some(1_000 + i), urgent: false, gpu_priority: false, bytes: 0 });
        }
        for i in 0..2u64 {
            let tex = 30_000 + i as usize;
            items.push(PaceItem { target: tex, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 2 * mb });
            items.push(PaceItem { target: tex, copy_from: None, shows_handle: Some(2_000 + i), urgent: true, gpu_priority: false, bytes: 0 });
        }

        let (mask, remaining) = select_paced(&items, 256, 32 * mb);
        // 2 urgent loaded + 10 GpuUpload + 246 CPU streamed = 258 groups drained; 344 deferred!
        assert_eq!(remaining, 600 - 256);
        let taken_ops = mask.iter().filter(|&&t| t).count();
        assert_eq!(taken_ops, (256 + 2) * 2);
        // All 10 GpuUpload groups (indices 1180..1200) and both loaded groups (1200..1204) drained immediately.
        assert!(mask[1180..1204].iter().all(|&t| t));
        // First 246 CPU groups drained; remaining 344 CPU groups deferred cleanly.
        assert!(mask[..246 * 2].iter().all(|&t| t));
        assert!(mask[246 * 2..1180].iter().all(|&t| !t));
    }

    #[test]
    fn push_back_ops_prepends_ahead_of_existing_ops_preserving_order() {
        let mut queue = vec![10u32, 11, 12];
        prepend_vec(&mut queue, vec![1, 2, 3]);
        assert_eq!(queue, vec![1, 2, 3, 10, 11, 12]);
        prepend_vec(&mut queue, Vec::new());
        assert_eq!(queue, vec![1, 2, 3, 10, 11, 12]);
        // Empty push_back_ops is a safe no-op.
        push_back_ops(Vec::new());
    }

    #[test]
    fn sent_batch_marks_loaded_handles_under_one_lock_and_ignores_others() {
        let dummy_range = Range {
            kind: Kind::Whole,
            texinfo: 0,
            class: 0,
            desc: [0; 14],
            first: 0,
            size: 0,
            cpu_read: false,
            shifted: false,
            content: None,
        };
        let make_record = |loaded: bool| Record {
            range: dummy_range,
            key: [0; 14],
            shown: None,
            shown_name: None,
            shown_whole: false,
            shown_hashes: None,
            target: 0,
            changes: VecDeque::new(),
            next_change: 0,
            cpu_slices: BTreeMap::new(),
            cpu_image: None,
            loaded: loaded.then(|| {
                Box::new(Loading { field: true, told: true, objects: 0, row_prefix: None, unsent: None, sent: false })
            }),
        };
        let (h1, h2, h_mip) = with_mips(|m| (insert(m, make_record(true)), insert(m, make_record(true)), insert(m, make_record(false))));
        sent_batch(&[]);
        sent_batch(&[h1, h_mip, HANDLE, h2]);
        let (s1, s2, sm) = with_mips(|m| {
            (
                record(m, h1).ok().and_then(|r| r.loaded.as_ref()).is_some_and(|l| l.sent),
                record(m, h2).ok().and_then(|r| r.loaded.as_ref()).is_some_and(|l| l.sent),
                record(m, h_mip).ok().is_some_and(|r| r.loaded.is_none()),
            )
        });
        assert!(s1 && s2 && sm);
        with_mips(|m| {
            free(m, h1);
            free(m, h2);
            free(m, h_mip);
        });
    }

    #[test]
    fn multi_submit_frame_pacing_shares_single_frame_budget_without_oversize_creep() {
        let mb = 1u64 << 20;
        // 30 deferrable 2 MiB textures across multiple submits in one frame.
        let make_items = |n: usize, bytes: u64| -> Vec<PaceItem> {
            let mut items = Vec::with_capacity(n * 2);
            for i in 0..n {
                let target = 0x5000 + i * 0x10;
                items.push(PaceItem {
                    target,
                    copy_from: None,
                    shows_handle: None,
                    urgent: false,
                    gpu_priority: false,
                    bytes,
                });
                items.push(PaceItem {
                    target,
                    copy_from: None,
                    shows_handle: Some(i as u64 + 1),
                    urgent: false,
                    gpu_priority: false,
                    bytes: 0,
                });
            }
            items
        };
        let items = make_items(30, 2 * mb);
        // Submit 1 (first of frame): budget 16 MiB / 64 changes -> takes 8 textures (16 MiB).
        let (m1, rem1, c1, b1) = select_paced_usage(&items, 64, 16 * mb, true);
        assert_eq!((c1, b1, rem1), (8, 16 * mb, 22));
        // Submit 2 (same frame, remaining frame budget = 20 - 16 = 4 MiB, allow_oversize_first = false):
        // takes at most 2 more textures (4 MiB), total 20 MiB.
        let rest1: Vec<PaceItem> = items.iter().copied().zip(m1).filter(|&(_, t)| !t).map(|(it, _)| it).collect();
        let (m2, rem2, c2, b2) = select_paced_usage(&rest1, 96 - c1, 20 * mb - b1, false);
        assert_eq!((c2, b2, rem2), (2, 4 * mb, 20));
        // Submit 3 (same frame, 0 bytes remaining): takes 0 deferrable textures.
        let rest2: Vec<PaceItem> = rest1.iter().copied().zip(m2).filter(|&(_, t)| !t).map(|(it, _)| it).collect();
        let (_, rem3, c3, b3) = select_paced_usage(&rest2, 96 - c1 - c2, 0, false);
        assert_eq!((c3, b3, rem3), (0, 0, 20));
        // Single oversized 28 MiB texture on submit 1 of frame still makes forward progress.
        let big = make_items(1, 28 * mb);
        let (_, rem_big, c_big, b_big) = select_paced_usage(&big, 64, 16 * mb, true);
        assert_eq!((c_big, b_big, rem_big), (1, 28 * mb, 0));
        // Same oversized 28 MiB texture on submit 2 after frame already made progress is deferred.
        let (_, rem_big2, c_big2, b_big2) = select_paced_usage(&big, 64, 4 * mb, false);
        assert_eq!((c_big2, b_big2, rem_big2), (0, 0, 1));
    }

    #[test]
    fn copy_from_followed_by_same_handle_reshow_never_deadlocks() {
        let mb = 1u64 << 20;
        let tex_a = 0xA000usize;
        let tex_b = 0xB000usize;
        let tex_c = 0xC000usize;
        // Case 1 (exact Round 5.1 2-node deadlock): A is already resident on GPU;
        // Group 0 copies from A -> B and shows B on handle 1; Group 1 drops/reshows
        // A on handle 1 via Store::find (0 writes to A). Must drain cleanly to 0!
        let items_2node = [
            PaceItem { target: tex_b, copy_from: Some(tex_a), shows_handle: None, urgent: false, gpu_priority: false, bytes: 2 * mb },
            PaceItem { target: tex_b, copy_from: None, shows_handle: Some(1), urgent: false, gpu_priority: false, bytes: 0 },
            PaceItem { target: tex_a, copy_from: None, shows_handle: Some(1), urgent: false, gpu_priority: false, bytes: 0 },
        ];
        let (mask, rem, took_c, _) = select_paced_usage(&items_2node, 64, 16 * mb, true);
        assert_eq!(rem, 0, "2-node Copy::from + Store::find reshow must never deadlock");
        assert_eq!(took_c, 2);
        assert!(mask.iter().all(|&m| m));

        // Case 2 (3-node multi-handle cycle): H1 copies A->B, H2 copies B->C, H2 reshows A.
        let items_3node = [
            PaceItem { target: tex_b, copy_from: Some(tex_a), shows_handle: None, urgent: false, gpu_priority: false, bytes: mb },
            PaceItem { target: tex_b, copy_from: None, shows_handle: Some(1), urgent: false, gpu_priority: false, bytes: 0 },
            PaceItem { target: tex_c, copy_from: Some(tex_b), shows_handle: None, urgent: false, gpu_priority: false, bytes: mb },
            PaceItem { target: tex_c, copy_from: None, shows_handle: Some(2), urgent: false, gpu_priority: false, bytes: 0 },
            PaceItem { target: tex_a, copy_from: None, shows_handle: Some(2), urgent: false, gpu_priority: false, bytes: 0 },
        ];
        let (mask3, rem3, took3, _) = select_paced_usage(&items_3node, 64, 16 * mb, true);
        assert_eq!(rem3, 0, "3-node multi-handle reshow must never deadlock");
        assert_eq!(took3, 3);
        assert!(mask3.iter().all(|&m| m));

        // Case 3: When A *is* written in the same queue, reshow of A still depends on A's upload.
        let items_real_dep = [
            PaceItem { target: tex_a, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 10 * mb },
            PaceItem { target: tex_a, copy_from: None, shows_handle: Some(1), urgent: false, gpu_priority: false, bytes: 0 },
            PaceItem { target: tex_a, copy_from: None, shows_handle: Some(2), urgent: false, gpu_priority: false, bytes: 0 },
        ];
        // With budget = 1 change, Group 0 drains and Group 1 waits; with budget = 0, both stay blocked cleanly.
        let (m_one, rem_one, _, _) = select_paced_usage(&items_real_dep, 1, 16 * mb, true);
        assert_eq!((m_one, rem_one), (vec![true, true, false], 1));
    }

    #[test]
    fn oversize_texture_after_zero_byte_show_and_gpu_upload_makes_forward_progress() {
        let mb = 1u64 << 20;
        let items = [
            // Group 0: 0-byte Store::find cache hit
            PaceItem { target: 0x1000, copy_from: None, shows_handle: Some(1), urgent: false, gpu_priority: false, bytes: 0 },
            // Group 1: 28 MiB oversized CPU upload (> 16 MiB cap)
            PaceItem { target: 0x2000, copy_from: None, shows_handle: None, urgent: false, gpu_priority: false, bytes: 28 * mb },
            PaceItem { target: 0x2000, copy_from: None, shows_handle: Some(2), urgent: false, gpu_priority: false, bytes: 0 },
            // Group 2: 2 MiB GpuUpload (runs in Pass B before Pass C!)
            PaceItem { target: 0x3000, copy_from: None, shows_handle: None, urgent: false, gpu_priority: true, bytes: 2 * mb },
            PaceItem { target: 0x3000, copy_from: None, shows_handle: Some(3), urgent: false, gpu_priority: false, bytes: 0 },
        ];
        let (mask, rem, _, _) = select_paced_usage(&items, 64, 16 * mb, true);
        assert_eq!(rem, 0, "oversized CPU texture must not starve behind 0-byte Shows or Pass B GpuUpload");
        assert!(mask.iter().all(|&m| m));
    }

    #[test]
    fn early_queue_drains_priority_lane_before_normal_and_enforces_cap() {
        let mut q = EarlyQueue::new(2);
        assert_eq!(q.push(std::sync::Weak::new(), false), Given::Queued);
        assert_eq!(q.push(std::sync::Weak::new(), false), Given::Queued);
        assert_eq!(q.push(std::sync::Weak::new(), false), Given::Full);
        // Priority lane has independent capacity and drains ahead of normal items.
        assert_eq!(q.push(std::sync::Weak::new(), true), Given::Queued);
        assert_eq!(q.pop().map(|(_, p)| p), Some(true));
        assert_eq!(q.pop().map(|(_, p)| p), Some(false));
        assert_eq!(q.pop().map(|(_, p)| p), Some(false));
        assert!(q.pop().is_none());
    }
}
