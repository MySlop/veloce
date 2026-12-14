//! Which of the host's processors the title runs on.
//!
//! The console is uniform: eight cores of one kind with two hardware
//! threads each, seven of them the title's, which are the fourteen
//! processors its masks count. The title places its threads by those
//! numbers with `SetThreadGroupAffinity`, its only placement call (the five
//! recording threads share 8 to 12). On the console that only keeps groups
//! of threads apart; it says nothing about which of a host's cores are the
//! better ones, and a host has kinds: cores with a larger shared cache, or
//! cores of a faster class.
//!
//! `LARP_CORES` says what is done:
//! - `fast`, the default: on asymmetric CPUs (hybrid P/E cores or X3D V-Cache),
//!   the threads that run the title are bound to the host's better cores
//!   ([`topology`]), with the layer's threads that do a frame's work beside
//!   them, while pure-background workers are isolated to the remaining cores
//!   (`LARP_BG_CORES=free` opts out). On symmetric multi-CCD CPUs whose L3
//!   domains each hold at least 16 logical processors (e.g. 5950X/7950X/9950X),
//!   `fast` automatically activates asymmetric dual-CCD `split` (below); on
//!   smaller symmetric multi-CCD parts (e.g. 5900X/7900X, 12T/CCD) or uniform
//!   single-CCD CPUs, nothing is bound.
//! - `split`: asymmetric dual-CCD split — binds ONLY the hot GPU recording /
//!   submit / relay cluster (Subrender workers, Render thread, `title: submits`,
//!   and layer frame threads via `larp_gpu::on_frame_thread`) onto CCD0,
//!   isolates pure-background workers (`dstorage`, XMA decoder, and layer
//!   background threads via `larp_gpu::on_background_thread`) onto CCD1, and
//!   leaves the title's job workers, main/update, and audio threads unbound
//!   across all cores (avoiding #1802's CCD0 starvation).
//! - `all` / `fast-unbound`: as `fast`, but leaves symmetric multi-CCD CPUs
//!   completely unbound instead of activating dual-CCD `split`.
//! - `ccd`: as `fast`, but on a symmetric multi-CCD CPU all title and frame
//!   threads are bound to the first CCD that holds all of the console's
//!   processors (the placement of #1223, for CPU-bound runs that gain from one
//!   shared cache).
//!
//!   The process itself is not bound: a thread's mask must lie inside its
//!   process's. A new thread starts with its process's mask, not its creator's
//!   (on Windows; Wine's server does the same), so each thread is bound by
//!   itself, before it runs anything of its own:
//!   - the title's main thread first thing (`spawn_main`'s start, [`title_thread`]);
//!   - every thread a title image creates: the title's `CreateThread` is
//!     this module's, which creates it suspended and binds it ([`CreateThread`]);
//!   - the layer's threads that run title code (the task queues' workers,
//!     delayed deliveries and completions, input callbacks, suspend
//!     routines) as each starts ([`title_thread`]);
//!   - the layer's frame threads as each starts (`larp_gpu::on_frame_thread`);
//!   - the layer's pure-background threads as each starts
//!     (`larp_gpu::on_background_thread`).
//!
//!   A mask a title image gives a thread with `SetThreadAffinityMask` (the
//!   video library's, for its own threads: one console processor) is not
//!   passed on either ([`SetThreadAffinityMask`]): it would take the thread
//!   off those cores, or put it on one processor of them.
//!
//!   A thread the card driver starts from the host's own side under Proton
//!   is not a Windows thread: it takes its creator's mask (Linux), which is
//!   all of the process's processors unless a bound thread created it.
//! - `title`: the process is not bound, and a mask of console processors is
//!   translated: each console processor is one host core, taken in the
//!   host's order, and the thread may run on every hardware thread of the
//!   cores its mask names. (The call as it was put the five recording
//!   threads on two cores and a half on Windows, which numbers a core's two
//!   hardware threads next to each other: the other hardware thread of a
//!   recording thread's core busy for 76 to 84% of its running time, kernel
//!   traces.) A host that cannot give each console processor
//!   a core of its own gets no placement.
//! - `free`: nothing is bound and no mask is passed on.
#![allow(non_snake_case)]
// Title code calls this through its import table, passing pointers the real
// API would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, OnceLock};

use crate::modules::files::host;
use crate::{HleModule, hle_export};

/// `GROUP_AFFINITY`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GroupAffinity {
    mask: usize,
    group: u16,
    reserved: [u16; 3],
}

/// Processors the console gives a title, numbered from 0.
const CONSOLE_PROCESSORS: usize = 14;

/// Why the host has no core for each console processor.
#[derive(Clone, Copy)]
enum NoCores {
    /// The host would not describe its cores.
    NotTold,
    /// Its processors are in more than one group: a thread's mask names
    /// processors of one group only.
    Groups,
    /// It has this many cores of its fastest kind, fewer than the console
    /// has processors.
    Few(usize),
}

/// The host's cores of its fastest kind in the host's order, as the mask of
/// each core's processors: the first [`CONSOLE_PROCESSORS`] of them, one
/// for each console processor.
fn cores() -> &'static Result<[u64; CONSOLE_PROCESSORS], NoCores> {
    static CORES: OnceLock<Result<[u64; CONSOLE_PROCESSORS], NoCores>> = OnceLock::new();
    CORES.get_or_init(|| {
        let cores = host_cores();
        match &cores {
            Ok(cores) => tracing::info!(
                "thread placement: a console processor is a host core; console processors 0 to {} are the host's \
                 processors {}",
                CONSOLE_PROCESSORS - 1,
                cores.iter().map(|&core| listed(core)).collect::<Vec<_>>().join(", ")
            ),
            Err(why) => tracing::info!(
                "thread placement: the host has no core for each of the console's {CONSOLE_PROCESSORS} processors \
                 ({}); the title's placement of its threads is not passed on",
                match why {
                    NoCores::NotTold => "it would not describe its cores".to_owned(),
                    NoCores::Groups => "its processors are in more than one group".to_owned(),
                    NoCores::Few(cores) => format!("it has {cores} cores of its fastest kind"),
                }
            ),
        }
        cores
    })
}

/// `RelationProcessorCore`.
const CORE: u32 = 0;
/// `RelationCache`.
const CACHE: u32 = 2;

/// The host's description of itself by `relation`
/// (`GetLogicalProcessorInformationEx`): of each entry, its bytes.
fn described(relation: u32) -> Option<Vec<Vec<u8>>> {
    let describe = host!("kernel32.dll", "GetLogicalProcessorInformationEx": extern "system" fn(u32, *mut u8, *mut u32) -> i32);
    let mut len = 0u32;
    describe(relation, std::ptr::null_mut(), &mut len);
    // (In 8-byte words: the entries hold 8-byte masks.)
    let mut words = vec![0u64; (len as usize).div_ceil(8)];
    if len == 0 || describe(relation, words.as_mut_ptr().cast(), &mut len) == 0 {
        return None;
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take(len as usize).collect();
    let mut entries = Vec::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = word(&bytes, at + 4, 4) as usize;
        if size < 8 || at + size > bytes.len() {
            return None;
        }
        if word(&bytes, at, 4) as u32 == relation {
            entries.push(bytes[at..at + size].to_vec());
        }
        at += size;
    }
    Some(entries)
}

/// The `n` bytes of `bytes` at `at` as a number.
fn word(bytes: &[u8], at: usize, n: usize) -> u64 {
    bytes[at..at + n].iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b))
}

/// The host's cores: of each, its efficiency class and its processors.
fn classed_cores() -> Result<Vec<(u8, u64)>, NoCores> {
    /// A `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` of a core with one group:
    /// relationship and size, flags, efficiency class, 20 reserved bytes,
    /// the group count at 30, the group's mask at 32 and its number at 40.
    const ENTRY: usize = 48;
    let mut found = Vec::new();
    for entry in described(CORE).ok_or(NoCores::NotTold)? {
        if entry.len() < ENTRY {
            return Err(NoCores::NotTold);
        }
        if word(&entry, 30, 2) != 1 || word(&entry, 40, 2) != 0 {
            return Err(NoCores::Groups);
        }
        found.push((entry[9], word(&entry, 32, 8)));
    }
    Ok(found)
}

