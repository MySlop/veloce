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
| **Draw Recording & Descriptors** | Lock-free fast path in `HostHeap::make_from` before acquiring stripe locks; **256 hashed descriptor stripes** and **256-slot `LARP_COPY_MEMO`** enabled by default; `Vec<u64>` bitset scan for `HostHeap::dynamic`; retired staged views dropped outside `VIEWS` `RwLock` (`#6491`); cached RTV/DSV handles on `HostTexture`; per-list pipeline/scratch bump cursor. | `crates/larp-gpu/src/descriptor/host.rs`, `stage.rs`, `stripes.rs`, `draw.rs`, `host.rs` |
| **Submit, Barriers & Staging** | Decoupled `FEED` mutex from sorting/WC `memcpy`; recycled 16 MiB `Staging` arenas (`SPARE_ARENAS = 4`); `LATE_MOST = 512` with hysteresis & dedicated `CardResultRing` (eliminating `lists_256` GPU waits); `SCATTER_MAX_BYTES = 32 KiB` + 4 pre-warmed scatter commands; narrowed Enhanced Barriers (`barriers::around`, lazy `Wait::CopyAfter` chain deferral, duplicate `FULL` elision, zero NULL UAV barriers); 128-bit `uint4` fused `CARD_FETCH` / `CARD_COMPARE_WIDE` compiled with `-O3`. | `crates/larp-gpu/src/host.rs`, `barriers.rs`, `list.rs`, `heapfeed.rs`, `staging.rs`, `shadow.rs` |
| **Heaps, VRAM & Placed RTs/SRVs** | **13-bucket** lifetime-segregated VRAM pools (`CardRtPersistent`, 6 s pressure grace for RT pools, single-flight `GROW_LOCKS`); **D3D12MA lock-free `CreateHeap1`** outside `BlockVector::m_Mutex` + 1-block empty hysteresis; **default-ON placed title SRV textures** in immovable Pools 3 (16 MiB) & **4 (4 MiB, `MinBlockCount=1`, 4 KiB guard)** cutting `CreateCommittedResource` by **99.98%**; default-ON placed render targets (`#4573`, 3× -> 1× NVIDIA RT VRAM); `ownedslab` lock-free heap creation (`#6433`). | `crates/larp-gpu/src/heaps.rs`, `texheap.rs`, `placedrt.rs`, `resource.rs`, `ownedslab.rs`, `d3d12ma/D3D12MemAlloc.cpp`, `d3d12ma/shim.cpp` |
| **Mip Streaming & Texture Packer** | Non-blocking `Host::mips_send` (`try_texture_existing_only` + 3-frame defer fuse + zero-submit `Shows`-only fast path); background `made_ahead` texture pre-creation worker (`EARLY_MOST = 16384`, priority `for_loaded` lane); atomic `Change` flush + DAG-paced mip waves (`select_paced_usage` + `URGENT_HINT`); AVX2 `MOVNTDQA` unsent-upload reads (`#6555`); `192 MiB` mip pool; `cardmem` pressure recovery (`thin_lvl` returns to `0`); `D3D12MA::SortByFreeSize()` + movable-pool budget tracking. | `crates/larp-gpu/src/mips.rs`, `texevents.rs`, `texheap.rs`, `cardmem.rs`, `hostmem.rs` |
| **RT / BVH Concurrency** | Split `TOP_MAP` (TLAS) from `MAP` (10k+ BLAS); lock-free `MAP.read()` in-place BLAS updates reusing decoded index buffers (`#6364`) without redundant compacted-size barriers; 16-shard **32,768-entry `PREBUILD_CACHE`** (`96.8%` hit rate); chunked 4 MiB decoded / 8 MiB scratch rehydration; persistent `DEFAULT`-VRAM `LiveGpu` BLAS table; deferred `Arc<Live>` teardown. | `crates/larp-gpu/src/rt.rs`, `bvh.rs`, `pieces.rs` |
| **Ray Reconstruction & RT Shadows** | Authoritative primary-camera (`71883e40620a567a`) capture + exact `ViewToClipMatrix`; fused `rr/convert.rs` pass (single G-buffer read, lazy `hit_out`/`reactive_out`); `LARP_DLSS_KEEP_SR=0` default on 12 GB GPUs (`-288 MB` VRAM); `[WaveSize(32)]` Ultra RT Directional Shadow kernels (`#6234`) + `RWBuffer<uint>` cascade tiles (`#6313`) + first-hit distant primary RT shadow rays while preserving closest-hit fade sites; DLSS FG wire/smear fixes. | `crates/larp-gpu/src/rr.rs`, `rr/convert.rs`, `dlss.rs`, `shaders/replace/*.compute.hlsl` |
| **Dual-CCD Scheduling & DualSense** | Asymmetric **`split`** core placement for 16C+ dual-CCD CPUs (`CCD0` hot GPU cluster / `CCD1` background workers, `#6542`); priority uplift for submit/relay threads; **DualSense Bluetooth `L2 + X` fix** (resistance-aware trigger ceiling `0.85`/`0.92`, rising-edge button latching, dedicated async overlapped HID output writer thread, 4-bit BT sequence tag, `HISTORY = 128`); live F9 panel scaling (`50%–200%`). | `crates/larp-hle/src/modules/placement.rs`, `gameinput.rs`, `gameinput/playstation.rs`, `crates/larp-gpu/src/overlay.rs` |
| **Perflog v3.2 (`LARP_LOG_PERF`)** | Zero-allocation background JSONL profiler (**schema v4**) using calibrated `rdtsc` timing: per-minute and per-hitch `gpu_busy`, `reflex_ms`, `rec_ms`/`rec_max`, RT sub-stage timing (`rt_b/u/r/blk`), `p_send`/`p_mip`, `tex_srv_placed`, `lists_peak`/`lists_waits`, unified WDDM allocation attribution (`heaps.rs`, D3D12MA, `placedrt`, `comm_by`), automatic bottleneck tagging, and guaranteed exit `summary` flush. | `crates/larp-gpu/src/perflog.rs`, `frame.rs`, `reflex.rs`, `lifecycle.rs` |

