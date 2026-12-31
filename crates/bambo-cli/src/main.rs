//! `bambo` command-line interface and authenticated management HTTP API for Bambo.Far.

use bambo_config::BamboConfig;
use bambo_core::{
    BamboError, BamboResult, BlockPos, ChunkCoord, JAVA_EDITION_RELEASE,
    JAVA_EDITION_RELEASE_TIME, JAVA_EDITION_REQUIRED_JVM, JAVA_EDITION_VERIFIED_DATE,
    ProtocolVersion, SchedulerKind, detect_resources,
};
use bambo_java::serve_java;
use bambo_metrics::EngineMetrics;
use bambo_plugin_api::{Capabilities, PLUGIN_API_VERSION, PluginHost};
use bambo_scheduler::RegionScheduler;
use bambo_storage::{FileStorage, create_backup, restore_backup};
use bambo_world::{Entity, EntityKind, World, WorldManager, blocks};
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};
use uuid::Uuid;

#[derive(Debug, Parser)]
#[command(
    name = "bambo",
    version,
    about = "Bambo.Far — Rust-first, region-parallel Minecraft server platform"
)]
struct Cli {
    /// Path to TOML configuration file.
    #[arg(short, long, global = true, default_value = "bambo.toml")]
    config: PathBuf,

    /// Emit machine-readable JSON output where supported.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the Bambo.Far parallel server engine.
    Start {
        /// Run without reading interactive stdin commands (for Docker/panels).
        #[arg(long)]
        non_interactive: bool,
    },
    /// Display build and verified Minecraft target version metadata.
    Version,
    /// Inspect host CPU/cgroup quotas, RAM, RSS, and JVM runtime readiness.
    Diagnose,
    /// Run a reproducible multi-worker parallel region simulation benchmark.
    Benchmark {
        /// Comma-separated worker counts to test (e.g. `1,2,4`).
        #[arg(long, default_value = "1,2,4")]
        workers: String,
        /// Number of active simulation regions in the grid (`side x side`).
        #[arg(long, default_value_t = 4)]
        grid_side: i32,
        /// Number of simulation ticks per benchmark run.
        #[arg(long, default_value_t = 25)]
        ticks: usize,
        /// Number of moving entities per region.
        #[arg(long, default_value_t = 250)]
        entities_per_region: usize,
        /// Compare `work-stealing` against `mutex-queue`.
        #[arg(long)]
        compare_backends: bool,
    },
    /// Manage `bambo.toml` configuration.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Inspect or initialize worlds on disk.
    Worlds {
        #[command(subcommand)]
        action: WorldsAction,
    },
    /// Show native plugin API and legacy JVM compatibility status.
    Plugins,
    /// Create a CRC32-verified backup of the data directory.
    Backup {
        /// Destination directory for the verified backup.
        dest: PathBuf,
    },
    /// Verify and restore a CRC32-verified backup into the data directory.
    Restore {
        /// Source backup directory containing `backup-manifest.json`.
        src: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Write a default `bambo.toml` configuration file.
    Init {
        /// Overwrite existing config file.
        #[arg(long)]
        force: bool,
    },
    /// Validate the configuration file and print resolved resource budget.
    Validate,
    /// Print the effective configuration including environment overrides.
    Show,
}

#[derive(Debug, Subcommand)]
enum WorldsAction {
    /// List worlds persisted under `world.data_dir`.
    List,
    /// Create a new empty world metadata file on disk.
    Create {
        /// World name (e.g. `nether`, `survival`).
        name: String,
    },
}

#[derive(Debug, Serialize)]
struct BenchRow {
    backend: String,
    workers: usize,
    regions: usize,
    entities: usize,
    ticks: usize,
    elapsed_ms: f64,
    mspt: f64,
    ticks_per_sec: f64,
    speedup_vs_1w: f64,
    work_steals: u64,
    cross_region_cmds: u64,
    rss_mib: f64,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(err) = dispatch(cli).await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn init_logging(cfg: &BamboConfig) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(&cfg.logging.level));
    if cfg.logging.json {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .try_init();
    }
}