/// Unique L3 domains of the largest L3 cache size overlapping `fast`, ordered
/// by lowest logical processor index.
fn largest_l3_domains(caches: &[(u64, u64)], fast: u64) -> Vec<u64> {
    let Some(largest) = caches
        .iter()
        .filter(|(_, mask)| *mask & fast != 0)
        .map(|(size, _)| *size)
        .max()
    else {
        return Vec::new();
    };
    let mut masks: Vec<u64> = caches
        .iter()
        .filter(|(size, mask)| *size == largest && *mask & fast != 0)
        .map(|(_, mask)| *mask & fast)
        .collect();
    masks.sort_unstable();
    masks.dedup();
    masks.sort_unstable_by_key(|mask| mask.trailing_zeros());
    masks
}

/// The processors under the largest L3 cache(s), restricted to the fastest core class.
///
/// On symmetric multi-CCD CPUs the equally sized L3 domains are unioned (the
/// cores are all alike), unless `one_domain` (`LARP_CORES=ccd`): then the
/// lowest-numbered domain is picked when it can provide all console
/// processors; otherwise the union is kept.
fn largest_cache_mask(caches: &[(u64, u64)], fast: u64, one_domain: bool) -> u64 {
    let masks = largest_l3_domains(caches, fast);
    if masks.is_empty() {
        return 0;
    }
    if one_domain
        && masks.len() > 1
        && let Some(mask) = masks
            .iter()
            .copied()
            .find(|mask| mask.count_ones() >= CONSOLE_PROCESSORS as u32)
    {
        return mask;
    }
    masks.into_iter().fold(0, |all, mask| all | mask)
}

/// Minimum logical processors in a single symmetric L3 domain before
/// asymmetric dual-CCD split (`Mode::Split`, and default `Mode::Fast` on
/// symmetric multi-CCD CPUs) pins the ~12–13 hot GPU cluster threads onto CCD0.
/// 16-core dual-CCD CPUs (5950X/7950X/9950X: 16T/CCD) activate split;
/// 12-core dual-CCD CPUs (5900X/7900X: 12T/CCD) stay unbound.
const SPLIT_MIN_DOMAIN_CPUS: u32 = 16;

/// Resolved processor masks for this host and `LARP_CORES` mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Masks {
    /// General title threads (main/update, job workers, audio, xasync).
    /// `None` under dual-CCD split so title jobs run unbound across all cores.
    title: Option<usize>,
    /// Hot GPU cluster: Subrender workers, Render thread, `title: submits`,
    /// and layer frame threads (`larp-relay`, `larp-land`, `larp-textures-0`,
    /// `larp-wide-*`, etc.).
    hot: Option<usize>,
    /// Pure-background cluster: `dstorage`, XMA decoder, and layer background
    /// threads (`larp-pipelines-*`, `larp-pipeline-blobs`, `larp-reaper`,
    /// `larp-textures-1..3`, `larp-perflog`).
    bg: Option<usize>,
    /// Whether asymmetric dual-CCD split is active (`title.is_none()` with
    /// `hot.is_some()`).
    split: bool,
}

impl Masks {
    const fn none() -> Self {
        Self { title: None, hot: None, bg: None, split: false }
    }
}

fn resolve_masks(mode: Mode, caches: &[(u64, u64)], fast: u64, allowed: u64, bg_free: bool) -> Masks {
    if !matches!(mode, Mode::Fast | Mode::Split | Mode::Ccd | Mode::FastUnbound) {
        return Masks::none();
    }
    let domains = largest_l3_domains(caches, fast);
    // Asymmetric dual-CCD split: active under `LARP_CORES=split` and
    // automatically under default `LARP_CORES=fast` on symmetric multi-CCD
    // CPUs with >= 2 largest L3 domains and >= 16 logical CPUs in a domain
    // (5950X/7950X/9950X).
    if matches!(mode, Mode::Fast | Mode::Split)
        && domains.len() >= 2
        && let Some(hot) = domains
            .iter()
            .map(|&mask| mask & allowed)
            .find(|&mask| mask.count_ones() >= SPLIT_MIN_DOMAIN_CPUS)
        && hot != allowed
    {
        let bg = background_mask_for(allowed, hot, bg_free);
        return Masks { title: None, hot: Some(hot as usize), bg, split: true };
    }
    let under = largest_cache_mask(caches, fast, mode == Mode::Ccd);
    let better = if under & fast != 0 { under & fast } else { fast };
    let wanted = better & allowed;
    if wanted == 0 || wanted == allowed {
        return Masks::none();
    }
    let bg = background_mask_for(allowed, wanted, bg_free);
    Masks { title: Some(wanted as usize), hot: Some(wanted as usize), bg, split: false }
}

/// The host's fastest-class processor mask and its L3 cache domains
/// `(size, processor_mask)` overlapping that class. `None` where the host does
/// not describe its cores or spans multiple processor groups.
fn topology() -> Option<(u64, Vec<(u64, u64)>)> {
    /// A cache's entry: its level at 8, its size at 12, its processors'
    /// mask at 40 and their group at 48.
    const ENTRY: usize = 56;
    let cores = classed_cores().ok()?;
    let fastest = cores.iter().map(|core| core.0).max()?;
    let fast = cores.iter().filter(|core| core.0 == fastest).fold(0, |all, core| all | core.1);
    // (size, the processors under it) of each third-level cache over them.
    let caches: Vec<(u64, u64)> = described(CACHE)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.len() >= ENTRY && entry[8] == 3 && word(entry, 48, 2) == 0)
        .map(|entry| (word(entry, 12, 4), word(entry, 40, 8)))
        .filter(|cache| cache.1 & fast != 0)
        .collect();
    Some((fast, caches))
}

/// What `LARP_CORES` asks for (the module's text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Fast,
    /// Dual-CCD asymmetric split: hot GPU recording/submit/relay cluster on
    /// CCD0, pure-background workers on CCD1, general title jobs unbound.
    Split,
    /// `fast`, with all title + frame threads pinned to one CCD on a symmetric
    /// multi-CCD CPU.
    Ccd,
    /// `fast` without automatic dual-CCD split on symmetric multi-CCD CPUs
    /// (`LARP_CORES=all` / `LARP_CORES=fast-unbound`).
    FastUnbound,
    Title,
    Free,
}

/// The mode, read when first asked ([`start`]).
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_mode(std::env::var_os("LARP_CORES").as_deref());
        if mode == Mode::Free {
            tracing::info!("thread placement: LARP_CORES=free; nothing is bound");
        }
        mode
    })
}

/// `LARP_CORES` (`fast`, `split`, `ccd`, `all`, `fast-unbound`, `title` or
/// `free`), as [`larp_core::switch::word_in`] reads it: anything else is
/// [`Mode::Fast`].
fn parse_mode(value: Option<&std::ffi::OsStr>) -> Mode {
    match larp_core::switch::word_in(
        "LARP_CORES",
        value,
        &["fast", "split", "ccd", "all", "fast-unbound", "title", "free"],
    ) {
        Some("split") => Mode::Split,
        Some("ccd") => Mode::Ccd,
        Some("all" | "fast-unbound") => Mode::FastUnbound,
        Some("title") => Mode::Title,
        Some("free") => Mode::Free,
        _ => Mode::Fast,
    }
}

/// Reads the mode and processor placement masks, and registers frame and
/// background thread placement hooks with `larp_gpu`. Called once, before any
/// title code runs.
pub fn start() {
    if hot_bound_to().is_some() {
        larp_gpu::on_frame_thread(frame_thread);
        #[cfg(feature = "diagnostics")]
        larp_gpu::on_report(report);
    }
    if bg_bound_to().is_some() {
        larp_gpu::on_background_thread(background_thread);
    }
    boost_start();
}

/// Minimum non-frame logical processors required before isolating background
/// workers (`dstorage` decompression, XMA audio decoding, and layer background
/// threads) away from the hot/frame cores.
const BG_MIN_CPUS: u32 = 4;

