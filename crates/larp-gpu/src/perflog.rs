//! Compact, anomaly-only stutter & session performance logger (`LARP_LOG_PERF`).
//!
//! Designed for near-zero overhead during normal play:
//! - Disabled by default (`LARP_LOG_PERF` unset or `0`/`off`/`false`/`no`): a
//!   single relaxed `AtomicBool` load on hot paths, no background thread, no file.
//! - Enabled (`LARP_LOG_PERF=1` or an explicit file path): writes a compact
//!   timestamped JSONL file (`logs\perf-YYYYMMDD-HHMMSS.jsonl` by default) via a
//!   non-blocking bounded channel (`try_send`) to a background writer thread.
//! - Smooth frames perform zero heap allocations, zero locks, and zero I/O:
//!   only monotonic atomic counter reads and a fixed 128-bucket stack histogram.
//! - Hitch frames (`>= LARP_LOG_PERF_MS`, default `45 ms`, or sudden in-world
//!   jumps `>= LARP_LOG_PERF_JUMP_MS`, default `15 ms`) emit one compact JSONL
//!   record with exact single-frame deltas, dominant GPU wait reason, cached
//!   VRAM/Shared RAM figures, and an automatic bottleneck `tag`.
//! - Every 60 seconds emits a compact `minute` checkpoint; on clean shutdown
//!   emits a `summary` record with full session percentiles, `1% low`, breakdown
//!   by tag, peak VRAM/Shared RAM, and top-10 worst in-world hitches.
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
const WAIT_BUCKETS: usize = 11;
/// Seconds between periodic `minute` checkpoints.
const MINUTE_INTERVAL_SECS: u64 = 60;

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

static PREP_US: AtomicU64 = AtomicU64::new(0);
static PREP_STAGE_US: [AtomicU64; PREP_STAGE_COUNT] = [const { AtomicU64::new(0) }; PREP_STAGE_COUNT];
static EXEC_US: AtomicU64 = AtomicU64::new(0);
static REC_US: AtomicU64 = AtomicU64::new(0);
static RT_US: AtomicU64 = AtomicU64::new(0);
static RT_MAX_US: AtomicU64 = AtomicU64::new(0);
static RT_PRE_US: AtomicU64 = AtomicU64::new(0);
static ALLOC_US: AtomicU64 = AtomicU64::new(0);
static HEAPS_MADE: AtomicU64 = AtomicU64::new(0);
static WAIT_US: [AtomicU64; WAIT_BUCKETS] = [const { AtomicU64::new(0) }; WAIT_BUCKETS];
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
    }
}