---

## Verified Hardware Telemetry & Benchmarks

All measurements below were captured with **Perflog v3** during continuous real-world gameplay (**no synthetic menus**, **Frame Generation OFF**, `30 FPS` cap, `2560×1440` output, **DLSS Ray Reconstruction ON**, **Ultra RT Directional Shadows**, **Reflex Boost**, **`stream_budget = 4500`**).

**Test Platform:** AMD Ryzen 9 5950X (16C / 32T, Dual-CCD) · NVIDIA GeForce RTX 5070 12 GB (WDDM budget ~11.1 GB) · 64 GB DDR4 · Windows 11 x64 (`D3D12` Agility SDK `1.620.2`).

| Metric (Active World Minutes) | Round 4 (`1712×960` DLSS Quality) | Round 5.2 (4.6h run) | **Round 5.3 Current** | Change (5.2 -> 5.3) |
|---|---:|---:|---:|---|
| **Median / Mean FPS (30 cap)** | `29.90` / `29.36` | `29.70` / `29.01` | **`29.85` / `29.38`** (min `27.10`) | Min FPS **+3.8 FPS** |
| **1% Low FPS (median / min)** | `25.33` avg | `24.10` / `13.30` | **`27.05` / `20.00`** | **+2.95** med / **+6.7** min |
| **Frame Time `p95` / `p99`** | — | `37.0` / `41.5 ms` | **`34.0` / `37.0 ms`** | `p99` **-4.5 ms** |
| **Hitches / Minute (`>= 45 ms`)** | — | `24.6 / min` | **`14.6 / min`** | **-41% hitches** |
| **Worst Gameplay Frame** *(post-boot)* | `145 ms` (`TexHeap`) | `1008.2 ms` | **`109.3 ms`** | **9× lower worst spike** |
| **Committed `tex_srv` Allocations** | — | `3,843 / min` (`480.7 s` kernel) | **`0.7 / min`** (`115,587` placed in Pool 4/3) | **-99.98%** |
| **`lists_256` / `gpu_wait` Stalls** | — | `64` hitches (`46/46` = `lists_256`) | **`0` waits (`0.0 ms`, peak `330`/`512`)** | **-100% eliminated** |
| **CPU `prep` (`mip` / `send`)** | `4.5+ ms` | `4.50 ms` (`0.70` / `2.10`) | **`3.75 ms` (`0.50` / `1.65`)** | **-17% submit-thread CPU** |
| **Memory Footprint (Median VRAM / Shared)** | `10.6–11.3 GB` / `0.9 GB` | `10.32 GB` / `1.11 GB` | **`10.06 GB` / `1.08 GB`** | **-263 MB VRAM**, 0 spills |
| **Unit & Hardware Validation** | `1,747` tests | `2,076` tests + 7 GPU debug tests | **`2,112` unit tests (`1,206` `larp-gpu` + `668` `larp-hle` + `238` `larp`) + `24/24` RTX 5070 D3D12 Debug Layer tests** | **0 failures, 0 Debug Layer errors** |

---

## Perflog v3.2 Telemetry (Schema v4)

Enable the built-in low-overhead JSONL profiler with a single environment variable:

```powershell
$env:LARP_LOG_PERF = "1"                # writes logs\perf-YYYYMMDD-HHMMSS.jsonl
# Optional overrides:
# $env:LARP_LOG_PERF = "C:\path\to\custom.jsonl"
# $env:LARP_LOG_PERF_HITCH_MS = "45"    # hitch threshold in ms (default: 45)
```

Each log contains:
1. **`start` & `env`** metadata records (schema `4`, CPU topology, GPU/VRAM budget, `lists_cap`, active optimization flags).
2. **`hitch`** events (rate-limited to 4/sec) with automatic bottleneck tagging (`draw_record`, `mip_upload`, `rt_build`, `heap_alloc`, `cpu_prep`, `cpu_send`, `title_cpu`, `gpu_bound`, `gpu_wait`, `vram_spill`, `pipeline_compile`), RT sub-stage split (`rt_b/u/r/blk`), `comm_by`, and exact sub-millisecond breakdowns.
3. **`minute`** summaries covering every 60-second window (FPS, p50/p95/p99, 1% low, `gpu_busy`, `reflex_ms`, CPU/RT/mip/send costs, `tex_srv_placed`/`tex_srv_small_placed`, `lists_peak`/`lists_waits`, WDDM heap creation counts, VRAM/shared memory).
4. A **`summary`** block flushed reliably on exit (`WM_CLOSE` / `lifecycle::end()` / process teardown) containing session totals and the top worst hitches.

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
| `LARP_DLSS_KEEP_SR` | `0` on `<= 12 GiB` (`1` on `>= 16 GiB`) | Keeps DLSS Super Resolution resident alongside Ray Reconstruction (`0` saves `~288 MB` VRAM on 12 GB GPUs). |
| `LARP_TITLE_TEXTURES_IN_HEAPS` | `1` (on) | Places title SRV textures `<= 16 MiB` into immovable D3D12MA Pools 3/4 (`0` reverts to committed resources). |
| `LARP_COMMITTED_RT_PLACED_TEST` | `1` (on NVIDIA Windows) | Places committed render targets in dedicated heaps (`#4573`, 3× -> 1× VRAM overhead). |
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