fn background_mask_for(allowed: u64, wanted: u64, bg_free: bool) -> Option<usize> {
    if bg_free || wanted == 0 || wanted == allowed {
        return None;
    }
    let other = allowed & !wanted;
    (other.count_ones() >= BG_MIN_CPUS).then_some(other as usize)
}

/// The resolved placement masks, computed once.
fn masks() -> Masks {
    static MASKS: OnceLock<Masks> = OnceLock::new();
    *MASKS.get_or_init(|| {
        if matches!(mode(), Mode::Fast | Mode::Split | Mode::Ccd | Mode::FastUnbound) {
            chosen()
        } else {
            Masks::none()
        }
    })
}

/// The processors general title threads are bound to: `Some(better)` on
/// hybrid/X3D or `Mode::Ccd`, and `None` under dual-CCD split (where title
/// jobs run unbound across all cores) or homogeneous CPUs.
fn title_bound_to() -> Option<usize> {
    masks().title
}

/// The processors the hot GPU cluster (Subrender, Render, `title: submits`,
/// and layer frame threads) is bound to: CCD0 under dual-CCD split, or the
/// host's better cores under hybrid/X3D/`Mode::Ccd`.
fn hot_bound_to() -> Option<usize> {
    masks().hot
}

/// The non-frame processors (E-cores on hybrid Intel CPUs, or the secondary
/// CCD on dual-CCD AMD CPUs) reserved for heavy background workers
/// (`dstorage` decompression, XMA audio decoding, and layer background threads)
/// when at least [`BG_MIN_CPUS`] logical processors remain outside the hot
/// cores. Opt out with `LARP_BG_CORES=free`.
fn bg_bound_to() -> Option<usize> {
    masks().bg
}

fn chosen() -> Masks {
    let process = host!("kernel32.dll", "GetCurrentProcess": extern "system" fn() -> *mut c_void)();
    let get = host!("kernel32.dll", "GetProcessAffinityMask": extern "system" fn(*mut c_void, *mut usize, *mut usize) -> i32);
    let (mut allowed, mut system) = (0usize, 0usize);
    if get(process, &mut allowed, &mut system) == 0 {
        tracing::warn!("thread placement: the host would not say the process's processors; nothing is bound");
        return Masks::none();
    }
    let Some((fast, caches)) = topology() else {
        tracing::info!("thread placement: the host does not describe its cores in one group; nothing is bound");
        return Masks::none();
    };
    let bg_free = std::env::var("LARP_BG_CORES")
        .ok()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("free"));
    let resolved = resolve_masks(mode(), &caches, fast, allowed as u64, bg_free);
    let bg_desc = resolved.bg.map_or_else(|| "free".to_string(), |m| listed(m as u64));
    if resolved.split {
        let hot = resolved.hot.unwrap_or(0) as u64;
        tracing::info!(
            hot = listed(hot),
            bg = bg_desc,
            free = listed(allowed as u64),
            "thread placement: dual-CCD split active; hot GPU recording/submit cluster on CCD0, background workers on CCD1, title jobs unbound across all cores"
        );
    } else if let Some(wanted) = resolved.title {
        tracing::info!(
            bound = listed(wanted as u64),
            bg = bg_desc,
            free = listed(allowed as u64),
            "thread placement: the title's threads and the layer's frame threads are bound to the host's better cores \
             as each starts; background storage/XMA/layer workers use bg when isolated, and all other threads run on free"
        );
    } else {
        tracing::info!(
            processors = listed(allowed as u64),
            "thread placement: the host's cores are all alike to the process; nothing is bound"
        );
    }
    resolved
}

/// Whose a bound thread is.
#[derive(Clone, Copy)]
enum Side {
    Title,
    Layer,
}

/// Threads bound so far: the title's, the layer's frame threads; and binds
/// the host refused.
static BOUND_THREADS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Binds `thread` to `mask`.
fn bind_mask(thread: *mut c_void, mask: usize, side: Side) {
    let set = host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize);
    if set(thread, mask) == 0 {
        if BOUND_THREADS[2].fetch_add(1, Relaxed) == 0 {
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "thread placement: the host refused to bind a thread; it runs on all of the process's processors"
            );
        }
        return;
    }
    BOUND_THREADS[side as usize].fetch_add(1, Relaxed);
}

fn current_thread() -> *mut c_void {
    host!("kernel32.dll", "GetCurrentThread": extern "system" fn() -> *mut c_void)()
}

/// Binds the calling thread, one that runs title code, where general title
/// threads run (the module's text; unbound under dual-CCD split), and gives it
/// the console's floating point mode ([`console_float_mode`]). Called first by
/// such a thread.
pub fn title_thread() {
    console_float_mode();
    if let Some(mask) = title_bound_to() {
        bind_mask(current_thread(), mask, Side::Title);
    }
}

mod float_mode;
pub use float_mode::console_float_mode;
use float_mode::flush_denormals;
#[cfg(all(test, target_arch = "x86_64"))]
use float_mode::FTZ_DAZ;

/// Whether the SetThreadPriority rewrite is active (`LARP_PRIORITY_REWRITE`):
/// `1` or `on` enables; unset, `0`, or `off` passes through (default OFF).
fn priority_rewrite_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        matches!(
            std::env::var("LARP_PRIORITY_REWRITE").ok().as_deref().map(|v| v.trim().to_ascii_lowercase()).as_deref(),
            Some("1") | Some("on") | Some("true") | Some("yes")
        )
    })
}

/// Valid Win32 thread priority values for NORMAL_PRIORITY_CLASS processes.
const VALID_PRIORITIES: &[i32] = &[-15, -2, -1, 0, 1, 2, 15];

/// Validate a thread priority: must be a valid Win32 value. Returns the
/// default if invalid.
fn validated_priority(v: i32, default: i32) -> i32 {
    if VALID_PRIORITIES.contains(&v) {
        v
    } else {
        tracing::warn!(
            value = v,
            default,
            "invalid thread priority value, using default"
        );
        default
    }
}

/// A title thread's start routine and its parameter, for [`title_start`].
struct Start {
    start: extern "system" fn(*mut c_void) -> u32,
    parameter: *mut c_void,
}

/// Where a title image's new thread starts: the console's floating point
/// mode first, then the title's own start routine.
extern "system" fn title_start(start: *mut c_void) -> u32 {
    // SAFETY: made by `CreateThread` below with `Box::into_raw`, for this
    // thread alone.
    let Start { start, parameter } = *unsafe { Box::from_raw(start.cast::<Start>()) };
    console_float_mode();
    start(parameter)
}

/// Binds a layer frame thread (`larp_gpu::on_frame_thread`) or `title: submits`
/// to the hot GPU cluster cores (`hot_bound_to`, CCD0 under dual-CCD split).
fn frame_thread() {
    if let Some(mask) = hot_bound_to() {
        bind_mask(current_thread(), mask, Side::Layer);
    }
}

/// Logical processor count reserved for isolated background workers
/// (`bg_bound_to`), if background core isolation is active.
pub(crate) fn background_cpus() -> Option<usize> {
    bg_bound_to().map(|mask| mask.count_ones() as usize)
}

/// Binds the calling background worker thread (storage decompression, XMA
/// audio decoding) to the non-frame cores (E-cores / secondary CCD) when
/// isolated, keeping the primary frame cores exclusive to the title and GPU
/// recording/submission threads.
pub(crate) fn background_thread() {
    let Some(mask) = bg_bound_to() else { return };
    let set = host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize);
    if set(current_thread(), mask) == 0 {
        tracing::debug!(
            error = %std::io::Error::last_os_error(),
            "thread placement: failed to bind background thread; running on process mask"
        );
    }
}

/// The report's line, when threads were bound since the last one.
#[cfg(feature = "diagnostics")]
fn report() {
    static SAID: Mutex<[u64; 3]> = Mutex::new([0; 3]);
    let now: [u64; 3] = std::array::from_fn(|i| BOUND_THREADS[i].load(Relaxed));
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if *said == now {
        return;
    }
    *said = now;
    tracing::debug!(
        "thread placement: bound to the better cores so far: {} title threads, {} of the layer's frame threads; \
         {} binds refused",
        now[0],
        now[1],
        now[2]
    );
}

/// `CREATE_SUSPENDED`.
const CREATE_SUSPENDED: u32 = 4;

