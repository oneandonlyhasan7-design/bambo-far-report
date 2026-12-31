# Bambo.Far Architecture Specification

> Date: 2026-12-30 | Status: Phase 0–5 Core Engine Built & Verified (`unsafe_code = "forbid"`)

## 1. Mission & Architectural Principles

Bambo.Far is a Rust-first, genuinely multi-threaded, region-parallel Minecraft server platform. Unlike conventional single-main-thread Minecraft servers (and unlike servers that only offload networking or disk I/O to background threads), **independent world regions execute their actual block, physics, scheduled-tick, and entity simulation work concurrently across multiple CPU cores**.

Core invariants:

1. **Zero `unsafe` Rust** across all workspace crates (`unsafe_code = "forbid"` in workspace lints). System introspection (cgroup v2 CPU quota, `/proc/self/statm` RSS, CPU count) reads Linux procfs/sysfs directly.
2. **Protocol-independent core engine**: `bambo-world`, `bambo-scheduler`, `bambo-storage`, and `bambo-metrics` contain zero Java or Bedrock wire-protocol logic.
3. **Panel-independent runtime**: Pterodactyl (`PTDL_v2`), Pelican (`PLCN_v3`), Docker, and direct CLI all invoke the exact same `bambo` binary.
4. **Explicit ownership & deterministic cross-region resolution**: A worker mutating region `(rx, rz)` may never directly mutate region `(rx', rz')`. Cross-region effects (entity migrations, neighbor block updates, fluid spill, redstone propagation) are emitted into per-region deferred command buffers and committed deterministically sorted by `(source_region_x, source_region_z, seq)`.
5. **Bounded queues & backpressure**: Network frames, storage write queues, and task queues have explicit capacity limits.

## 2. Crate Dependency Graph

```mermaid
flowchart TD
    CLI["bambo-cli (bambo binary + management HTTP API)"]
    JAVA["bambo-java (async TCP Java adapter)"]
    PROTO["bambo-protocol (VarInt, 26.4+ framing, codecs)"]
    PLUG["bambo-plugin-api (native trait API & sandbox host)"]
    STOR["bambo-storage (BFRG atomic CRC32 zlib persistence)"]
    WORLD["bambo-world (WorldManager, Region, ChunkSection, Entities, Physics)"]
    SCHED["bambo-scheduler (work-stealing + mutex-queue parallel scheduler)"]
    MET["bambo-metrics (atomic TPS/MSPT/worker/RSS/storage telemetry)"]
    CFG["bambo-config (TOML config, env overrides, profiles)"]
    CORE["bambo-core (IDs, errors, profiles, cgroup/RSS, version constants)"]

    CLI --> JAVA
    CLI --> STOR
    CLI --> PLUG
    CLI --> WORLD
    CLI --> SCHED
    CLI --> MET
    CLI --> CFG
    CLI --> CORE
    JAVA --> PROTO
    JAVA --> WORLD
    JAVA --> MET
    JAVA --> CFG
    JAVA --> CORE
    PROTO --> CORE
    PLUG --> CORE
    STOR --> WORLD
    STOR --> CORE
    WORLD --> SCHED
    WORLD --> MET
    WORLD --> CORE
    SCHED --> MET
    SCHED --> CORE
    CFG --> CORE
    MET --> CORE
```

## 3. Parallel World Simulation Model

### 3.1 Region Partitioning & Conflict-Free Coloring

The world is partitioned into square simulation regions of `R × R` chunks (default `R = 8`, i.e. `128 × 128` blocks horizontally, configurable via `bambo.toml` and benchmarked against workload size).

To guarantee that no two concurrently executing regions share mutable neighbor references during a simulation phase, the scheduler computes **4-color checkerboard batches**:

$$\text{color}(r_x, r_z) = ((r_x \bmod 2) \cdot 2) + (r_z \bmod 2) \in \{0, 1, 2, 3\}$$

Using Euclidean remainder (`rem_euclid(2)`):
- Every region in batch $c$ is separated from every other region in batch $c$ by at least one region in X or Z (Chebyshev distance ≥ 2 along axes, never sharing a cardinal face).
- Actually, note diagonal neighbors: for full 8-neighbor independence (diagonal explosions/fluids), `rem_euclid(2)` has diagonal neighbors in the same color? No! `(0,0)` and `(2,0)` are distance 2; `(0,0)` and `(1,1)` have color `0` and `3` — **different colors!** Even better, Chebyshev distance between any two distinct regions of the same `(rx.rem_euclid(2), rz.rem_euclid(2))` pair is **always ≥ 2**, meaning **no two regions in the same color batch share either a face OR a corner!**

Within each color batch:
- All active/dirty regions in that color are submitted to the global worker pool concurrently.
- Each task receives exclusive mutable ownership (`&mut Region`) for the duration of the tick phase via safe Rust ownership extraction (pop/reinsert or scoped borrow across partitioned slices — zero `unsafe`!).
- Completed regions return their modified state plus a `Vec<CrossRegionCommand>`.

After all active color batches run:
- Deferred `CrossRegionCommand`s are sorted deterministically by `(source_region.rx, source_region.rz, seq)` and applied in a deterministic commit pass.
- Any region that receives a command is marked `dirty = true` for the next tick.