async fn dispatch(cli: Cli) -> BamboResult<()> {
    match cli.command {
        Commands::Version => {
            let info = serde_json::json!({
                "engine": "Bambo.Far",
                "version": env!("CARGO_PKG_VERSION"),
                "unsafe_code": "forbidden",
                "java_edition_target": JAVA_EDITION_RELEASE,
                "java_edition_release_time": JAVA_EDITION_RELEASE_TIME,
                "java_edition_protocol": ProtocolVersion::V26_4_1.protocol_id(),
                "java_edition_required_jvm": JAVA_EDITION_REQUIRED_JVM,
                "metadata_verified_date": JAVA_EDITION_VERIFIED_DATE,
                "bedrock_adapter": "NOT IMPLEMENTED (NetherNet transition in 26.50+/26.60+)",
                "java_plugin_compat": "NOT IMPLEMENTED (planned sidecar JVM)"
            });
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&info).unwrap());
            } else {
                println!(
                    "Bambo.Far v{} (unsafe_code=forbid)\nTarget Java Edition: {} (protocol {}, verified {})\nVanilla server JVM req: Java {}\nBedrock adapter: NOT IMPLEMENTED\nPaper/Bukkit/Spigot bridge: NOT IMPLEMENTED",
                    env!("CARGO_PKG_VERSION"),
                    JAVA_EDITION_RELEASE,
                    ProtocolVersion::V26_4_1.protocol_id(),
                    JAVA_EDITION_VERIFIED_DATE,
                    JAVA_EDITION_REQUIRED_JVM
                );
            }
            Ok(())
        }
        Commands::Diagnose => run_diagnose(&cli.config, cli.json),
        Commands::Config { action } => run_config(&cli.config, action, cli.json),
        Commands::Worlds { action } => run_worlds(&cli.config, action, cli.json),
        Commands::Plugins => {
            let info = serde_json::json!({
                "native_plugin_api_version": PLUGIN_API_VERSION,
                "native_rust_traits": "TESTED",
                "wasm_sandbox": "NOT IMPLEMENTED",
                "dynamic_library_loading": "NOT IMPLEMENTED",
                "paper_bukkit_spigot_bridge": "NOT IMPLEMENTED (planned sidecar JVM; ADR-006)"
            });
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&info).unwrap());
            } else {
                println!(
                    "Native Plugin API: v{PLUGIN_API_VERSION} (Rust trait host + capability bitflags + panic isolation: TESTED)\n\
                     WASM Plugin Runtime: NOT IMPLEMENTED\n\
                     Dynamic Library (.so): NOT IMPLEMENTED\n\
                     Bukkit/Spigot/Paper Bridge: NOT IMPLEMENTED (ADR-006 sidecar JVM)"
                );
            }
            Ok(())
        }
        Commands::Backup { dest } => {
            let cfg = BamboConfig::load_or_default(&cli.config)?;
            let manifest = create_backup(Path::new(&cfg.world.data_dir), &dest)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&manifest).unwrap());
            } else {
                println!(
                    "Backup verified and written to {} ({} files).",
                    dest.display(),
                    manifest.files.len()
                );
            }
            Ok(())
        }
        Commands::Restore { src } => {
            let cfg = BamboConfig::load_or_default(&cli.config)?;
            let count = restore_backup(&src, Path::new(&cfg.world.data_dir))?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "restored_files": count,
                        "target": cfg.world.data_dir
                    }))
                    .unwrap()
                );
            } else {
                println!(
                    "Verified and restored {count} files into {}.",
                    cfg.world.data_dir
                );
            }
            Ok(())
        }
        Commands::Benchmark {
            workers,
            grid_side,
            ticks,
            entities_per_region,
            compare_backends,
        } => {
            let worker_list: Vec<usize> = workers
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(|s| {
                    s.trim()
                        .parse::<usize>()
                        .map_err(|e| BamboError::Config(format!("invalid worker count '{s}': {e}")))
                })
                .collect::<BamboResult<Vec<_>>>()?;
            if worker_list.is_empty() {
                return Err(BamboError::Config("at least one worker count required".into()));
            }
            let backends = if compare_backends {
                vec![SchedulerKind::WorkStealing, SchedulerKind::MutexQueue]
            } else {
                vec![SchedulerKind::WorkStealing]
            };
            let rows = run_benchmark(
                &backends,
                &worker_list,
                grid_side.max(1),
                ticks.max(1),
                entities_per_region,
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rows).unwrap());
            } else {
                println!(
                    "{:<14} {:>7} {:>7} {:>8} {:>9} {:>9} {:>8} {:>8} {:>8}",
                    "BACKEND", "WORKERS", "REGIONS", "ENTITIES", "MSPT", "TICKS/S", "SPEEDUP", "STEALS", "RSS_MiB"
                );
                for r in rows {
                    println!(
                        "{:<14} {:>7} {:>7} {:>8} {:>9.3} {:>9.1} {:>7.2}x {:>8} {:>8.1}",
                        r.backend,
                        r.workers,
                        r.regions,
                        r.entities,
                        r.mspt,
                        r.ticks_per_sec,
                        r.speedup_vs_1w,
                        r.work_steals,
                        r.rss_mib
                    );
                }
            }
            Ok(())
        }
        Commands::Start { non_interactive } => run_server(&cli.config, non_interactive).await,
    }
}