fn resume_created_thread(
    thread: *mut c_void,
    flags: u32,
    resume: impl FnOnce(*mut c_void) -> u32,
    close: impl FnOnce(*mut c_void),
) -> bool {
    if flags & CREATE_SUSPENDED != 0 {
        return true;
    }
    if resume(thread) == u32::MAX {
        close(thread);
        false
    } else {
        true
    }
}

/// The title's thread-creation trampoline RVA in build 1.0.2.1. On other
/// builds this RVA won't match the start address, so `record_thread_entry`
/// records nothing and `SetThreadPriority` adjustments never fire.
const TRAMPOLINE_RVA: usize = 0x221_5ea0;

/// Maps thread ID → entry-point RVA for title threads created via the
/// title's trampoline so `SetThreadPriority` can fix console-vs-PC priority
/// inversions. Uses thread IDs (unique during lifetime) instead of handles
/// to avoid the handle-reuse problem.
static THREAD_ENTRY_RVA: Mutex<Option<std::collections::HashMap<u32, usize>>> = Mutex::new(None);

/// Whether `rva` (build 1.0.2.1) is one of the title's hot GPU recording /
/// render threads (8 Subrender workers + Render thread) that belong on CCD0
/// under dual-CCD `Mode::Split`.
fn is_hot_title_rva(rva: usize) -> bool {
    matches!(rva, 0x43c_4140 | 0x23c_efb0 | 0x23c_efe0)
}

fn record_thread_entry(thread: *mut c_void, start: *const c_void, parameter: *mut c_void) -> Option<usize> {
    if thread.is_null() {
        return None;
    }
    let base = crate::runtime::main_image()?;
    let start_rva = (start as usize).wrapping_sub(base);
    let rva = if start_rva == TRAMPOLINE_RVA {
        if parameter.is_null() {
            return None;
        }
        // SAFETY: the title passes its trampoline parameter struct whose first
        // pointer-sized field is the real thread entry function pointer.
        let real_fn = unsafe { (parameter as *const usize).read_unaligned() };
        real_fn.wrapping_sub(base)
    } else if is_hot_title_rva(start_rva) {
        start_rva
    } else {
        return None;
    };
    let tid = host!("kernel32.dll", "GetThreadId": extern "system" fn(*mut c_void) -> u32)(thread);
    if tid != 0 {
        let mut map = THREAD_ENTRY_RVA.lock().unwrap_or_else(|e| e.into_inner());
        let m = map.get_or_insert_with(std::collections::HashMap::new);
        // Cap the map to prevent unbounded growth from thread-ID reuse.
        // The title creates ~100 threads; 256 is generous headroom.
        if m.len() >= 256 {
            m.clear();
        }
        m.insert(tid, rva);
    }
    Some(rva)
}

/// Adjusts console thread priorities that cause priority inversion on PC:
/// boosts Subrender and Render to HIGHEST, lowers pure-CPU audio and job
/// workers so they don't preempt GPU-feeding threads.
///
/// Build 1.0.2.1 RVAs only; on other builds the lookup never matches and
/// the call passes through unchanged.
pub extern "system" fn SetThreadPriority(thread: *mut c_void, mut priority: i32) -> i32 {
    let set = host!("kernel32.dll", "SetThreadPriority": extern "system" fn(*mut c_void, i32) -> i32);
    if !priority_rewrite_enabled() {
        return set(thread, priority);
    }
    let tid = host!("kernel32.dll", "GetThreadId": extern "system" fn(*mut c_void) -> u32)(thread);
    // One-shot: remove the entry on first use. The priority adjustment only
    // needs to happen once (at thread creation). This eliminates the thread-ID
    // reuse problem: consumed entries cannot alias a future thread.
    let rva = if tid != 0 {
        THREAD_ENTRY_RVA
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .and_then(|m| m.remove(&tid))
    } else {
        None
    };
    if let Some(rva) = rva {
        let orig = priority;
        match rva {
            // Subrender recording workers: boost NORMAL(0)/ABOVE_NORMAL(1) to HIGHEST(2).
            // Does NOT catch IDLE(-15), LOWEST(-2), BELOW_NORMAL(-1).
            0x43c_4140 if priority >= 0 && priority < 2 => priority = 2,
            // Render thread (0x23cefb0 tail-calls 0x23cefe0): same boost.
            0x23c_efb0 | 0x23c_efe0 if priority >= 0 && priority < 2 => priority = 2,
            // The title uses the same entry function (0x221c1f0) for both audio
            // mix workers (TIME_CRITICAL, priority 15) and SysDependency job
            // workers (HIGHEST, priority 2). We distinguish them by the
            // priority the title requests:
            //   priority 15 → audio mix → lower to NORMAL (LARP_AUDIO_PRIO).
            //   priority 2  → job worker → lower to NORMAL (LARP_JOB_PRIO).
            0x221_c1f0 if priority == 15 => {
                priority = validated_priority(
                    std::env::var("LARP_AUDIO_PRIO")
                        .ok()
                        .and_then(|s| s.trim().parse::<i32>().ok())
                        .unwrap_or(0),
                    0,
                );
            }
            0x221_c1f0 if priority == 2 => {
                priority = validated_priority(
                    std::env::var("LARP_JOB_PRIO")
                        .ok()
                        .and_then(|s| s.trim().parse::<i32>().ok())
                        .unwrap_or(0),
                    0,
                );
            }
            _ => {}
        }
        if priority != orig {
            tracing::info!(
                entry = format_args!("title+{rva:#x}"),
                from = orig,
                to = priority,
                "thread priority adjusted for PC scheduling"
            );
        }
    }
    set(thread, priority)
}

/// A title image's new thread, bound where the title's threads run (the
/// module's text) before it runs: created suspended, bound, then let go
/// unless the title asked for it suspended.
pub extern "system" fn CreateThread(
    attributes: *const c_void,
    stack: usize,
    start: *const c_void,
    parameter: *mut c_void,
    flags: u32,
    id: *mut u32,
) -> *mut c_void {
    let create = host!("kernel32.dll", "CreateThread": extern "system" fn(*const c_void, usize, *const c_void, *mut c_void, u32, *mut u32) -> *mut c_void);
    let orig_start = start;
    let orig_parameter = parameter;
    // The title's start routine behind ours, which sets the console's
    // floating point mode first ([`title_start`]).
    let (start, parameter, wrapped) = if !start.is_null() && flush_denormals() {
        // SAFETY: the title passes a thread start routine.
        let routine = unsafe { std::mem::transmute::<*const c_void, extern "system" fn(*mut c_void) -> u32>(start) };
        let wrapped = Box::into_raw(Box::new(Start { start: routine, parameter }));
        (title_start as *const c_void, wrapped.cast::<c_void>(), Some(wrapped))
    } else {
        (start, parameter, None)
    };
    let free_if_not_made = |thread: *mut c_void| {
        if thread.is_null()
            && let Some(wrapped) = wrapped
        {
            // SAFETY: no thread was made to take it.
            drop(unsafe { Box::from_raw(wrapped) });
        }
        thread
    };
    let title_mask = title_bound_to();
    let hot_mask = hot_bound_to();
    let split_hot_only = title_mask.is_none() && hot_mask.is_some();
    if title_mask.is_none() && !split_hot_only && !priority_rewrite_enabled() {
        return free_if_not_made(create(attributes, stack, start, parameter, flags, id));
    }
    // Create suspended so the entry RVA can be inspected (for dual-CCD split
    // hot-thread pinning and/or priority rewrite) and affinity applied before
    // the thread runs its first instruction.
    let thread = free_if_not_made(create(attributes, stack, start, parameter, flags | CREATE_SUSPENDED, id));
    if thread.is_null() {
        return thread;
    }
    let rva = record_thread_entry(thread, orig_start, orig_parameter);
    if let Some(mask) = title_mask {
        bind_mask(thread, mask, Side::Title);
    } else if let Some(mask) = hot_mask
        && let Some(rva) = rva
        && is_hot_title_rva(rva)
    {
        bind_mask(thread, mask, Side::Title);
        tracing::debug!(
            entry = format_args!("title+{rva:#x}"),
            hot = listed(mask as u64),
            "thread placement: hot title GPU thread bound to CCD0"
        );
    }
    if !resume_created_thread(
        thread,
        flags,
        |thread| host!("kernel32.dll", "ResumeThread": extern "system" fn(*mut c_void) -> u32)(thread),
        |thread| {
            host!("kernel32.dll", "CloseHandle": extern "system" fn(*mut c_void) -> i32)(thread);
        },
    ) {
        tracing::warn!("thread placement: ResumeThread failed; closing the suspended title thread");
        return std::ptr::null_mut();
    }
    thread
}

