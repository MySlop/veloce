<p align="center">
  <img src="docs/assets/veloce-logo.png" alt="Veloce" width="200" />
</p>

<h1 align="center">Veloce</h1>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" /></a>
  <a href="#building-from-source"><img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6.svg" alt="Platform: Windows x64" /></a>
  <a href="#key-engineering-changes"><img src="https://img.shields.io/badge/graphics-Direct3D%2012%20%7C%20DXR-76B900.svg" alt="Graphics: Direct3D 12" /></a>
</p>

**Veloce** is a performance-focused Windows x64 fork of the **`larp`** Xbox Series (Scarlett) GDK compatibility layer (`d3d12_xs` / `xgameruntime` + RDNA2-to-DXIL shader translation).

Built on top of **LarpCity (`larpcity/larp`)** and **CNF's original `larp`**, Veloce targets frame-time stability, CPU-side Direct3D 12 submission throughput, ray-tracing acceleration structure concurrency, VRAM/heap churn elimination, DLSS Ray Reconstruction visual stability, and low-overhead telemetry (`Perflog v3`) — without compromising graphical fidelity or breaking pipeline cache compatibility.

> **Legal & Content Notice:** This repository contains **source code, replacement HLSL shaders, and documentation only**. It includes **no game executables, game archives, encryption keys, title assets, or proprietary SDK redistributables** (`nvngx*.dll`, `amd_fidelityfx*.dll`, `D3D12Core.dll`). Running any title requires files supplied legally by the user. Veloce is an independent open-source project and is not affiliated with or endorsed by Microsoft, NVIDIA, AMD, or any game developer/publisher.

---

## Why Veloce Exists

Long-session profiling on modern multi-core CPUs (especially dual-CCD Ryzen 9 chips) and 12 GB class DXR GPUs showed that heavy open-world frames frequently starved the GPU (`73–85%` GPU busy with `0 ms` GPU wait) due to host-side D3D12 bottlenecks:

- Lock contention across the 8 parallel command-list recording workers (`HostHeap::make_from`, per-list deferred locks, RT warning mutex).
- Serial spikes on the submit thread (`heapfeed` staging allocations, redundant copy-to-scatter GPU waits, synchronous mip-burst texture creation).
- Thundering-herd WDDM `CreateHeap` stalls and texture-packer thrashing on 12 GB VRAM budgets.
- `MAP.write()` lock stalls between TLAS readers and BLAS rehydration/update bursts.
- Cross-CCD L3 cache misses and thread-priority inversion between command recorders and the GPU relay/submit chain.
- Temporal noise in ray-traced directional shadows under DLSS Ray Reconstruction (aggressive raw-HDR reactive masking, non-authoritative compute camera overwrites, rounded `ViewToClip` aspect ratios, and first-hit ray-query exits).

Veloce resolves each of these paths systematically and instruments every subsystem via **Perflog v3** so regressions are measurable across multi-hour runs.

---

## Key Engineering Changes

