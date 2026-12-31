# Benchmarks (BENCHMARKS.md)

> All measurements below were executed directly on this host on **2026-12-30** using the stripped release binary (`target/release/bambo`, `2.9 MB`, `unsafe_code = "forbid"`). No numbers are extrapolated or fabricated.

## Environment

- **OS / Kernel**: Ubuntu 24.04, Linux `6.18.65 x86_64`
- **Logical CPUs**: `4` (no cgroup CPU quota)
- **RAM**: `16,010 MiB` total (no cgroup memory limit)
- **Rust Toolchain**: `rustc 1.100.0 (0ef1bc386 2026-11-09)`
- **Build Profile**: `--release` (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`)
- **Comparison vs Paper / Purpur / Pufferfish / Folia**: **NOT RUN** (no live JVM server instances or equivalent entity-movement benchmark harnesses installed in this VM).

## Idle Footprint

- **Binary size**: `2.9 MB` (`target/release/bambo`)
- **`bambo diagnose` process RSS**: `2.77 MiB`
- **Live idle server (`bambo start --non-interactive`, 4 workers, 1 world/chunk, Java TCP + Management HTTP API)**: `3.52–3.59 MiB` (`3,694,592`–`3,764,224` bytes via `/proc/self/status` `VmRSS`), `0.003 ms` idle MSPT.

## Run 1: Moderate Load (36 regions, 72,000 moving entities, 30 ticks)

Command:
```bash
./target/release/bambo benchmark --workers 1,2,4,8 --grid-side 6 --ticks 30 --entities-per-region 2000 --compare-backends
```

| Backend | Workers | Regions | Entities | MSPT (ms) | Ticks/s | Speedup vs 1w | Work Steals | RSS (MiB) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `work-stealing` | 1 | 36 | 72,000 | 3.381 | 295.8 | 1.00x | 0 | 20.8 |
| `work-stealing` | 2 | 36 | 72,000 | 2.374 | 421.1 | 1.42x | 23 | 20.9 |
| `work-stealing` | 4 | 36 | 72,000 | 2.391 | 418.2 | 1.41x | 167 | 20.9 |
| `work-stealing` | 8 | 36 | 72,000 | 5.627 | 177.7 | 0.60x | 220 | 21.1 |
| `mutex-queue` | 1 | 36 | 72,000 | 3.189 | 313.6 | 1.00x | 0 | 21.1 |
| `mutex-queue` | 2 | 36 | 72,000 | 2.036 | 491.1 | 1.57x | 0 | 21.1 |
| `mutex-queue` | 4 | 36 | 72,000 | 2.114 | 473.0 | 1.51x | 0 | 21.1 |
| `mutex-queue` | 8 | 36 | 72,000 | 4.579 | 218.4 | 0.70x | 0 | 21.1 |

**Finding**: On only 36 regions (9 regions per color wave, ~250 µs/region), `mutex-queue` slightly outperforms `work-stealing` because stealing overhead outweighs contention on tiny waves. At 8 threads on a 4-CPU VM, oversubscription hurts both backends.

## Run 2: Heavy CPU-Bound Load (64 regions, 320,000 moving entities, 20 ticks)

Command:
```bash
./target/release/bambo benchmark --workers 1,2,4,8 --grid-side 8 --ticks 20 --entities-per-region 5000 --compare-backends
```

| Backend | Workers | Regions | Entities | MSPT (ms) | Ticks/s | Speedup vs 1w | Work Steals | RSS (MiB) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `work-stealing` | 1 | 64 | 320,000 | 21.365 | 46.8 | 1.00x | 0 | 81.3 |
| `work-stealing` | 2 | 64 | 320,000 | 10.662 | 93.8 | **2.00x** | 8 | 81.4 |
| `work-stealing` | 4 | 64 | 320,000 | 6.437 | 155.4 | **3.32x** | 220 | 81.4 |
| `work-stealing` | 8 | 64 | 320,000 | 12.394 | 80.7 | 1.72x | 202 | 81.5 |
| `mutex-queue` | 1 | 64 | 320,000 | 20.469 | 48.9 | 1.00x | 0 | 81.5 |
| `mutex-queue` | 2 | 64 | 320,000 | 12.630 | 79.2 | 1.62x | 0 | 81.5 |
| `mutex-queue` | 4 | 64 | 320,000 | 8.323 | 120.1 | 2.46x | 0 | 81.5 |
| `mutex-queue` | 8 | 64 | 320,000 | 11.856 | 84.3 | 1.73x | 0 | 81.5 |

**Finding**: Under heavier parallel load, `work-stealing` achieves **2.00x linear speedup on 2 workers** and **3.32x speedup on 4 workers** (83% parallel efficiency on 4 cores), decisively outperforming `mutex-queue` (`2.46x`).

## Limitations

- These benchmarks measure **actual parallel region simulation** (entity kinematics + cross-region boundary detection + scheduled block ticks + 4-color batching), **not** full vanilla Minecraft AI/pathfinding, lighting, chunk generation noise, or network packet serialization.
- Results will vary under constrained container CPU quotas (`cpu.max`), disk I/O contention, and ARM hardware.
