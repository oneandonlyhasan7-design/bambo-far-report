# Risk Register (RISKS.md)

| ID | Category | Risk | Severity | Likelihood | Mitigation | Current Status |
|---|---|---|---|---|---|---|
| R-01 | Protocol | Java Edition `26.4.1` Play-state packet IDs & registries change across drops; no live vanilla 26.4.1 client in headless CI | High | High | Keep `bambo-protocol` versioned; test codecs & framing with wire-level mock clients; label full vanilla client play compatibility `UNVERIFIED` until tested with a real client | Mitigated (honest labeling) |
| R-02 | Protocol | Bedrock `26.60+` deprecated RakNet in favor of NetherNet (WebRTC) | High | Verified | Defer Bedrock implementation until NetherNet crate/spec feasibility is completed; never ship RakNet-only pretending current compatibility | Open |
| R-03 | Compatibility | Java 26.4.1 official server requires Java 25, while this VM has OpenJDK 21.0.13 | Medium | Verified | Document JVM version mismatch; Phase 8 sidecar JVM design must check JVM major version at startup | Open |
| R-04 | Compatibility | Legacy Bukkit/Spigot/Paper plugins rely on main-thread semantics & internal NMS classes | High | High | Sidecar JVM + dedicated single-threaded compatibility scheduler; explicitly document unsupported NMS APIs | Open |
| R-05 | Concurrency | Barrier overhead in 4-color batching reduces scaling on tiny region counts | Medium | Medium | Adaptive dispatch skips empty color batches; `bambo benchmark` measures scaling at 1/2/4/8 workers and reports efficiency honestly | Measured in `BENCHMARKS.md` |
| R-06 | Concurrency | Cross-region explosions/fluids/redstone need deterministic commit order | Medium | Low | Deferred commands tagged with `(source_region, seq)` and sorted before commit; tested with concurrency boundary tests | Mitigated |
| R-07 | Memory | Unbounded chunk caches or packet buffers cause OOM on low-end VPS/containers | High | Medium | Bounded packet frame sizes, bounded decompression output, bounded storage write queue, configurable `max_loaded_chunks` & cgroup memory awareness | Mitigated |
| R-08 | Storage | Power loss or partial writes corrupt region files | High | Low | Atomic temp-write + `sync_all` + rename + dir sync + CRC32 checksum verification on read | Mitigated & Tested |
| R-09 | Security | Malformed VarInts, decompression bombs, or spoofed `allowed-connection-ids` | High | Medium | Max 5-byte VarInt, max frame/decompressed size caps, per-IP rate limiting; document that `minecraft:intention` is unencrypted (identification convenience, not auth) | Mitigated & Tested |
| R-10 | Hosting | Pterodactyl (`PTDL_v2`) and Pelican (`PLCN_v3`) eggs cannot be live-tested without running panel instances | Low | High | Ship schema-faithful eggs for both, explicitly labeled `UNVERIFIED` on live panels | Open |