fn detect_java_version() -> Option<String> {
    let out = Command::new("java").arg("-version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    text.lines().next().map(|s| s.trim().to_string())
}

fn run_diagnose(config_path: &Path, as_json: bool) -> BamboResult<()> {
    let cfg = BamboConfig::load_or_default(config_path)?;
    let sys = detect_resources();
    let budget = cfg.resolve_budget(&sys);
    let java_ver = detect_java_version();
    let payload = serde_json::json!({
        "system": sys,
        "profile": cfg.resources.profile,
        "resolved_budget": budget,
        "java_runtime": java_ver,
        "required_jvm_for_vanilla_26_4_1": JAVA_EDITION_REQUIRED_JVM,
    });
    if as_json {
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
    } else {
        println!("=== Bambo.Far System Diagnostics ===");
        println!("OS / Arch        : {} / {}", sys.os, sys.arch);
        println!("Logical CPUs     : {}", sys.logical_cpus);
        println!(
            "cgroups CPU quota: {}",
            sys.cgroup_cpu_quota
                .map(|q| format!("{q:.2}"))
                .unwrap_or_else(|| "none (unlimited)".into())
        );
        println!("Effective CPUs   : {}", sys.effective_cpus);
        println!(
            "Total RAM        : {}",
            sys.total_mem_mib
                .map(|m| format!("{m} MiB"))
                .unwrap_or_else(|| "unknown".into())
        );
        println!(
            "cgroups Mem limit: {}",
            sys.cgroup_mem_limit_mib
                .map(|m| format!("{m} MiB"))
                .unwrap_or_else(|| "none".into())
        );
        println!(
            "Process RSS      : {}",
            sys.process_rss_bytes
                .map(|b| format!("{:.2} MiB", b as f64 / (1024.0 * 1024.0)))
                .unwrap_or_else(|| "unknown".into())
        );
        println!("Profile          : {:?}", cfg.resources.profile);
        println!(
            "Resolved Workers : {} ({:?})",
            budget.worker_threads, budget.scheduler_kind
        );
        println!("Chunk Cap        : {}", budget.max_loaded_chunks);
        println!(
            "Java Runtime     : {} (vanilla 26.4.1 requires Java {})",
            java_ver.unwrap_or_else(|| "not found".into()),
            JAVA_EDITION_REQUIRED_JVM
        );
    }
    Ok(())
}

fn run_config(path: &Path, action: ConfigAction, as_json: bool) -> BamboResult<()> {
    match action {
        ConfigAction::Init { force } => {
            if path.exists() && !force {
                return Err(BamboError::Config(format!(
                    "{} already exists (use --force to overwrite)",
                    path.display()
                )));
            }
            let cfg = BamboConfig::default();
            cfg.save_to_file(path)?;
            println!("Wrote default configuration to {}", path.display());
            Ok(())
        }
        ConfigAction::Validate => {
            let cfg = BamboConfig::load_or_default(path)?;
            let sys = detect_resources();
            let budget = cfg.resolve_budget(&sys);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "valid": true,
                        "resolved_budget": budget
                    }))
                    .unwrap()
                );
            } else {
                println!(
                    "Configuration valid. Workers: {}, scheduler: {:?}, memory budget: {} MiB.",
                    budget.worker_threads, budget.scheduler_kind, budget.memory_budget_mib
                );
            }
            Ok(())
        }
        ConfigAction::Show => {
            let cfg = BamboConfig::load_or_default(path)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&cfg).unwrap());
            } else {
                let s = toml::to_string_pretty(&cfg)
                    .map_err(|e| BamboError::Config(e.to_string()))?;
                print!("{s}");
            }
            Ok(())
        }
    }
}

fn run_worlds(config_path: &Path, action: WorldsAction, as_json: bool) -> BamboResult<()> {
    let cfg = BamboConfig::load_or_default(config_path)?;
    let storage = FileStorage::open(&cfg.world.data_dir, cfg.storage.compress_regions)?;
    match action {
        WorldsAction::List => {
            let worlds = storage.list_worlds()?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&worlds).unwrap());
            } else if worlds.is_empty() {
                println!("No persisted worlds found in {}.", cfg.world.data_dir);
            } else {
                for w in worlds {
                    println!("{w}");
                }
            }
            Ok(())
        }
        WorldsAction::Create { name } => {
            let w = World::new(bambo_core::WorldId(1), name.clone(), cfg.world.region_size_chunks);
            storage.save_world_metadata(&w.meta)?;
            println!("Created world metadata for '{name}' in {}.", cfg.world.data_dir);
            Ok(())
        }
    }
}

