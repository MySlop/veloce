# Compact Stutter & Session Performance Logger Implementation Plan

**Goal:** Add a near-zero-overhead, anomaly-only JSONL performance & hitch logger (`crates/larp-gpu/src/perflog.rs`) wired to monotonic frame counters across `larp-gpu` and lifecycle hooks in `apps/larp`.

**Architecture:** `perflog.rs` owns monotonic `Relaxed` atomic counters gated by an `AtomicBool` so disabled runs pay a single branch and enabled smooth frames perform zero allocations/locks/I/O. On each `present` (`Meter::frame_at`), `perflog::on_frame` computes single-frame deltas, updates a fixed-bucket histogram, detects hitches/jumps (ignoring loading/menu screens unless `>= 250 ms` and rate-limiting bursts to `4/s`), classifies the dominant bottleneck tag, and uses non-blocking `try_send` to a background writer thread emitting `start`, `hitch`, `minute`, and `summary` JSONL lines.

**Tech Stack:** Rust `std` only (no external crates).

**Spec:** `docs/superpowers/specs/2026-12-11-perf-hitch-logger-design.md`

## Global Constraints
- `Cache: NONE`: zero changes to `crates/larp-shader`, `shaders/`, `pipeline/host.rs`, or `shader_cache.rs`; use `LARP_LOG_*` env vars (already in `RUNTIME_ONLY_PREFIXES`).
- Do NOT alter `Meter`'s existing `swap(0)` counters or `play.log` output format.
- Never block the present thread on disk I/O (`sync_channel::try_send`, drop + count if full).
- Do NOT compile or build during this turn per user instruction ("не компилируй, у меня еще одна задача"); defer `cargo test` and `cargo build --release` until after the next task.

## Review Focus
- Disabled mode (`LARP_LOG_PERF` unset or `0`/`off`/`false`/`no`): spawns no thread, creates no file, and `note_*`/`on_frame`/`shutdown` are no-ops.
- Burst/freeze storm: rate limiter caps at 4 hitch records per 1s bucket and records exact `suppressed` count without dropping summary accuracy.
- Non-world loading/menu frames (`draws < 200`): skips normal transitions (`45..249 ms`) while still capturing hard stalls (`>= 250 ms`).
- Channel backpressure: `try_send` never blocks; overflow increments `dropped` reported in `summary`.
- Special characters in custom paths or commit strings: properly escaped in JSON output; shutdown flushes `summary` cleanly and is idempotent.

---

### Task 1: Create `crates/larp-gpu/src/perflog.rs` and expose in `lib.rs`
- Create `crates/larp-gpu/src/perflog.rs` with config parsing, UTC timestamp formatter, fixed 128-bucket `Histogram` (`p50`/`p95`/`p99`/`1% low`/`max`), monotonic counter snapshot/delta logic, deterministic 9-tag bottleneck classifier, burst rate limiter, top-10 worst hitch tracker, background JSONL writer thread, and 7 unit tests.
- Export `pub mod perflog;` in `crates/larp-gpu/src/lib.rs`.

### Task 2: Wire lightweight monotonic counter taps and lifecycle hooks
- `crates/larp-gpu/src/host.rs`: call `perflog::note_prep_us`, `perflog::note_gpu_wait_us`, `perflog::note_copy_ns`, `perflog::note_copy_bytes`, `perflog::note_copy_back_us`, `perflog::note_copy_back_bytes`, and `perflog::on_frame(now)` in `Meter::frame_at`.
- `crates/larp-gpu/src/draw.rs`: route `DROPPED` increments through `record_dropped()` calling `perflog::note_pipe_drop()`.
- `crates/larp-gpu/src/watch.rs`: call `perflog::note_remap(wait_us)`.
- `crates/larp-gpu/src/mips.rs`: call `perflog::note_mip_upload(1, len)` in `read_into`.
- `crates/larp-gpu/src/rt.rs`: expose `pub(crate) fn perf_counts() -> (u64, u64)`.
- `crates/larp-gpu/src/pager.rs`: expose `pub(crate) fn refused_total() -> u64`.
- `crates/larp-gpu/src/cardmem.rs`: call `perflog::note_vram(f.used, f.target(), f.budget, shared)` inside `look()`.
- `apps/larp/src/run.rs`: call `larp_gpu::perflog::init(...)` at startup and `larp_gpu::perflog::shutdown()` inside `PadReleaseGuard::drop`.