| Subsystem | What Changed in Veloce | Primary Files |
|---|---|---|
| **Draw Recording & Descriptors** | Lock-free fast path in `HostHeap::make_from` before acquiring stripe locks; **256 hashed descriptor stripes** and **256-slot `LARP_COPY_MEMO`** enabled by default; cached RTV/DSV handles on `HostTexture`; per-list pipeline/scratch bump cursor; removed per-draw global `SAID` RT warning mutex. | `crates/larp-gpu/src/descriptor/host.rs`, `stripes.rs`, `draw.rs`, `host.rs`, `rt.rs` |
| **Submit & Staging Pipeline** | Decoupled `FEED` mutex from sorting and write-combined `memcpy`; recycled 16 MiB `Staging` arenas (eliminating synchronous 40 ms `CreateCommittedResource` spikes in `p_send`); conditional `scatter_behind_copies` GPU synchronization; atomic work-stealing in `shadow::wide`. | `crates/larp-gpu/src/heapfeed.rs`, `staging.rs`, `host.rs`, `shadow.rs` |
| **Heaps, VRAM & Detiling** | 12-bucket lifetime-segregated VRAM pools with Mid-tier 32 MiB sizing for 12 GB cards; single-flight per-bucket `GROW_LOCKS` eliminating thundering-herd `CreateHeap`; 64 MiB `Bucket::Upload` heaps with recycled 16 MiB rings; 15-second empty-heap sweep hysteresis; split VRAM / PC-RAM `ownedslab` pools; bounded 2-arena GPU detile scratch pool with non-blocking CPU fallback. | `crates/larp-gpu/src/heaps.rs`, `pieces.rs`, `ownedslab.rs`, `detile_gpu.rs`, `poolheap.rs` |
| **Mip Streaming & Texture Packer** | Parallel tail-end texture pre-creation (`mips::prepare_burst`); **zero-read GPU tail-mip derivation** on mip downgrades; striped `MIP_VERSIONS` invalidation isolated from `draw::Memo`; `cardmem` pressure hysteresis (`45`-frame raise + `180`-frame cooldown); paced mip/SRV drains (`<= 256` per submit); unemptiable-heap filtering + `D3D12MA::SortByFreeSize()` cutting packer churn by ~98%. | `crates/larp-gpu/src/mips.rs`, `texevents.rs`, `texheap.rs`, `cardmem.rs`, `d3d12ma/shim.cpp` |
| **RT / BVH Concurrency** | Split tiny `TOP_MAP` (TLAS) from `MAP` (10k+ BLAS); read-only fast path for compatible in-place BLAS updates; 16-shard **32,768-entry `PREBUILD_CACHE`** with zero-alloc slice lookups; chunked 4 MiB decoded / 8 MiB scratch rehydration; `RwLock` on `pieces::STATE` with D3D12 allocations moved outside the lock; persistent GPU `Live` TLAS tables; preserved `compactable` flag across in-place BLAS updates. | `crates/larp-gpu/src/rt.rs`, `bvh.rs`, `pieces.rs` |
| **Ray Reconstruction & RT Shadows** | Authoritative primary-camera (`71883e40620a567a`) capture immune to shadow/probe compute overwrites; exact projection scaling in `ViewToClipMatrix`; opt-in pre-exposure reactive mask (`LARP_RR_REACTIVE=0` default); persistent DLSS Super Resolution alongside RR on `>= 10 GiB` GPUs (zero cutscene hitches); closest-hit directional RT shadow queries in 4 replacement compute shaders; DLSS FG wire/smear fixes. | `crates/larp-gpu/src/rr.rs`, `rr/convert.rs`, `dlss.rs`, `shaders/replace/*.compute.hlsl` |
| **Dual-CCD CPU Scheduling** | Asymmetric **`split`** core placement for 16C+ dual-CCD CPUs (Ryzen 9 5950X/7950X/9950X): pins the hot GPU cluster (`subrender 0..7`, `Render`, `title: submits`, `larp-relay/land/wait`) to **CCD0** (shared 32 MiB L3) while isolating background workers (`dstorage`, `XMA`, pipeline compilers, reaper) on **CCD1**; fixes priority inversion by uplifting `title: submits` (`+2`) and GPU relay threads (`+1`). | `crates/larp-hle/src/modules/placement.rs`, `crates/larp-gpu/src/host.rs`, `queue.rs`, `pipeline/make.rs` |
| **Perflog v3 (`LARP_LOG_PERF`)** | Zero-allocation background JSONL profiler (schema v3) using calibrated `rdtsc` timing, recording per-minute and per-hitch `gpu_busy`, `reflex_ms`, `rec_ms`/`rec_max`, `rt_ms`, `p_send`/`p_mip`, `srv_ms`, full WDDM allocation attribution (`heaps.rs`, D3D12MA, `CreateCommittedResource`), bottleneck tagging, and guaranteed exit `summary` flush. | `crates/larp-gpu/src/perflog.rs`, `frame.rs`, `reflex.rs` |

---

## Verified Hardware Telemetry & Benchmarks

All measurements below were captured with **Perflog v3** during continuous real-world gameplay (**no synthetic menus**, **Frame Generation OFF**, `30 FPS` cap, `2560×1440` output, **DLSS Ray Reconstruction ON**, **Ultra RT Directional Shadows**, **Reflex Boost**, **`stream_budget = 4500`**).

**Test Platform:** AMD Ryzen 9 5950X (16C / 32T, Dual-CCD) · NVIDIA GeForce RTX 5070 12 GB (WDDM budget ~11.1 GB) · 64 GB DDR4 · Windows 11 x64 (`D3D12` Agility SDK `1.620.2`).