fn run_benchmark(
    backends: &[SchedulerKind],
    worker_list: &[usize],
    grid_side: i32,
    ticks: usize,
    entities_per_region: usize,
) -> BamboResult<Vec<BenchRow>> {
    let mut rows = Vec::new();
    for &kind in backends {
        let mut baseline_mspt: Option<f64> = None;
        for &workers in worker_list {
            let metrics = Arc::new(EngineMetrics::new());
            let sched = RegionScheduler::new(kind, workers, 8192, Arc::clone(&metrics))?;
            let mut world = World::new(bambo_core::WorldId(1), "bench".into(), 2); // 32x32 blocks/region

            let mut region_count = 0usize;
            for rx in 0..grid_side {
                for rz in 0..grid_side {
                    // Use even spacing or full grid (full grid tests all 4 color waves).
                    let cc = ChunkCoord::new(rx * 2, rz * 2);
                    world.ensure_chunk(cc);
                    let base_x = (rx * 32) as f64 + 16.0;
                    let base_z = (rz * 32) as f64 + 16.0;
                    for i in 0..entities_per_region {
                        let id = world.allocate_entity_id();
                        let angle = (i as f64) * 0.618_033_988_75;
                        let mut e = Entity::new(
                            id,
                            Uuid::new_v4(),
                            EntityKind::Mob,
                            base_x + angle.cos() * 4.0,
                            4.0,
                            base_z + angle.sin() * 4.0,
                        );
                        e.vx = angle.cos() * 0.1;
                        e.vz = angle.sin() * 0.1;
                        world.spawn_entity(e);
                    }
                    // Also enqueue scheduled water/sand work so block simulation runs alongside entities.
                    let bp = BlockPos::new(rx * 32 + 4, 8, rz * 32 + 4);
                    world.set_block(bp, blocks::SAND);
                    world
                        .ensure_region(bp.chunk().to_region(2))
                        .schedule_tick(bp, 0, 0);
                    region_count += 1;
                }
            }

            let total_entities = world.stats().entities;
            let start = Instant::now();
            for _ in 0..ticks {
                world.tick_parallel(&sched, &metrics)?;
            }
            let elapsed = start.elapsed();
            let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
            let mspt = elapsed_ms / ticks as f64;
            let tps = ticks as f64 / elapsed.as_secs_f64().max(1e-9);
            let base = *baseline_mspt.get_or_insert(mspt);
            let speedup = base / mspt.max(1e-9);

            let snap = metrics.snapshot(1000);
            rows.push(BenchRow {
                backend: match kind {
                    SchedulerKind::WorkStealing => "work-stealing".into(),
                    SchedulerKind::MutexQueue => "mutex-queue".into(),
                },
                workers,
                regions: region_count,
                entities: total_entities,
                ticks,
                elapsed_ms,
                mspt,
                ticks_per_sec: tps,
                speedup_vs_1w: speedup,
                work_steals: snap.work_steals_total,
                cross_region_cmds: snap.cross_region_cmds_total,
                rss_mib: snap.process_rss_bytes.unwrap_or(0) as f64 / (1024.0 * 1024.0),
            });
            sched.shutdown();
        }
    }
    Ok(rows)
}

