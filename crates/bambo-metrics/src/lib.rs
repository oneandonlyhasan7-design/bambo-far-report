//! Atomic, low-overhead runtime telemetry for Bambo.Far.

use bambo_core::system::read_process_rss_bytes;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Shared lock-free atomic counters updated by the scheduler, world, network, and storage layers.
#[derive(Debug)]
pub struct EngineMetrics {
    started_at: Instant,
    /// Total completed simulation ticks.
    pub ticks_total: AtomicU64,
    /// Total duration of the most recent tick in microseconds.
    pub last_tick_us: AtomicU64,
    /// Exponentially smoothed tick duration in microseconds.
    pub avg_tick_us: AtomicU64,
    /// Peak tick duration seen in microseconds.
    pub max_tick_us: AtomicU64,
    /// Total region simulation tasks executed across all workers.
    pub region_tasks_total: AtomicU64,
    /// Total region simulation tasks that panicked and were isolated.
    pub region_panics_total: AtomicU64,
    /// Total cross-region deferred commands committed.
    pub cross_region_cmds_total: AtomicU64,
    /// Total tasks stolen by idle workers (work-stealing backend).
    pub work_steals_total: AtomicU64,
    /// Current number of configured simulation workers.
    pub active_workers: AtomicU64,
    /// Current number of regions loaded across worlds.
    pub loaded_regions: AtomicU64,
    /// Current number of chunks loaded across worlds.
    pub loaded_chunks: AtomicU64,
    /// Current number of entities across worlds.
    pub entity_count: AtomicU64,
    /// Current number of connected players.
    pub online_players: AtomicU64,
    /// Total inbound packets decoded.
    pub net_packets_in: AtomicU64,
    /// Total outbound packets encoded.
    pub net_packets_out: AtomicU64,
    /// Total bytes saved to persistent storage.
    pub storage_bytes_written: AtomicU64,
    /// Total bytes read from persistent storage.
    pub storage_bytes_read: AtomicU64,
    /// Total storage save operations completed durably.
    pub storage_saves_total: AtomicU64,
    /// Current pending task queue depth.
    pub task_queue_depth: AtomicU64,
}

impl Default for EngineMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineMetrics {
    /// Create a fresh zero-initialized metrics collector.
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            ticks_total: AtomicU64::new(0),
            last_tick_us: AtomicU64::new(0),
            avg_tick_us: AtomicU64::new(0),
            max_tick_us: AtomicU64::new(0),
            region_tasks_total: AtomicU64::new(0),
            region_panics_total: AtomicU64::new(0),
            cross_region_cmds_total: AtomicU64::new(0),
            work_steals_total: AtomicU64::new(0),
            active_workers: AtomicU64::new(0),
            loaded_regions: AtomicU64::new(0),
            loaded_chunks: AtomicU64::new(0),
            entity_count: AtomicU64::new(0),
            online_players: AtomicU64::new(0),
            net_packets_in: AtomicU64::new(0),
            net_packets_out: AtomicU64::new(0),
            storage_bytes_written: AtomicU64::new(0),
            storage_bytes_read: AtomicU64::new(0),
            storage_saves_total: AtomicU64::new(0),
            task_queue_depth: AtomicU64::new(0),
        }
    }

    /// Record the completion of a simulation tick with its duration in microseconds.
    pub fn record_tick(&self, duration_us: u64) {
        self.ticks_total.fetch_add(1, Ordering::Relaxed);
        self.last_tick_us.store(duration_us, Ordering::Relaxed);

        let prev = self.avg_tick_us.load(Ordering::Relaxed);
        let next = if prev == 0 {
            duration_us
        } else {
            (prev * 7 + duration_us) / 8
        };
        self.avg_tick_us.store(next, Ordering::Relaxed);

        let mut cur_max = self.max_tick_us.load(Ordering::Relaxed);
        while duration_us > cur_max {
            match self.max_tick_us.compare_exchange_weak(
                cur_max,
                duration_us,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur_max = actual,
            }
        }
    }

    /// Capture an immutable, serializable point-in-time snapshot.
    pub fn snapshot(&self, target_tps: u32) -> MetricsSnapshot {
        let last_us = self.last_tick_us.load(Ordering::Relaxed);
        let avg_us = self.avg_tick_us.load(Ordering::Relaxed);
        let mspt = avg_us as f64 / 1000.0;
        let tps = if avg_us == 0 {
            target_tps as f64
        } else {
            (1_000_000.0 / avg_us as f64).min(target_tps as f64)
        };

        MetricsSnapshot {
            uptime_secs: self.started_at.elapsed().as_secs_f64(),
            ticks_total: self.ticks_total.load(Ordering::Relaxed),
            mspt,
            last_tick_ms: last_us as f64 / 1000.0,
            max_tick_ms: self.max_tick_us.load(Ordering::Relaxed) as f64 / 1000.0,
            tps,
            region_tasks_total: self.region_tasks_total.load(Ordering::Relaxed),
            region_panics_total: self.region_panics_total.load(Ordering::Relaxed),
            cross_region_cmds_total: self.cross_region_cmds_total.load(Ordering::Relaxed),
            work_steals_total: self.work_steals_total.load(Ordering::Relaxed),
            active_workers: self.active_workers.load(Ordering::Relaxed),
            loaded_regions: self.loaded_regions.load(Ordering::Relaxed),
            loaded_chunks: self.loaded_chunks.load(Ordering::Relaxed),
            entity_count: self.entity_count.load(Ordering::Relaxed),
            online_players: self.online_players.load(Ordering::Relaxed),
            net_packets_in: self.net_packets_in.load(Ordering::Relaxed),
            net_packets_out: self.net_packets_out.load(Ordering::Relaxed),
            storage_bytes_written: self.storage_bytes_written.load(Ordering::Relaxed),
            storage_bytes_read: self.storage_bytes_read.load(Ordering::Relaxed),
            storage_saves_total: self.storage_saves_total.load(Ordering::Relaxed),
            task_queue_depth: self.task_queue_depth.load(Ordering::Relaxed),
            process_rss_bytes: read_process_rss_bytes(),
        }
    }
}