| Metric | Round 3 Baseline (`1488×832` DLSS Balanced) | Round 4 Current (`1712×960` DLSS Quality — +32% render pixels) | Change |
|---|---:|---:|---|
| **Measured World Session** | 77 full min (`141,799` frames) | **109 full min (`201,400` frames)** | 2-hour continuous run, **0 crashes** |
| **Memory Footprint (Peak VRAM / Shared)** | `10.6 GB` VRAM / `0.8 GB` shared | **`10.6–11.3 GB` VRAM / `0.9 GB` shared** | `0` VRAM spill events (`stream_budget = 4500`) |
| **Average / Median FPS** | `29.59` / `29.90` | **`29.36`** / **`29.90`** | Holds 30 FPS cap even at DLSS Quality |
| **1% Low FPS (avg)** | `25.59` | **`25.33`** | Stable at +32% higher render res |
| **GPU Utilization (`gpu_busy`)** | `73.3%` avg (dense city `77–88%`) | **`80.9%` avg (dense city `95–98%`)** | CPU starvation eliminated |
| **Draw Recording (`rec_ms` avg)** | `86.3 ms` total (`~11 ms`/thread) | **`45.5 ms` total (`5.5 ms`/thread)** | **-47% CPU recording cost** |
| **RT/BVH Recording (`rt_ms` avg)** | `5.6–16.6 ms` (`74` hitches) | **`2.25 ms` (`22` hitches across 1.4× frames)** | **-79% RT hitch rate** |
| **Prebuild Cache Misses (`rt_pre_miss`)** | `19.2`/hitch (peaks to `636`) | **`3.8`/hitch** | **-80% cache misses** |
| **Submit Flush (`send_flush`) & SRV flips** | `3.4 ms` avg (peaks `39.9 ms`) | **`0.4 ms` avg** / `srv_ms = 0.1 ms` | **-88% submit overhead** |
| **Upload Heap / Committed Alloc Stalls** | `17` hitches (peaks `100.8 ms`) | **`0` Upload / `0` `comm_made` stalls** | **Eliminated** |
| **Texture Packer Traffic (2h total)** | `6,923 MB` moved | **`~132 MB` moved** | **-98% redundant copies** |
| **Unit Tests & Validation** | — | **`1,747` passing (`1,099` `larp-gpu` + `648` `larp-hle`)**, `0` warnings, **`0` D3D12 Debug Layer errors** | Verified before release |

> **Current GPU-side bottleneck (planned for Round 5):** At `2560×1440` DLSS Quality (`1712×960`) with Ultra RT Shadows on a 12 GB GPU, dense downtown areas now saturate the RTX 5070 (`95–98%` busy, ~`35–37 ms` GPU frame time, `10.6–11.3 GB` VRAM), occasionally triggering 64 MiB D3D12MA `TexHeap` WDDM allocation pauses (`88–145 ms`). Switching to DLSS Balanced (`1488×832`) keeps GPU headroom comfortable while maintaining the full Round 4 CPU gains.

---

## Perflog v3 Telemetry

Enable the built-in low-overhead JSONL profiler with a single environment variable:

```powershell
$env:LARP_LOG_PERF = "1"                # writes logs\perf-YYYYMMDD-HHMMSS.jsonl
# Optional overrides:
# $env:LARP_LOG_PERF = "C:\path\to\custom.jsonl"
# $env:LARP_LOG_PERF_HITCH_MS = "45"    # hitch threshold in ms (default: 45)
```

Each log contains:
1. A **`start`** metadata record (schema `3`, CPU topology, GPU/VRAM budget, resolution, upscaler/RR/FG/Reflex modes, active optimization flags).
2. **`hitch`** events (rate-limited to 4/sec) with automatic bottleneck tagging (`draw_record`, `mip_upload`, `rt_build`, `heap_alloc`, `cpu_send`, `gpu_bound`, `gpu_wait`, `vram_spill`, `pipeline_compile`) and exact sub-millisecond breakdowns.
3. **`minute`** summaries covering every 60-second window (FPS, p50/p95/p99, 1% low, `gpu_busy`, `reflex_ms`, average CPU/RT/mip/send costs, WDDM heap creation counts, VRAM/shared memory).
4. A **`summary`** block flushed reliably on exit (`WM_CLOSE` / console handler / process teardown) containing session totals and the top worst hitches.

---

## Selected Runtime Controls

Veloce preserves `larp.exe`, `settings.ini`, `options.ini`, and all `LARP_*` environment variables for drop-in compatibility with existing setups. See [docs/environment-variables.md](docs/environment-variables.md) for the complete reference.

