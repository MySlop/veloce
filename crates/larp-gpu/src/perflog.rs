//! Compact, anomaly-only stutter & session performance logger (`LARP_LOG_PERF`, Schema v4).
//!
//! Designed for near-zero overhead during normal play:
//! - Disabled by default (`LARP_LOG_PERF` unset or `0`/`off`/`false`/`no`): a
//!   single relaxed `AtomicBool` load on hot paths, no background thread, no file.
//! - Enabled (`LARP_LOG_PERF=1` or an explicit file path): writes a compact
//!   timestamped JSONL file (`logs\perf-YYYYMMDD-HHMMSS.jsonl` by default) via a
//!   non-blocking bounded channel (`try_send`) to a background writer thread.
//! - Smooth frames perform zero heap allocations, zero locks, and zero I/O:
//!   only monotonic atomic counter reads and a fixed 128-bucket stack histogram.
//! - Schema v4 builds on v3 with unified `alloc_ms` + `heap_alloc_ms`,
//!   `PlacedRT` + `CardRtPersistent` bucket attribution, `WHY_CARD_RESULTS` wait
//!   separation, `lists_cap`/`lists_peak`/`lists_waits`, per-minute `gpu_wait_ms`/
//!   `wait_by`, RT sub-stage timing split (`rt_b_ms`/`rt_u_ms`/`rt_r_ms`/`rt_blk_ms`)
//!   + per-minute RT counts, `comm_by` on hitches, `tex_srv_placed`/
//!   `tex_srv_small_placed`, and mip pre-creation/deferral counters.
//!
//! Uses `LARP_LOG_*` environment variables (already in `RUNTIME_ONLY_PREFIXES`
//! in `pipeline/manifest.rs`), so toggling it never invalidates shader caches
//! or warm manifests (`Cache: NONE`).

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// JSONL telemetry schema version.
const SCHEMA_VERSION: u32 = 4;
/// Default hitch duration threshold in milliseconds (tuned for 30 fps play).
const DEFAULT_HITCH_MS: f64 = 45.0;
/// Default frame-to-frame jump threshold in milliseconds for in-world micro-stutters.
const DEFAULT_JUMP_MS: f64 = 15.0;
/// Minimum absolute frame time (ms) for a jump-only trigger so 16->31 ms pacing
/// adjustments are not misclassified as stutters.
const JUMP_FLOOR_MS: f64 = 38.0;
/// Minimum draws in a frame to treat it as active gameplay ("world") rather
/// than a menu or loading screen.
const WORLD_DRAWS_MIN: u64 = 200;
/// Hard-stall threshold (ms) still logged even during loading/menu screens.
const LOADING_STALL_MS: f64 = 250.0;
/// Startup warmup window (seconds) during which minor hitches are skipped
/// unless they exceed [`WARMUP_STALL_MS`].
const WARMUP_SECS: f64 = 5.0;
const WARMUP_STALL_MS: f64 = 500.0;
/// Maximum hitch JSONL lines emitted per 1-second bucket (anti-spam).
const MAX_HITCHES_PER_SEC: u32 = 4;
/// Bounded channel capacity between present thread and disk writer thread.
const CHANNEL_CAP: usize = 256;
/// Number of worst in-world hitches kept for the end-of-session summary.
const TOP_HITCHES_MAX: usize = 10;
/// Number of `LATE_WAITED` reason buckets mirrored from `crate::host`.
const WAIT_BUCKETS: usize = 12;
/// `crate::host` wait reason index for in-flight command-list cap (`LATE_MOST`).
pub(crate) const WHY_MOST: usize = 8;
/// `crate::host` wait reason index for `CardWork::differs` result-ring pressure.
pub(crate) const WHY_CARD_RESULTS: usize = 11;
/// Seconds between periodic `minute` checkpoints.
const MINUTE_INTERVAL_SECS: u64 = 60;

// ---------------------------------------------------------------------------
// Calibrated low-overhead x86_64 RDTSC timer (~2 ns vs ~30 ns QPC)
// ---------------------------------------------------------------------------

/// Fixed-point Q32 multiplier: `ns = ((delta_ticks as u128) * SCALE_Q32) >> 32`.
static TSC_NS_PER_TICK_Q32: OnceLock<u64> = OnceLock::new();

#[cfg(target_arch = "x86_64")]
#[inline]
fn raw_tsc() -> u64 {
    // SAFETY: RDTSC is always available on x86_64 and reads the invariant TSC.
    unsafe { core::arch::x86_64::_rdtsc() }
}

#[cfg(target_arch = "x86_64")]
fn calibrate_tsc_q32() -> u64 {
    let t0 = Instant::now();
    let c0 = raw_tsc();
    // Brief 2 ms spin for ~0.2% calibration accuracy (runs once at logger init).
    while t0.elapsed() < Duration::from_millis(2) {
        std::hint::spin_loop();
    }
    let dt_ns = t0.elapsed().as_nanos().max(1);
    let dc = raw_tsc().saturating_sub(c0).max(1) as u128;
    let q32 = (dt_ns << 32) / dc;
    q32.clamp(1, u64::MAX as u128) as u64
}

#[inline]
pub(crate) fn rdtsc_now() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        raw_tsc()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        static EPOCH: OnceLock<Instant> = OnceLock::new();
        EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as u64
    }
}

#[inline]
pub(crate) fn rdtsc_delta_ns(start: u64) -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let delta = raw_tsc().saturating_sub(start) as u128;
        let scale = *TSC_NS_PER_TICK_Q32.get_or_init(calibrate_tsc_q32) as u128;
        ((delta.saturating_mul(scale)) >> 32) as u64
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        rdtsc_now().saturating_sub(start)
    }
}

// ---------------------------------------------------------------------------
// Global enable flag & monotonic hot-path counters
// ---------------------------------------------------------------------------

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Number of `prep` substage timers tracked per frame.
pub(crate) const PREP_ASK: usize = 0;
pub(crate) const PREP_STEP: usize = 1;
pub(crate) const PREP_MIP: usize = 2;
pub(crate) const PREP_SEND: usize = 3;
pub(crate) const PREP_SPARSE: usize = 4;
pub(crate) const PREP_CARD: usize = 5;
const PREP_STAGE_COUNT: usize = 6;

/// Allocation bucket indices (0..=12 mirror `heaps::Bucket`; 13..=16 cover external WDDM paths).
pub(crate) const ALLOC_BUCKET_TEX: usize = 13;
pub(crate) const ALLOC_BUCKET_COMM: usize = 14;
pub(crate) const ALLOC_BUCKET_SLAB: usize = 15;
pub(crate) const ALLOC_BUCKET_PLACEDRT: usize = 16;
const ALLOC_BUCKETS: usize = 17;

static PREP_US: AtomicU64 = AtomicU64::new(0);
static PREP_STAGE_US: [AtomicU64; PREP_STAGE_COUNT] = [const { AtomicU64::new(0) }; PREP_STAGE_COUNT];
static EXEC_US: AtomicU64 = AtomicU64::new(0);
static REC_US: AtomicU64 = AtomicU64::new(0);
static REC_MAX_US: AtomicU64 = AtomicU64::new(0);
static REC_LISTS: AtomicU64 = AtomicU64::new(0);
static SUBMITS: AtomicU64 = AtomicU64::new(0);
static GPU_IDLE_US: AtomicU64 = AtomicU64::new(0);
static REFLEX_SLEEP_US: AtomicU64 = AtomicU64::new(0);

static RT_US: AtomicU64 = AtomicU64::new(0);
static RT_MAX_US: AtomicU64 = AtomicU64::new(0);
static RT_PRE_US: AtomicU64 = AtomicU64::new(0);
static RT_BUILD_US: AtomicU64 = AtomicU64::new(0);
static RT_UPDATE_US: AtomicU64 = AtomicU64::new(0);
static RT_REHYDRATE_US: AtomicU64 = AtomicU64::new(0);
static RT_BLOCK_US: AtomicU64 = AtomicU64::new(0);

static ALLOC_US: AtomicU64 = AtomicU64::new(0);
static HEAPS_MADE: AtomicU64 = AtomicU64::new(0);
static ALLOC_BUCKET_US: [AtomicU64; ALLOC_BUCKETS] = [const { AtomicU64::new(0) }; ALLOC_BUCKETS];
static TEX_ALLOC_US: AtomicU64 = AtomicU64::new(0);
static TEX_HEAPS_MADE: AtomicU64 = AtomicU64::new(0);
static TEX_PLACE_US: AtomicU64 = AtomicU64::new(0);
static PLACEDRT_MADE: AtomicU64 = AtomicU64::new(0);
static PLACEDRT_US: AtomicU64 = AtomicU64::new(0);
/// Source category for committed/reserved D3D12 allocations (`comm_by` in minute logs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum CommKind {
    Rt = 0,
    TexSrv = 1,
    TexRt = 2,
    TexDs = 3,
    Uav = 4,
    Upload = 5,
    Sparse = 6,
}

const COMM_KINDS: usize = 7;
const COMM_KIND_NAMES: [&str; COMM_KINDS] = ["rt", "tex_srv", "tex_rt", "tex_ds", "uav", "up", "sp"];

static COMM_ALLOC_US: AtomicU64 = AtomicU64::new(0);
static COMM_MADE: AtomicU64 = AtomicU64::new(0);
static COMM_BY_COUNT: [AtomicU64; COMM_KINDS] = [const { AtomicU64::new(0) }; COMM_KINDS];

static SEND_FLUSH_US: AtomicU64 = AtomicU64::new(0);
static SEND_COPY_US: AtomicU64 = AtomicU64::new(0);
static SEND_SCAT_US: AtomicU64 = AtomicU64::new(0);

static SRV_FLIPS: AtomicU64 = AtomicU64::new(0);
static SRV_FLIP_US: AtomicU64 = AtomicU64::new(0);
static MIP_DEFERRED: AtomicU64 = AtomicU64::new(0);
static MIP_DRAIN_PLACED: AtomicU64 = AtomicU64::new(0);
static TEX_BLOCKS_DEFERRED: AtomicU64 = AtomicU64::new(0);
static THIN_LVL: AtomicU64 = AtomicU64::new(0);
static PACK_MOVED: AtomicU64 = AtomicU64::new(0);
static PACK_BYTES: AtomicU64 = AtomicU64::new(0);

static WAIT_US: [AtomicU64; WAIT_BUCKETS] = [const { AtomicU64::new(0) }; WAIT_BUCKETS];
static LISTS_PEAK: AtomicU64 = AtomicU64::new(0);
static LISTS_WAITS: AtomicU64 = AtomicU64::new(0);
static COPY_NS: AtomicU64 = AtomicU64::new(0);
static COPY_BYTES: AtomicU64 = AtomicU64::new(0);
static COPY_BACK_US: AtomicU64 = AtomicU64::new(0);
static COPY_BACK_BYTES: AtomicU64 = AtomicU64::new(0);
static PIPE_DROPS: AtomicU64 = AtomicU64::new(0);
static REMAPS: AtomicU64 = AtomicU64::new(0);
static REMAP_WAIT_US: AtomicU64 = AtomicU64::new(0);
static MIP_UPLOADS: AtomicU64 = AtomicU64::new(0);
static MIP_BYTES: AtomicU64 = AtomicU64::new(0);

// Latest cached DXGI memory figures (bytes), updated once per frame by `cardmem::look`.
static VRAM_USED: AtomicU64 = AtomicU64::new(0);
static VRAM_TARGET: AtomicU64 = AtomicU64::new(0);
static VRAM_BUDGET: AtomicU64 = AtomicU64::new(0);
static VRAM_SHARED: AtomicU64 = AtomicU64::new(0);

static DROPPED_EVENTS: AtomicU64 = AtomicU64::new(0);
static ENV_LOGGED: AtomicBool = AtomicBool::new(false);
static LAZY_ENV: Mutex<LazyEnvState> = Mutex::new(LazyEnvState::new());

#[inline]
pub(crate) fn is_enabled() -> bool {
    ENABLED.load(Relaxed)
}

