# Bambo.Far

A **Rust-first, genuinely parallel, resource-efficient** Minecraft server platform engineered around region-based multi-threaded world simulation, strict safety (`unsafe_code = "forbid"`), bounded queues, and crash-safe persistence.

> **Engineering honesty**: Read [`STATUS.md`](STATUS.md) and [`COMPATIBILITY.md`](COMPATIBILITY.md) for the exact breakdown of what is `TESTED`, `PARTIALLY IMPLEMENTED`, `UNVERIFIED`, and `NOT IMPLEMENTED`.

## Highlights (Measured on 2026-12-30)

- **Zero `unsafe` Rust** across all 10 workspace crates (`unsafe_code = "forbid"`).
- **2.9 MB** stripped release binary (`target/release/bambo`).
- **~2.8 MiB** idle CLI RSS / **~3.6 MiB** live server RSS (4 workers + TCP + HTTP management API).
- **Genuine parallel world simulation**: 4-color checkerboard conflict-free region batching with deterministic `(source_x, source_z, seq)` deferred cross-region commands.
- **Empirical scaling** (`bambo benchmark`, 64 regions, 320,000 moving entities on 4 vCPUs):
  - `work-stealing`: **2.00x** speedup at 2 workers, **3.32x** speedup at 4 workers (`6.437 ms` MSPT, `81.4 MiB` RSS).
  - `mutex-queue`: **1.62x** at 2 workers, **2.46x** at 4 workers (`8.323 ms` MSPT) — and slightly faster than work-stealing on tiny 9-region waves!
- **Crash-safe persistence**: Atomic temp-write + `sync_all` + rename + dir sync `BFRG` v1 binary region format with zlib compression, CRC32 verification, bounded background writer, and verified backup/restore.
- **Java Edition 26.4.1 target** (verified from Mojang `version_manifest_v2.json` on 2026-12-30; protocol `779` cross-verified from community sources): includes 26.4+ 1024-char `minecraft:intention` host parsing, `allowed-connection-ids`, `status-contact-details`, `enable-legacy-status`, and explicit login connection-options negotiation. *(Full Play-state gameplay & online-mode auth are not yet implemented.)*

## Quick Start

```bash
# Build & run all unit, concurrency, storage, protocol, and loopback TCP tests
cargo test --workspace

# Build optimized release binary
cargo build --release --bin bambo

# Check version metadata and host/cgroup/JVM diagnostics
./target/release/bambo version
./target/release/bambo diagnose

# Run reproducible parallel scaling benchmark comparing both scheduler backends
./target/release/bambo benchmark --workers 1,2,4,8 --grid-side 8 --ticks 20 --entities-per-region 5000 --compare-backends

# Initialize default config & start server (CTRL+C or SIGTERM shuts down and saves cleanly)
./target/release/bambo config init
./target/release/bambo start --non-interactive

# Verified backup & restore
./target/release/bambo backup ./backup-dir
./target/release/bambo restore ./backup-dir
```

## Workspace Layout

| Crate | Responsibility |
|---|---|
| `bambo-core` | IDs, errors, resource profiles, Linux cgroup v2/RSS introspection, verified Mojang constants |
| `bambo-config` | Typed TOML config, validation, `BAMBO_*` / `SERVER_PORT` environment overrides |
| `bambo-metrics` | Lock-free atomic metrics & Prometheus v0.0.4 / JSON export |
| `bambo-scheduler` | `WorkStealing` (`crossbeam-deque`) & `MutexQueue` parallel pools, panic isolation, backpressure |
| `bambo-world` | Multi-world manager, palette-compressed chunks, entities, gravity/water/redstone, cross-region commands |
| `bambo-storage` | Atomic `BFRG` v1 persistence, CRC32 corruption checks, bounded async writer, backup/restore |
| `bambo-protocol` | VarInt, bounded strings, 26.4+ host query parser, zlib framing, login options |
| `bambo-java` | Async Tokio Java Edition TCP listener with rate limiting & loopback integration tests |
| `bambo-plugin-api` | Versioned capability-based native Rust plugin traits & panic-isolated host |
| `bambo-cli` | `bambo` CLI binary + optional bearer-authenticated HTTP management API |

## Documentation

- [`ARCHITECTURE.md`](ARCHITECTURE.md) — System architecture, threading model, ownership invariants, security model
- [`BENCHMARKS.md`](BENCHMARKS.md) — Exact reproducible benchmark results & limitations
- [`COMPATIBILITY.md`](COMPATIBILITY.md) — Java 26.4.1, Bedrock 26.71 (NetherNet), Paper/Bukkit/Spigot, panel matrix
- [`DECISIONS.md`](DECISIONS.md) — Architecture Decision Records (`ADR-001`–`ADR-010`)
- [`RISKS.md`](RISKS.md) — Risk register
- [`ROADMAP.md`](ROADMAP.md) — Phase 0–11 roadmap
- [`STATUS.md`](STATUS.md) — Current implementation status

## Hosting & Deployment

- **Docker**: `deployment/docker/Dockerfile` & `deployment/docker/docker-compose.yml`
- **Pterodactyl (`PTDL_v2`)**: `integrations/pterodactyl/egg-bambo-far.json` *(unverified on live panel)*
- **Pelican (`PLCN_v3`)**: `integrations/pelican/egg-bambo-far.yaml` *(unverified on live panel)*

## License

Apache-2.0 — see [`LICENSE`](LICENSE).
