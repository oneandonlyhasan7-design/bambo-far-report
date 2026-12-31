# Bambo.Far Roadmap (ROADMAP.md)

| Phase | Scope | Status |
|---|---|---|
| **Phase 0** — Research & Architecture | Mojang 26.4.1 manifest check, Bedrock NetherNet transition research, Paper/Folia comparison, panel egg formats, ADRs, Risk Register, Compatibility Matrix | `VERIFIED` / `IMPLEMENTED` |
| **Phase 1** — Rust Foundation | Workspace (`unsafe_code = "forbid"`), `bambo-core`, `bambo-config`, `bambo-metrics`, structured tracing, `bambo` CLI foundation | `IMPLEMENTED` & `TESTED` |
| **Phase 2** — Parallel Scheduler *(Critical Gate)* | Dual backend (`WorkStealing` + `MutexQueue`), cgroup v2 quota detection, 4-color conflict-free region scheduling, deterministic deferred commands, panic isolation, scaling benchmark (1/2/4/8 workers) | `IMPLEMENTED` & `TESTED` |
| **Phase 3** — World Engine | Multi-world `WorldManager`, `Region`, palette-compressed `ChunkSection` (single/indirect/direct), dirty tracking, unified entities, gravity/fluid/neighbor-update physics, scheduled ticks, cross-region entity migration | `IMPLEMENTED` & `TESTED` |
| **Phase 4** — Java Edition | Versioned `bambo-protocol` (VarInt, zlib, 26.4+ 1024-char intention host, login options bitmask), async `bambo-java` TCP server, status/ping/login/config-ack, rate limiting, loopback tests. Full vanilla Play-state chunk/entity sync & online auth remain open. | `PARTIALLY IMPLEMENTED` |
| **Phase 5** — Persistence | Atomic `BFRG` v1 binary region storage (CRC32 + zlib + fsync + rename), bounded background writer with durability acks, world/player persistence, corruption detection, verified backup/restore | `IMPLEMENTED` & `TESTED` |
| **Phase 6** — Bedrock Edition | Separate `bambo-bedrock` adapter using NetherNet (WebRTC) transport | `NOT IMPLEMENTED` |
| **Phase 7** — Native Plugins | `bambo-plugin-api` trait contract, capability bitflags, panic-isolated host, example plugin; WASM sandbox runtime pending | `PARTIALLY IMPLEMENTED` |
| **Phase 8** — Java Plugin Compatibility | Sidecar JVM IPC bridge + legacy main-thread compatibility scheduler targeting Bukkit/Spigot/Paper | `NOT IMPLEMENTED` |
| **Phase 9** — Optimization & Profiling | Continuous profiling, allocation tracking, low-resource stress testing, comparisons against Paper/Folia on equivalent workloads | `PARTIALLY IMPLEMENTED` (internal multi-worker benchmarks runnable via `bambo benchmark`) |
| **Phase 10** — Hosting Integrations | `bambo` CLI, Dockerfile, Pterodactyl `PTDL_v2` egg, Pelican `PLCN_v3` egg, authenticated management HTTP API | `PARTIALLY IMPLEMENTED` (live panel tests pending) |
| **Phase 11** — Production Readiness | Full vanilla client testing, external security audit, Anvil `.mca` interop, multi-arch ARM64 CI, full stress test suite | `NOT IMPLEMENTED` |
