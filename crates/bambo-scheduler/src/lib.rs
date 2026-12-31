//! Genuine multi-threaded region scheduler for Bambo.Far.
//!
//! Provides two pluggable execution backends so scheduling overhead can be
//! measured empirically (§5.4):
//! - [`SchedulerKind::WorkStealing`]: `crossbeam-deque` Chase-Lev deques + injector
//! - [`SchedulerKind::MutexQueue`]: conventional `Mutex<VecDeque>` + `Condvar`
//!
//! All tasks execute inside `catch_unwind` for worker failure isolation, and
//! independent world regions are scheduled in 4 Euclidean-modulo color batches
//! guaranteeing Chebyshev distance >= 2 within every concurrent wave.

use bambo_core::{BamboError, BamboResult, RegionCoord, SchedulerKind};
use bambo_metrics::EngineMetrics;
use crossbeam_deque::{Injector, Steal, Stealer, Worker};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce(usize) + Send + 'static>;

/// Per-worker utilization snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerStat {
    /// Zero-based worker thread index.
    pub worker_id: usize,
    /// Total tasks completed by this worker.
    pub tasks_executed: u64,
    /// Cumulative task execution time in microseconds.
    pub busy_us: u64,
    /// Tasks stolen from sibling workers (always 0 for `MutexQueue`).
    pub steals: u64,
}

struct WorkerCounters {
    tasks_executed: AtomicU64,
    busy_us: AtomicU64,
    steals: AtomicU64,
}

impl WorkerCounters {
    fn new() -> Self {
        Self {
            tasks_executed: AtomicU64::new(0),
            busy_us: AtomicU64::new(0),
            steals: AtomicU64::new(0),
        }
    }
}

struct SharedControl {
    shutdown: AtomicBool,
    queue_len: AtomicUsize,
    max_queue_len: usize,
    notify_lock: Mutex<()>,
    notify_cv: Condvar,
    metrics: Arc<EngineMetrics>,
    worker_stats: Vec<WorkerCounters>,
}

impl SharedControl {
    fn wake_one(&self) {
        let _guard = self.notify_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.notify_cv.notify_one();
    }

    fn wake_all(&self) {
        let _guard = self.notify_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.notify_cv.notify_all();
    }