async fn run_server(config_path: &Path, non_interactive: bool) -> BamboResult<()> {
    let cfg = BamboConfig::load_or_default(config_path)?;
    init_logging(&cfg);

    let sys = detect_resources();
    let budget = cfg.resolve_budget(&sys);
    let metrics = Arc::new(EngineMetrics::new());
    let storage = FileStorage::open(&cfg.world.data_dir, cfg.storage.compress_regions)?;

    let scheduler = Arc::new(RegionScheduler::new(
        budget.scheduler_kind,
        budget.worker_threads,
        budget.max_task_queue,
        Arc::clone(&metrics),
    )?);
    let world_manager = Arc::new(WorldManager::new(
        Arc::clone(&scheduler),
        Arc::clone(&metrics),
    ));
    let default_world = world_manager.create_world(&cfg.world.default_world, cfg.world.region_size_chunks);
    world_manager.with_world_mut(default_world, |w| {
        if let Ok(meta) = storage.load_world_metadata(&cfg.world.default_world) {
            w.meta = meta;
        }
        w.ensure_chunk(ChunkCoord::new(0, 0));
    })?;

    let mut plugin_host = PluginHost::new();
    let _ = plugin_host.dispatch(&bambo_plugin_api::PluginEvent::ServerStarted);
    let _ = Capabilities::READ_WORLD;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Java Edition TCP listener.
    let bind = format!("{}:{}", cfg.server.bind_addr, cfg.server.port);
    let listener = TcpListener::bind(&bind).await?;
    let java_task = {
        let sc = cfg.server.clone();
        let wm = Arc::clone(&world_manager);
        let m = Arc::clone(&metrics);
        let rx = shutdown_rx.clone();
        let max_conns = budget.max_connections;
        tokio::spawn(async move {
            if let Err(e) = serve_java(listener, sc, wm, default_world, m, max_conns, rx).await {
                error!(error = %e, "Java listener terminated with error");
            }
        })
    };

    // Optional authenticated HTTP management/metrics API.
    let mgmt_task = if cfg.management.enabled {
        let addr = format!("{}:{}", cfg.management.bind_addr, cfg.management.port);
        let mgmt_listener = TcpListener::bind(&addr).await?;
        let token = cfg.management.api_token.clone();
        let m = Arc::clone(&metrics);
        let wm = Arc::clone(&world_manager);
        let rx = shutdown_rx.clone();
        let target_tps = cfg.server.tick_rate;
        info!(%addr, "authenticated management HTTP API started");
        Some(tokio::spawn(async move {
            let _ = serve_management_api(mgmt_listener, token, m, wm, target_tps, rx).await;
        }))
    } else {
        None
    };

    // Parallel simulation tick loop.
    let tick_interval = Duration::from_secs_f64(1.0 / cfg.server.tick_rate.max(1) as f64);
    let tick_task = {
        let wm = Arc::clone(&world_manager);
        let mut rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(tick_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = rx.changed() => {
                        if *rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if let Err(e) = wm.tick_all() {
                            warn!(error = %e, "simulation tick error");
                        }
                    }
                }
            }
        })
    };

    info!(
        workers = budget.worker_threads,
        scheduler = ?budget.scheduler_kind,
        profile = ?cfg.resources.profile,
        world = %cfg.world.default_world,
        non_interactive,
        "Done! Bambo.Far server is ready."
    );

    // Wait for SIGINT / SIGTERM graceful shutdown.
    wait_for_shutdown_signal().await;
    info!("Shutdown signal received; stopping Bambo.Far cleanly...");
    let _ = shutdown_tx.send(true);
    let _ = tick_task.await;
    let _ = java_task.await;
    if let Some(t) = mgmt_task {
        let _ = t.await;
    }

    plugin_host.shutdown();

    let (saved_regions, saved_bytes) = world_manager.with_world_mut(default_world, |w| {
        storage.save_world(w)
    })??;
    metrics
        .storage_bytes_written
        .fetch_add(saved_bytes as u64, Ordering::Relaxed);
    info!(saved_regions, saved_bytes, "world persisted cleanly");

    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn serve_management_api(
    listener: TcpListener,
    token: String,
    metrics: Arc<EngineMetrics>,
    world_manager: Arc<WorldManager>,
    target_tps: u32,
    mut shutdown_rx: watch::Receiver<bool>,
) -> BamboResult<()> {
    let expected_header = format!("Bearer {token}");
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let (mut stream, _) = match accepted {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let expected = expected_header.clone();
                let m = Arc::clone(&metrics);
                let wm = Arc::clone(&world_manager);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let authorized = req.lines().any(|line| {
                        line.to_ascii_lowercase().starts_with("authorization:")
                            && line.split_once(':').is_some_and(|(_, v)| v.trim() == expected)
                    });
                    if !authorized {
                        let body = "{\"error\":\"unauthorized\"}\n";
                        let resp = format!(
                            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(), body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }

                    let (content_type, body) = match path {
                        "/metrics" => (
                            "text/plain; version=0.0.4",
                            m.snapshot(target_tps).to_prometheus(),
                        ),
                        "/v1/status" => (
                            "application/json",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "metrics": m.snapshot(target_tps),
                                "worlds": wm.list_stats(),
                            }))
                            .unwrap_or_else(|_| "{}".into()),
                        ),
                        _ => (
                            "application/json",
                            "{\"error\":\"not_found\"}\n".into(),
                        ),
                    };
                    let status = if path == "/metrics" || path == "/v1/status" {
                        "200 OK"
                    } else {
                        "404 Not Found"
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(), body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        }
    }
    Ok(())
}
