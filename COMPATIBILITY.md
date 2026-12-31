# Compatibility Matrix (COMPATIBILITY.md)

> Last checked: **2026-12-30**
> Status labels follow the strict engineering rules: `VERIFIED`, `TESTED`, `IMPLEMENTED`, `PARTIALLY IMPLEMENTED`, `UNVERIFIED`, `BLOCKED`, `NOT IMPLEMENTED`.

## 1. Minecraft Java Edition

- **Latest stable release (verified via official Mojang `version_manifest_v2.json` on 2026-12-30)**: `26.4.1`
  - Release time: `2026-12-17T14:36:40+00:00`
  - Metadata SHA-1: `9e644161ef390571bf01f72f722d6a428aedbbfd`
  - Official vanilla server jar Java requirement: **Java 25** (`java-runtime-epsilon`, size `64,187,408` bytes, SHA-1 `20079a472e74225dc17f924ae69eb7710b372f58`)
- **Protocol version integers** (cross-verified from community sources `horizon-rust/horizon`, `dm-vev/adamant`, `enchant-minecraft.ru`, `berrybyte.net` on 2026-12-30; **not** extracted from Mojang jar binary in this VM):
  - `26.4.1` → `779` (`0x30b`), DataVersion `5141` (`UNVERIFIED` against live Mojang client)
  - `26.4` → `778` (`0x30a`), DataVersion `5136`
  - `26.3` → `777`

| Feature | Status | Evidence / Notes |
|---|---|---|
| VarInt / VarLong / bounded UTF-8 framing | `TESTED` | Unit tests in `bambo-protocol` |
| Zlib packet compression + bomb limit | `TESTED` | Unit tests in `bambo-protocol` |
| 26.4+ 1024-char intention host + URI query (`_id`, `_o`, `<id>@<host>`) | `TESTED` | Unit + TCP loopback integration tests |
| Server List Ping / Status JSON + 26.4+ `contact` field | `TESTED` | TCP loopback integration test in `bambo-java` |
| `allowed-connection-ids` gating on status & login | `TESTED` | TCP loopback integration test in `bambo-java` |
| `enable-legacy-status` (`0xFE` pre-1.7 ping switch) | `TESTED` | TCP loopback integration test in `bambo-java` |
| 26.4+ Login Start / Login Finished / Login Acknowledged (options bitmask) | `TESTED` | Wire-level loopback client test (offline mode) |
| Online-mode Mojang session auth + RSA/AES-CFB8 encryption | `NOT IMPLEMENTED` | Requires real Mojang session server & TLS/crypto handshake |
| Full Configuration registries & vanilla Play-state chunk/entity/inventory sync | `NOT IMPLEMENTED` | Minimal session join/keepalive only |
| Tested against real Mojang 26.4.1 desktop client | `UNVERIFIED` | No GUI/licensed client in headless VM |

## 2. Minecraft Bedrock Edition

- **Latest reported release (2026-12-30, secondary sources)**: `26.71` (hotfix of `26.70` Deep Freeze drop, Dec 2026).
- **Exact protocol version integer for 26.71**: `UNVERIFIED`.
- **Transport change (verified via minecraft.net Bedrock 26.60 changelog, Oct 27 2026)**: Bedrock `26.50` made **NetherNet** (WebRTC-based transport) default; Bedrock `26.60` **deprecated RakNet**.

| Feature | Status | Notes |
|---|---|---|
| Bedrock NetherNet adapter | `NOT IMPLEMENTED` | Planned for Phase 6 |
| Legacy RakNet adapter | `NOT IMPLEMENTED` | Deprecated upstream in 26.60 |
| Cross-edition translation layer | `NOT IMPLEMENTED` | Shared engine boundaries defined in `ARCHITECTURE.md` |

## 3. Legacy Java Plugins (Bukkit / Spigot / Paper)

- **VM Java Runtime Check (2026-12-30)**: OpenJDK `21.0.13.0.3` installed (note: Java 26.4.1 requires **Java 25**).
- **Architecture**: Planned sidecar JVM bridge with dedicated legacy compatibility scheduler (`ADR-006`).

| API Surface | Status |
|---|---|
| Bukkit API | `NOT IMPLEMENTED` |
| Spigot API | `NOT IMPLEMENTED` |
| Paper API | `NOT IMPLEMENTED` |
| Sidecar JVM IPC bridge | `NOT IMPLEMENTED` |

## 4. Native Rust Plugin API (`bambo-plugin-api`)

| Feature | Status | Evidence |
|---|---|---|
| Versioned API header & metadata | `TESTED` | Unit tests in `bambo-plugin-api` |
| Capability-based permission bitflags | `TESTED` | Enforced by `PluginHost` |
| Panic-isolated plugin lifecycle & event dispatch | `TESTED` | `catch_unwind` tests in `bambo-plugin-api` |
| WASM sandboxed plugin runtime | `NOT IMPLEMENTED` | Planned for Phase 7 extension |
| Dynamic library (`.so`) loading | `NOT IMPLEMENTED` | Requires stable C/ABI boundary |

## 5. Storage & Persistence (`bambo-storage`)

| Feature | Status | Evidence |
|---|---|---|
| `BFRG` v1 binary region format (zlib + CRC32) | `TESTED` | Round-trip + corruption tests |
| Atomic temp-write + `sync_all` + rename + dir sync | `TESTED` | Unit & integration tests |
| Bounded background write queue + explicit durability ack | `TESTED` | `AsyncStorageWriter` tests |
| World metadata & player inventory persistence | `TESTED` | Checksummed JSON persistence tests |
| Checksum-verified backup & restore | `TESTED` | CLI + integration tests |
| Vanilla Anvil (`.mca`) NBT world import/export | `NOT IMPLEMENTED` | Future interop module |

## 6. Hosting Panels & Deployment

| Target | Artifact | Status |
|---|---|---|
| Direct Linux CLI (`bambo`) | `crates/bambo-cli` | `TESTED` |
| Docker / OCI container | `deployment/docker/Dockerfile` | `IMPLEMENTED` (`UNVERIFIED` build if docker daemon unavailable) |
| Pterodactyl Panel (`PTDL_v2` JSON) | `integrations/pterodactyl/egg-bambo-far.json` | `IMPLEMENTED` (`UNVERIFIED` on live panel) |
| Pelican Panel (`PLCN_v3` YAML) | `integrations/pelican/egg-bambo-far.yaml` | `IMPLEMENTED` (`UNVERIFIED` on live panel) |
| AMP / Generic panel interface | `bambo start --non-interactive` + env vars + JSON status | `IMPLEMENTED` (`UNVERIFIED` on live AMP) |
