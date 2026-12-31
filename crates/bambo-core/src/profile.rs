//! Resource profiles and concrete execution budgets.

use serde::{Deserialize, Serialize};

/// High-level resource tuning profile (§7 of specification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceProfile {
    /// Minimal worker count and tight bounded queues/caches for constrained hosts.
    UltraLow,
    /// Small adaptive worker pool with conservative caches.
    Low,
    /// Balanced adaptive worker allocation and moderate caches.
    #[default]
    Balanced,
    /// High parallelism and larger caches when hardware permits.
    Performance,
    /// Administrator-supplied custom resource settings.
    Custom,
}

/// Scheduler backend implementation selector (§5.4 of specification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SchedulerKind {
    /// Chase-Lev lock-free work-stealing deques (`crossbeam-deque`).
    #[default]
    WorkStealing,
    /// Conventional shared `Mutex<VecDeque>` + `Condvar` queue for comparison benchmarks.
    MutexQueue,
}

/// Concrete bounded runtime budget resolved from a `ResourceProfile` and host resources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceBudget {
    /// Number of simulation worker threads to spawn.
    pub worker_threads: usize,
    /// Maximum pending tasks in the scheduler injector queue.
    pub max_task_queue: usize,
    /// Maximum pending region writes in the background storage queue.
    pub max_storage_queue: usize,
    /// Maximum loaded chunks allowed in memory across worlds before eviction.
    pub max_loaded_chunks: usize,
    /// Maximum concurrent chunk generation jobs.
    pub max_chunk_gen_concurrency: usize,
    /// Maximum concurrent TCP network connections.
    pub max_connections: usize,
    /// Maximum memory budget in MiB (soft diagnostic threshold).
    pub memory_budget_mib: u64,
    /// Selected scheduling backend.
    pub scheduler_kind: SchedulerKind,
}

impl ResourceProfile {
    /// Resolve a concrete budget given the effective CPU count (respecting cgroup quotas)
    /// and available memory in MiB.
    pub fn resolve(self, effective_cpus: usize, available_mem_mib: u64) -> ResourceBudget {
        let cpus = effective_cpus.max(1);
        match self {
            ResourceProfile::UltraLow => ResourceBudget {
                worker_threads: 1,
                max_task_queue: 256,
                max_storage_queue: 64,
                max_loaded_chunks: 256,
                max_chunk_gen_concurrency: 1,
                max_connections: 64,
                memory_budget_mib: available_mem_mib.min(256).max(64),
                scheduler_kind: SchedulerKind::MutexQueue,
            },
            ResourceProfile::Low => ResourceBudget {
                worker_threads: (cpus / 2).clamp(1, 2),
                max_task_queue: 1024,
                max_storage_queue: 128,
                max_loaded_chunks: 1024,
                max_chunk_gen_concurrency: 1,
                max_connections: 256,
                memory_budget_mib: available_mem_mib.min(512).max(128),
                scheduler_kind: SchedulerKind::WorkStealing,
            },
            ResourceProfile::Balanced => ResourceBudget {
                worker_threads: cpus.clamp(1, 8),
                max_task_queue: 4096,
                max_storage_queue: 512,
                max_loaded_chunks: 4096,
                max_chunk_gen_concurrency: (cpus / 2).clamp(1, 4),
                max_connections: 1024,
                memory_budget_mib: available_mem_mib.min(2048).max(256),
                scheduler_kind: SchedulerKind::WorkStealing,
            },
            ResourceProfile::Performance | ResourceProfile::Custom => ResourceBudget {
                worker_threads: cpus,
                max_task_queue: 16384,
                max_storage_queue: 2048,
                max_loaded_chunks: 16384,
                max_chunk_gen_concurrency: cpus.clamp(1, 8),
                max_connections: 4096,
                memory_budget_mib: available_mem_mib.max(512),
                scheduler_kind: SchedulerKind::WorkStealing,
            },
        }
    }
}