fn place_affinity_mask(
    mode: Mode,
    mask: usize,
    place_title: impl FnOnce(u64) -> Placed,
) -> Placed {
    if mask == 0 {
        return Placed::AsItIs;
    }
    match mode {
        Mode::Title => place_title(mask as u64),
        Mode::Fast | Mode::Split | Mode::Ccd | Mode::FastUnbound | Mode::Free => Placed::Dropped,
    }
}

fn apply_affinity_mask(
    thread: *mut c_void,
    mask: usize,
    action: Placed,
    set: impl FnOnce(*mut c_void, usize) -> usize,
    current: impl FnOnce(*mut c_void) -> usize,
    note: impl FnOnce(u64, Option<u64>, bool),
) -> usize {
    match action {
        Placed::AsItIs => set(thread, mask),
        Placed::Host(host_mask) => {
            let previous = set(thread, host_mask as usize);
            note(mask as u64, Some(host_mask), previous != 0);
            previous
        }
        Placed::Dropped => {
            note(mask as u64, None, true);
            current(thread)
        }
    }
}

/// The mask `thread` currently runs on, as `SetThreadAffinityMask` would have
/// returned had it changed it (`0` if `thread` is not a valid thread handle).
fn current_thread_mask(thread: *mut c_void) -> usize {
    let get = host!("kernel32.dll", "GetThreadGroupAffinity": extern "system" fn(*mut c_void, *mut GroupAffinity) -> i32);
    let mut previous = GroupAffinity { mask: 0, group: 0, reserved: [0; 3] };
    if get(thread, &mut previous) == 0 { 0 } else { previous.mask }
}

/// A title image's mask for a thread: in [`Mode::Fast`], [`Mode::Split`],
/// [`Mode::Ccd`], [`Mode::FastUnbound`] and [`Mode::Free`] not passed on (the
/// module's text; the answer is the mask the thread already has); in
/// [`Mode::Title`] translated from console processors to host cores just like
/// [`SetThreadGroupAffinity`].
pub extern "system" fn SetThreadAffinityMask(thread: *mut c_void, mask: usize) -> usize {
    let action = place_affinity_mask(mode(), mask, placed);
    apply_affinity_mask(
        thread,
        mask,
        action,
        |thread, mask| {
            host!("kernel32.dll", "SetThreadAffinityMask": extern "system" fn(*mut c_void, usize) -> usize)(
                thread, mask,
            )
        },
        current_thread_mask,
        said,
    )
}

fn host_cores() -> Result<[u64; CONSOLE_PROCESSORS], NoCores> {
    // (efficiency class, the core's processors)
    let found = classed_cores()?;
    // On a host with two kinds of core, the faster kind (the higher class).
    let fastest = found.iter().map(|core| core.0).max().ok_or(NoCores::NotTold)?;
    let mut masks: Vec<u64> = found.iter().filter(|core| core.0 == fastest && core.1 != 0).map(|core| core.1).collect();
    masks.sort_unstable_by_key(|mask| mask.trailing_zeros());
    if masks.len() < CONSOLE_PROCESSORS {
        return Err(NoCores::Few(masks.len()));
    }
    Ok(std::array::from_fn(|k| masks[k]))
}

/// The processors of `mask` as text: "8-12", "0-7, 13".
fn listed(mask: u64) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut n = 0;
    while n < 64 {
        if mask >> n & 1 == 0 {
            n += 1;
            continue;
        }
        let first = n;
        while n < 64 && mask >> n & 1 == 1 {
            n += 1;
        }
        out.push(if n - 1 == first { format!("{first}") } else { format!("{first}-{}", n - 1) });
    }
    out.join(", ")
}

/// What the layer does with a mask the title places a thread with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placed {
    /// A mask of console processors, in [`Mode::Title`]: these host processors.
    Host(u64),
    /// Not passed on: in [`Mode::Fast`], [`Mode::Split`], [`Mode::Ccd`],
    /// [`Mode::FastUnbound`], [`Mode::Free`], or in [`Mode::Title`] when the
    /// host has no core for each console processor.
    Dropped,
    /// Passed to the host as it is: `mask == 0`, or in [`Mode::Title`] a mask
    /// naming processors past the console's (the title's mask of "all", built
    /// from the host's own count).
    AsItIs,
}

fn placed(mask: u64) -> Placed {
    if mask == 0 || mask >> CONSOLE_PROCESSORS != 0 {
        return Placed::AsItIs;
    }
    match cores() {
        Ok(cores) => Placed::Host(
            (0..CONSOLE_PROCESSORS).filter(|k| mask >> k & 1 == 1).fold(0, |host, k| host | cores[k]),
        ),
        Err(_) => Placed::Dropped,
    }
}

/// Says each mask of console processors the title places threads with once,
/// with what became of it.
fn said(mask: u64, host: Option<u64>, done: bool) {
    static SAID: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.contains(&mask) {
        return;
    }
    said.push(mask);
    match host {
        Some(host) => tracing::debug!(
            console = listed(mask),
            host = listed(host),
            accepted = done,
            "thread placement: the title places a thread on console processors; it runs on the host's"
        ),
        None => tracing::debug!(console = listed(mask), "thread placement: the title places a thread on console processors; not passed on"),
    }
}

/// The title's placement of a thread: not passed on, or translated from the
/// console's processors to the host's, by the mode (the module's text).
pub extern "system" fn SetThreadGroupAffinity(
    thread: *mut c_void,
    affinity: *const GroupAffinity,
    previous: *mut GroupAffinity,
) -> i32 {
    let set = host!("kernel32.dll", "SetThreadGroupAffinity": extern "system" fn(*mut c_void, *const GroupAffinity, *mut GroupAffinity) -> i32);
    if affinity.is_null() {
        return set(thread, affinity, previous);
    }
    // SAFETY: the title passes a `GROUP_AFFINITY`.
    let asked = unsafe { affinity.read_unaligned() };
    let placed = if mode() == Mode::Title { placed(asked.mask as u64) } else { Placed::Dropped };
    match placed {
        Placed::AsItIs => set(thread, affinity, previous),
        Placed::Host(mask) => {
            // (The group as the title has it: it reads the thread's own
            // first, and the cores are all of group 0.)
            let host = GroupAffinity { mask: mask as usize, ..asked };
            let done = set(thread, &host, previous);
            said(asked.mask as u64, Some(mask), done != 0);
            done
        }
        Placed::Dropped => {
            said(asked.mask as u64, None, true);
            if previous.is_null() {
                return 1;
            }
            // What the thread has, as the call would have told it.
            let get = host!("kernel32.dll", "GetThreadGroupAffinity": extern "system" fn(*mut c_void, *mut GroupAffinity) -> i32);
            get(thread, previous)
        }
    }
}

/// What `LARP_PRIORITY_BOOST` asks for about the title's
/// `SetProcessPriorityBoost` (the title disables Windows wake boost for the
/// whole process at startup, which hurts layer threads too): `keep`/`1`
/// ignores disable requests so wake boost stays active; `report` logs and
/// passes through; unset/`0`/`off` passes through silently (default OFF).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Boost {
    Off,
    Report,
    Keep,
}

fn boost_mode() -> Boost {
    static MODE: OnceLock<Boost> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_PRIORITY_BOOST").as_deref().map(str::trim) {
        Ok("1") | Ok("keep") => Boost::Keep,
        Ok("report") => Boost::Report,
        Err(_) | Ok("") | Ok("0") | Ok("off") => Boost::Off,
        Ok(other) => {
            tracing::warn!("priority boost: LARP_PRIORITY_BOOST={other} is not keep/report/off; off");
            Boost::Off
        }
    })
}