| Variable | Default | Purpose |
|---|---|---|
| `LARP_LOG_PERF` | `0` (off) | Enables Perflog v3 JSONL telemetry (`1` for auto file in `logs\`, or explicit path). |
| `LARP_CORES` | auto (`split` on 16C+ dual-CCD) | Thread placement policy (`split`, `all`, `ccd`, etc.). |
| `LARP_SWAP_BUFFERS` | `2` (recommend `3`) | DXGI flip-discard back-buffer count (runtime-only, no cache impact). |
| `LARP_DESCRIPTOR_STRIPES` | `2` (256 hashed) | Host descriptor heap stripe strategy (`0`=64, `1`=128, `2`=256 hashed). |
| `LARP_COPY_MEMO` | `1` (on) | 256-slot per-thread descriptor copy memoization during draw recording. |
| `LARP_RR_REACTIVE` | `0` (off) | Opt-in pre-exposure reactive mask for DLSS Ray Reconstruction (kept off by default to prevent sunlit shadow history resets). |
| `LARP_DLSS_KEEP_SR` | `1` (on `>= 10 GiB` GPUs) | Keeps DLSS Super Resolution resident while Ray Reconstruction is active to eliminate cutscene re-init stalls. |
| `LARP_TEX_COMPACT` | `0` (`1` recommended on 12 GB) | Enables the bounded D3D12MA texture packer to reclaim fragmented VRAM heaps. |

In-game hotkeys: **`F10`** opens the Settings / Language / live Controls overlay; **`F7`** toggles First-Person view.

---

## Building from Source

### Prerequisites (Windows 10/11 x64)
- **Rust toolchain** via [rustup](https://rustup.rs) (automatically selects the version pinned in `rust-toolchain.toml`, Edition 2024).
- **Visual Studio 2022 C++ Build Tools** (MSVC x64 linker & C++ compiler for `D3D12MA` and `mimalloc`).
- **Windows 10/11 SDK** providing `dxc.exe` (used during build to compile `shaders\replace\*.hlsl` into `target\shader-replace\*.dxil`).
- **Visual C++ 2015–2022 x64 Redistributable** on the target machine.

### Compile & Test

```powershell
# Run core GPU and HLE unit tests
cargo test -p larp-gpu --lib
cargo test -p larp-hle --lib

# Verify diagnostics build
cargo check --workspace --features diagnostics

# Build optimized release binary + replacement DXIL shaders (Fat LTO, CGU=1)
cargo build --release -p larp
```

Outputs:
- Executable: `target\release\larp.exe`
- Compiled replacement shaders: `target\shader-replace\*.dxil` (copy **both** `larp.exe` and `shader-replace\` when updating an existing installation!).

To build a portable binary compatible with AVX2-only CPUs (when compiling on an AVX-512 host):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\build-windows-x86-64-v3.ps1
```

### Runtime Dependencies (Supplied Separately)

Place these beside `larp.exe` (or point the corresponding `LARP_*` variables to them):

- **`shader-replace\`** — copied from `target\shader-replace\` (auto-discovered when running directly from `target\release\`).
- **`D3D12\D3D12Core.dll`** — DirectX 12 Agility SDK **`1.620.2`** (`Microsoft.Direct3D.D3D12` NuGet package, `build\native\bin\x64\`).
- **`dlss\` / `fsr\`** — NVIDIA NGX DLSS / DLSS-D (Ray Reconstruction) or AMD FidelityFX FSR runtime DLLs (`LARP_DLSS_PATH` / `LARP_FSR_PATH`).
- **NVIDIA Shader Heap Profile (once, Admin PowerShell):**
  ```powershell
  .\bin\larp.exe nv-profile --mb 2048   # use --mb 1024 on 8–10 GB GPUs
  ```
- **Example Direct Launch (with user-supplied files):**
  ```powershell
  $env:LARP_LOG_PERF     = "1"
  $env:LARP_SWAP_BUFFERS = "3"
  $env:LARP_DLSS_PATH    = "C:\path\to\dlss"
  .\target\release\larp.exe run "C:\path\to\game_scarlett_master.exe" --execute --console series-x
  ```

### Documentation
- [Setup, Quick Start & Save Migration](docs/setup-and-quickstart.md)
- [Troubleshooting, Exit Codes & Crash Offsets](docs/troubleshooting-and-crashes.md)
- [Controls, Mouse & Keyboard, DualSense & Mods](docs/controls-and-input.md)
- [Frame Generation Guide](docs/frame-generation.md)
- [CLI & Environment Variables Reference](docs/environment-variables.md)
- [Community FAQ](docs/faq.md)

---

## Upstream Credits & License

Veloce stands on the shoulders of the broader open-source Xbox Series compatibility layer community:

- **[LarpCity (`larpcity/larp`)](https://github.com/larpcity/larp)** (`GPL-3.0-or-later`) — direct upstream base, shader translation pipeline, multi-language F10 UI, DualSense HID, HDR10, upscalers, and extensive hardware fixes by its maintainers and contributors.
- **CNF (`larp`, `1c2a608`)** & **VIctory** (`GPL-3.0-or-later`) — original runtime foundations.
- **[VODKA (`skuza-oss/vodka`)](https://github.com/skuza-oss/vodka)** (`GPL-3.0-or-later`) — credited for specific ported improvements including parallel mip-burst pre-creation (`prepare_burst`), striped `MIP_VERSIONS` invalidation, bounded 2-arena GPU detile scratch pooling, split VRAM/PC-RAM `ownedslab` pools, persistent DLSS SR alongside RR, BLAS `compactable` preservation, non-blocking menu input, and closest-hit directional RT shadow queries (PR `#574`).
- **[Darner](https://github.com/tyr0nsur/Darner)** (`GPL-3.0-or-later`) & **XCL** (`GPL-2.0-only`) — upstream behavioral and feature references inherited through LarpCity.

Licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [LICENSE](LICENSE) for full terms.
