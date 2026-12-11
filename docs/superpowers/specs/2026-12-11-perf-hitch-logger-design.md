# Compact Stutter & Session Performance Logger (`perflog`)

**Date:** 2026-12-11  
**Branch:** `custom/v1.2.3-mega`  
**Cache Impact:** `Cache: NONE` (uses `LARP_LOG_*` prefix already listed in `RUNTIME_ONLY_PREFIXES` in `crates/larp-gpu/src/pipeline/manifest.rs`; zero changes to `crates/larp-shader`, `shaders/`, or pipeline/shader cache).

## Intent & Why
`play.log` is overwritten on every launch, mixes thousands of informational/startup lines with 5-second averages, and cannot pinpoint the exact cause of single-frame stutters (`> 45 ms`) or 1% low drops. `LARP_CARD_TIMES=1` adds heavy per-pass GPU timestamp overhead and is only suitable for short profiling runs. We need an always-safe, near-zero-overhead built-in logger that records **only anomalous hitch frames** (with exact single-frame counter attribution), compact 60-second checkpoints, and an end-of-session summary.

## Goals / Non-Goals / Constraints
- **Goals:**
  - Zero disk I/O, zero allocations, and zero mutex locks on normal smooth frames.
  - Per-frame delta attribution for every hitch (`prep`, `gpu_wait` + dominant `LATE_WAITED` reason, `copy_ms`/`copy_kb`, `back_ms`/`back_kb`, `remap_ms`/`remaps`, `draws`, `pipe_drop`/`pipe_make`, `rt_b`/`rt_r`, `mip_n`/`mip_kb`, `pager_ref`, cached `vram`/`vram_tgt`/`vram_bgt`/`shared`), plus deterministic bottleneck `tag`.
  - Compact timestamped JSONL file (`logs\perf-YYYYMMDD-HHMMSS.jsonl`, never overwrites prior sessions), typically ~20–150 KB for a 4-hour run.
  - Crash-resilient: flushes on each hitch and minute checkpoint; writes final `summary` with top-10 worst world hitches on clean shutdown.
  - `Cache: NONE` and zero new crate dependencies (pure `std`).
- **Non-Goals:**
  - Per-draw GPU timestamps (`LARP_CARD_TIMES=1` remains separate).
  - Uncompressed per-frame CSV dumping of every frame.
  - Modifying `Meter`'s existing 1-second `swap(0)` counters or `play.log` format.

## Approaches Considered
1. *Log hitches into `play.log` via `tracing::info!`* — rejected: `play.log` is overwritten each launch and noisy.
2. *Dump every frame to CSV* — rejected: 40–50 MB per 4-hour session and continuous disk I/O.
3. **Selected: Dedicated anomaly-only JSONL logger (`crates/larp-gpu/src/perflog.rs`)** — monotonic `Relaxed` atomics read on present, fixed 128-bucket stack histogram for exact percentiles/1% low, non-blocking `sync_channel(256)` (`try_send`) to a background writer thread, rate-limited burst protection (`<= 4` hitch lines/sec + `suppressed` counter).

## Interface & Configuration
- `LARP_LOG_PERF`: unset/`0`/`off`/`false`/`no` (disabled); `1`/`on`/`true`/`yes` (auto path `<logs_dir>\perf-YYYYMMDD-HHMMSS.jsonl`); any other non-empty string (explicit output file path).
- `LARP_LOG_PERF_MS`: hitch duration threshold in ms (default `45.0`, clamped `10.0..=1000.0`).
- `LARP_LOG_PERF_JUMP_MS`: sudden frame-to-frame jump threshold in ms while in-world (default `15.0`, clamped `5.0..=500.0`).
- Entry points: `larp_gpu::perflog::init(commit)`, `larp_gpu::perflog::shutdown()`, internal `on_frame(now)` + `note_*` helpers.