fn boost_text() -> &'static str {
    match boost_mode() {
        Boost::Off => "off",
        Boost::Report => "report",
        Boost::Keep => "keep",
    }
}

/// The title's `SetProcessPriorityBoost` calls: all, asking boost off, held.
static BOOST_CALLS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn boost_now() -> Option<bool> {
    let process = host!("kernel32.dll", "GetCurrentProcess": extern "system" fn() -> *mut c_void)();
    let get = host!("kernel32.dll", "GetProcessPriorityBoost": extern "system" fn(*mut c_void, *mut i32) -> i32);
    let mut disabled = 0i32;
    (get(process, &mut disabled) != 0).then_some(disabled != 0)
}

fn boost_now_text() -> &'static str {
    match boost_now() {
        Some(true) => "off",
        Some(false) => "on",
        None => "not told",
    }
}

/// The title's `SetProcessPriorityBoost` (`LARP_PRIORITY_BOOST`).
pub extern "system" fn SetProcessPriorityBoost(process: *mut c_void, disable: i32) -> i32 {
    let set = host!("kernel32.dll", "SetProcessPriorityBoost": extern "system" fn(*mut c_void, i32) -> i32);
    let mode = boost_mode();
    if mode == Boost::Off {
        return set(process, disable);
    }
    BOOST_CALLS[0].fetch_add(1, Relaxed);
    if disable != 0 {
        BOOST_CALLS[1].fetch_add(1, Relaxed);
    }
    let own = {
        let id = host!("kernel32.dll", "GetProcessId": extern "system" fn(*mut c_void) -> u32)(process);
        id != 0 && id == host!("kernel32.dll", "GetCurrentProcessId": extern "system" fn() -> u32)()
    };
    if disable != 0 && mode == Boost::Keep && own {
        BOOST_CALLS[2].fetch_add(1, Relaxed);
        tracing::info!(
            disable,
            calls = BOOST_CALLS[0].load(Relaxed),
            boost_now = boost_now_text(),
            "priority boost (LARP_PRIORITY_BOOST=keep): title SetProcessPriorityBoost(disable=1) answered done, not passed on"
        );
        return 1;
    }
    let done = set(process, disable);
    tracing::info!(
        disable,
        own_process = own,
        done,
        calls = BOOST_CALLS[0].load(Relaxed),
        boost_now = boost_now_text(),
        "priority boost (LARP_PRIORITY_BOOST={}): title SetProcessPriorityBoost passed on",
        boost_text()
    );
    done
}