/// Serializable point-in-time metrics snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsSnapshot {
    /// Seconds since metrics collector started.
    pub uptime_secs: f64,
    /// Total completed simulation ticks.
    pub ticks_total: u64,
    /// Smoothed milliseconds per tick (MSPT).
    pub mspt: f64,
    /// Most recent tick duration in milliseconds.
    pub last_tick_ms: f64,
    /// Peak tick duration in milliseconds.
    pub max_tick_ms: f64,
    /// Estimated ticks per second capped at configured `target_tps`.
    pub tps: f64,
    /// Total region tasks executed.
    pub region_tasks_total: u64,
    /// Total isolated panics in region tasks.
    pub region_panics_total: u64,
    /// Total committed cross-region commands.
    pub cross_region_cmds_total: u64,
    /// Total stolen tasks.
    pub work_steals_total: u64,
    /// Active simulation workers.
    pub active_workers: u64,
    /// Loaded regions count.
    pub loaded_regions: u64,
    /// Loaded chunks count.
    pub loaded_chunks: u64,
    /// Total entities count.
    pub entity_count: u64,
    /// Connected online players.
    pub online_players: u64,
    /// Inbound packets decoded.
    pub net_packets_in: u64,
    /// Outbound packets encoded.
    pub net_packets_out: u64,
    /// Storage bytes written.
    pub storage_bytes_written: u64,
    /// Storage bytes read.
    pub storage_bytes_read: u64,
    /// Durable saves completed.
    pub storage_saves_total: u64,
    /// Pending task queue depth.
    pub task_queue_depth: u64,
    /// Current process RSS in bytes (Linux procfs).
    pub process_rss_bytes: Option<u64>,
}

impl MetricsSnapshot {
    /// Render metrics in Prometheus text exposition format (v0.0.4).
    pub fn to_prometheus(&self) -> String {
        let rss = self.process_rss_bytes.unwrap_or(0);
        format!(
            "# HELP bambo_uptime_seconds Process uptime in seconds.\n\
             # TYPE bambo_uptime_seconds gauge\n\
             bambo_uptime_seconds {:.3}\n\
             # HELP bambo_ticks_total Total completed simulation ticks.\n\
             # TYPE bambo_ticks_total counter\n\
             bambo_ticks_total {}\n\
             # HELP bambo_mspt Smoothed milliseconds per tick.\n\
             # TYPE bambo_mspt gauge\n\
             bambo_mspt {:.4}\n\
             # HELP bambo_tps Effective ticks per second.\n\
             # TYPE bambo_tps gauge\n\
             bambo_tps {:.2}\n\
             # HELP bambo_region_tasks_total Total region simulation tasks executed.\n\
             # TYPE bambo_region_tasks_total counter\n\
             bambo_region_tasks_total {}\n\
             # HELP bambo_region_panics_total Total isolated panics in region tasks.\n\
             # TYPE bambo_region_panics_total counter\n\
             bambo_region_panics_total {}\n\
             # HELP bambo_cross_region_cmds_total Total cross-region commands committed.\n\
             # TYPE bambo_cross_region_cmds_total counter\n\
             bambo_cross_region_cmds_total {}\n\
             # HELP bambo_work_steals_total Total stolen tasks across workers.\n\
             # TYPE bambo_work_steals_total counter\n\
             bambo_work_steals_total {}\n\
             # HELP bambo_active_workers Simulation worker thread count.\n\
             # TYPE bambo_active_workers gauge\n\
             bambo_active_workers {}\n\
             # HELP bambo_loaded_regions Loaded simulation regions.\n\
             # TYPE bambo_loaded_regions gauge\n\
             bambo_loaded_regions {}\n\
             # HELP bambo_loaded_chunks Loaded chunks across worlds.\n\
             # TYPE bambo_loaded_chunks gauge\n\
             bambo_loaded_chunks {}\n\
             # HELP bambo_entities Total entities across worlds.\n\
             # TYPE bambo_entities gauge\n\
             bambo_entities {}\n\
             # HELP bambo_online_players Connected players.\n\
             # TYPE bambo_online_players gauge\n\
             bambo_online_players {}\n\
             # HELP bambo_process_rss_bytes Current process resident set size in bytes.\n\
             # TYPE bambo_process_rss_bytes gauge\n\
             bambo_process_rss_bytes {}\n",
            self.uptime_secs,
            self.ticks_total,
            self.mspt,
            self.tps,
            self.region_tasks_total,
            self.region_panics_total,
            self.cross_region_cmds_total,
            self.work_steals_total,
            self.active_workers,
            self.loaded_regions,
            self.loaded_chunks,
            self.entity_count,
            self.online_players,
            rss,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_ticks_and_exports_prometheus() {
        let m = EngineMetrics::new();
        m.record_tick(2_000);
        m.record_tick(4_000);
        let snap = m.snapshot(20);
        assert_eq!(snap.ticks_total, 2);
        assert!(snap.max_tick_ms >= 4.0);
        assert!((snap.tps - 20.0).abs() < 0.01);
        let prom = snap.to_prometheus();
        assert!(prom.contains("bambo_ticks_total 2"));
        assert!(prom.contains("bambo_mspt"));
    }
}