### 3.2 Two Pluggable Scheduler Backends (§5.4)

To empirically compare scheduling strategies rather than assuming lock-free is always faster:

1. **`WorkStealing`** (`crossbeam-deque`): per-worker LIFO/FIFO local queues + global injector + stealing from sibling workers.
2. **`MutexQueue`** (`std::sync::Mutex<VecDeque<Task>>` + `Condvar`): conventional shared synchronized queue.

Both implement the exact same `SchedulerBackend` execution path and are directly compared by `bambo benchmark --compare-backends`.

### 3.3 CPU Quota Awareness & Worker Sizing

`bambo-core::system::detect_resources()` inspects:
- Logical CPUs (`std::thread::available_parallelism()`)
- Linux **cgroup v2** `/sys/fs/cgroup/cpu.max` (`quota period` → `effective_cpus = ceil(quota / period)`)
- Linux **cgroup v1** fallback (`/sys/fs/cgroup/cpu/cpu.cfs_quota_us` & `cpu.cfs_period_us`)
- Memory limits (`/sys/fs/cgroup/memory.max` and `/proc/meminfo`)
- Current process RSS (`/proc/self/statm`)

Worker allocation rules by `ResourceProfile`:
- `UltraLow`: `1` worker (or configured), minimal queues, tight chunk cache cap.
- `Low`: `clamp(effective_cpus / 2, 1, 2)`.
- `Balanced`: `clamp(effective_cpus, 1, 8)`.
- `Performance`: `effective_cpus.max(1)`.
- `Custom`: explicit administrator-configured values.

### 3.4 Panic Isolation & Graceful Shutdown

Every simulation task executes inside `std::panic::catch_unwind(AssertUnwindSafe(...))`. If a single region task panics, the panic is counted in metrics, logged as an error, and the worker continues serving other regions instead of tearing down the pool. Shutdown drains queued tasks, sets the stop flag, wakes parked workers, and joins all worker threads cleanly.

## 4. Storage Architecture (`bambo-storage`)

Custom crash-safe binary region format (`BFRG`):
- Header: 4-byte magic `BFRG`, `u16` format version (`1`), `u16` flags (`1` = zlib compressed), `u32` uncompressed length, `u32` compressed length, `u32` CRC32 of uncompressed payload.
- Write protocol: write to `<target>.tmp.<pid>.<seq>`, `file.sync_all()`, atomic `std::fs::rename(tmp, target)`, and parent directory `fsync`.
- Read protocol: validate magic, version, bounded payload size (reject malformed/OOM headers), decompress zlib with bounded output check, verify CRC32.
- Bounded async/background writer thread with explicit durability acknowledgement (`SaveHandle::wait()`).
- Backup & restore generates a `backup-manifest.json` containing every file's relative path, byte length, and CRC32 checksum. Restore verifies every checksum before/after copy.

## 5. Edition Protocol Separation & Verified Targets

- **Java Edition (`bambo-protocol`, `bambo-java`)**:
  - Target latest release verified directly from Mojang's official `version_manifest_v2.json` on 2026-12-30: **`26.4.1`** (protocol **`779`**, DataVersion **`5141`**, released `2026-12-17T14:36:40+00:00`, required JVM for vanilla jar: **Java 25**).
  - Supports 26.4+ modified Login framing (`login_finished` / `login_acknowledged` trailing connection-options bitmask byte, `apply_options` / `options_applied`).
  - Supports 26.4+ 1024-char `minecraft:intention` host field with URI query parameters (`_id`, `_o`, `<id>@<host>`).
  - Supports `allowed-connection-ids`, `status-contact-details`, and `enable-legacy-status` (`0xFE` pre-1.7 ping gating).
  - Note: Full vanilla chunk/entity/inventory Play-state synchronization is **PARTIALLY IMPLEMENTED** (session tracking, keep-alive, login/configuration ack are implemented; full vanilla chunk palette wire encoding and gameplay packets remain planned in Phase 4+).
- **Bedrock Edition**: `NOT IMPLEMENTED` (designed as separate future `bambo-bedrock` adapter). Research verified that Bedrock `26.50` (Sep 2026) made **NetherNet** (WebRTC-based) the default transport and `26.60` (Oct 2026) **deprecated RakNet**.
- **Paper / Bukkit / Spigot JVM compatibility**: `NOT IMPLEMENTED` (designed as optional sidecar JVM process speaking length-prefixed IPC to Bambo.Far so legacy main-thread plugins never corrupt parallel Rust regions). See `DECISIONS.md` ADR-006.

## 6. Security Model

- `#![forbid(unsafe_code)]` across every crate.
- Bounded VarInt byte lengths (max 5 bytes) and bounded packet sizes (configurable, default 2 MiB max frame; decompression bomb limit 8 MiB).
- Bounded string lengths (strictly enforcing Minecraft's 1024-char intention host limit and UTF-8 validation).
- Per-IP connection/packet rate limiting and global max concurrent connections.
- Management HTTP API disabled by default (`management.enabled = false`) and requires bearer token authentication when enabled; binds to `127.0.0.1` by default.
- Native plugins declare explicit `CapabilityFlags` bitmasks and execute inside `catch_unwind` isolation.
