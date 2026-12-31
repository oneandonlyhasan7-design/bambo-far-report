# Architecture Decision Records (DECISIONS.md)

## ADR-001: Zero `unsafe` Rust Workspace (`unsafe_code = "forbid"`)
- **Date**: 2026-12-30
- **Status**: Accepted & Enforced
- **Decision**: Enforce `unsafe_code = "forbid"` in workspace `[workspace.lints.rust]`.
- **Rationale**: Parallel world simulation is notoriously prone to data races and aliasing UB. Reading Linux procfs/cgroup files safely and passing owned `Region` structs in/out of the scheduler eliminates an entire class of concurrency UB without measurable overhead on region-granular tasks.

## ADR-002: 4-Color Checkerboard Region Batching + Deterministic Deferred Commands
- **Date**: 2026-12-30
- **Status**: Accepted & Implemented
- **Decision**: Partition worlds into `R × R` chunk regions and execute active regions in 4 Euclidean-modulo color batches `(rx.rem_euclid(2) * 2 + rz.rem_euclid(2))`. Cross-region mutations are emitted as `CrossRegionCommand`s and committed deterministically sorted by `(source_region.rx, source_region.rz, seq)`.
- **Rationale**: Regions of the same color have Chebyshev distance ≥ 2, preventing simultaneous mutations to shared borders or corners. No global world mutex is held during simulation.
- **Trade-off**: Up to 4 micro-barriers per tick when all 4 colors have active regions; mitigates deadlock completely and ensures deterministic ordering.

## ADR-003: Dual Scheduler Backend (`WorkStealing` vs `MutexQueue`)
- **Date**: 2026-12-30
- **Status**: Accepted & Implemented
- **Decision**: Ship both a `crossbeam-deque` work-stealing pool and a `Mutex<VecDeque>` + `Condvar` pool behind a shared interface.
- **Rationale**: Per §5.4 of the master spec, lock-free work-stealing must be benchmarked against a conventional synchronized queue rather than assumed faster.

## ADR-004: Palette-Compressed 16×16×16 Chunk Sections with Dirty Tracking
- **Date**: 2026-12-30
- **Status**: Accepted & Implemented
- **Decision**: Represent each `16×16×16` (4096-block) chunk section as `SingleValue(BlockId)` (tiny uniform sections like air/stone use ~16 bytes!), `Indirect { palette, indices }` (bit-packed for 1..=256 distinct block states), or `Direct(Vec<BlockId>)`.
- **Rationale**: Dramatically reduces RAM footprint for low-end profiles and makes unchanged-section skipping trivial.

## ADR-005: Target Java Edition 26.4.1 (Protocol 779) + 26.4+ Login Options
- **Date**: 2026-12-30
- **Status**: Accepted & Verified (metadata from Mojang API; protocol 779 cross-verified from multiple community implementations)
- **Decision**: Pin Java protocol target to `26.4.1` (protocol `779`, DataVersion `5141`) while keeping `ProtocolVersion` enum extensible (`26.3 = 777`, `26.4 = 778`, `26.4.1 = 779`).
- **Evidence**: Mojang `version_manifest_v2.json` fetched 2026-12-30 confirmed `latest.release = "26.4.1"`, released `2026-12-17T14:36:40+00:00`, `javaVersion.majorVersion = 25`. Official minecraft.net 26.4 notes confirmed explicit connection-options acknowledgement (`login_finished`/`login_acknowledged`, `apply_options`/`options_applied`).

## ADR-006: Sidecar JVM Strategy for Future Bukkit/Spigot/Paper Compatibility
- **Date**: 2026-12-30
- **Status**: Proposed (`NOT IMPLEMENTED`)
- **Decision**: Do **not** embed a JVM via JNI directly inside the Rust engine process. When Phase 8 begins, run a separate sidecar JVM process with explicit IPC and a dedicated legacy main-thread compatibility scheduler.
- **Rationale**: Legacy plugins assume single-threaded Bukkit/Paper APIs and frequently invoke JVM-only reflection or NMS internals. Process isolation keeps a plugin OOM/crash from killing the core Rust engine and keeps our `unsafe_code = "forbid"` invariant intact.
- **Blocker/Constraint**: Host VM currently has OpenJDK 21.0.13; Java 26.4.1 vanilla internals require Java 25.

## ADR-007: Defer Bedrock Adapter Until NetherNet (WebRTC) Research Completes
- **Date**: 2026-12-30
- **Status**: Deferred (`NOT IMPLEMENTED`)
- **Decision**: Do not implement a RakNet-only Bedrock adapter claiming modern compatibility.
- **Evidence**: Bedrock `26.50` (2026-09-15) made NetherNet default and `26.60` (2026-10-27) deprecated RakNet (official minecraft.net changelog + community host reports). A modern Bedrock adapter requires WebRTC/NetherNet signaling plus identity key persistence.

## ADR-008: Atomic Temp-Write + fsync + CRC32 `BFRG` Region Persistence
- **Date**: 2026-12-30
- **Status**: Accepted & Implemented
- **Decision**: Use a custom `BFRG` v1 binary format (magic + version + zlib + CRC32) with write-to-temp, `sync_all`, atomic rename, and directory sync, served by a bounded background writer queue.
- **Rationale**: Simple, zero external C/DB dependencies, verifiable crash recovery, explicit corruption detection, and bounded memory overhead for ultra-low profiles. Note: does not replace Mojang Anvil (`.mca`) interoperability yet — documented in `COMPATIBILITY.md`.

## ADR-009: Separate Pterodactyl (`PTDL_v2`) and Pelican (`PLCN_v3`) Egg Definitions
- **Date**: 2026-12-30
- **Status**: Accepted (`UNVERIFIED` on live panels)
- **Decision**: Maintain distinct JSON (`PTDL_v2`) and YAML (`PLCN_v3`) egg artifacts rather than assuming one works identically on both panels.

## ADR-010: `std::sync` Over `parking_lot` by Default
- **Date**: 2026-12-30
- **Status**: Accepted
- **Decision**: Use Rust stdlib `Mutex`/`RwLock`/`Condvar` (Linux futex-backed) instead of adding `parking_lot`. Keeps unsafe footprint zero and dependency graph minimal.