#[inline]
pub(crate) fn note_rec_us(us: u64) {
    if ENABLED.load(Relaxed) {
        REC_US.fetch_add(us, Relaxed);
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
pub(crate) fn note_rt_pre_us(us: u64) {
    if ENABLED.load(Relaxed) {
        RT_PRE_US.fetch_add(us, Relaxed);
    }
}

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
pub(crate) fn note_gpu_wait_us(why: usize, us: u64) {
    if ENABLED.load(Relaxed) {
        WAIT_US[why.min(WAIT_BUCKETS - 1)].fetch_add(us, Relaxed);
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

/// 128 buckets:
/// - `0..100`: `0.0..50.0 ms` in `0.5 ms` (`500 us`) steps
/// - `100..127`: `50.0..185.0 ms` in `5.0 ms` (`5000 us`) steps
/// - `127`: `>= 185.0 ms`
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
// Bottleneck tags & wait-reason labels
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
}

const TAG_COUNT: usize = 11;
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
        8 => "lists_256",
        10 => "fence_wait",
        _ => "other",
    }
}

fn dominant_wait_reason(waits: &[u64; WAIT_BUCKETS]) -> (&'static str, u64) {
    let mut total = 0u64;
    let mut best_idx = 0usize;
    let mut best_us = 0u64;
    for (i, &us) in waits.iter().enumerate() {
        total = total.saturating_add(us);
        if us > best_us {
            best_us = us;
            best_idx = i;
        }
    }
    if total == 0 {
        ("none", 0)
    } else {
        (wait_reason_name(best_idx), total)
    }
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
    rt_us: u64,
    rt_max_us: u64,
    rt_pre_us: u64,
    alloc_us: u64,
    heaps_made: u64,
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
        Self {
            prep_us: PREP_US.load(Relaxed),
            prep_stage_us: std::array::from_fn(|i| PREP_STAGE_US[i].load(Relaxed)),
            exec_us: EXEC_US.load(Relaxed),
            rec_us: REC_US.load(Relaxed),
            rt_us: RT_US.load(Relaxed),
            rt_max_us: RT_MAX_US.swap(0, Relaxed),
            rt_pre_us: RT_PRE_US.load(Relaxed),
            alloc_us: ALLOC_US.load(Relaxed),
            heaps_made: HEAPS_MADE.load(Relaxed),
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

    fn delta_since(&self, prev: &Self) -> FrameDelta {
        let wait_delta: [u64; WAIT_BUCKETS] =
            std::array::from_fn(|i| self.wait_us[i].saturating_sub(prev.wait_us[i]));
        let (wait_why, gpu_wait_us) = dominant_wait_reason(&wait_delta);
        FrameDelta {
            prep_us: self.prep_us.saturating_sub(prev.prep_us),
            prep_stage_us: std::array::from_fn(|i| self.prep_stage_us[i].saturating_sub(prev.prep_stage_us[i])),
            exec_us: self.exec_us.saturating_sub(prev.exec_us),
            rec_us: self.rec_us.saturating_sub(prev.rec_us),
            rt_us: self.rt_us.saturating_sub(prev.rt_us),
            rt_max_us: self.rt_max_us,
            rt_pre_us: self.rt_pre_us.saturating_sub(prev.rt_pre_us),
            alloc_us: self.alloc_us.saturating_sub(prev.alloc_us),
            heaps_made: self.heaps_made.saturating_sub(prev.heaps_made),
            gpu_wait_us,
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
    rt_us: u64,
    rt_max_us: u64,
    rt_pre_us: u64,
    alloc_us: u64,
    heaps_made: u64,
    gpu_wait_us: u64,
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
    let rec_ms = d.rec_us as f64 / 1000.0;
    let alloc_ms = d.alloc_us as f64 / 1000.0;
    let p_mip_ms = d.prep_stage_us[PREP_MIP] as f64 / 1000.0;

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
    if alloc_ms >= 6.0 && alloc_ms >= p_mip_ms {
        return Tag::HeapAlloc;
    }
    // Large streaming mip-upload bursts dominate frame preparation even when
    // routine RT builds ran on the same frame.
    if (d.mip_kb >= 16_384 && (prep_ms >= 15.0 || p_mip_ms >= 8.0)) || p_mip_ms >= 10.0 {
        return Tag::MipUpload;
    }
    // Attribute `rt_build` only on real measured RT/BVH CPU time or massive
    // burst counts (>= 64 structures), never routine 4-10 BLAS updates.
    if rt_ms >= 8.0 || rt_max_ms >= 6.0 || d.rt_builds.saturating_add(d.rt_rehydrates) >= 64 {
        return Tag::RtBuild;
    }
    if d.mip_kb >= 4096 && (prep_ms >= 8.0 || gpu_wait_ms >= 6.0) {
        return Tag::MipUpload;
    }
    if prep_ms >= 12.0 && prep_ms >= rec_ms {
        return Tag::CpuPrep;
    }
    if rec_ms >= (dt_ms * 0.25).max(10.0) {
        return Tag::DrawRecord;
    }
    if prep_ms >= 12.0 {
        return Tag::CpuPrep;
    }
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

    /// Returns `Some(suppressed_before_this)` if this hitch should be emitted,
    /// or `None` if capped by [`MAX_HITCHES_PER_SEC`].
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
    vram_budget_mb: u64,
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
            "{{\"kind\":\"start\",\"commit\":\"{}\",\"hitch_ms\":{:.1},\"jump_ms\":{:.1},\"vram_budget_mb\":{}}}",
            json_escape(&r.commit),
            r.hitch_ms,
            r.jump_ms,
            r.vram_budget_mb,
        ),
        Event::Hitch(h) => {
            let d = &h.delta;
            writeln!(
                w,
                "{{\"kind\":\"hitch\",\"t\":{:.1},\"f\":{},\"dt\":{:.1},\"jump\":{:.1},\"world\":{},\"tag\":\"{}\",\
                 \"prep\":{:.1},\"p_ask\":{:.1},\"p_step\":{:.1},\"p_mip\":{:.1},\"p_send\":{:.1},\"p_sp\":{:.1},\"p_card\":{:.1},\
                 \"exec_ms\":{:.1},\"rec_ms\":{:.1},\"alloc_ms\":{:.1},\"heaps_made\":{},\
                 \"gpu_wait\":{:.1},\"wait_why\":\"{}\",\"copy_ms\":{:.1},\"copy_kb\":{},\
                 \"back_ms\":{:.1},\"back_kb\":{},\"draws\":{},\"pipe_drop\":{},\"pipe_make\":{},\
                 \"rt_b\":{},\"rt_r\":{},\"rt_u\":{},\"rt_t\":{},\"rt_ms\":{:.1},\"rt_max\":{:.1},\
                 \"rt_pre\":{:.1},\"rt_pre_hit\":{},\"rt_pre_miss\":{},\
                 \"mip_n\":{},\"mip_kb\":{},\"remaps\":{},\"remap_ms\":{:.1},\
                 \"pager_ref\":{},\"vram\":{},\"vram_tgt\":{},\"vram_bgt\":{},\"shared\":{},\"sup\":{}}}",
                h.t_s,
                h.frame,
                h.dt_ms,
                h.jump_ms,
                h.in_world,
                h.tag.as_str(),
                d.prep_us as f64 / 1000.0,
                d.prep_stage_us[PREP_ASK] as f64 / 1000.0,
                d.prep_stage_us[PREP_STEP] as f64 / 1000.0,
                d.prep_stage_us[PREP_MIP] as f64 / 1000.0,
                d.prep_stage_us[PREP_SEND] as f64 / 1000.0,
                d.prep_stage_us[PREP_SPARSE] as f64 / 1000.0,
                d.prep_stage_us[PREP_CARD] as f64 / 1000.0,
                d.exec_us as f64 / 1000.0,
                d.rec_us as f64 / 1000.0,
                d.alloc_us as f64 / 1000.0,
                d.heaps_made,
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
                d.rt_pre_us as f64 / 1000.0,
                d.rt_pre_hits,
                d.rt_pre_misses,
                d.mip_uploads,
                d.mip_kb,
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
             \"hitches\":{},\"vram\":{},\"shared\":{},\"heaps_free\":{},\"stream_free\":{},\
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
                 \"hitches\":{},\"suppressed\":{},\"dropped\":{},\"peak_vram\":{},\"peak_shared\":{},\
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
                    "{{\"t\":{:.1},\"f\":{},\"dt\":{:.1},\"tag\":\"{}\",\"prep\":{:.1},\"gpu_wait\":{:.1},\"wait_why\":\"{}\"}}",
                    h.t_s,
                    h.frame,
                    h.dt_ms,
                    h.tag.as_str(),
                    h.prep_ms,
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
    minute_hitches: u64,
    minute_tags: [u64; TAG_COUNT],
    session_hist: Histogram,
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
            minute_hitches: 0,
            minute_tags: [0; TAG_COUNT],
            session_hist: Histogram::new(),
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
        let delta = snap.delta_since(&self.prev_counters);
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

        let Some(before) = self.prev_present.replace(now) else {
            return (None, None);
        };
        let dt_us = now.saturating_duration_since(before).as_micros().min(u128::from(u64::MAX)) as u64;
        let jump_us = self.prev_dt_us.map_or(0i64, |p| dt_us as i64 - p as i64);
        self.prev_dt_us = Some(dt_us);

        if in_world {
            self.minute_hist.add(dt_us);
            self.session_hist.add(dt_us);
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
                self.record_top_hitch(TopHitch {
                    t_s: elapsed_s,
                    frame: self.frame_count,
                    dt_ms,
                    tag,
                    prep_ms: delta.prep_us as f64 / 1000.0,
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
            let by_tag = std::mem::take(&mut self.minute_tags);
            let frames = std::mem::take(&mut self.minute_all_frames);
            let hitches = std::mem::take(&mut self.minute_hitches);
            let mem = crate::hostmem::now();
            let (cmd_allocs, cmd_allocs_free) = crate::allocators::counts_snapshot();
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

    tracing::info!(
        path = %cfg.path.display(),
        hitch_ms = cfg.hitch_ms,
        jump_ms = cfg.jump_ms,
        "perflog: compact hitch & session logger active (LARP_LOG_PERF)"
    );

    send_nonblocking(Event::Start(StartRecord {
        commit: commit.to_owned(),
        hitch_ms: cfg.hitch_ms,
        jump_ms: cfg.jump_ms,
        vram_budget_mb: VRAM_BUDGET.load(Relaxed) >> 20,
    }));
}

/// Called once per presented frame from `Meter::frame_at`.
pub(crate) fn on_frame(now: Instant) {
    if !ENABLED.load(Relaxed) {
        return;
    }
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
            parse_target(Some(OsStr::new(r"E:\logs\my-perf.jsonl"))),
            OutputTarget::Custom(PathBuf::from(r"E:\logs\my-perf.jsonl"))
        );
        assert_eq!(parse_ms(None, 45.0, 10.0, 1000.0), 45.0);
        assert_eq!(parse_ms(Some(OsStr::new("60")), 45.0, 10.0, 1000.0), 60.0);
        assert_eq!(parse_ms(Some(OsStr::new("2")), 45.0, 10.0, 1000.0), 10.0);
        assert_eq!(parse_ms(Some(OsStr::new("nan")), 45.0, 10.0, 1000.0), 45.0);
    }

    #[test]
    fn unix_timestamp_formats_utc_filename_accurately() {
        // 2026-12-11T18:30:05Z -> 1_797_013_805 seconds since epoch
        assert_eq!(unix_secs_to_ymd_hms(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(unix_secs_to_ymd_hms(1_704_067_200), (2024, 1, 1, 0, 0, 0));
        let p = auto_log_path(Path::new(r"E:\CNF-Larp\logs"), 1_704_067_200);
        assert_eq!(p, PathBuf::from(r"E:\CNF-Larp\logs\perf-20240101-000000.jsonl"));
    }

    #[test]
    fn histogram_percentiles_and_one_percent_low_are_accurate() {
        let mut h = Histogram::new();
        for _ in 0..95 {
            h.add(33_300); // 33.3 ms
        }
        for _ in 0..4 {
            h.add(42_000); // 42.0 ms
        }
        h.add(80_000); // 80.0 ms outlier (100th sample)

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
            vram_budget_mb: 11_053,
            vram_used_mb: 9_800,
            shared_mb: 300,
            ..Default::default()
        };

        assert_eq!(
            classify_tag(&FrameDelta {
                vram_used_mb: 11_400,
                shared_mb: 1_024,
                gpu_wait_us: 15_000,
                ..base
            }, 60.0),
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
        // Routine 8-build frame with 0.8 ms RT CPU time and 11 ms prep must NOT be misclassified as `rt_build`.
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
        // Real RT spike (42 ms measured or 340 builds) classifies as `rt_build`.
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
                rt_builds: 4,
                rt_us: 10_500,
                rt_max_us: 6_500,
                ..base
            }, 52.0),
            Tag::RtBuild
        );
        assert_eq!(
            classify_tag(&FrameDelta {
                mip_uploads: 4,
                mip_kb: 8_192,
                prep_us: 9_000,
                ..base
            }, 55.0),
            Tag::MipUpload
        );
        // Heavy streaming mip bursts take priority over routine concurrent RT builds.
        assert_eq!(
            classify_tag(&FrameDelta {
                rt_builds: 12,
                rt_rehydrates: 6,
                mip_uploads: 240,
                mip_kb: 65_536,
                prep_us: 120_000,
                ..base
            }, 140.0),
            Tag::MipUpload
        );
        assert_eq!(
            classify_tag(&FrameDelta { prep_us: 18_000, ..base }, 55.0),
            Tag::CpuPrep
        );
        assert_eq!(
            classify_tag(&FrameDelta { rec_us: 18_000, prep_us: 6_000, ..base }, 52.0),
            Tag::DrawRecord
        );
        assert_eq!(classify_tag(&base, 50.0), Tag::TitleCpu);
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
        // Next second resets burst and reports 3 suppressed from the previous second.
        assert_eq!(rl.allow(11), Some(3));
        assert_eq!(rl.total_suppressed, 3);
    }

    #[test]
    fn loading_screens_ignore_minor_hitches_but_catch_hard_stalls() {
        // Warmup ignores 100 ms but catches 600 ms.
        assert!(!should_log_hitch(2.0, true, true, 100.0, 60.0, 45.0, 15.0));
        assert!(should_log_hitch(2.0, true, true, 600.0, 500.0, 45.0, 15.0));
        // Menu/loading (not in_world) ignores 90 ms but catches 300 ms.
        assert!(!should_log_hitch(30.0, false, false, 90.0, 50.0, 45.0, 15.0));
        assert!(should_log_hitch(30.0, false, false, 300.0, 260.0, 45.0, 15.0));
        // In-world catches absolute threshold (45 ms) and sudden jump (33 -> 49? or 25 -> 41 ms).
        assert!(!should_log_hitch(30.0, true, true, 33.4, 0.2, 45.0, 15.0));
        assert!(should_log_hitch(30.0, true, true, 46.0, 12.6, 45.0, 15.0));
        assert!(should_log_hitch(30.0, true, true, 40.0, 18.0, 45.0, 15.0));
        // Transitioning out of menu into world does not fire jump-only trigger below hitch_ms.
        assert!(!should_log_hitch(30.0, true, false, 40.0, 25.0, 45.0, 15.0));
    }

    #[test]
    fn json_escape_handles_special_characters() {
        assert_eq!(json_escape("a\"b\\c\nd\te"), "a\\\"b\\\\c\\nd\\te");
    }

    #[test]
    fn tracker_and_writer_roundtrip_emits_start_hitch_minute_and_summary() {
        let t0 = Instant::now();
        let mut snap = CounterSnapshot::default();
        let mut tracker = Tracker::with_initial(t0, 45.0, 15.0, snap);

        // Prime first frame at t=0.
        assert!(tracker.step(t0, snap).0.is_none());

        // Advance past warmup with steady 33.3 ms world frames.
        let mut t = t0;
        let mut events = Vec::new();
        events.push(Event::Start(StartRecord {
            commit: "test-commit".into(),
            hitch_ms: 45.0,
            jump_ms: 15.0,
            vram_budget_mb: 11_053,
        }));

        for _ in 0..200 {
            t += Duration::from_micros(33_300);
            snap.draws += 5000;
            let (h, m) = tracker.step(t, snap);
            assert!(h.is_none());
            if let Some(min_rec) = m {
                events.push(Event::Minute(min_rec));
            }
        }

        // Inject a 72 ms GPU-wait hitch.
        t += Duration::from_millis(72);
        snap.draws += 8000;
        snap.prep_us += 6_000;
        snap.wait_us[2] += 39_500;
        let (h, _) = tracker.step(t, snap);
        let hitch = h.expect("72 ms world hitch should trigger");
        assert_eq!(hitch.tag, Tag::GpuWait);
        assert_eq!(hitch.delta.wait_why, "present_sync");
        events.push(Event::Hitch(hitch));

        // Advance past 60s mark to emit a minute checkpoint.
        t = t0 + Duration::from_secs(61);
        snap.draws += 5000;
        let (_, m) = tracker.step(t, snap);
        events.push(Event::Minute(m.expect("60s checkpoint should emit")));

        events.push(Event::Summary(tracker.summary(t, 0)));

        // Write via real temp file and verify every line is well-formed JSONL.
        let path = std::env::temp_dir().join(format!("larp-perflog-test-{}.jsonl", std::process::id()));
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
        assert!(lines.len() >= 4, "expected start + hitch + minute + summary, got:\n{body}");
        assert!(lines[0].contains("\"kind\":\"start\""));
        assert!(lines.iter().any(|l| l.contains("\"kind\":\"hitch\"") && l.contains("\"tag\":\"gpu_wait\"") && l.contains("\"wait_why\":\"present_sync\"") && l.contains("\"p_ask\":") && l.contains("\"rt_ms\":") && l.contains("\"rec_ms\":") && l.contains("\"alloc_ms\":")));
        assert!(lines.iter().any(|l| l.contains("\"kind\":\"minute\"") && l.contains("\"heaps_free\":") && l.contains("\"stream_free\":") && l.contains("\"pso_res\":") && l.contains("\"cmd_allocs\":")));
        assert!(lines.last().unwrap().contains("\"kind\":\"summary\"") && lines.last().unwrap().contains("\"top_hitches\":["));
    }
}