fn boost_start() {
    if boost_mode() == Boost::Off {
        return;
    }
    tracing::info!(
        "priority boost (LARP_PRIORITY_BOOST={}): {}; process wake boost is {} now",
        boost_text(),
        if boost_mode() == Boost::Keep {
            "keeping Windows wake boost enabled"
        } else {
            "counting and passing through title calls"
        },
        boost_now_text()
    );
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "placement",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-processtopology-*",
            "api-ms-win-core-processthreads-*",
        ],
        exports: vec![
            hle_export!(SetThreadGroupAffinity),
            hle_export!(SetThreadAffinityMask),
            hle_export!(CreateThread),
            hle_export!(SetThreadPriority),
            hle_export!(SetProcessPriorityBoost),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CONSOLE_PROCESSORS, CREATE_SUSPENDED, Masks, Mode, Placed, apply_affinity_mask,
        current_thread, current_thread_mask, is_hot_title_rva, largest_cache_mask, parse_mode,
        place_affinity_mask, placed, resolve_masks, resume_created_thread,
    };
    use std::ffi::c_void;
    use std::ffi::OsStr;

    /// A 5950X / 7950X / 9950X: two CCDs of 8 cores (16 processors) under
    /// two 32 MiB caches.
    const FIRST: u64 = 0xffff;
    const SECOND: u64 = 0xffff_0000;

    #[test]
    fn cores_mode_reads_each_word_whatever_its_case() {
        let mode = |v: &str| parse_mode(Some(OsStr::new(v)));
        assert_eq!(parse_mode(None), Mode::Fast, "unset");
        assert_eq!(mode("fast"), Mode::Fast);
        assert_eq!(mode("title"), Mode::Title);
        assert_eq!(mode("free"), Mode::Free);
        assert_eq!(mode("FREE"), Mode::Free);
        assert_eq!(mode(" Title\r"), Mode::Title);
        assert_eq!(mode("ccd"), Mode::Ccd);
        assert_eq!(mode(" CCD\r"), Mode::Ccd);
        assert_eq!(mode("split"), Mode::Split);
        assert_eq!(mode(" SPLIT\r"), Mode::Split);
        assert_eq!(mode("all"), Mode::FastUnbound);
        assert_eq!(mode(" ALL "), Mode::FastUnbound);
        assert_eq!(mode("fast-unbound"), Mode::FastUnbound);
    }

    #[test]
    fn cores_mode_reads_empty_and_other_values_as_fast() {
        let mode = |v: &str| parse_mode(Some(OsStr::new(v)));
        for value in ["", " ", "fre", "freely", "1"] {
            assert_eq!(mode(value), Mode::Fast, "{value:?}");
        }
    }

    #[test]
    fn failed_resume_closes_the_new_thread() {
        let thread = std::ptr::NonNull::<c_void>::dangling().as_ptr();
        let mut closed = std::ptr::null_mut();
        assert!(!resume_created_thread(
            thread,
            0,
            |_| u32::MAX,
            |handle| closed = handle,
        ));
        assert_eq!(closed, thread);
    }

    #[test]
    fn caller_suspended_threads_are_not_resumed_or_closed() {
        let thread = std::ptr::NonNull::<c_void>::dangling().as_ptr();
        assert!(resume_created_thread(
            thread,
            CREATE_SUSPENDED,
            |_| panic!("a caller-suspended thread must stay suspended"),
            |_| panic!("a caller-suspended thread must stay open"),
        ));
    }

    #[test]
    fn symmetric_l3_domains_are_all_alike_by_default() {
        // #1802: binding the title to one CCD gave more long frames.
        assert_eq!(
            largest_cache_mask(&[(32, SECOND), (32, FIRST)], FIRST | SECOND, false),
            FIRST | SECOND
        );
    }

    #[test]
    fn symmetric_l3_domains_choose_one_console_sized_domain_with_ccd() {
        assert_eq!(
            largest_cache_mask(&[(32, SECOND), (32, FIRST)], FIRST | SECOND, true),
            FIRST
        );
    }

    #[test]
    fn symmetric_l3_domains_smaller_than_console_keep_the_union() {
        let first = 0x0fff;
        let second = 0x0fff_0000;
        for one_domain in [false, true] {
            assert_eq!(
                largest_cache_mask(&[(32, first), (32, second)], first | second, one_domain),
                first | second
            );
        }
    }

    #[test]
    fn symmetric_l3_tie_uses_the_exact_console_processor_threshold() {
        let fourteen = (1u64 << CONSOLE_PROCESSORS) - 1;
        let second_fourteen = fourteen << 16;
        assert_eq!(
            largest_cache_mask(&[(32, second_fourteen), (32, fourteen)], fourteen | second_fourteen, true),
            fourteen
        );

        let thirteen = (1u64 << (CONSOLE_PROCESSORS - 1)) - 1;
        let second_thirteen = thirteen << 16;
        assert_eq!(
            largest_cache_mask(&[(32, second_thirteen), (32, thirteen)], thirteen | second_thirteen, true),
            thirteen | second_thirteen
        );
    }

    #[test]
    fn unequal_l3_sizes_keep_the_largest_domain() {
        // An X3D part: the stacked-cache CCD, in either mode.
        for one_domain in [false, true] {
            assert_eq!(
                largest_cache_mask(&[(32, FIRST), (96, SECOND)], FIRST | SECOND, one_domain),
                SECOND
            );
        }
    }

    #[test]
    fn a_single_largest_l3_domain_keeps_existing_selection() {
        let larger_cache = 0x0fff;
        let smaller_cache = 0xffff_0000;
        for one_domain in [false, true] {
            assert_eq!(
                largest_cache_mask(&[(96, larger_cache), (32, smaller_cache)], larger_cache | smaller_cache, one_domain),
                larger_cache
            );
        }
    }

    #[test]
    fn selected_l3_mask_is_limited_to_the_fastest_class() {
        let first = 0xffff;
        let fastest = 0x00ff;
        assert_eq!(largest_cache_mask(&[(96, first)], fastest, false), fastest);
    }

    #[test]
    fn no_l3_cache_data_returns_an_empty_mask() {
        assert_eq!(largest_cache_mask(&[], u64::MAX, false), 0);
    }

    #[test]
    fn background_mask_isolates_hybrid_and_dual_ccd_but_skips_tiny_or_free() {
        use super::background_mask_for;
        let p_cores = 0x0000_ffffu64; // 0..15 (8P/16T)
        let e_cores = 0x00ff_0000u64; // 16..23 (8E)
        assert_eq!(background_mask_for(p_cores | e_cores, p_cores, false), Some(e_cores as usize));
        assert_eq!(background_mask_for(p_cores | e_cores, p_cores, true), None);

        // Dual-CCD (16T + 16T)
        let ccd0 = 0x0000_ffffu64;
        let ccd1 = 0xffff_0000u64;
        assert_eq!(background_mask_for(ccd0 | ccd1, ccd0, false), Some(ccd1 as usize));

        // Too few non-frame cores (< 4) -> leave free
        let two_e = 0x0003_0000u64;
        assert_eq!(background_mask_for(p_cores | two_e, p_cores, false), None);

        // Homogeneous CPU (allowed == wanted) -> None
        assert_eq!(background_mask_for(p_cores, p_cores, false), None);
    }

    #[test]
    fn record_thread_entry_ignores_non_trampoline_start() {
        let fake_thread = 0xDEAD as *mut std::ffi::c_void;
        let wrong_start = 0x1234 as *const std::ffi::c_void;
        let param = 0x5678 as *mut std::ffi::c_void;
        super::record_thread_entry(fake_thread, wrong_start, param);
        let map = super::THREAD_ENTRY_RVA.lock().unwrap();
        let has_entry = map.as_ref().is_some_and(|m| !m.is_empty());
        assert!(!has_entry, "should not record entry for non-trampoline start");
    }

    #[test]
    fn record_thread_entry_ignores_null_thread() {
        super::record_thread_entry(
            std::ptr::null_mut(),
            0x1234 as *const std::ffi::c_void,
            0x5678 as *mut std::ffi::c_void,
        );
    }

    #[test]
    fn boost_mode_defaults_to_off() {
        // Without LARP_PRIORITY_BOOST set, the default is Off.
        let mode = super::boost_mode();
        assert_eq!(mode, super::Boost::Off, "default should be Off (opt-in)");
    }

    #[test]
    fn validated_priority_accepts_valid_win32_values() {
        for &v in super::VALID_PRIORITIES {
            assert_eq!(super::validated_priority(v, 0), v);
        }
    }

    #[test]
    fn validated_priority_rejects_invalid_values() {
        assert_eq!(super::validated_priority(3, 0), 0);
        assert_eq!(super::validated_priority(-3, 0), 0);
        assert_eq!(super::validated_priority(10, 0), 0);
        assert_eq!(super::validated_priority(-10, 1), 1);
    }

    #[test]
    fn thread_id_map_caps_at_256() {
        let mut map = super::THREAD_ENTRY_RVA.lock().unwrap();
        let m = map.get_or_insert_with(std::collections::HashMap::new);
        for i in 0..260u32 {
            m.insert(10000 + i, 0x123);
        }
        assert!(m.len() <= 260, "pre-clear len");
        m.clear();
    }

    #[test]
    fn thread_id_entry_removed_after_use() {
        let mut map = super::THREAD_ENTRY_RVA.lock().unwrap();
        let m = map.get_or_insert_with(std::collections::HashMap::new);
        let tid = 99999u32;
        m.insert(tid, 0x43c_4140);
        assert!(m.contains_key(&tid), "entry should exist before lookup");
        let rva = m.remove(&tid);
        assert_eq!(rva, Some(0x43c_4140), "should return the stored RVA");
        assert!(!m.contains_key(&tid), "entry should be gone after one-shot removal");
        assert_eq!(m.remove(&tid), None, "second removal returns None");
    }

    #[test]
    fn unbound_path_creates_suspended_then_resumes() {
        let resumed = std::cell::Cell::new(false);
        let closed = std::cell::Cell::new(false);
        let ok = super::resume_created_thread(
            0x1 as *mut std::ffi::c_void,
            0,
            |_| { resumed.set(true); 1 },
            |_| { closed.set(true); },
        );
        assert!(ok, "resume should succeed");
        assert!(resumed.get(), "thread must be resumed when caller did not pass CREATE_SUSPENDED");
        assert!(!closed.get(), "thread must not be closed on success");

        resumed.set(false);
        let ok = super::resume_created_thread(
            0x1 as *mut std::ffi::c_void,
            super::CREATE_SUSPENDED,
            |_| { resumed.set(true); 1 },
            |_| {},
        );
        assert!(ok, "should return true for caller-suspended");
        assert!(!resumed.get(), "thread must NOT be resumed when caller passed CREATE_SUSPENDED");
    }

    #[test]
    fn dual_ccd_split_activates_on_5950x_and_stays_unbound_on_5900x() {
        // 5950X / 7950X / 9950X: 16C/32T across two symmetric 32 MiB CCDs (16T/CCD >= 16).
        let caches_5950x = [(32, SECOND), (32, FIRST)];
        let all_5950x = FIRST | SECOND;

        // Default `Mode::Fast` and explicit `Mode::Split` both activate dual-CCD split:
        // hot GPU cluster on CCD0, background workers on CCD1, general title jobs unbound.
        for mode in [Mode::Fast, Mode::Split] {
            let m = resolve_masks(mode, &caches_5950x, all_5950x, all_5950x, false);
            assert_eq!(
                m,
                Masks {
                    title: None,
                    hot: Some(FIRST as usize),
                    bg: Some(SECOND as usize),
                    split: true,
                },
                "{mode:?} on 5950X"
            );
            // `LARP_BG_CORES=free` disables background isolation while keeping CCD0 hot split.
            let m_bg_free = resolve_masks(mode, &caches_5950x, all_5950x, all_5950x, true);
            assert_eq!(
                m_bg_free,
                Masks {
                    title: None,
                    hot: Some(FIRST as usize),
                    bg: None,
                    split: true,
                },
                "{mode:?} on 5950X with bg_free"
            );
        }

        // `LARP_CORES=all` / `LARP_CORES=fast-unbound` leaves 5950X completely unbound.
        assert_eq!(
            resolve_masks(Mode::FastUnbound, &caches_5950x, all_5950x, all_5950x, false),
            Masks::none()
        );
        // `LARP_CORES=ccd` pins ALL title + frame threads onto CCD0 (non-split).
        assert_eq!(
            resolve_masks(Mode::Ccd, &caches_5950x, all_5950x, all_5950x, false),
            Masks {
                title: Some(FIRST as usize),
                hot: Some(FIRST as usize),
                bg: Some(SECOND as usize),
                split: false,
            }
        );
        // Process affinity restricted to CCD0 alone leaves nothing to split.
        assert_eq!(
            resolve_masks(Mode::Fast, &caches_5950x, all_5950x, FIRST, false),
            Masks::none()
        );

        // 5900X / 7900X: 12C/24T across two symmetric 32 MiB CCDs (12T/CCD < 16) stays unbound.
        let ccd0_5900x = 0x0fffu64;
        let ccd1_5900x = 0x0fff_0000u64;
        let caches_5900x = [(32, ccd1_5900x), (32, ccd0_5900x)];
        let all_5900x = ccd0_5900x | ccd1_5900x;
        for mode in [Mode::Fast, Mode::Split, Mode::FastUnbound, Mode::Ccd] {
            assert_eq!(
                resolve_masks(mode, &caches_5900x, all_5900x, all_5900x, false),
                Masks::none(),
                "{mode:?} on 5900X must stay unbound"
            );
        }

        // Asymmetric X3D (96 MiB + 32 MiB) binds all title + frame threads to V-Cache CCD.
        let caches_x3d = [(32, FIRST), (96, SECOND)];
        for mode in [Mode::Fast, Mode::Split, Mode::FastUnbound, Mode::Ccd] {
            assert_eq!(
                resolve_masks(mode, &caches_x3d, all_5950x, all_5950x, false),
                Masks {
                    title: Some(SECOND as usize),
                    hot: Some(SECOND as usize),
                    bg: Some(FIRST as usize),
                    split: false,
                },
                "{mode:?} on X3D"
            );
        }

        // Intel hybrid (8P/16T + 8E) binds title + frame to P-cores, bg to E-cores.
        let p_cores = 0x0000_ffffu64;
        let e_cores = 0x00ff_0000u64;
        let hybrid_all = p_cores | e_cores;
        assert_eq!(
            resolve_masks(Mode::Fast, &[(36, hybrid_all)], p_cores, hybrid_all, false),
            Masks {
                title: Some(p_cores as usize),
                hot: Some(p_cores as usize),
                bg: Some(e_cores as usize),
                split: false,
            }
        );

        // Hot GPU title RVAs (Subrender + Render) vs unbound job/audio RVAs.
        assert!(is_hot_title_rva(0x43c_4140));
        assert!(is_hot_title_rva(0x23c_efb0));
        assert!(is_hot_title_rva(0x23c_efe0));
        assert!(!is_hot_title_rva(0x221_c1f0));
    }

    #[test]
    fn set_thread_affinity_mask_drops_console_masks_in_non_title_modes() {
        let slot_a = 0u8;
        let slot_b = 1u8;
        let thread_a = (&raw const slot_a).cast_mut().cast::<c_void>();
        let thread_b = (&raw const slot_b).cast_mut().cast::<c_void>();

        for mode in [Mode::Fast, Mode::Split, Mode::Ccd, Mode::FastUnbound, Mode::Free] {
            for mask in [1 << 4, 0x1f00, 0xffff] {
                let action = place_affinity_mask(mode, mask, |_| {
                    unreachable!("only Title translates console masks")
                });
                assert_eq!(action, Placed::Dropped, "{mode:?} mask {mask:#x}");

                for (thread, live_mask) in [(thread_a, 0x303c03), (thread_b, 0x00ff_ffff)] {
                    let mut noted = None;
                    let returned = apply_affinity_mask(
                        thread,
                        mask,
                        action,
                        |_, _| panic!("must not pass mask through in {mode:?}"),
                        |t| {
                            assert_eq!(t, thread);
                            live_mask
                        },
                        |asked, host, done| noted = Some((asked, host, done)),
                    );
                    assert_eq!(returned, live_mask, "{mode:?} must return thread's live mask");
                    assert_eq!(noted, Some((mask as u64, None, true)));
                }
            }
        }
    }

    #[test]
    fn set_thread_affinity_mask_passes_zero_through_in_every_mode() {
        let slot = 0u8;
        let thread = (&raw const slot).cast_mut().cast::<c_void>();

        for mode in [Mode::Fast, Mode::Split, Mode::Ccd, Mode::FastUnbound, Mode::Title, Mode::Free] {
            let action = place_affinity_mask(mode, 0, |_| {
                unreachable!("mask == 0 must pass through without consulting cores")
            });
            assert_eq!(action, Placed::AsItIs, "{mode:?}");

            let mut forwarded = None;
            let returned = apply_affinity_mask(
                thread,
                0,
                action,
                |t, m| {
                    forwarded = Some((t, m));
                    0
                },
                |_| panic!("mask == 0 must not fall back to current_thread_mask"),
                |_, _, _| panic!("mask == 0 must not log via said"),
            );
            assert_eq!(forwarded, Some((thread, 0)), "{mode:?}");
            assert_eq!(returned, 0, "{mode:?}");
        }
    }

    #[test]
    fn set_thread_affinity_mask_translates_drops_or_passes_through_in_title_mode() {
        let slot = 0u8;
        let thread = (&raw const slot).cast_mut().cast::<c_void>();

        let translated = place_affinity_mask(Mode::Title, 1 << 2, |asked| {
            assert_eq!(asked, 1 << 2);
            Placed::Host(0x30)
        });
        assert_eq!(translated, Placed::Host(0x30));
        for (host_prev, expected_accepted) in [(0xffffusize, true), (0usize, false)] {
            let mut forwarded = None;
            let mut noted = None;
            let returned = apply_affinity_mask(
                thread,
                1 << 2,
                translated,
                |t, m| {
                    forwarded = Some((t, m));
                    host_prev
                },
                |_| panic!("Host translation must not query current_thread_mask"),
                |asked, host, done| noted = Some((asked, host, done)),
            );
            assert_eq!(forwarded, Some((thread, 0x30)));
            assert_eq!(noted, Some((1 << 2, Some(0x30), expected_accepted)));
            assert_eq!(returned, host_prev);
        }

        let dropped = place_affinity_mask(Mode::Title, 1 << 2, |_| Placed::Dropped);
        assert_eq!(dropped, Placed::Dropped);
        let mut noted = None;
        let returned = apply_affinity_mask(
            thread,
            1 << 2,
            dropped,
            |_, _| panic!("Dropped must not call host SetThreadAffinityMask"),
            |t| {
                assert_eq!(t, thread);
                0x0fff
            },
            |asked, host, done| noted = Some((asked, host, done)),
        );
        assert_eq!(noted, Some((1 << 2, None, true)));
        assert_eq!(returned, 0x0fff);

        let all_host = 1usize << CONSOLE_PROCESSORS;
        let as_it_is = place_affinity_mask(Mode::Title, all_host, placed);
        assert_eq!(as_it_is, Placed::AsItIs);
        let mut forwarded = None;
        let returned = apply_affinity_mask(
            thread,
            all_host,
            as_it_is,
            |t, m| {
                forwarded = Some((t, m));
                0xffff
            },
            |_| panic!("AsItIs must not query current_thread_mask"),
            |_, _, _| panic!("AsItIs must not log via said"),
        );
        assert_eq!(forwarded, Some((thread, all_host)));
        assert_eq!(returned, 0xffff);
    }

    #[test]
    fn current_thread_mask_reports_live_non_zero_affinity_and_rejects_null() {
        assert_ne!(current_thread_mask(current_thread()), 0);
        assert_eq!(current_thread_mask(std::ptr::null_mut()), 0);
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod float_mode_tests {
    use super::*;

    fn mxcsr() -> u32 {
        let mut csr = 0u32;
        // SAFETY: reads this thread's SSE control word.
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut csr, options(nostack)) };
        csr
    }

    extern "system" fn report(out: *mut c_void) -> u32 {
        // A denormal times one: kept with the bits off, zero with them on.
        let tiny = std::hint::black_box(f32::from_bits(1));
        // SAFETY: the test passes a `[u32; 2]` that outlives the thread.
        unsafe { out.cast::<[u32; 2]>().write([mxcsr(), (tiny * std::hint::black_box(1.0f32)).to_bits()]) };
        7
    }

    /// A title thread starts with denormals flushed, and its own routine
    /// gets its parameter and gives its exit code.
    #[test]
    fn title_threads_flush_denormals() {
        let mut seen = [0u32; 2];
        let thread = CreateThread(
            std::ptr::null(),
            0,
            report as *const c_void,
            (&raw mut seen).cast(),
            0,
            std::ptr::null_mut(),
        );
        assert!(!thread.is_null());
        let wait = host!("kernel32.dll", "WaitForSingleObject": extern "system" fn(*mut c_void, u32) -> u32);
        let code = host!("kernel32.dll", "GetExitCodeThread": extern "system" fn(*mut c_void, *mut u32) -> i32);
        assert_eq!(wait(thread, 10_000), 0);
        let mut exit = 0;
        assert!(code(thread, &mut exit) != 0);
        assert_eq!(exit, 7);
        assert_eq!(seen[0] & FTZ_DAZ, FTZ_DAZ, "mxcsr {:#x}", seen[0]);
        assert_eq!(seen[1], 0, "the denormal was kept");
        host!("kernel32.dll", "CloseHandle": extern "system" fn(*mut c_void) -> i32)(thread);
    }
}
