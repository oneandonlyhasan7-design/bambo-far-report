# Development Status (STATUS.md)

> Last updated: **2026-12-30**
> Rust workspace: **10 crates** | `unsafe_code = "forbid"` | Tests passing: **24 / 24** | Compiler warnings: **0**

## Component Status

| Component | Crate / Path | Status | Notes |
|---|---|---|---|
| Core IDs, errors, profiles, version metadata | `crates/bambo-core` | `TESTED` | Mojang `26.4.1` metadata fetched 2026-12-30; cgroup v2 CPU quota & `/proc/self/status` RSS parsing verified |
| Typed TOML config + env overrides | `crates/bambo-config` | `TESTED` | `BAMBO_*` & `SERVER_PORT` overrides, bounds validation, mandatory bearer token for management API |
| Lock-free atomic metrics & Prometheus | `crates/bambo-metrics` | `TESTED` | TPS/MSPT/workers/steals/RSS/network/storage telemetry |
| Parallel region scheduler (`WorkStealing` + `MutexQueue`) | `crates/bambo-scheduler` | `TESTED` | 4-color conflict-free waves, `catch_unwind` panic isolation, bounded queue backpressure, real 4-thread concurrency proof test, **3.32x speedup on 4 cores** |
| Shared parallel world engine | `crates/bambo-world` | `TESTED` | Palette-compressed `16×16×16` sections, dirty tracking, entities, gravity/water/redstone ticks, deterministic cross-region migration & block writes, multi-world registry |
| Crash-safe `BFRG` persistence & backup/restore | `crates/bambo-storage` | `TESTED` | Atomic temp-write + fsync + rename + dir fsync, zlib + CRC32, corruption rejection, bounded background writer, verified backup manifest |
| Java Edition wire framing & 26.4+ codecs | `crates/bambo-protocol` | `TESTED` | VarInt (max 5B), bounded strings, 1024-char intention host + URI query parser, zlib + bomb cap, offline UUID v3, 26.4+ options bitmask |
| Async Java Edition TCP server | `crates/bambo-java` | `PARTIALLY IMPLEMENTED` | Status/Ping, `allowed-connection-ids`, `status-contact-details`, `enable-legacy-status`, offline Login 26.4+ options ack, rate limiting tested via loopback client. Full vanilla Play-state gameplay & online-mode auth **NOT IMPLEMENTED**. |
| Native Rust plugin API | `crates/bambo-plugin-api` | `PARTIALLY IMPLEMENTED` | Trait API, capability bitflags, panic-isolated host tested; WASM sandbox & `.so` loading **NOT IMPLEMENTED**. |
| `bambo` CLI + authenticated management HTTP API | `crates/bambo-cli` | `TESTED` | `start`, `version`, `diagnose`, `benchmark`, `config`, `worlds`, `plugins`, `backup`, `restore`; smoke-tested HTTP 401/200 & graceful `SIGTERM` |
| Docker / Pterodactyl / Pelican artifacts | `deployment/`, `integrations/` | `IMPLEMENTED` | `PTDL_v2` JSON validated via `jq`; `PLCN_v3` YAML & Dockerfile written; live panel/container builds `UNVERIFIED` |
| Bedrock Edition adapter (NetherNet) | — | `NOT IMPLEMENTED` | Deferred due to upstream RakNet deprecation in Bedrock 26.60 |
| Legacy Bukkit / Spigot / Paper JVM bridge | — | `NOT IMPLEMENTED` | Planned sidecar JVM (`ADR-006`); host currently has Java 21, vanilla 26.4.1 needs Java 25 |

## Known Limitations / Open Items

1. **Java Edition live client compatibility is `UNVERIFIED`**: no live Mojang 26.4.1 desktop client is available in this headless VM; full Play-state chunk/entity/inventory sync packets and online-mode Mojang encryption/auth are not yet implemented.
2. **Protocol integer `779` for `26.4.1`** was cross-verified across community sources rather than extracted from Mojang's official 64 MB server jar inside this VM.
3. **Anvil (`.mca`) interoperability** is not implemented; persistence uses `BFRG` v1.
4. **Cross-engine comparison benchmarks** against Paper/Purpur/Folia have not been run.

## Next Recommended Tasks

1. Implement full Java `26.4.1` Configuration registries and Play-state chunk/movement/block synchronization inside `bambo-protocol` & `bambo-java`.
2. Add online-mode Mojang session authentication and RSA/AES-CFB8 encryption.
3. Add a WASM sandboxed plugin runtime (`wasmtime` or `wasmi`) in `bambo-plugin-runtime`.
4. Prototype the `bambo-bedrock` NetherNet signaling & WebRTC transport feasibility spike.
5. Add Anvil `.mca` read-only importer for testing against existing Minecraft worlds.