#[inline]
pub(crate) fn note_prep_us(us: u64) {
    if ENABLED.load(Relaxed) {
        PREP_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_prep_stage_us(stage: usize, us: u64) {
    if ENABLED.load(Relaxed) && stage < PREP_STAGE_COUNT {
        PREP_STAGE_US[stage].fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_exec_us(us: u64) {
    if ENABLED.load(Relaxed) {
        EXEC_US.fetch_add(us, Relaxed);
        SUBMITS.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rec_us(us: u64) {
    if ENABLED.load(Relaxed) {
        REC_US.fetch_add(us, Relaxed);
        REC_MAX_US.fetch_max(us, Relaxed);
        REC_LISTS.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_gpu_idle_us(us: u64) {
    if ENABLED.load(Relaxed) {
        GPU_IDLE_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_reflex_sleep_us(us: u64) {
    if ENABLED.load(Relaxed) {
        REFLEX_SLEEP_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rt_us(us: u64) {
    if ENABLED.load(Relaxed) {
        RT_US.fetch_add(us, Relaxed);
        RT_MAX_US.fetch_max(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rt_build_us(us: u64) {
    if ENABLED.load(Relaxed) {
        RT_BUILD_US.fetch_add(us, Relaxed);
        RT_US.fetch_add(us, Relaxed);
        RT_MAX_US.fetch_max(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rt_update_us(us: u64) {
    if ENABLED.load(Relaxed) {
        RT_UPDATE_US.fetch_add(us, Relaxed);
        RT_US.fetch_add(us, Relaxed);
        RT_MAX_US.fetch_max(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rt_build_and_update_us(build_us: u64, update_us: u64, total_us: u64) {
    if ENABLED.load(Relaxed) {
        RT_BUILD_US.fetch_add(build_us, Relaxed);
        RT_UPDATE_US.fetch_add(update_us, Relaxed);
        RT_US.fetch_add(total_us, Relaxed);
        RT_MAX_US.fetch_max(total_us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rt_rehydrate_us(us: u64) {
    if ENABLED.load(Relaxed) {
        RT_REHYDRATE_US.fetch_add(us, Relaxed);
        RT_US.fetch_add(us, Relaxed);
        RT_MAX_US.fetch_max(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rt_block_us(us: u64) {
    if ENABLED.load(Relaxed) {
        RT_BLOCK_US.fetch_add(us, Relaxed);
        RT_US.fetch_add(us, Relaxed);
        RT_MAX_US.fetch_max(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_rt_pre_us(us: u64) {
    if ENABLED.load(Relaxed) {
        RT_PRE_US.fetch_add(us, Relaxed);
    }
}

#[allow(dead_code)]
#[inline]
pub(crate) fn note_alloc_us(us: u64, heaps: u64) {
    if ENABLED.load(Relaxed) {
        ALLOC_US.fetch_add(us, Relaxed);
        if heaps > 0 {
            HEAPS_MADE.fetch_add(heaps, Relaxed);
        }
    }
}

#[inline]
pub(crate) fn note_bucket_alloc_us(bucket_idx: usize, us: u64, heaps: u64) {
    if ENABLED.load(Relaxed) {
        ALLOC_US.fetch_add(us, Relaxed);
        if heaps > 0 {
            HEAPS_MADE.fetch_add(heaps, Relaxed);
        }
        ALLOC_BUCKET_US[bucket_idx.min(ALLOC_BUCKETS - 1)].fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_tex_alloc_us(us: u64, heaps: u64) {
    if ENABLED.load(Relaxed) {
        TEX_ALLOC_US.fetch_add(us, Relaxed);
        if heaps > 0 {
            TEX_HEAPS_MADE.fetch_add(heaps, Relaxed);
        }
        ALLOC_BUCKET_US[ALLOC_BUCKET_TEX].fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_tex_place_us(us: u64) {
    if ENABLED.load(Relaxed) {
        TEX_PLACE_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_placedrt_us(us: u64) {
    if ENABLED.load(Relaxed) {
        PLACEDRT_MADE.fetch_add(1, Relaxed);
        PLACEDRT_US.fetch_add(us, Relaxed);
        ALLOC_BUCKET_US[ALLOC_BUCKET_PLACEDRT].fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_comm_alloc_us(kind: CommKind, us: u64) {
    if ENABLED.load(Relaxed) {
        COMM_ALLOC_US.fetch_add(us, Relaxed);
        COMM_MADE.fetch_add(1, Relaxed);
        COMM_BY_COUNT[kind as usize].fetch_add(1, Relaxed);
        ALLOC_BUCKET_US[ALLOC_BUCKET_COMM].fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_slab_alloc_us(us: u64, heaps: u64) {
    if ENABLED.load(Relaxed) {
        ALLOC_US.fetch_add(us, Relaxed);
        if heaps > 0 {
            HEAPS_MADE.fetch_add(heaps, Relaxed);
        }
        ALLOC_BUCKET_US[ALLOC_BUCKET_SLAB].fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_send_flush_us(us: u64) {
    if ENABLED.load(Relaxed) {
        SEND_FLUSH_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_send_copy_us(us: u64) {
    if ENABLED.load(Relaxed) {
        SEND_COPY_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_send_scatter_us(us: u64) {
    if ENABLED.load(Relaxed) {
        SEND_SCAT_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_srv_flips(count: u64, us: u64) {
    if ENABLED.load(Relaxed) {
        SRV_FLIPS.fetch_add(count, Relaxed);
        SRV_FLIP_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_mip_deferred(remaining: u64) {
    if ENABLED.load(Relaxed) {
        MIP_DEFERRED.store(remaining, Relaxed);
    }
}

#[inline]
pub(crate) fn note_mip_drain_placed() {
    if ENABLED.load(Relaxed) {
        MIP_DRAIN_PLACED.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_tex_blocks_deferred() {
    if ENABLED.load(Relaxed) {
        TEX_BLOCKS_DEFERRED.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_lists_peak(in_flight: usize) {
    if ENABLED.load(Relaxed) {
        LISTS_PEAK.fetch_max(in_flight as u64, Relaxed);
    }
}

#[inline]
pub(crate) fn note_thin_level(level: u64) {
    if ENABLED.load(Relaxed) {
        THIN_LVL.store(level, Relaxed);
    }
}

#[inline]
pub(crate) fn note_packer_move(count: u64, bytes: u64) {
    if ENABLED.load(Relaxed) {
        PACK_MOVED.fetch_add(count, Relaxed);
        PACK_BYTES.fetch_add(bytes, Relaxed);
    }
}

#[inline]
pub(crate) fn note_gpu_wait_us(why: usize, us: u64) {
    if ENABLED.load(Relaxed) {
        let idx = why.min(WAIT_BUCKETS - 1);
        WAIT_US[idx].fetch_add(us, Relaxed);
        if idx == WHY_MOST {
            LISTS_WAITS.fetch_add(1, Relaxed);
        }
    }
}

#[inline]
pub(crate) fn note_copy_ns(ns: u64) {
    if ENABLED.load(Relaxed) {
        COPY_NS.fetch_add(ns, Relaxed);
    }
}

#[inline]
pub(crate) fn note_copy_bytes(bytes: u64) {
    if ENABLED.load(Relaxed) {
        COPY_BYTES.fetch_add(bytes, Relaxed);
    }
}

#[inline]
pub(crate) fn note_copy_back_us(us: u64) {
    if ENABLED.load(Relaxed) {
        COPY_BACK_US.fetch_add(us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_copy_back_bytes(bytes: u64) {
    if ENABLED.load(Relaxed) {
        COPY_BACK_BYTES.fetch_add(bytes, Relaxed);
    }
}

#[inline]
pub(crate) fn note_pipe_drop() {
    if ENABLED.load(Relaxed) {
        PIPE_DROPS.fetch_add(1, Relaxed);
    }
}

#[inline]
pub(crate) fn note_remap(wait_us: u64) {
    if ENABLED.load(Relaxed) {
        REMAPS.fetch_add(1, Relaxed);
        REMAP_WAIT_US.fetch_add(wait_us, Relaxed);
    }
}

#[inline]
pub(crate) fn note_mip_upload(count: u64, bytes: u64) {
    if ENABLED.load(Relaxed) {
        MIP_UPLOADS.fetch_add(count, Relaxed);
        MIP_BYTES.fetch_add(bytes, Relaxed);
    }
}

#[inline]
pub(crate) fn note_vram(used: u64, target: u64, budget: u64, shared: u64) {
    if ENABLED.load(Relaxed) {
        VRAM_USED.store(used, Relaxed);
        VRAM_TARGET.store(target, Relaxed);
        VRAM_BUDGET.store(budget, Relaxed);
        VRAM_SHARED.store(shared, Relaxed);
    }
}

struct LazyEnvState {
    runtime: Option<(String, u64, bool)>,
    emitted: bool,
}

impl LazyEnvState {
    const fn new() -> Self {
        Self {
            runtime: None,
            emitted: false,
        }
    }

    fn set_runtime(&mut self, gpu: &str, vram_dedicated_mb: u64, gpu_upload: bool) {
        if self.runtime.is_none() {
            self.runtime = Some((gpu.to_owned(), vram_dedicated_mb, gpu_upload));
        }
    }

    fn take_for_frame(&mut self, vram_budget_mb: u64, cap_fps: u32) -> Option<EnvRecord> {
        if self.emitted {
            return None;
        }
        let (gpu, vram_dedicated_mb, gpu_upload) = self.runtime.as_ref()?;
        self.emitted = true;
        Some(build_env_record(
            gpu,
            *vram_dedicated_mb,
            vram_budget_mb,
            *gpu_upload,
            cap_fps,
        ))
    }
}

fn build_env_record(
    gpu: &str,
    vram_dedicated_mb: u64,
    vram_budget_mb: u64,
    gpu_upload: bool,
    cap_fps: u32,
) -> EnvRecord {
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get() as u64);
    let mut flags = String::new();
    for key in [
        "LARP_FRAME_RATE",
        "LARP_CORES",
        "LARP_TEX_COMPACT",
        "LARP_SWAP_BUFFERS",
        "LARP_PRIORITY_REWRITE",
        "LARP_OPT_RECORD_PRIORITY",
        "LARP_DESCRIPTOR_STRIPES",
        "LARP_COPY_MEMO",
        "LARP_DSTORAGE_WORKERS",
    ] {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            if !flags.is_empty() {
                flags.push(' ');
            }
            flags.push_str(key);
            flags.push('=');
            flags.push_str(&val);
        }
    }
    EnvRecord {
        gpu: gpu.to_owned(),
        vram_dedicated_mb,
        vram_budget_mb,
        cpu_threads: threads,
        gpu_upload,
        cap_fps,
        lists_cap: crate::host::LATE_MOST,
        flags,
    }
}

/// Records static GPU adapter metadata at device creation; the `"env"` JSONL
/// line is emitted lazily on the first presented frame once `cardmem::look()`
/// has populated `vram_budget_mb` and `settings::apply()` has populated `cap_fps`.
pub(crate) fn note_runtime_env(gpu: &str, vram_dedicated_mb: u64, gpu_upload: bool) {
    LAZY_ENV
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_runtime(gpu, vram_dedicated_mb, gpu_upload);
}

fn maybe_emit_env() {
    if ENV_LOGGED.load(Relaxed) {
        return;
    }
    let mut vram_budget_mb = VRAM_BUDGET.load(Relaxed) >> 20;
    if vram_budget_mb == 0
        && let Some(f) = crate::cardmem::figures()
    {
        vram_budget_mb = f.budget >> 20;
    }
    let cap_fps = crate::frame::cap_fps();
    let rec = LAZY_ENV
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_for_frame(vram_budget_mb, cap_fps);
    if let Some(env_rec) = rec {
        ENV_LOGGED.store(true, Relaxed);
        send_nonblocking(Event::Env(env_rec));
    }
}

// ---------------------------------------------------------------------------
// Configuration parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum OutputTarget {
    Off,
    Auto,
    Custom(PathBuf),
}

#[derive(Debug, Clone)]
struct Config {
    path: PathBuf,
    hitch_ms: f64,
    jump_ms: f64,
}

fn parse_target(val: Option<&OsStr>) -> OutputTarget {
    let Some(raw) = val else {
        return OutputTarget::Off;
    };
    let Some(s) = raw.to_str() else {
        return OutputTarget::Custom(PathBuf::from(raw));
    };
    let t = s.trim();
    if t.is_empty()
        || t == "0"
        || t.eq_ignore_ascii_case("off")
        || t.eq_ignore_ascii_case("false")
        || t.eq_ignore_ascii_case("no")
    {
        return OutputTarget::Off;
    }
    if t == "1"
        || t.eq_ignore_ascii_case("on")
        || t.eq_ignore_ascii_case("true")
        || t.eq_ignore_ascii_case("yes")
    {
        return OutputTarget::Auto;
    }
    OutputTarget::Custom(PathBuf::from(t))
}

fn parse_ms(val: Option<&OsStr>, default: f64, min: f64, max: f64) -> f64 {
    val.and_then(OsStr::to_str)
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(min, max))
        .unwrap_or(default)
}

fn auto_log_dir() -> PathBuf {
    if let Some(cache) = std::env::var_os("LARP_CACHE_DIR").filter(|v| !v.is_empty())
        && let Some(parent) = Path::new(&cache).parent()
        && !parent.as_os_str().is_empty()
    {
        return parent.join("logs");
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        if bin_dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(root) = bin_dir.parent()
        {
            return root.join("logs");
        }
        return bin_dir.join("logs");
    }
    PathBuf::from("logs")
}

/// Converts Unix seconds since 1970-01-01 00:00:00 UTC into `(year, month, day, hour, min, sec)`
/// using Howard Hinnant's civil-from-days algorithm (zero external dependencies).
fn unix_secs_to_ymd_hms(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d, hour, min, sec)
}

fn auto_log_path(dir: &Path, unix_secs: u64) -> PathBuf {
    let (y, m, d, hh, mm, ss) = unix_secs_to_ymd_hms(unix_secs);
    dir.join(format!("perf-{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}.jsonl"))
}

fn config_from_env() -> Option<Config> {
    let target = parse_target(std::env::var_os("LARP_LOG_PERF").as_deref());
    let path = match target {
        OutputTarget::Off => return None,
        OutputTarget::Auto => {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            auto_log_path(&auto_log_dir(), secs)
        }
        OutputTarget::Custom(p) => p,
    };
    let hitch_ms = parse_ms(
        std::env::var_os("LARP_LOG_PERF_MS").as_deref(),
        DEFAULT_HITCH_MS,
        10.0,
        1000.0,
    );
    let jump_ms = parse_ms(
        std::env::var_os("LARP_LOG_PERF_JUMP_MS").as_deref(),
        DEFAULT_JUMP_MS,
        5.0,
        500.0,
    );
    Some(Config { path, hitch_ms, jump_ms })
}

// ---------------------------------------------------------------------------
// Fixed-bucket zero-allocation frame-time histogram
// ---------------------------------------------------------------------------

const HIST_BUCKETS: usize = 128;

#[derive(Clone)]
struct Histogram {
    buckets: [u64; HIST_BUCKETS],
    frames: u64,
    total_us: u64,
    max_us: u64,
}

impl Histogram {
    const fn new() -> Self {
        Self {
            buckets: [0; HIST_BUCKETS],
            frames: 0,
            total_us: 0,
            max_us: 0,
        }
    }

    fn bucket_of(us: u64) -> usize {
        if us < 50_000 {
            (us / 500) as usize
        } else {
            (100 + (us - 50_000) / 5_000).min(HIST_BUCKETS as u64 - 1) as usize
        }
    }

    fn bucket_upper_us(idx: usize) -> u64 {
        if idx < 100 {
            (idx as u64 + 1) * 500
        } else if idx < HIST_BUCKETS - 1 {
            50_000 + ((idx - 100) as u64 + 1) * 5_000
        } else {
            u64::MAX
        }
    }

    fn add(&mut self, us: u64) {
        self.buckets[Self::bucket_of(us)] += 1;
        self.frames += 1;
        self.total_us = self.total_us.saturating_add(us);
        if us > self.max_us {
            self.max_us = us;
        }
    }

    fn avg_fps(&self) -> f64 {
        if self.frames == 0 || self.total_us == 0 {
            return 0.0;
        }
        (self.frames as f64) * 1_000_000.0 / (self.total_us as f64)
    }

    fn percentile_ms(&self, p: f64) -> f64 {
        if self.frames == 0 {
            return 0.0;
        }
        let target = ((self.frames as f64 - 1.0) * p.clamp(0.0, 1.0)).round() as u64 + 1;
        let mut seen = 0u64;
        for (i, &count) in self.buckets.iter().enumerate() {
            seen += count;
            if seen >= target {
                let upper = Self::bucket_upper_us(i).min(self.max_us);
                return upper as f64 / 1000.0;
            }
        }
        self.max_us as f64 / 1000.0
    }

    fn low1_fps(&self) -> f64 {
        let p99 = self.percentile_ms(0.99);
        if p99 <= 0.0 { 0.0 } else { 1000.0 / p99 }
    }

    fn max_ms(&self) -> f64 {
        self.max_us as f64 / 1000.0
    }
}

// ---------------------------------------------------------------------------
// Bottleneck tags, wait reasons, and allocation bucket names
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Tag {
    VramSpill = 0,
    PipelineCompile = 1,
    GpuWait = 2,
    RemapWait = 3,
    CopyBack = 4,
    RtBuild = 5,
    MipUpload = 6,
    CpuPrep = 7,
    TitleCpu = 8,
    DrawRecord = 9,
    HeapAlloc = 10,
    CpuSend = 11,
    GpuBound = 12,
    SparseMap = 13,
}

const TAG_COUNT: usize = 14;
const ALL_TAGS: [Tag; TAG_COUNT] = [
    Tag::VramSpill,
    Tag::PipelineCompile,
    Tag::GpuWait,
    Tag::RemapWait,
    Tag::CopyBack,
    Tag::RtBuild,
    Tag::MipUpload,
    Tag::CpuPrep,
    Tag::TitleCpu,
    Tag::DrawRecord,
    Tag::HeapAlloc,
    Tag::CpuSend,
    Tag::GpuBound,
    Tag::SparseMap,
];

impl Tag {
    const fn as_str(self) -> &'static str {
        match self {
            Tag::VramSpill => "vram_spill",
            Tag::PipelineCompile => "pipeline_compile",
            Tag::GpuWait => "gpu_wait",
            Tag::RemapWait => "remap_wait",
            Tag::CopyBack => "copy_back",
            Tag::RtBuild => "rt_build",
            Tag::MipUpload => "mip_upload",
            Tag::CpuPrep => "cpu_prep",
            Tag::TitleCpu => "title_cpu",
            Tag::DrawRecord => "draw_record",
            Tag::HeapAlloc => "heap_alloc",
            Tag::CpuSend => "cpu_send",
            Tag::GpuBound => "gpu_bound",
            Tag::SparseMap => "sparse_map",
        }
    }
}

fn wait_reason_name(idx: usize) -> &'static str {
    match idx {
        2 => "present_sync",
        4 => "value_wait",
        5 => "stale_write",
        6 => "title_read",
        7 => "step_settle",
        WHY_MOST => "lists_cap",
        10 => "fence_wait",
        WHY_CARD_RESULTS => "card_results",
        _ => "other",
    }
}

fn alloc_bucket_name(idx: usize) -> &'static str {
    match idx {
        0 => "CardGeometry",
        1 => "CardRtPositions",
        2 => "CardRtStructures",
        3 => "CardRtSlabs",
        4 => "CardRtTransient",
        5 => "CardCopies",
        6 => "CardCopiesSmall",
        7 => "CardStreamScratch",
        8 => "CardPersistent",
        9 => "Upload",
        10 => "ReadBack",
        11 => "Shared",
        12 => "CardRtPersistent",
        ALLOC_BUCKET_TEX => "TexHeap",
        ALLOC_BUCKET_COMM => "Committed",
        ALLOC_BUCKET_SLAB => "OwnedSlab",
        ALLOC_BUCKET_PLACEDRT => "PlacedRT",
        _ => "other",
    }
}

fn dominant_bucket<const N: usize>(buckets: &[u64; N], name_fn: fn(usize) -> &'static str) -> (&'static str, u64) {
    let mut total = 0u64;
    let mut best_idx = 0usize;
    let mut best_us = 0u64;
    for (i, &us) in buckets.iter().enumerate() {
        total = total.saturating_add(us);
        if us > best_us {
            best_us = us;
            best_idx = i;
        }
    }
    if total == 0 {
        ("none", 0)
    } else {
        (name_fn(best_idx), total)
    }
}

fn compute_gpu_busy_pct(idle_us: u64, dt_us: u64) -> u64 {
    if dt_us == 0 {
        return 0;
    }
    let busy = dt_us.saturating_sub(idle_us);
    ((busy.saturating_mul(100)) / dt_us).min(100)
}

// ---------------------------------------------------------------------------
// Per-frame counter snapshot & delta
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct CounterSnapshot {
    prep_us: u64,
    prep_stage_us: [u64; PREP_STAGE_COUNT],
    exec_us: u64,
    rec_us: u64,
    rec_max_us: u64,
    rec_lists: u64,
    submits: u64,
    gpu_idle_us: u64,
    reflex_sleep_us: u64,
    rt_us: u64,
    rt_max_us: u64,
    rt_pre_us: u64,
    rt_build_us: u64,
    rt_update_us: u64,
    rt_rehydrate_us: u64,
    rt_block_us: u64,
    alloc_us: u64,
    heaps_made: u64,
    alloc_bucket_us: [u64; ALLOC_BUCKETS],
    tex_alloc_us: u64,
    tex_heaps_made: u64,
    tex_place_us: u64,
    placedrt_n: u64,
    placedrt_us: u64,
    comm_alloc_us: u64,
    comm_made: u64,
    comm_by_count: [u64; COMM_KINDS],
    tex_srv_placed: u64,
    tex_srv_small_placed: u64,
    mip_precreated: u64,
    mip_early_held: u64,
    mip_drain_placed: u64,
    tex_blocks_deferred: u64,
    lists_peak: u64,
    lists_waits: u64,
    send_flush_us: u64,
    send_copy_us: u64,
    send_scat_us: u64,
    srv_flips: u64,
    srv_flip_us: u64,
    pack_moved: u64,
    pack_bytes: u64,
    wait_us: [u64; WAIT_BUCKETS],
    copy_ns: u64,
    copy_bytes: u64,
    copy_back_us: u64,
    copy_back_bytes: u64,
    draws: u64,
    pipe_drops: u64,
    remaps: u64,
    remap_wait_us: u64,
    mip_uploads: u64,
    mip_bytes: u64,
    rt_builds: u64,
    rt_rehydrates: u64,
    rt_updates: u64,
    rt_tops: u64,
    rt_pre_hits: u64,
    rt_pre_misses: u64,
    pager_refused: u64,
}

impl CounterSnapshot {
    fn read_now() -> Self {
        let (rt_builds, rt_rehydrates, rt_updates, rt_tops, rt_pre_hits, rt_pre_misses) = crate::rt::perf_counts();
        let (tex_srv_placed, tex_srv_small_placed) = crate::texheap::title_srv_placed_counts();
        let (mip_precreated, mip_early_held) = crate::mips::early_stats();
        Self {
            prep_us: PREP_US.load(Relaxed),
            prep_stage_us: std::array::from_fn(|i| PREP_STAGE_US[i].load(Relaxed)),
            exec_us: EXEC_US.load(Relaxed),
            rec_us: REC_US.load(Relaxed),
            rec_max_us: REC_MAX_US.swap(0, Relaxed),
            rec_lists: REC_LISTS.load(Relaxed),
            submits: SUBMITS.load(Relaxed),
            gpu_idle_us: GPU_IDLE_US.load(Relaxed),
            reflex_sleep_us: REFLEX_SLEEP_US.load(Relaxed),
            rt_us: RT_US.load(Relaxed),
            rt_max_us: RT_MAX_US.swap(0, Relaxed),
            rt_pre_us: RT_PRE_US.load(Relaxed),
            rt_build_us: RT_BUILD_US.load(Relaxed),
            rt_update_us: RT_UPDATE_US.load(Relaxed),
            rt_rehydrate_us: RT_REHYDRATE_US.load(Relaxed),
            rt_block_us: RT_BLOCK_US.load(Relaxed),
            alloc_us: ALLOC_US.load(Relaxed),
            heaps_made: HEAPS_MADE.load(Relaxed),
            alloc_bucket_us: std::array::from_fn(|i| ALLOC_BUCKET_US[i].load(Relaxed)),
            tex_alloc_us: TEX_ALLOC_US.load(Relaxed),
            tex_heaps_made: TEX_HEAPS_MADE.load(Relaxed),
            tex_place_us: TEX_PLACE_US.load(Relaxed),
            placedrt_n: PLACEDRT_MADE.load(Relaxed),
            placedrt_us: PLACEDRT_US.load(Relaxed),
            comm_alloc_us: COMM_ALLOC_US.load(Relaxed),
            comm_made: COMM_MADE.load(Relaxed),
            comm_by_count: std::array::from_fn(|i| COMM_BY_COUNT[i].load(Relaxed)),
            tex_srv_placed,
            tex_srv_small_placed,
            mip_precreated,
            mip_early_held,
            mip_drain_placed: MIP_DRAIN_PLACED.load(Relaxed),
            tex_blocks_deferred: TEX_BLOCKS_DEFERRED.load(Relaxed),
            lists_peak: LISTS_PEAK.swap(0, Relaxed),
            lists_waits: LISTS_WAITS.load(Relaxed),
            send_flush_us: SEND_FLUSH_US.load(Relaxed),
            send_copy_us: SEND_COPY_US.load(Relaxed),
            send_scat_us: SEND_SCAT_US.load(Relaxed),
            srv_flips: SRV_FLIPS.load(Relaxed),
            srv_flip_us: SRV_FLIP_US.load(Relaxed),
            pack_moved: PACK_MOVED.load(Relaxed),
            pack_bytes: PACK_BYTES.load(Relaxed),
            wait_us: std::array::from_fn(|i| WAIT_US[i].load(Relaxed)),
            copy_ns: COPY_NS.load(Relaxed),
            copy_bytes: COPY_BYTES.load(Relaxed),
            copy_back_us: COPY_BACK_US.load(Relaxed),
            copy_back_bytes: COPY_BACK_BYTES.load(Relaxed),
            draws: crate::draw::drawn(),
            pipe_drops: PIPE_DROPS.load(Relaxed),
            remaps: REMAPS.load(Relaxed),
            remap_wait_us: REMAP_WAIT_US.load(Relaxed),
            mip_uploads: MIP_UPLOADS.load(Relaxed),
            mip_bytes: MIP_BYTES.load(Relaxed),
            rt_builds,
            rt_rehydrates,
            rt_updates,
            rt_tops,
            rt_pre_hits,
            rt_pre_misses,
            pager_refused: crate::pager::refused_total(),
        }
    }

    fn delta_since(&self, prev: &Self, dt_us: u64) -> FrameDelta {
        let wait_delta: [u64; WAIT_BUCKETS] =
            std::array::from_fn(|i| self.wait_us[i].saturating_sub(prev.wait_us[i]));
        let (wait_why, gpu_wait_us) = dominant_bucket(&wait_delta, wait_reason_name);
        let alloc_delta: [u64; ALLOC_BUCKETS] =
            std::array::from_fn(|i| self.alloc_bucket_us[i].saturating_sub(prev.alloc_bucket_us[i]));
        let (alloc_bucket, _) = dominant_bucket(&alloc_delta, alloc_bucket_name);
        let gpu_idle_us = self.gpu_idle_us.saturating_sub(prev.gpu_idle_us);
        FrameDelta {
            prep_us: self.prep_us.saturating_sub(prev.prep_us),
            prep_stage_us: std::array::from_fn(|i| self.prep_stage_us[i].saturating_sub(prev.prep_stage_us[i])),
            exec_us: self.exec_us.saturating_sub(prev.exec_us),
            rec_us: self.rec_us.saturating_sub(prev.rec_us),
            rec_max_us: self.rec_max_us,
            rec_lists: self.rec_lists.saturating_sub(prev.rec_lists),
            submits: self.submits.saturating_sub(prev.submits),
            gpu_idle_us,
            gpu_busy_pct: compute_gpu_busy_pct(gpu_idle_us, dt_us),
            reflex_sleep_us: self.reflex_sleep_us.saturating_sub(prev.reflex_sleep_us),
            cap_fps: crate::frame::cap_fps(),
            rt_us: self.rt_us.saturating_sub(prev.rt_us),
            rt_max_us: self.rt_max_us,
            rt_pre_us: self.rt_pre_us.saturating_sub(prev.rt_pre_us),
            rt_build_us: self.rt_build_us.saturating_sub(prev.rt_build_us),
            rt_update_us: self.rt_update_us.saturating_sub(prev.rt_update_us),
            rt_rehydrate_us: self.rt_rehydrate_us.saturating_sub(prev.rt_rehydrate_us),
            rt_block_us: self.rt_block_us.saturating_sub(prev.rt_block_us),
            alloc_us: self.alloc_us.saturating_sub(prev.alloc_us),
            heaps_made: self.heaps_made.saturating_sub(prev.heaps_made),
            alloc_bucket,
            tex_alloc_us: self.tex_alloc_us.saturating_sub(prev.tex_alloc_us),
            tex_heaps_made: self.tex_heaps_made.saturating_sub(prev.tex_heaps_made),
            tex_place_us: self.tex_place_us.saturating_sub(prev.tex_place_us),
            placedrt_n: self.placedrt_n.saturating_sub(prev.placedrt_n),
            placedrt_us: self.placedrt_us.saturating_sub(prev.placedrt_us),
            comm_alloc_us: self.comm_alloc_us.saturating_sub(prev.comm_alloc_us),
            comm_made: self.comm_made.saturating_sub(prev.comm_made),
            comm_by_count: std::array::from_fn(|i| self.comm_by_count[i].saturating_sub(prev.comm_by_count[i])),
            tex_srv_placed: self.tex_srv_placed.saturating_sub(prev.tex_srv_placed),
            tex_srv_small_placed: self.tex_srv_small_placed.saturating_sub(prev.tex_srv_small_placed),
            mip_precreated: self.mip_precreated.saturating_sub(prev.mip_precreated),
            mip_early_held: self.mip_early_held.saturating_sub(prev.mip_early_held),
            mip_drain_placed: self.mip_drain_placed.saturating_sub(prev.mip_drain_placed),
            tex_blocks_deferred: self.tex_blocks_deferred.saturating_sub(prev.tex_blocks_deferred),
            lists_peak: self.lists_peak,
            lists_waits: self.lists_waits.saturating_sub(prev.lists_waits),
            send_flush_us: self.send_flush_us.saturating_sub(prev.send_flush_us),
            send_copy_us: self.send_copy_us.saturating_sub(prev.send_copy_us),
            send_scat_us: self.send_scat_us.saturating_sub(prev.send_scat_us),
            srv_flips: self.srv_flips.saturating_sub(prev.srv_flips),
            srv_flip_us: self.srv_flip_us.saturating_sub(prev.srv_flip_us),
            mip_deferred: MIP_DEFERRED.load(Relaxed),
            thin_lvl: THIN_LVL.load(Relaxed),
            pack_moved: self.pack_moved.saturating_sub(prev.pack_moved),
            pack_kb: self.pack_bytes.saturating_sub(prev.pack_bytes) >> 10,
            gpu_wait_us,
            wait_by_us: wait_delta,
            wait_why,
            copy_ns: self.copy_ns.saturating_sub(prev.copy_ns),
            copy_kb: self.copy_bytes.saturating_sub(prev.copy_bytes) >> 10,
            copy_back_us: self.copy_back_us.saturating_sub(prev.copy_back_us),
            copy_back_kb: self.copy_back_bytes.saturating_sub(prev.copy_back_bytes) >> 10,
            draws: self.draws.saturating_sub(prev.draws),
            pipe_drop: self.pipe_drops.saturating_sub(prev.pipe_drops),
            pipe_making: crate::pipeline::making() as u64,
            remaps: self.remaps.saturating_sub(prev.remaps),
            remap_wait_us: self.remap_wait_us.saturating_sub(prev.remap_wait_us),
            mip_uploads: self.mip_uploads.saturating_sub(prev.mip_uploads),
            mip_kb: self.mip_bytes.saturating_sub(prev.mip_bytes) >> 10,
            rt_builds: self.rt_builds.saturating_sub(prev.rt_builds),
            rt_rehydrates: self.rt_rehydrates.saturating_sub(prev.rt_rehydrates),
            rt_updates: self.rt_updates.saturating_sub(prev.rt_updates),
            rt_tops: self.rt_tops.saturating_sub(prev.rt_tops),
            rt_pre_hits: self.rt_pre_hits.saturating_sub(prev.rt_pre_hits),
            rt_pre_misses: self.rt_pre_misses.saturating_sub(prev.rt_pre_misses),
            pager_refused: self.pager_refused.saturating_sub(prev.pager_refused),
            vram_used_mb: VRAM_USED.load(Relaxed) >> 20,
            vram_target_mb: VRAM_TARGET.load(Relaxed) >> 20,
            vram_budget_mb: VRAM_BUDGET.load(Relaxed) >> 20,
            shared_mb: VRAM_SHARED.load(Relaxed) >> 20,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct FrameDelta {
    prep_us: u64,
    prep_stage_us: [u64; PREP_STAGE_COUNT],
    exec_us: u64,
    rec_us: u64,
    rec_max_us: u64,
    rec_lists: u64,
    submits: u64,
    gpu_idle_us: u64,
    gpu_busy_pct: u64,
    reflex_sleep_us: u64,
    cap_fps: u32,
    rt_us: u64,
    rt_max_us: u64,
    rt_pre_us: u64,
    rt_build_us: u64,
    rt_update_us: u64,
    rt_rehydrate_us: u64,
    rt_block_us: u64,
    alloc_us: u64,
    heaps_made: u64,
    alloc_bucket: &'static str,
    tex_alloc_us: u64,
    tex_heaps_made: u64,
    tex_place_us: u64,
    placedrt_n: u64,
    placedrt_us: u64,
    comm_alloc_us: u64,
    comm_made: u64,
    comm_by_count: [u64; COMM_KINDS],
    tex_srv_placed: u64,
    tex_srv_small_placed: u64,
    mip_precreated: u64,
    mip_early_held: u64,
    mip_drain_placed: u64,
    tex_blocks_deferred: u64,
    lists_peak: u64,
    lists_waits: u64,
    send_flush_us: u64,
    send_copy_us: u64,
    send_scat_us: u64,
    srv_flips: u64,
    srv_flip_us: u64,
    mip_deferred: u64,
    thin_lvl: u64,
    pack_moved: u64,
    pack_kb: u64,
    gpu_wait_us: u64,
    wait_by_us: [u64; WAIT_BUCKETS],
    wait_why: &'static str,
    copy_ns: u64,
    copy_kb: u64,
    copy_back_us: u64,
    copy_back_kb: u64,
    draws: u64,
    pipe_drop: u64,
    pipe_making: u64,
    remaps: u64,
    remap_wait_us: u64,
    mip_uploads: u64,
    mip_kb: u64,
    rt_builds: u64,
    rt_rehydrates: u64,
    rt_updates: u64,
    rt_tops: u64,
    rt_pre_hits: u64,
    rt_pre_misses: u64,
    pager_refused: u64,
    vram_used_mb: u64,
    vram_target_mb: u64,
    vram_budget_mb: u64,
    shared_mb: u64,
}

fn classify_tag(d: &FrameDelta, dt_ms: f64) -> Tag {
    let prep_ms = d.prep_us as f64 / 1000.0;
    let gpu_wait_ms = d.gpu_wait_us as f64 / 1000.0;
    let remap_ms = d.remap_wait_us as f64 / 1000.0;
    let back_ms = d.copy_back_us as f64 / 1000.0;
    let rt_ms = d.rt_us as f64 / 1000.0;
    let rt_max_ms = d.rt_max_us as f64 / 1000.0;
    let rec_max_ms = d.rec_max_us as f64 / 1000.0;
    let tex_alloc_ms = d.tex_alloc_us as f64 / 1000.0;
    let total_alloc_ms = (d
        .alloc_us
        .saturating_add(d.tex_alloc_us)
        .saturating_add(d.comm_alloc_us)
        .saturating_add(d.placedrt_us)) as f64
        / 1000.0;
    let p_mip_ms = d.prep_stage_us[PREP_MIP] as f64 / 1000.0;
    let p_send_ms = d.prep_stage_us[PREP_SEND] as f64 / 1000.0;
    let p_sp_ms = d.prep_stage_us[PREP_SPARSE] as f64 / 1000.0;

    // 1. Explicit VRAM spill with GPU wait, pipeline compile, and explicit sync waits.
    if d.vram_budget_mb > 0
        && d.vram_used_mb > d.vram_budget_mb
        && d.shared_mb >= 512
        && gpu_wait_ms >= 8.0
    {
        return Tag::VramSpill;
    }
    if d.pipe_drop > 0 || (d.pipe_making > 0 && prep_ms >= 15.0) {
        return Tag::PipelineCompile;
    }
    if gpu_wait_ms >= 10.0 && gpu_wait_ms >= prep_ms && gpu_wait_ms >= rt_ms {
        return Tag::GpuWait;
    }
    if remap_ms >= 8.0 {
        return Tag::RemapWait;
    }
    if back_ms >= 8.0 {
        return Tag::CopyBack;
    }

    // 2. Dominant CPU/WDDM stage among HeapAlloc, SparseMap, MipUpload, RtBuild, CpuSend, CpuPrep.
    //    `MipUpload` never tests total `prep_ms` (so `SparseMap` / `CpuSend` spikes are not
    //    misattributed), and `tex_alloc_ms` is excluded from `MipUpload`'s comparison score so
    //    WDDM texture-block creation stalls attribute to `HeapAlloc`.
    let mut best: Option<(Tag, f64)> = None;
    let mut consider = |tag: Tag, score: f64| {
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((tag, score));
        }
    };
    if total_alloc_ms >= 6.0 {
        consider(Tag::HeapAlloc, total_alloc_ms);
    }
    if p_sp_ms >= 8.0 {
        consider(Tag::SparseMap, p_sp_ms);
    }
    if p_mip_ms >= 10.0 || (d.mip_kb >= 16_384 && p_mip_ms >= 6.0) {
        consider(Tag::MipUpload, (p_mip_ms - tex_alloc_ms).max(0.1));
    }
    if rt_ms >= 12.0 || rt_max_ms >= 8.0 || d.rt_builds.saturating_add(d.rt_rehydrates) >= 64 {
        consider(Tag::RtBuild, rt_ms.max(rt_max_ms).max(0.1));
    }
    if p_send_ms >= 8.0 && p_send_ms >= p_mip_ms {
        consider(Tag::CpuSend, p_send_ms);
    }
    if prep_ms >= 12.0 {
        let other_prep_ms = (prep_ms - p_sp_ms - p_mip_ms - p_send_ms).max(0.0);
        if best.is_none_or(|(_, s)| other_prep_ms > s) {
            best = Some((Tag::CpuPrep, other_prep_ms.max(prep_ms)));
        }
    }
    if let Some((tag, _)) = best {
        return tag;
    }

    // 3. Reflex-paced VRAM spill (GPU busy >= 90% while over budget and spilling to shared).
    if d.vram_budget_mb > 0
        && d.vram_used_mb > d.vram_budget_mb
        && d.shared_mb >= 512
        && d.gpu_busy_pct >= 90
        && rec_max_ms < 20.0
    {
        return Tag::VramSpill;
    }

    // 4. True GPU saturation (including Reflex-paced frames, where 5 s averaged
    //    `gpu_busy_pct` can dip into 80..89% during transient GPU spikes while
    //    Reflex actively sleeps waiting for GPU completion).
    let reflex_ms = d.reflex_sleep_us as f64 / 1000.0;
    if (d.gpu_busy_pct >= 90 || (d.gpu_busy_pct >= 80 && reflex_ms >= 8.0))
        && prep_ms < 10.0
        && total_alloc_ms < 4.0
        && rt_ms < 8.0
        && rec_max_ms < 20.0
    {
        return Tag::GpuBound;
    }

    // 5. Single-list critical-path command recording stall (never multi-threaded `rec_ms` sum).
    if rec_max_ms >= (dt_ms * 0.35).max(16.0) || (rec_max_ms >= 20.0 && d.gpu_busy_pct < 90) {
        return Tag::DrawRecord;
    }

    // 6. Fallback: title CPU game logic / pacing.
    Tag::TitleCpu
}

// ---------------------------------------------------------------------------
// Rate limiter & trigger policy
// ---------------------------------------------------------------------------

struct RateLimiter {
    sec_bucket: u64,
    emitted_in_sec: u32,
    suppressed_since_last: u64,
    total_suppressed: u64,
}

impl RateLimiter {
    const fn new() -> Self {
        Self {
            sec_bucket: u64::MAX,
            emitted_in_sec: 0,
            suppressed_since_last: 0,
            total_suppressed: 0,
        }
    }

    fn allow(&mut self, elapsed_secs: u64) -> Option<u64> {
        if elapsed_secs != self.sec_bucket {
            self.sec_bucket = elapsed_secs;
            self.emitted_in_sec = 0;
        }
        if self.emitted_in_sec < MAX_HITCHES_PER_SEC {
            self.emitted_in_sec += 1;
            let sup = self.suppressed_since_last;
            self.suppressed_since_last = 0;
            Some(sup)
        } else {
            self.suppressed_since_last += 1;
            self.total_suppressed += 1;
            None
        }
    }
}

fn should_log_hitch(
    elapsed_s: f64,
    in_world: bool,
    prev_in_world: bool,
    dt_ms: f64,
    jump_ms: f64,
    hitch_thresh_ms: f64,
    jump_thresh_ms: f64,
) -> bool {
    if elapsed_s < WARMUP_SECS {
        return dt_ms >= WARMUP_STALL_MS;
    }
    if !in_world {
        return dt_ms >= LOADING_STALL_MS;
    }
    if dt_ms >= hitch_thresh_ms {
        return true;
    }
    prev_in_world && jump_ms >= jump_thresh_ms && dt_ms >= JUMP_FLOOR_MS
}

// ---------------------------------------------------------------------------
// Events & JSONL formatting (pure std, no external deps)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct StartRecord {
    commit: String,
    hitch_ms: f64,
    jump_ms: f64,
}

#[derive(Clone)]
struct EnvRecord {
    gpu: String,
    vram_dedicated_mb: u64,
    vram_budget_mb: u64,
    cpu_threads: u64,
    gpu_upload: bool,
    cap_fps: u32,
    lists_cap: usize,
    flags: String,
}

#[derive(Clone)]
struct HitchRecord {
    t_s: f64,
    frame: u64,
    dt_ms: f64,
    jump_ms: f64,
    in_world: bool,
    tag: Tag,
    delta: FrameDelta,
    suppressed: u64,
}

#[derive(Clone, Default)]
struct MinuteAccum {
    world_dt_us: u64,
    gpu_idle_us: u64,
    reflex_sleep_us: u64,
    draws: u64,
    prep_us: u64,
    p_send_us: u64,
    p_mip_us: u64,
    rec_us: u64,
    rec_max_us: u64,
    rt_us: u64,
    rt_builds: u64,
    rt_rehydrates: u64,
    rt_updates: u64,
    rt_tops: u64,
    rt_pre_hits: u64,
    rt_pre_misses: u64,
    alloc_us: u64,
    heaps_made: u64,
    tex_alloc_us: u64,
    tex_heaps_made: u64,
    placedrt_n: u64,
    placedrt_us: u64,
    comm_alloc_us: u64,
    comm_made: u64,
    comm_by_count: [u64; COMM_KINDS],
    tex_srv_placed: u64,
    tex_srv_small_placed: u64,
    mip_precreated: u64,
    mip_early_held: u64,
    mip_drain_placed: u64,
    tex_blocks_deferred: u64,
    lists_peak: u64,
    lists_waits: u64,
    wait_us_by: [u64; WAIT_BUCKETS],
    srv_flips: u64,
    pack_kb: u64,
}

impl MinuteAccum {
    fn add_world(&mut self, dt_us: u64, d: &FrameDelta) {
        self.world_dt_us = self.world_dt_us.saturating_add(dt_us);
        self.gpu_idle_us = self.gpu_idle_us.saturating_add(d.gpu_idle_us);
        self.reflex_sleep_us = self.reflex_sleep_us.saturating_add(d.reflex_sleep_us);
        self.draws = self.draws.saturating_add(d.draws);
        self.prep_us = self.prep_us.saturating_add(d.prep_us);
        self.p_send_us = self.p_send_us.saturating_add(d.prep_stage_us[PREP_SEND]);
        self.p_mip_us = self.p_mip_us.saturating_add(d.prep_stage_us[PREP_MIP]);
        self.rec_us = self.rec_us.saturating_add(d.rec_us);
        self.rec_max_us = self.rec_max_us.saturating_add(d.rec_max_us);
        self.rt_us = self.rt_us.saturating_add(d.rt_us);
        self.rt_builds = self.rt_builds.saturating_add(d.rt_builds);
        self.rt_rehydrates = self.rt_rehydrates.saturating_add(d.rt_rehydrates);
        self.rt_updates = self.rt_updates.saturating_add(d.rt_updates);
        self.rt_tops = self.rt_tops.saturating_add(d.rt_tops);
        self.rt_pre_hits = self.rt_pre_hits.saturating_add(d.rt_pre_hits);
        self.rt_pre_misses = self.rt_pre_misses.saturating_add(d.rt_pre_misses);
        self.alloc_us = self.alloc_us.saturating_add(d.alloc_us);
        self.heaps_made = self.heaps_made.saturating_add(d.heaps_made);
        self.tex_alloc_us = self.tex_alloc_us.saturating_add(d.tex_alloc_us);
        self.tex_heaps_made = self.tex_heaps_made.saturating_add(d.tex_heaps_made);
        self.placedrt_n = self.placedrt_n.saturating_add(d.placedrt_n);
        self.placedrt_us = self.placedrt_us.saturating_add(d.placedrt_us);
        self.comm_alloc_us = self.comm_alloc_us.saturating_add(d.comm_alloc_us);
        self.comm_made = self.comm_made.saturating_add(d.comm_made);
        for (dst, &src) in self.comm_by_count.iter_mut().zip(&d.comm_by_count) {
            *dst = dst.saturating_add(src);
        }
        self.tex_srv_placed = self.tex_srv_placed.saturating_add(d.tex_srv_placed);
        self.tex_srv_small_placed = self.tex_srv_small_placed.saturating_add(d.tex_srv_small_placed);
        self.mip_precreated = self.mip_precreated.saturating_add(d.mip_precreated);
        self.mip_early_held = self.mip_early_held.saturating_add(d.mip_early_held);
        self.mip_drain_placed = self.mip_drain_placed.saturating_add(d.mip_drain_placed);
        self.tex_blocks_deferred = self.tex_blocks_deferred.saturating_add(d.tex_blocks_deferred);
        self.lists_peak = self.lists_peak.max(d.lists_peak);
        self.lists_waits = self.lists_waits.saturating_add(d.lists_waits);
        for (dst, &src) in self.wait_us_by.iter_mut().zip(&d.wait_by_us) {
            *dst = dst.saturating_add(src);
        }
        self.srv_flips = self.srv_flips.saturating_add(d.srv_flips);
        self.pack_kb = self.pack_kb.saturating_add(d.pack_kb);
    }
}

#[derive(Clone)]
struct MinuteRecord {
    minute: u64,
    frames: u64,
    world_frames: u64,
    fps: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    low1_fps: f64,
    max_ms: f64,
    hitches: u64,
    gpu_busy_pct: u64,
    reflex_ms: f64,
    cap_fps: u32,
    avg_draws: u64,
    avg_prep_ms: f64,
    avg_send_ms: f64,
    avg_mip_ms: f64,
    avg_rec_ms: f64,
    avg_rec_max_ms: f64,
    avg_rt_ms: f64,
    rt_b: u64,
    rt_r: u64,
    rt_u: u64,
    rt_t: u64,
    rt_pre_hit: u64,
    rt_pre_miss: u64,
    heaps_made: u64,
    heap_alloc_ms: f64,
    alloc_ms: f64,
    tex_heaps: u64,
    tex_alloc_ms: f64,
    placedrt_n: u64,
    placedrt_ms: f64,
    comm_made: u64,
    comm_alloc_ms: f64,
    comm_by: [u64; COMM_KINDS],
    tex_srv_placed: u64,
    tex_srv_small_placed: u64,
    mip_precreated: u64,
    mip_early_held: u64,
    mip_drain_placed: u64,
    tex_blocks_deferred: u64,
    lists_peak: u64,
    lists_waits: u64,
    gpu_wait_ms: f64,
    wait_by: [u64; WAIT_BUCKETS],
    srv_flips: u64,
    pack_mb: u64,
    thin_lvl: u64,
    vram_mb: u64,
    shared_mb: u64,
    heaps_free_mb: u64,
    stream_free_mb: u64,
    pso_res: u64,
    cmd_allocs: u64,
    cmd_allocs_free: usize,
    by_tag: [u64; TAG_COUNT],
}

#[derive(Clone)]
struct TopHitch {
    t_s: f64,
    frame: u64,
    dt_ms: f64,
    tag: Tag,
    prep_ms: f64,
    p_mip_ms: f64,
    p_send_ms: f64,
    rec_ms: f64,
    rec_max_ms: f64,
    rt_ms: f64,
    alloc_ms: f64,
    alloc_bucket: &'static str,
    gpu_busy_pct: u64,
    gpu_wait_ms: f64,
    wait_why: &'static str,
}

#[derive(Clone)]
struct SummaryRecord {
    secs: u64,
    total_frames: u64,
    world_frames: u64,
    fps: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    low1_fps: f64,
    max_ms: f64,
    gpu_busy_pct: u64,
    hitches: u64,
    suppressed: u64,
    dropped: u64,
    peak_vram_mb: u64,
    peak_shared_mb: u64,
    by_tag: [u64; TAG_COUNT],
    top_hitches: Vec<TopHitch>,
}

enum Event {
    Start(StartRecord),
    Env(EnvRecord),
    Hitch(HitchRecord),
    Minute(MinuteRecord),
    Summary(SummaryRecord),
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn format_comm_by(counts: &[u64; COMM_KINDS]) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for (i, &n) in counts.iter().enumerate() {
        if n == 0 {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\"{}\":{n}", COMM_KIND_NAMES[i]));
    }
    out.push('}');
    out
}

fn format_wait_by(us_by: &[u64; WAIT_BUCKETS]) -> String {
    let mut out = String::from("{");
    let mut first = true;
    let mut other_us = 0u64;
    for (i, &us) in us_by.iter().enumerate() {
        if us == 0 {
            continue;
        }
        let name = wait_reason_name(i);
        if name == "other" {
            other_us = other_us.saturating_add(us);
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\"{name}\":{:.1}", us as f64 / 1000.0));
    }
    if other_us > 0 {
        if !first {
            out.push(',');
        }
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\"other\":{:.1}", other_us as f64 / 1000.0));
    }
    out.push('}');
    out
}

fn format_by_tag(counts: &[u64; TAG_COUNT]) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for tag in ALL_TAGS {
        let n = counts[tag as usize];
        if n == 0 {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!("\"{}\":{n}", tag.as_str()),
        );
    }
    out.push('}');
    out
}

fn write_event<W: Write>(w: &mut W, ev: &Event) -> std::io::Result<()> {
    match ev {
        Event::Start(r) => writeln!(
            w,
            "{{\"kind\":\"start\",\"schema\":{},\"commit\":\"{}\",\"hitch_ms\":{:.1},\"jump_ms\":{:.1}}}",
            SCHEMA_VERSION,
            json_escape(&r.commit),
            r.hitch_ms,
            r.jump_ms,
        ),
        Event::Env(e) => writeln!(
            w,
            "{{\"kind\":\"env\",\"gpu\":\"{}\",\"vram_dedicated_mb\":{},\"vram_budget_mb\":{},\"cpu_threads\":{},\"gpu_upload\":{},\"cap_fps\":{},\"lists_cap\":{},\"flags\":\"{}\"}}",
            json_escape(&e.gpu),
            e.vram_dedicated_mb,
            e.vram_budget_mb,
            e.cpu_threads,
            e.gpu_upload,
            e.cap_fps,
            e.lists_cap,
            json_escape(&e.flags),
        ),
        Event::Hitch(h) => {
            let d = &h.delta;
            let total_alloc_us = d
                .alloc_us
                .saturating_add(d.tex_alloc_us)
                .saturating_add(d.comm_alloc_us)
                .saturating_add(d.placedrt_us);
            writeln!(
                w,
                "{{\"kind\":\"hitch\",\"t\":{:.1},\"f\":{},\"dt\":{:.1},\"jump\":{:.1},\"world\":{},\"tag\":\"{}\",\
                 \"gpu_busy\":{},\"reflex_ms\":{:.1},\"cap_fps\":{},\
                 \"prep\":{:.1},\"p_ask\":{:.1},\"p_step\":{:.1},\"p_mip\":{:.1},\"p_send\":{:.1},\"p_sp\":{:.1},\"p_card\":{:.1},\
                 \"send_flush\":{:.1},\"send_copy\":{:.1},\"send_scat\":{:.1},\
                 \"exec_ms\":{:.1},\"submits\":{},\"rec_ms\":{:.1},\"rec_max\":{:.1},\"rec_lists\":{},\"lists_peak\":{},\
                 \"heap_alloc_ms\":{:.1},\"alloc_ms\":{:.1},\"heaps_made\":{},\"alloc_bucket\":\"{}\",\
                 \"tex_heaps\":{},\"tex_alloc_ms\":{:.1},\"tex_place_ms\":{:.1},\
                 \"placedrt_n\":{},\"placedrt_ms\":{:.1},\
                 \"comm_made\":{},\"comm_alloc_ms\":{:.1},\"comm_by\":{},\
                 \"gpu_wait\":{:.1},\"wait_why\":\"{}\",\"copy_ms\":{:.1},\"copy_kb\":{},\
                 \"back_ms\":{:.1},\"back_kb\":{},\"draws\":{},\"pipe_drop\":{},\"pipe_make\":{},\
                 \"rt_b\":{},\"rt_r\":{},\"rt_u\":{},\"rt_t\":{},\"rt_ms\":{:.1},\"rt_max\":{:.1},\
                 \"rt_b_ms\":{:.1},\"rt_u_ms\":{:.1},\"rt_r_ms\":{:.1},\"rt_blk_ms\":{:.1},\
                 \"rt_pre\":{:.1},\"rt_pre_hit\":{},\"rt_pre_miss\":{},\
                 \"mip_n\":{},\"mip_kb\":{},\"mip_def\":{},\
                 \"mip_precreated\":{},\"mip_early_held\":{},\"mip_drain_placed\":{},\"tex_blocks_deferred\":{},\
                 \"srv_flips\":{},\"srv_ms\":{:.1},\
                 \"thin_lvl\":{},\"pack_n\":{},\"pack_kb\":{},\
                 \"remaps\":{},\"remap_ms\":{:.1},\
                 \"pager_ref\":{},\"vram\":{},\"vram_tgt\":{},\"vram_bgt\":{},\"shared\":{},\"sup\":{}}}",
                h.t_s,
                h.frame,
                h.dt_ms,
                h.jump_ms,
                h.in_world,
                h.tag.as_str(),
                d.gpu_busy_pct,
                d.reflex_sleep_us as f64 / 1000.0,
                d.cap_fps,
                d.prep_us as f64 / 1000.0,
                d.prep_stage_us[PREP_ASK] as f64 / 1000.0,
                d.prep_stage_us[PREP_STEP] as f64 / 1000.0,
                d.prep_stage_us[PREP_MIP] as f64 / 1000.0,
                d.prep_stage_us[PREP_SEND] as f64 / 1000.0,
                d.prep_stage_us[PREP_SPARSE] as f64 / 1000.0,
                d.prep_stage_us[PREP_CARD] as f64 / 1000.0,
                d.send_flush_us as f64 / 1000.0,
                d.send_copy_us as f64 / 1000.0,
                d.send_scat_us as f64 / 1000.0,
                d.exec_us as f64 / 1000.0,
                d.submits,
                d.rec_us as f64 / 1000.0,
                d.rec_max_us as f64 / 1000.0,
                d.rec_lists,
                d.lists_peak,
                d.alloc_us as f64 / 1000.0,
                total_alloc_us as f64 / 1000.0,
                d.heaps_made,
                d.alloc_bucket,
                d.tex_heaps_made,
                d.tex_alloc_us as f64 / 1000.0,
                d.tex_place_us as f64 / 1000.0,
                d.placedrt_n,
                d.placedrt_us as f64 / 1000.0,
                d.comm_made,
                d.comm_alloc_us as f64 / 1000.0,
                format_comm_by(&d.comm_by_count),
                d.gpu_wait_us as f64 / 1000.0,
                d.wait_why,
                d.copy_ns as f64 / 1_000_000.0,
                d.copy_kb,
                d.copy_back_us as f64 / 1000.0,
                d.copy_back_kb,
                d.draws,
                d.pipe_drop,
                d.pipe_making,
                d.rt_builds,
                d.rt_rehydrates,
                d.rt_updates,
                d.rt_tops,
                d.rt_us as f64 / 1000.0,
                d.rt_max_us as f64 / 1000.0,
                d.rt_build_us as f64 / 1000.0,
                d.rt_update_us as f64 / 1000.0,
                d.rt_rehydrate_us as f64 / 1000.0,
                d.rt_block_us as f64 / 1000.0,
                d.rt_pre_us as f64 / 1000.0,
                d.rt_pre_hits,
                d.rt_pre_misses,
                d.mip_uploads,
                d.mip_kb,
                d.mip_deferred,
                d.mip_precreated,
                d.mip_early_held,
                d.mip_drain_placed,
                d.tex_blocks_deferred,
                d.srv_flips,
                d.srv_flip_us as f64 / 1000.0,
                d.thin_lvl,
                d.pack_moved,
                d.pack_kb,
                d.remaps,
                d.remap_wait_us as f64 / 1000.0,
                d.pager_refused,
                d.vram_used_mb,
                d.vram_target_mb,
                d.vram_budget_mb,
                d.shared_mb,
                h.suppressed,
            )
        }
        Event::Minute(m) => writeln!(
            w,
            "{{\"kind\":\"minute\",\"min\":{},\"frames\":{},\"world_frames\":{},\"fps\":{:.1},\
             \"p50\":{:.1},\"p95\":{:.1},\"p99\":{:.1},\"low1_fps\":{:.1},\"max_dt\":{:.1},\
             \"hitches\":{},\"gpu_busy\":{},\"reflex_ms\":{:.1},\"cap_fps\":{},\
             \"avg_draws\":{},\"avg_prep\":{:.1},\"avg_send\":{:.1},\"avg_mip\":{:.1},\
             \"avg_rec\":{:.1},\"avg_rec_max\":{:.1},\"avg_rt\":{:.1},\
             \"rt_b\":{},\"rt_r\":{},\"rt_u\":{},\"rt_t\":{},\"rt_pre_hit\":{},\"rt_pre_miss\":{},\
             \"lists_peak\":{},\"lists_waits\":{},\"gpu_wait_ms\":{:.1},\"wait_by\":{},\
             \"heaps_made\":{},\"heap_alloc_ms\":{:.1},\"alloc_ms\":{:.1},\"tex_heaps\":{},\"tex_alloc_ms\":{:.1},\
             \"placedrt_n\":{},\"placedrt_ms\":{:.1},\
             \"comm_made\":{},\"comm_alloc_ms\":{:.1},\"comm_by\":{},\
             \"tex_srv_placed\":{},\"tex_srv_small_placed\":{},\
             \"mip_precreated\":{},\"mip_early_held\":{},\"mip_drain_placed\":{},\"tex_blocks_deferred\":{},\
             \"srv_flips\":{},\"pack_mb\":{},\"thin_lvl\":{},\
             \"vram\":{},\"shared\":{},\"heaps_free\":{},\"stream_free\":{},\
             \"pso_res\":{},\"cmd_allocs\":{},\"cmd_allocs_free\":{},\"by_tag\":{}}}",
            m.minute,
            m.frames,
            m.world_frames,
            m.fps,
            m.p50_ms,
            m.p95_ms,
            m.p99_ms,
            m.low1_fps,
            m.max_ms,
            m.hitches,
            m.gpu_busy_pct,
            m.reflex_ms,
            m.cap_fps,
            m.avg_draws,
            m.avg_prep_ms,
            m.avg_send_ms,
            m.avg_mip_ms,
            m.avg_rec_ms,
            m.avg_rec_max_ms,
            m.avg_rt_ms,
            m.rt_b,
            m.rt_r,
            m.rt_u,
            m.rt_t,
            m.rt_pre_hit,
            m.rt_pre_miss,
            m.lists_peak,
            m.lists_waits,
            m.gpu_wait_ms,
            format_wait_by(&m.wait_by),
            m.heaps_made,
            m.heap_alloc_ms,
            m.alloc_ms,
            m.tex_heaps,
            m.tex_alloc_ms,
            m.placedrt_n,
            m.placedrt_ms,
            m.comm_made,
            m.comm_alloc_ms,
            format_comm_by(&m.comm_by),
            m.tex_srv_placed,
            m.tex_srv_small_placed,
            m.mip_precreated,
            m.mip_early_held,
            m.mip_drain_placed,
            m.tex_blocks_deferred,
            m.srv_flips,
            m.pack_mb,
            m.thin_lvl,
            m.vram_mb,
            m.shared_mb,
            m.heaps_free_mb,
            m.stream_free_mb,
            m.pso_res,
            m.cmd_allocs,
            m.cmd_allocs_free,
            format_by_tag(&m.by_tag),
        ),
        Event::Summary(s) => {
            write!(
                w,
                "{{\"kind\":\"summary\",\"secs\":{},\"frames\":{},\"world_frames\":{},\"fps\":{:.1},\
                 \"p50\":{:.1},\"p95\":{:.1},\"p99\":{:.1},\"low1_fps\":{:.1},\"max_dt\":{:.1},\
                 \"gpu_busy\":{},\"hitches\":{},\"suppressed\":{},\"dropped\":{},\"peak_vram\":{},\"peak_shared\":{},\
                 \"by_tag\":{},\"top_hitches\":[",
                s.secs,
                s.total_frames,
                s.world_frames,
                s.fps,
                s.p50_ms,
                s.p95_ms,
                s.p99_ms,
                s.low1_fps,
                s.max_ms,
                s.gpu_busy_pct,
                s.hitches,
                s.suppressed,
                s.dropped,
                s.peak_vram_mb,
                s.peak_shared_mb,
                format_by_tag(&s.by_tag),
            )?;
            for (i, h) in s.top_hitches.iter().enumerate() {
                if i > 0 {
                    write!(w, ",")?;
                }
                write!(
                    w,
                    "{{\"t\":{:.1},\"f\":{},\"dt\":{:.1},\"tag\":\"{}\",\"prep\":{:.1},\"p_mip\":{:.1},\"p_send\":{:.1},\"rec_ms\":{:.1},\"rec_max\":{:.1},\"rt_ms\":{:.1},\"alloc_ms\":{:.1},\"alloc_bucket\":\"{}\",\"gpu_busy\":{},\"gpu_wait\":{:.1},\"wait_why\":\"{}\"}}",
                    h.t_s,
                    h.frame,
                    h.dt_ms,
                    h.tag.as_str(),
                    h.prep_ms,
                    h.p_mip_ms,
                    h.p_send_ms,
                    h.rec_ms,
                    h.rec_max_ms,
                    h.rt_ms,
                    h.alloc_ms,
                    h.alloc_bucket,
                    h.gpu_busy_pct,
                    h.gpu_wait_ms,
                    h.wait_why,
                )?;
            }
            writeln!(w, "]}}")
        }
    }
}

// ---------------------------------------------------------------------------
// Tracker (present-thread state) & background writer lifecycle
// ---------------------------------------------------------------------------

struct Tracker {
    started: Instant,
    minute_since: Instant,
    minute_index: u64,
    hitch_ms: f64,
    jump_ms: f64,
    prev_present: Option<Instant>,
    prev_dt_us: Option<u64>,
    prev_in_world: bool,
    prev_counters: CounterSnapshot,
    frame_count: u64,
    minute_all_frames: u64,
    minute_hist: Histogram,
    minute_acc: MinuteAccum,
    minute_hitches: u64,
    minute_tags: [u64; TAG_COUNT],
    session_hist: Histogram,
    session_world_dt_us: u64,
    session_gpu_idle_us: u64,
    session_hitches: u64,
    session_tags: [u64; TAG_COUNT],
    peak_vram_mb: u64,
    peak_shared_mb: u64,
    limiter: RateLimiter,
    top_hitches: Vec<TopHitch>,
}

impl Tracker {
    fn new(now: Instant, hitch_ms: f64, jump_ms: f64) -> Self {
        Self::with_initial(now, hitch_ms, jump_ms, CounterSnapshot::read_now())
    }

    fn with_initial(now: Instant, hitch_ms: f64, jump_ms: f64, initial: CounterSnapshot) -> Self {
        Self {
            started: now,
            minute_since: now,
            minute_index: 0,
            hitch_ms,
            jump_ms,
            prev_present: None,
            prev_dt_us: None,
            prev_in_world: false,
            prev_counters: initial,
            frame_count: 0,
            minute_all_frames: 0,
            minute_hist: Histogram::new(),
            minute_acc: MinuteAccum::default(),
            minute_hitches: 0,
            minute_tags: [0; TAG_COUNT],
            session_hist: Histogram::new(),
            session_world_dt_us: 0,
            session_gpu_idle_us: 0,
            session_hitches: 0,
            session_tags: [0; TAG_COUNT],
            peak_vram_mb: 0,
            peak_shared_mb: 0,
            limiter: RateLimiter::new(),
            top_hitches: Vec::with_capacity(TOP_HITCHES_MAX + 1),
        }
    }

    fn record_top_hitch(&mut self, entry: TopHitch) {
        if self.top_hitches.len() < TOP_HITCHES_MAX {
            self.top_hitches.push(entry);
        } else if let Some(last) = self.top_hitches.last_mut()
            && entry.dt_ms > last.dt_ms
        {
            *last = entry;
        } else {
            return;
        }
        self.top_hitches.sort_by(|a, b| b.dt_ms.total_cmp(&a.dt_ms));
    }

    fn step(&mut self, now: Instant, snap: CounterSnapshot) -> (Option<HitchRecord>, Option<MinuteRecord>) {
        self.frame_count += 1;
        self.minute_all_frames += 1;

        let Some(before) = self.prev_present.replace(now) else {
            self.prev_counters = snap;
            return (None, None);
        };
        let dt_us = now.saturating_duration_since(before).as_micros().min(u128::from(u64::MAX)) as u64;
        let jump_us = self.prev_dt_us.map_or(0i64, |p| dt_us as i64 - p as i64);
        self.prev_dt_us = Some(dt_us);

        let delta = snap.delta_since(&self.prev_counters, dt_us);
        self.prev_counters = snap;

        if delta.vram_used_mb > self.peak_vram_mb {
            self.peak_vram_mb = delta.vram_used_mb;
        }
        if delta.shared_mb > self.peak_shared_mb {
            self.peak_shared_mb = delta.shared_mb;
        }

        let in_world = delta.draws >= WORLD_DRAWS_MIN;
        let prev_world = self.prev_in_world;
        self.prev_in_world = in_world;

        if in_world {
            self.minute_hist.add(dt_us);
            self.minute_acc.add_world(dt_us, &delta);
            self.session_hist.add(dt_us);
            self.session_world_dt_us = self.session_world_dt_us.saturating_add(dt_us);
            self.session_gpu_idle_us = self.session_gpu_idle_us.saturating_add(delta.gpu_idle_us);
        }

        let elapsed_s = now.saturating_duration_since(self.started).as_secs_f64();
        let dt_ms = dt_us as f64 / 1000.0;
        let jump_ms = jump_us as f64 / 1000.0;

        let mut hitch_out = None;
        if should_log_hitch(
            elapsed_s,
            in_world,
            prev_world,
            dt_ms,
            jump_ms,
            self.hitch_ms,
            self.jump_ms,
        ) {
            let tag = classify_tag(&delta, dt_ms);
            self.minute_hitches += 1;
            self.minute_tags[tag as usize] += 1;
            self.session_hitches += 1;
            self.session_tags[tag as usize] += 1;

            if in_world {
                let total_alloc_us = delta
                    .alloc_us
                    .saturating_add(delta.tex_alloc_us)
                    .saturating_add(delta.comm_alloc_us)
                    .saturating_add(delta.placedrt_us);
                self.record_top_hitch(TopHitch {
                    t_s: elapsed_s,
                    frame: self.frame_count,
                    dt_ms,
                    tag,
                    prep_ms: delta.prep_us as f64 / 1000.0,
                    p_mip_ms: delta.prep_stage_us[PREP_MIP] as f64 / 1000.0,
                    p_send_ms: delta.prep_stage_us[PREP_SEND] as f64 / 1000.0,
                    rec_ms: delta.rec_us as f64 / 1000.0,
                    rec_max_ms: delta.rec_max_us as f64 / 1000.0,
                    rt_ms: delta.rt_us as f64 / 1000.0,
                    alloc_ms: total_alloc_us as f64 / 1000.0,
                    alloc_bucket: delta.alloc_bucket,
                    gpu_busy_pct: delta.gpu_busy_pct,
                    gpu_wait_ms: delta.gpu_wait_us as f64 / 1000.0,
                    wait_why: delta.wait_why,
                });
            }

            if let Some(suppressed) = self.limiter.allow(elapsed_s as u64) {
                hitch_out = Some(HitchRecord {
                    t_s: elapsed_s,
                    frame: self.frame_count,
                    dt_ms,
                    jump_ms,
                    in_world,
                    tag,
                    delta,
                    suppressed,
                });
            }
        }

        let mut minute_out = None;
        if now.saturating_duration_since(self.minute_since) >= Duration::from_secs(MINUTE_INTERVAL_SECS) {
            self.minute_since = now;
            self.minute_index += 1;
            let hist = std::mem::replace(&mut self.minute_hist, Histogram::new());
            let acc = std::mem::take(&mut self.minute_acc);
            let by_tag = std::mem::take(&mut self.minute_tags);
            let frames = std::mem::take(&mut self.minute_all_frames);
            let hitches = std::mem::take(&mut self.minute_hitches);
            let wf = hist.frames.max(1) as f64;
            let mem = crate::hostmem::now();
            let (cmd_allocs, cmd_allocs_free) = crate::allocators::counts_snapshot();
            let total_alloc_us = acc
                .alloc_us
                .saturating_add(acc.tex_alloc_us)
                .saturating_add(acc.comm_alloc_us)
                .saturating_add(acc.placedrt_us);
            let total_wait_us: u64 = acc.wait_us_by.iter().copied().fold(0u64, u64::saturating_add);
            minute_out = Some(MinuteRecord {
                minute: self.minute_index,
                frames,
                world_frames: hist.frames,
                fps: hist.avg_fps(),
                p50_ms: hist.percentile_ms(0.50),
                p95_ms: hist.percentile_ms(0.95),
                p99_ms: hist.percentile_ms(0.99),
                low1_fps: hist.low1_fps(),
                max_ms: hist.max_ms(),
                hitches,
                gpu_busy_pct: compute_gpu_busy_pct(acc.gpu_idle_us, acc.world_dt_us),
                reflex_ms: if hist.frames > 0 { acc.reflex_sleep_us as f64 / 1000.0 / wf } else { 0.0 },
                cap_fps: delta.cap_fps,
                avg_draws: if hist.frames > 0 { acc.draws / hist.frames } else { 0 },
                avg_prep_ms: if hist.frames > 0 { acc.prep_us as f64 / 1000.0 / wf } else { 0.0 },
                avg_send_ms: if hist.frames > 0 { acc.p_send_us as f64 / 1000.0 / wf } else { 0.0 },
                avg_mip_ms: if hist.frames > 0 { acc.p_mip_us as f64 / 1000.0 / wf } else { 0.0 },
                avg_rec_ms: if hist.frames > 0 { acc.rec_us as f64 / 1000.0 / wf } else { 0.0 },
                avg_rec_max_ms: if hist.frames > 0 { acc.rec_max_us as f64 / 1000.0 / wf } else { 0.0 },
                avg_rt_ms: if hist.frames > 0 { acc.rt_us as f64 / 1000.0 / wf } else { 0.0 },
                rt_b: acc.rt_builds,
                rt_r: acc.rt_rehydrates,
                rt_u: acc.rt_updates,
                rt_t: acc.rt_tops,
                rt_pre_hit: acc.rt_pre_hits,
                rt_pre_miss: acc.rt_pre_misses,
                heaps_made: acc.heaps_made,
                heap_alloc_ms: acc.alloc_us as f64 / 1000.0,
                alloc_ms: total_alloc_us as f64 / 1000.0,
                tex_heaps: acc.tex_heaps_made,
                tex_alloc_ms: acc.tex_alloc_us as f64 / 1000.0,
                placedrt_n: acc.placedrt_n,
                placedrt_ms: acc.placedrt_us as f64 / 1000.0,
                comm_made: acc.comm_made,
                comm_alloc_ms: acc.comm_alloc_us as f64 / 1000.0,
                comm_by: acc.comm_by_count,
                tex_srv_placed: acc.tex_srv_placed,
                tex_srv_small_placed: acc.tex_srv_small_placed,
                mip_precreated: acc.mip_precreated,
                mip_early_held: acc.mip_early_held,
                mip_drain_placed: acc.mip_drain_placed,
                tex_blocks_deferred: acc.tex_blocks_deferred,
                lists_peak: acc.lists_peak,
                lists_waits: acc.lists_waits,
                gpu_wait_ms: total_wait_us as f64 / 1000.0,
                wait_by: acc.wait_us_by,
                srv_flips: acc.srv_flips,
                pack_mb: acc.pack_kb >> 10,
                thin_lvl: delta.thin_lvl,
                vram_mb: delta.vram_used_mb,
                shared_mb: delta.shared_mb,
                heaps_free_mb: mem.free[crate::hostmem::Place::Card as usize] >> 20,
                stream_free_mb: mem.streamed_free >> 20,
                pso_res: crate::pipeline::resident_graphics(),
                cmd_allocs,
                cmd_allocs_free,
                by_tag,
            });
        }

        (hitch_out, minute_out)
    }

    fn summary(&self, now: Instant, dropped: u64) -> SummaryRecord {
        let hist = &self.session_hist;
        SummaryRecord {
            secs: now.saturating_duration_since(self.started).as_secs(),
            total_frames: self.frame_count,
            world_frames: hist.frames,
            fps: hist.avg_fps(),
            p50_ms: hist.percentile_ms(0.50),
            p95_ms: hist.percentile_ms(0.95),
            p99_ms: hist.percentile_ms(0.99),
            low1_fps: hist.low1_fps(),
            max_ms: hist.max_ms(),
            gpu_busy_pct: compute_gpu_busy_pct(self.session_gpu_idle_us, self.session_world_dt_us),
            hitches: self.session_hitches,
            suppressed: self.limiter.total_suppressed,
            dropped,
            peak_vram_mb: self.peak_vram_mb,
            peak_shared_mb: self.peak_shared_mb,
            by_tag: self.session_tags,
            top_hitches: self.top_hitches.clone(),
        }
    }
}

struct WriterHandle {
    tx: SyncSender<Event>,
    thread: Option<JoinHandle<()>>,
}

static TRACKER: OnceLock<Mutex<Tracker>> = OnceLock::new();
static WRITER: OnceLock<Mutex<Option<WriterHandle>>> = OnceLock::new();

#[cfg(windows)]
unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> i32 {
    // Flush the session summary before console termination (Ctrl+C / window X).
    shutdown();
    0
}

#[cfg(windows)]
fn install_ctrl_handler() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    // SAFETY: `console_ctrl_handler` matches `PHANDLER_ROUTINE` and only calls idempotent `shutdown()`.
    let _ = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), 1) };
}

fn spawn_writer(path: PathBuf) -> std::io::Result<WriterHandle> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let file: File = OpenOptions::new().create(true).append(true).open(&path)?;
    let (tx, rx) = mpsc::sync_channel::<Event>(CHANNEL_CAP);
    let thread = std::thread::Builder::new()
        .name("larp-perflog".into())
        .spawn(move || {
            crate::host::background_thread();
            let mut writer = BufWriter::with_capacity(16 * 1024, file);
            while let Ok(ev) = rx.recv() {
                if write_event(&mut writer, &ev).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
            let _ = writer.flush();
        })?;
    Ok(WriterHandle {
        tx,
        thread: Some(thread),
    })
}

fn send_nonblocking(ev: Event) {
    let Some(cell) = WRITER.get() else {
        return;
    };
    let guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    let Some(handle) = guard.as_ref() else {
        return;
    };
    match handle.tx.try_send(ev) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            DROPPED_EVENTS.fetch_add(1, Relaxed);
        }
        Err(TrySendError::Disconnected(_)) => {}
    }
}

/// Starts the compact performance logger if `LARP_LOG_PERF` is enabled.
/// Safe to call more than once (subsequent calls are no-ops).
pub fn init(commit: &str) {
    if WRITER.get().is_some() {
        return;
    }
    let Some(cfg) = config_from_env() else {
        return;
    };
    #[cfg(target_arch = "x86_64")]
    {
        let _ = TSC_NS_PER_TICK_Q32.get_or_init(calibrate_tsc_q32);
    }
    let handle = match spawn_writer(cfg.path.clone()) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(
                path = %cfg.path.display(),
                error = %e,
                "perflog: failed to open output file; disabled for this run"
            );
            return;
        }
    };
    let now = Instant::now();
    let _ = TRACKER.set(Mutex::new(Tracker::new(now, cfg.hitch_ms, cfg.jump_ms)));
    let _ = WRITER.set(Mutex::new(Some(handle)));
    ENABLED.store(true, Relaxed);

    #[cfg(windows)]
    install_ctrl_handler();

    tracing::info!(
        path = %cfg.path.display(),
        schema = SCHEMA_VERSION,
        hitch_ms = cfg.hitch_ms,
        jump_ms = cfg.jump_ms,
        "perflog: compact hitch & session logger active (LARP_LOG_PERF)"
    );

    send_nonblocking(Event::Start(StartRecord {
        commit: commit.to_owned(),
        hitch_ms: cfg.hitch_ms,
        jump_ms: cfg.jump_ms,
    }));
}

/// Called once per presented frame from `Meter::frame_at`.
pub(crate) fn on_frame(now: Instant) {
    if !ENABLED.load(Relaxed) {
        return;
    }
    maybe_emit_env();
    let Some(tracker_lock) = TRACKER.get() else {
        return;
    };
    let snap = CounterSnapshot::read_now();
    let (hitch, minute) = {
        let mut tracker = tracker_lock.lock().unwrap_or_else(|e| e.into_inner());
        tracker.step(now, snap)
    };
    if let Some(h) = hitch {
        send_nonblocking(Event::Hitch(h));
    }
    if let Some(m) = minute {
        send_nonblocking(Event::Minute(m));
    }
}

/// Emits the end-of-session `summary` line, flushes pending events, and joins
/// the background writer thread cleanly. Safe to call when disabled or twice.
pub fn shutdown() {
    if !ENABLED.swap(false, Relaxed) {
        return;
    }
    let summary = TRACKER.get().map(|lock| {
        let tracker = lock.lock().unwrap_or_else(|e| e.into_inner());
        tracker.summary(Instant::now(), DROPPED_EVENTS.load(Relaxed))
    });
    let Some(cell) = WRITER.get() else {
        return;
    };
    let handle = cell.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(mut h) = handle {
        if let Some(s) = summary {
            let _ = h.tx.send(Event::Summary(s));
        }
        drop(h.tx);
        if let Some(thread) = h.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing_handles_off_on_and_custom_path() {
        for off in [None, Some(""), Some("   "), Some("0"), Some("off"), Some("FALSE"), Some("No")] {
            assert_eq!(parse_target(off.map(OsStr::new)), OutputTarget::Off, "{off:?}");
        }
        for on in ["1", "on", "TRUE", " yes ", " 1 "] {
            assert_eq!(parse_target(Some(OsStr::new(on))), OutputTarget::Auto, "{on:?}");
        }
        assert_eq!(
            parse_target(Some(OsStr::new(r"C:\Larp\logs\my-perf.jsonl"))),
            OutputTarget::Custom(PathBuf::from(r"C:\Larp\logs\my-perf.jsonl"))
        );
        assert_eq!(parse_ms(None, 45.0, 10.0, 1000.0), 45.0);
        assert_eq!(parse_ms(Some(OsStr::new("60")), 45.0, 10.0, 1000.0), 60.0);
        assert_eq!(parse_ms(Some(OsStr::new("2")), 45.0, 10.0, 1000.0), 10.0);
        assert_eq!(parse_ms(Some(OsStr::new("nan")), 45.0, 10.0, 1000.0), 45.0);
    }

    #[test]
    fn unix_timestamp_formats_utc_filename_accurately() {
        assert_eq!(unix_secs_to_ymd_hms(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(unix_secs_to_ymd_hms(1_704_067_200), (2024, 1, 1, 0, 0, 0));
        let p = auto_log_path(Path::new(r"C:\Larp\logs"), 1_704_067_200);
        assert_eq!(p, PathBuf::from(r"C:\Larp\logs\perf-20240101-000000.jsonl"));
    }

    #[test]
    fn rdtsc_calibration_tracks_real_sleep() {
        let s = rdtsc_now();
        std::thread::sleep(Duration::from_millis(5));
        let ns = rdtsc_delta_ns(s);
        assert!(ns >= 2_000_000 && ns <= 200_000_000, "calibrated ns={ns}");
    }

    #[test]
    fn histogram_percentiles_and_one_percent_low_are_accurate() {
        let mut h = Histogram::new();
        for _ in 0..95 {
            h.add(33_300);
        }
        for _ in 0..4 {
            h.add(42_000);
        }
        h.add(80_000);

        assert_eq!(h.frames, 100);
        assert!((h.avg_fps() - 29.3).abs() < 0.3, "avg_fps={}", h.avg_fps());
        assert!((h.percentile_ms(0.50) - 33.5).abs() <= 0.5);
        assert!((h.percentile_ms(0.95) - 33.5).abs() <= 0.5);
        assert!(h.percentile_ms(0.99) >= 42.0 && h.percentile_ms(0.99) <= 80.0);
        assert_eq!(h.max_ms(), 80.0);
        assert!(h.low1_fps() > 10.0 && h.low1_fps() <= 25.0);
    }

    #[test]
    fn classifier_identifies_every_bottleneck_tag() {
        let base = FrameDelta {
            wait_why: "none",
            alloc_bucket: "none",
            vram_budget_mb: 11_053,
            vram_used_mb: 9_800,
            shared_mb: 300,
            ..Default::default()
        };

        // Explicit GPU-wait VRAM spill.
        assert_eq!(
            classify_tag(&FrameDelta {
                vram_used_mb: 11_400,
                shared_mb: 1_024,
                gpu_wait_us: 15_000,
                ..base
            }, 60.0),
            Tag::VramSpill
        );
        // Reflex-paced VRAM spill (no explicit GPU wait, high gpu_busy + over budget + shared >= 512).
        assert_eq!(
            classify_tag(&FrameDelta {
                vram_used_mb: 11_400,
                shared_mb: 768,
                gpu_busy_pct: 94,
                reflex_sleep_us: 18_000,
                rec_max_us: 9_000,
                ..base
            }, 55.0),
            Tag::VramSpill
        );
        assert_eq!(
            classify_tag(&FrameDelta { pipe_drop: 3, ..base }, 60.0),
            Tag::PipelineCompile
        );
        assert_eq!(
            classify_tag(&FrameDelta {
                gpu_wait_us: 28_000,
                prep_us: 6_000,
                ..base
            }, 60.0),
            Tag::GpuWait
        );
        assert_eq!(
            classify_tag(&FrameDelta { remap_wait_us: 12_000, ..base }, 60.0),
            Tag::RemapWait
        );
        assert_eq!(
            classify_tag(&FrameDelta { copy_back_us: 11_000, ..base }, 60.0),
            Tag::CopyBack
        );
        assert_eq!(
            classify_tag(&FrameDelta { alloc_us: 12_000, heaps_made: 1, ..base }, 55.0),
            Tag::HeapAlloc
        );
        // Hidden D3D12MA / committed allocation also classifies as HeapAlloc, even inside p_mip!
        assert_eq!(
            classify_tag(&FrameDelta {
                tex_alloc_us: 9_500,
                tex_heaps_made: 1,
                prep_us: 11_000,
                prep_stage_us: [0, 0, 10_500, 0, 0, 0],
                ..base
            }, 55.0),
            Tag::HeapAlloc
        );
        assert_eq!(
            classify_tag(&FrameDelta { comm_alloc_us: 14_000, comm_made: 1, ..base }, 55.0),
            Tag::HeapAlloc
        );
        // SparseMap wins over MipUpload when p_sp dominates (and MipUpload never tests total prep_ms).
        assert_eq!(
            classify_tag(&FrameDelta {
                mip_uploads: 64,
                mip_kb: 24_576,
                prep_us: 32_000,
                prep_stage_us: [0, 0, 4_000, 1_000, 26_000, 0],
                ..base
            }, 60.0),
            Tag::SparseMap
        );
        assert_eq!(
            classify_tag(&FrameDelta {
                mip_uploads: 64,
                mip_kb: 24_576,
                prep_us: 36_000,
                prep_stage_us: [0, 0, 11_000, 1_000, 22_000, 0],
                ..base
            }, 60.0),
            Tag::SparseMap
        );
        assert_ne!(
            classify_tag(&FrameDelta {
                rt_builds: 8,
                draws: 9_000,
                prep_us: 11_000,
                rt_us: 800,
                rt_max_us: 300,
                ..base
            }, 48.0),
            Tag::RtBuild
        );
        assert_eq!(
            classify_tag(&FrameDelta {
                rt_builds: 340,
                prep_us: 3_700,
                rt_us: 42_000,
                rt_max_us: 18_000,
                ..base
            }, 65.0),
            Tag::RtBuild
        );
        assert_eq!(
            classify_tag(&FrameDelta {
                prep_us: 14_000,
                prep_stage_us: [0, 1_000, 1_000, 11_500, 0, 0],
                ..base
            }, 55.0),
            Tag::CpuSend
        );
        // MipUpload triggers on p_mip_ms >= 10.0 or (mip_kb >= 16 MiB && p_mip_ms >= 6.0).
        assert_eq!(
            classify_tag(&FrameDelta {
                mip_uploads: 32,
                mip_kb: 20_480,
                prep_us: 9_000,
                prep_stage_us: [0, 0, 7_500, 0, 0, 0],
                ..base
            }, 55.0),
            Tag::MipUpload
        );
        assert_eq!(
            classify_tag(&FrameDelta {
                rt_builds: 12,
                rt_rehydrates: 6,
                mip_uploads: 240,
                mip_kb: 65_536,
                prep_us: 120_000,
                prep_stage_us: [0, 0, 112_000, 4_000, 0, 0],
                ..base
            }, 140.0),
            Tag::MipUpload
        );
        assert_eq!(
            classify_tag(&FrameDelta { prep_us: 18_000, ..base }, 55.0),
            Tag::CpuPrep
        );
        // GpuBound works even with Reflex pacing sleep active (reflex_ms = 22.0),
        // including 5 s averaged gpu_busy dips in 80..89% while Reflex sleeps >= 8 ms.
        assert_eq!(
            classify_tag(&FrameDelta {
                gpu_busy_pct: 94,
                reflex_sleep_us: 22_000,
                prep_us: 4_000,
                rec_us: 42_000,
                rec_max_us: 8_000,
                ..base
            }, 48.0),
            Tag::GpuBound
        );
        assert_eq!(
            classify_tag(&FrameDelta {
                gpu_busy_pct: 84,
                reflex_sleep_us: 16_000,
                prep_us: 7_500,
                rec_us: 75_000,
                rec_max_us: 8_100,
                ..base
            }, 47.6),
            Tag::GpuBound
        );
        // Without Reflex sleep, 84% GPU busy still falls through to TitleCpu.
        assert_eq!(
            classify_tag(&FrameDelta {
                gpu_busy_pct: 84,
                reflex_sleep_us: 2_000,
                prep_us: 5_000,
                ..base
            }, 48.0),
            Tag::TitleCpu
        );
        assert_eq!(format_comm_by(&[12, 4, 2, 1, 3, 0, 5]), "{\"rt\":12,\"tex_srv\":4,\"tex_rt\":2,\"tex_ds\":1,\"uav\":3,\"sp\":5}");
        assert_eq!(format_comm_by(&[0; COMM_KINDS]), "{}");
        // High multi-threaded rec_us sum with short rec_max_us must NOT trigger DrawRecord.
        assert_eq!(
            classify_tag(&FrameDelta {
                rec_us: 48_000,
                rec_max_us: 9_000,
                gpu_busy_pct: 70,
                prep_us: 4_000,
                ..base
            }, 52.0),
            Tag::TitleCpu
        );
        // Single-list critical-path stall triggers DrawRecord.
        assert_eq!(
            classify_tag(&FrameDelta {
                rec_us: 28_000,
                rec_max_us: 21_000,
                gpu_busy_pct: 75,
                prep_us: 6_000,
                ..base
            }, 52.0),
            Tag::DrawRecord
        );
        assert_eq!(classify_tag(&base, 50.0), Tag::TitleCpu);
    }

    #[test]
    fn lazy_env_emits_once_on_frame_one_with_dedicated_and_budget_vram() {
        let mut lazy = LazyEnvState::new();
        // Before note_runtime_env, nothing emits.
        assert!(lazy.take_for_frame(11_053, 30).is_none());

        // Store adapter metadata (dedicated VRAM = 12288 MB); still does not emit immediately.
        lazy.set_runtime("RTX 5070", 12_288, true);
        // On frame 1, DXGI budget (11053 MB) and post-settings cap_fps (60) are captured once.
        let rec = lazy
            .take_for_frame(11_053, 60)
            .expect("frame 1 should emit Event::Env");
        assert_eq!(rec.gpu, "RTX 5070");
        assert_eq!(rec.vram_dedicated_mb, 12_288);
        assert_eq!(rec.vram_budget_mb, 11_053);
        assert!(rec.gpu_upload);
        assert_eq!(rec.cap_fps, 60);
        assert_eq!(rec.lists_cap, crate::host::LATE_MOST);

        let mut buf = Vec::new();
        write_event(&mut buf, &Event::Env(rec)).expect("serialize env");
        let line = String::from_utf8(buf).expect("utf8");
        assert!(line.contains("\"kind\":\"env\""), "{line}");
        assert!(line.contains("\"vram_dedicated_mb\":12288"), "{line}");
        assert!(line.contains("\"vram_budget_mb\":11053"), "{line}");
        assert!(line.contains("\"cap_fps\":60"), "{line}");
        assert!(line.contains(&format!("\"lists_cap\":{}", crate::host::LATE_MOST)), "{line}");

        // Frame 2+ never re-emits.
        assert!(lazy.take_for_frame(11_053, 60).is_none());
    }

    #[test]
    fn rate_limiter_caps_burst_and_counts_suppressed() {
        let mut rl = RateLimiter::new();
        for _ in 0..MAX_HITCHES_PER_SEC {
            assert_eq!(rl.allow(10), Some(0));
        }
        assert_eq!(rl.allow(10), None);
        assert_eq!(rl.allow(10), None);
        assert_eq!(rl.allow(10), None);
        assert_eq!(rl.allow(11), Some(3));
        assert_eq!(rl.total_suppressed, 3);
    }

    #[test]
    fn loading_screens_ignore_minor_hitches_but_catch_hard_stalls() {
        assert!(!should_log_hitch(2.0, true, true, 100.0, 60.0, 45.0, 15.0));
        assert!(should_log_hitch(2.0, true, true, 600.0, 500.0, 45.0, 15.0));
        assert!(!should_log_hitch(30.0, false, false, 90.0, 50.0, 45.0, 15.0));
        assert!(should_log_hitch(30.0, false, false, 300.0, 260.0, 45.0, 15.0));
        assert!(!should_log_hitch(30.0, true, true, 33.4, 0.2, 45.0, 15.0));
        assert!(should_log_hitch(30.0, true, true, 46.0, 12.6, 45.0, 15.0));
        assert!(should_log_hitch(30.0, true, true, 40.0, 18.0, 45.0, 15.0));
        assert!(!should_log_hitch(30.0, true, false, 40.0, 25.0, 45.0, 15.0));
    }

    #[test]
    fn json_escape_handles_special_characters() {
        assert_eq!(json_escape("a\"b\\c\nd\te"), "a\\\"b\\\\c\\nd\\te");
    }

    #[test]
    fn tracker_and_writer_roundtrip_emits_start_env_hitch_minute_and_summary() {
        let t0 = Instant::now();
        let mut snap = CounterSnapshot::default();
        let mut tracker = Tracker::with_initial(t0, 45.0, 15.0, snap);

        assert!(tracker.step(t0, snap).0.is_none());

        let mut t = t0;
        let mut events = Vec::new();
        events.push(Event::Start(StartRecord {
            commit: "test-commit".into(),
            hitch_ms: 45.0,
            jump_ms: 15.0,
        }));
        events.push(Event::Env(EnvRecord {
            gpu: "RTX 5070".into(),
            vram_dedicated_mb: 12_288,
            vram_budget_mb: 11_053,
            cpu_threads: 32,
            gpu_upload: true,
            cap_fps: 30,
            lists_cap: 512,
            flags: "LARP_SWAP_BUFFERS=3".into(),
        }));

        for _ in 0..200 {
            t += Duration::from_micros(33_300);
            snap.draws += 5000;
            snap.gpu_idle_us += 8_000;
            let (h, m) = tracker.step(t, snap);
            assert!(h.is_none());
            if let Some(min_rec) = m {
                events.push(Event::Minute(min_rec));
            }
        }

        // Inject a 72 ms GPU-wait hitch with unified alloc/RT/mip/lists telemetry.
        t += Duration::from_millis(72);
        snap.draws += 8000;
        snap.prep_us += 6_000;
        snap.rec_us += 40_000;
        snap.rec_max_us = 14_500;
        snap.wait_us[2] += 39_500;
        snap.wait_us[WHY_CARD_RESULTS] += 1_500;
        snap.alloc_us += 2_000;
        snap.tex_alloc_us += 3_000;
        snap.comm_alloc_us += 1_000;
        snap.placedrt_n += 1;
        snap.placedrt_us += 4_000;
        snap.comm_by_count[CommKind::TexSrv as usize] += 2;
        snap.alloc_bucket_us[9] += 5_000;
        snap.rt_builds += 4;
        snap.rt_updates += 2;
        snap.rt_rehydrates += 1;
        snap.rt_tops += 1;
        snap.rt_pre_hits += 9;
        snap.rt_pre_misses += 1;
        snap.rt_us += 6_500;
        snap.rt_build_us += 2_500;
        snap.rt_update_us += 1_500;
        snap.rt_rehydrate_us += 1_500;
        snap.rt_block_us += 1_000;
        snap.tex_srv_placed += 12;
        snap.tex_srv_small_placed += 7;
        snap.mip_precreated += 40;
        snap.mip_early_held += 3;
        snap.mip_drain_placed += 2;
        snap.tex_blocks_deferred += 1;
        snap.lists_peak = 310;
        snap.lists_waits += 1;
        let (h, _) = tracker.step(t, snap);
        let hitch = h.expect("72 ms world hitch should trigger");
        assert_eq!(hitch.tag, Tag::GpuWait);
        assert_eq!(hitch.delta.wait_why, "present_sync");
        assert_eq!(hitch.delta.alloc_bucket, "Upload");
        events.push(Event::Hitch(hitch));

        // Advance past 60s mark to emit a minute checkpoint.
        t = t0 + Duration::from_secs(61);
        snap.draws += 5000;
        snap.lists_peak = 128;
        let (_, m) = tracker.step(t, snap);
        events.push(Event::Minute(m.expect("60s checkpoint should emit")));

        events.push(Event::Summary(tracker.summary(t, 0)));

        let path = std::env::temp_dir().join(format!("larp-perflog-v4-test-{}.jsonl", std::process::id()));
        {
            let h = spawn_writer(path.clone()).expect("spawn writer");
            for ev in events {
                h.tx.send(ev).expect("send event");
            }
            drop(h.tx);
            h.thread.unwrap().join().expect("join writer");
        }
        let body = std::fs::read_to_string(&path).expect("read jsonl");
        let _ = std::fs::remove_file(&path);
        let lines: Vec<&str> = body.lines().collect();
        assert!(lines.len() >= 5, "expected start + env + hitch + minute + summary, got:\n{body}");
        assert!(lines[0].contains("\"kind\":\"start\"")
            && lines[0].contains("\"schema\":4")
            && !lines[0].contains("\"vram_budget_mb\""));
        assert!(lines[1].contains("\"kind\":\"env\"")
            && lines[1].contains("\"gpu\":\"RTX 5070\"")
            && lines[1].contains("\"vram_dedicated_mb\":12288")
            && lines[1].contains("\"vram_budget_mb\":11053")
            && lines[1].contains("\"lists_cap\":512"));
        assert!(lines.iter().any(|l| l.contains("\"kind\":\"hitch\"")
            && l.contains("\"tag\":\"gpu_wait\"")
            && l.contains("\"rec_max\":14.5")
            && l.contains("\"lists_peak\":310")
            && l.contains("\"heap_alloc_ms\":2.0")
            && l.contains("\"alloc_ms\":10.0")
            && l.contains("\"placedrt_n\":1")
            && l.contains("\"placedrt_ms\":4.0")
            && l.contains("\"comm_by\":{\"tex_srv\":2}")
            && l.contains("\"alloc_bucket\":\"Upload\"")
            && l.contains("\"rt_b_ms\":2.5")
            && l.contains("\"rt_u_ms\":1.5")
            && l.contains("\"rt_r_ms\":1.5")
            && l.contains("\"rt_blk_ms\":1.0")
            && l.contains("\"mip_precreated\":40")
            && l.contains("\"mip_early_held\":3")
            && l.contains("\"mip_drain_placed\":2")
            && l.contains("\"tex_blocks_deferred\":1")));
        assert!(lines.iter().any(|l| l.contains("\"kind\":\"minute\"")
            && l.contains("\"gpu_busy\":")
            && l.contains("\"avg_rec_max\":")
            && l.contains("\"heap_alloc_ms\":2.0")
            && l.contains("\"alloc_ms\":10.0")
            && l.contains("\"placedrt_n\":1")
            && l.contains("\"placedrt_ms\":4.0")
            && l.contains("\"tex_srv_placed\":12")
            && l.contains("\"tex_srv_small_placed\":7")
            && l.contains("\"mip_precreated\":40")
            && l.contains("\"mip_early_held\":3")
            && l.contains("\"mip_drain_placed\":2")
            && l.contains("\"tex_blocks_deferred\":1")
            && l.contains("\"lists_peak\":310")
            && l.contains("\"lists_waits\":1")
            && l.contains("\"gpu_wait_ms\":41.0")
            && l.contains("\"wait_by\":{\"present_sync\":39.5,\"card_results\":1.5}")
            && l.contains("\"rt_b\":4")
            && l.contains("\"rt_r\":1")
            && l.contains("\"rt_u\":2")
            && l.contains("\"rt_t\":1")
            && l.contains("\"rt_pre_hit\":9")
            && l.contains("\"rt_pre_miss\":1")));
        assert!(lines.last().unwrap().contains("\"kind\":\"summary\"")
            && lines.last().unwrap().contains("\"gpu_busy\":")
            && lines.last().unwrap().contains("\"alloc_ms\":10.0")
            && lines.last().unwrap().contains("\"alloc_bucket\":\"Upload\""));
    }

    #[test]
    fn v4_bucket_and_wait_reason_names_and_placedrt_classification() {
        assert_eq!(alloc_bucket_name(12), "CardRtPersistent");
        assert_eq!(alloc_bucket_name(ALLOC_BUCKET_TEX), "TexHeap");
        assert_eq!(alloc_bucket_name(ALLOC_BUCKET_COMM), "Committed");
        assert_eq!(alloc_bucket_name(ALLOC_BUCKET_SLAB), "OwnedSlab");
        assert_eq!(alloc_bucket_name(ALLOC_BUCKET_PLACEDRT), "PlacedRT");
        assert_eq!(wait_reason_name(WHY_MOST), "lists_cap");
        assert_eq!(wait_reason_name(WHY_CARD_RESULTS), "card_results");
        let mut wait_by = [0u64; WAIT_BUCKETS];
        wait_by[WHY_MOST] = 4_500;
        wait_by[WHY_CARD_RESULTS] = 2_000;
        wait_by[0] = 500;
        wait_by[1] = 500;
        assert_eq!(
            format_wait_by(&wait_by),
            "{\"lists_cap\":4.5,\"card_results\":2.0,\"other\":1.0}"
        );
        // PlacedRT stall alone classifies as HeapAlloc via unified total_alloc_ms.
        let placedrt_hitch = FrameDelta {
            wait_why: "none",
            alloc_bucket: "PlacedRT",
            placedrt_n: 1,
            placedrt_us: 12_000,
            ..Default::default()
        };
        assert_eq!(classify_tag(&placedrt_hitch, 55.0), Tag::HeapAlloc);
    }
}