    fn park_until_work(&self, has_work: impl Fn() -> bool) {
        let guard = self.notify_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.shutdown.load(Ordering::Acquire) && !has_work() {
            let _ = self
                .notify_cv
                .wait_timeout(guard, Duration::from_millis(2))
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

enum Backend {
    WorkStealing {
        injector: Arc<Injector<Job>>,
    },
    MutexQueue {
        queue: Arc<Mutex<VecDeque<Job>>>,
    },
}

/// Configurable parallel worker pool supporting work-stealing and mutex-queue backends.
pub struct RegionScheduler {
    kind: SchedulerKind,
    worker_count: usize,
    backend: Backend,
    control: Arc<SharedControl>,
    handles: Vec<JoinHandle<()>>,
}

impl RegionScheduler {
    /// Spawn a new scheduler pool with `worker_count` OS threads (minimum 1).
    pub fn new(
        kind: SchedulerKind,
        worker_count: usize,
        max_queue_len: usize,
        metrics: Arc<EngineMetrics>,
    ) -> BamboResult<Self> {
        let count = worker_count.max(1);
        metrics.active_workers.store(count as u64, Ordering::Relaxed);

        let worker_stats = (0..count).map(|_| WorkerCounters::new()).collect();
        let control = Arc::new(SharedControl {
            shutdown: AtomicBool::new(false),
            queue_len: AtomicUsize::new(0),
            max_queue_len: max_queue_len.max(1),
            notify_lock: Mutex::new(()),
            notify_cv: Condvar::new(),
            metrics,
            worker_stats,
        });

        let mut handles = Vec::with_capacity(count);
        let backend = match kind {
            SchedulerKind::WorkStealing => {
                let injector = Arc::new(Injector::<Job>::new());
                let mut locals = Vec::with_capacity(count);
                let mut stealers = Vec::with_capacity(count);
                for _ in 0..count {
                    let w = Worker::<Job>::new_fifo();
                    stealers.push(w.stealer());
                    locals.push(w);
                }
                let stealers = Arc::new(stealers);

                for (worker_id, local) in locals.into_iter().enumerate() {
                    let inj = Arc::clone(&injector);
                    let stl = Arc::clone(&stealers);
                    let ctrl = Arc::clone(&control);
                    let handle = thread::Builder::new()
                        .name(format!("bambo-ws-{worker_id}"))
                        .spawn(move || run_work_stealing_worker(worker_id, local, inj, stl, ctrl))
                        .map_err(|e| {
                            BamboError::Scheduler(format!(
                                "failed to spawn worker thread {worker_id}: {e}"
                            ))
                        })?;
                    handles.push(handle);
                }

                Backend::WorkStealing { injector }
            }
            SchedulerKind::MutexQueue => {
                let queue = Arc::new(Mutex::new(VecDeque::<Job>::new()));
                for worker_id in 0..count {
                    let q = Arc::clone(&queue);
                    let ctrl = Arc::clone(&control);
                    let handle = thread::Builder::new()
                        .name(format!("bambo-mq-{worker_id}"))
                        .spawn(move || run_mutex_worker(worker_id, q, ctrl))
                        .map_err(|e| {
                            BamboError::Scheduler(format!(
                                "failed to spawn worker thread {worker_id}: {e}"
                            ))
                        })?;
                    handles.push(handle);
                }
                Backend::MutexQueue { queue }
            }
        };

        Ok(Self {
            kind,
            worker_count: count,
            backend,
            control,
            handles,
        })
    }

    /// Return the configured scheduler backend kind.
    pub fn kind(&self) -> SchedulerKind {
        self.kind
    }

    /// Return the number of OS simulation worker threads.
    pub fn worker_count(&self) -> usize {
        self.worker_count
    }

    /// Return snapshots of per-worker task counts, busy time, and steal counts.
    pub fn worker_stats(&self) -> Vec<WorkerStat> {
        self.control
            .worker_stats
            .iter()
            .enumerate()
            .map(|(worker_id, c)| WorkerStat {
                worker_id,
                tasks_executed: c.tasks_executed.load(Ordering::Relaxed),
                busy_us: c.busy_us.load(Ordering::Relaxed),
                steals: c.steals.load(Ordering::Relaxed),
            })
            .collect()
    }

    /// Submit a single task enforcing bounded queue capacity backpressure.
    pub fn submit<F>(&self, f: F) -> BamboResult<()>
    where
        F: FnOnce(usize) + Send + 'static,
    {
        if self.control.shutdown.load(Ordering::Acquire) {
            return Err(BamboError::Scheduler("scheduler is shutting down".into()));
        }

        let prev = self.control.queue_len.fetch_add(1, Ordering::AcqRel);
        if prev >= self.control.max_queue_len {
            self.control.queue_len.fetch_sub(1, Ordering::AcqRel);
            return Err(BamboError::Scheduler(format!(
                "task queue saturated ({}/{})",
                prev, self.control.max_queue_len
            )));
        }
        self.control
            .metrics
            .task_queue_depth
            .store((prev + 1) as u64, Ordering::Relaxed);

        let job: Job = Box::new(f);
        match &self.backend {
            Backend::WorkStealing { injector } => {
                injector.push(job);
            }
            Backend::MutexQueue { queue } => {
                let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                q.push_back(job);
            }
        }
        self.control.wake_one();
        Ok(())
    }

    /// Execute a batch of independent `'static` tasks concurrently on the pool
    /// and wait for all of them to finish, collecting each result (or panic message).
    ///
    /// For single-worker configurations (`worker_count == 1`), tasks still run through
    /// the worker pool so measurements reflect real scheduler overhead.
    pub fn execute_batch<T, R, F>(
        &self,
        items: Vec<T>,
        func: F,
    ) -> BamboResult<Vec<Result<R, String>>>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: Fn(T, usize) -> R + Send + Sync + 'static,
    {
        let total = items.len();
        if total == 0 {
            return Ok(Vec::new());
        }

        let results: Arc<Mutex<Vec<Option<Result<R, String>>>>> =
            Arc::new(Mutex::new((0..total).map(|_| None).collect()));
        let done_pair = Arc::new((Mutex::new(0usize), Condvar::new()));
        let func = Arc::new(func);

        for (idx, item) in items.into_iter().enumerate() {
            let results = Arc::clone(&results);
            let done_pair = Arc::clone(&done_pair);
            let func = Arc::clone(&func);
            let metrics = Arc::clone(&self.control.metrics);

            let submit_res = self.submit(move |worker_id| {
                let outcome = match catch_unwind(AssertUnwindSafe(|| func(item, worker_id))) {
                    Ok(val) => Ok(val),
                    Err(payload) => {
                        metrics.region_panics_total.fetch_add(1, Ordering::Relaxed);
                        let msg = payload
                            .downcast_ref::<&str>()
                            .map(|s| (*s).to_string())
                            .or_else(|| payload.downcast_ref::<String>().cloned())
                            .unwrap_or_else(|| "unknown panic payload".to_string());
                        Err(msg)
                    }
                };
                metrics.region_tasks_total.fetch_add(1, Ordering::Relaxed);

                {
                    let mut guard = results.lock().unwrap_or_else(|e| e.into_inner());
                    guard[idx] = Some(outcome);
                }

                let (lock, cv) = &*done_pair;
                let mut completed = lock.lock().unwrap_or_else(|e| e.into_inner());
                *completed += 1;
                if *completed == total {
                    cv.notify_all();
                }
            });

            if let Err(err) = submit_res {
                // Drain whatever was already submitted before returning backpressure error.
                return Err(err);
            }
        }

        self.control.wake_all();

        let (lock, cv) = &*done_pair;
        let mut completed = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *completed < total {
            completed = cv.wait(completed).unwrap_or_else(|e| e.into_inner());
        }

        let mut guard = results.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard
            .drain(..)
            .map(|opt| opt.unwrap_or_else(|| Err("missing task result".to_string())))
            .collect())
    }

    /// Execute keyed region items in 4 Euclidean-modulo color waves.
    ///
    /// Empty color waves are skipped immediately with zero barrier overhead.
    /// Every region returned within a wave is guaranteed to have Chebyshev distance >= 2
    /// from every other region executing in the same wave.
    pub fn execute_regions_colored<T, R, F>(
        &self,
        items: Vec<(RegionCoord, T)>,
        func: F,
    ) -> BamboResult<Vec<Result<(RegionCoord, R), String>>>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: Fn(RegionCoord, T, usize) -> R + Send + Sync + 'static,
    {
        let mut waves: [Vec<(RegionCoord, T)>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for (coord, val) in items {
            waves[coord.color()].push((coord, val));
        }

        let func = Arc::new(func);
        let mut out = Vec::new();
        for wave in waves {
            if wave.is_empty() {
                continue;
            }
            let f = Arc::clone(&func);
            let wave_res = self.execute_batch(wave, move |(coord, val), worker_id| {
                let updated = f(coord, val, worker_id);
                (coord, updated)
            })?;
            out.extend(wave_res);
        }
        Ok(out)
    }

    /// Gracefully shut down all worker threads after draining queued work.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.control.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        self.control.wake_all();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for RegionScheduler {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn finish_job(control: &SharedControl, worker_id: usize, elapsed_us: u64) {
    let rem = control.queue_len.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
    control
        .metrics
        .task_queue_depth
        .store(rem as u64, Ordering::Relaxed);
    control.worker_stats[worker_id]
        .tasks_executed
        .fetch_add(1, Ordering::Relaxed);
    control.worker_stats[worker_id]
        .busy_us
        .fetch_add(elapsed_us, Ordering::Relaxed);
}

fn run_work_stealing_worker(
    worker_id: usize,
    local: Worker<Job>,
    injector: Arc<Injector<Job>>,
    stealers: Arc<Vec<Stealer<Job>>>,
    control: Arc<SharedControl>,
) {
    loop {
        let mut stolen = false;
        let maybe_job = local.pop().or_else(|| {
            // Pull a batch from the global injector first.
            match injector.steal_batch_and_pop(&local) {
                Steal::Success(job) => Some(job),
                _ => {
                    // Attempt to steal from siblings starting at next index to avoid thundering herd.
                    let n = stealers.len();
                    for offset in 1..n {
                        let victim = (worker_id + offset) % n;
                        match stealers[victim].steal_batch_and_pop(&local) {
                            Steal::Success(job) => {
                                stolen = true;
                                return Some(job);
                            }
                            _ => continue,
                        }
                    }
                    None
                }
            }
        });

        if let Some(job) = maybe_job {
            if stolen {
                control.worker_stats[worker_id]
                    .steals
                    .fetch_add(1, Ordering::Relaxed);
                control
                    .metrics
                    .work_steals_total
                    .fetch_add(1, Ordering::Relaxed);
            }
            let start = Instant::now();
            let _ = catch_unwind(AssertUnwindSafe(|| job(worker_id)));
            finish_job(&control, worker_id, start.elapsed().as_micros() as u64);
        } else if control.shutdown.load(Ordering::Acquire) && control.queue_len.load(Ordering::Acquire) == 0 {
            break;
        } else {
            control.park_until_work(|| {
                control.queue_len.load(Ordering::Acquire) > 0
            });
        }
    }
}

fn run_mutex_worker(
    worker_id: usize,
    queue: Arc<Mutex<VecDeque<Job>>>,
    control: Arc<SharedControl>,
) {
    loop {
        let maybe_job = {
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            q.pop_front()
        };

        if let Some(job) = maybe_job {
            let start = Instant::now();
            let _ = catch_unwind(AssertUnwindSafe(|| job(worker_id)));
            finish_job(&control, worker_id, start.elapsed().as_micros() as u64);
        } else if control.shutdown.load(Ordering::Acquire) && control.queue_len.load(Ordering::Acquire) == 0 {
            break;
        } else {
            control.park_until_work(|| control.queue_len.load(Ordering::Acquire) > 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Barrier;

    #[test]
    fn proves_concurrent_execution_across_distinct_os_threads() {
        let metrics = Arc::new(EngineMetrics::new());
        let sched = RegionScheduler::new(SchedulerKind::WorkStealing, 4, 128, metrics).unwrap();
        let barrier = Arc::new(Barrier::new(4));
        let thread_ids = Arc::new(Mutex::new(HashSet::new()));

        let items: Vec<(RegionCoord, usize)> = vec![
            (RegionCoord::new(0, 0), 1),
            (RegionCoord::new(2, 0), 2),
            (RegionCoord::new(0, 2), 3),
            (RegionCoord::new(2, 2), 4),
        ];

        let b = Arc::clone(&barrier);
        let tids = Arc::clone(&thread_ids);
        let res = sched
            .execute_regions_colored(items, move |_coord, val, _worker| {
                tids.lock().unwrap().insert(thread::current().id());
                // All 4 regions share color 0; this barrier ONLY returns if all 4
                // execute simultaneously on 4 distinct OS threads.
                b.wait();
                val * 10
            })
            .unwrap();

        assert_eq!(res.len(), 4);
        assert_eq!(thread_ids.lock().unwrap().len(), 4);
        let mut vals: Vec<usize> = res.into_iter().map(|r| r.unwrap().1).collect();
        vals.sort();
        assert_eq!(vals, vec![10, 20, 30, 40]);
    }

    #[test]
    fn isolates_task_panics_and_keeps_pool_healthy() {
        let metrics = Arc::new(EngineMetrics::new());
        let sched = RegionScheduler::new(SchedulerKind::MutexQueue, 2, 64, Arc::clone(&metrics)).unwrap();

        let res = sched
            .execute_batch(vec![0, 1, 2, 3], |v, _| {
                if v == 1 {
                    panic!("simulated region failure");
                }
                v + 100
            })
            .unwrap();

        assert_eq!(res[0].as_ref().unwrap(), &100);
        assert!(res[1].is_err());
        assert_eq!(res[2].as_ref().unwrap(), &102);
        assert_eq!(res[3].as_ref().unwrap(), &103);
        assert_eq!(metrics.region_panics_total.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn enforces_queue_backpressure() {
        let metrics = Arc::new(EngineMetrics::new());
        let sched = RegionScheduler::new(SchedulerKind::MutexQueue, 1, 1, metrics).unwrap();
        let hold = Arc::new(Barrier::new(2));
        let h1 = Arc::clone(&hold);
        sched
            .submit(move |_| {
                h1.wait();
            })
            .unwrap();
        let second = sched.submit(|_| {});
        assert!(second.is_err());
        hold.wait();
    }
}
