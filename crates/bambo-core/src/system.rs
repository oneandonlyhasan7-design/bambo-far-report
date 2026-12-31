//! Safe Linux resource introspection (logical CPUs, cgroup quotas, RAM, process RSS).
//!
//! Reads `/proc` and `/sys/fs/cgroup` directly without any `unsafe` code.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Detected host and container resource limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemResources {
    /// OS architecture string (e.g., `x86_64`, `aarch64`).
    pub arch: String,
    /// OS family string (e.g., `linux`).
    pub os: String,
    /// Logical CPUs reported by `std::thread::available_parallelism`.
    pub logical_cpus: usize,
    /// Optional cgroup CPU quota expressed in fractional CPUs (e.g. `1.5` = 150%).
    pub cgroup_cpu_quota: Option<f64>,
    /// Effective CPU count respecting cgroup quotas (rounded up, minimum 1).
    pub effective_cpus: usize,
    /// Total system RAM in MiB from `/proc/meminfo` (if readable).
    pub total_mem_mib: Option<u64>,
    /// Optional cgroup memory limit in MiB.
    pub cgroup_mem_limit_mib: Option<u64>,
    /// Current process RSS in bytes from `/proc/self/statm` (if readable).
    pub process_rss_bytes: Option<u64>,
}

/// Inspect current host and cgroup resource limits.
pub fn detect_resources() -> SystemResources {
    let logical_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let cgroup_cpu_quota = read_cgroup_v2_cpu_quota(Path::new("/sys/fs/cgroup/cpu.max"))
        .or_else(|| {
            read_cgroup_v1_cpu_quota(
                Path::new("/sys/fs/cgroup/cpu/cpu.cfs_quota_us"),
                Path::new("/sys/fs/cgroup/cpu/cpu.cfs_period_us"),
            )
        });

    let effective_cpus = match cgroup_cpu_quota {
        Some(q) if q > 0.0 => (q.ceil() as usize).clamp(1, logical_cpus),
        _ => logical_cpus,
    };

    let total_mem_mib = read_proc_meminfo_total_mib(Path::new("/proc/meminfo"));
    let cgroup_mem_limit_mib = read_cgroup_mem_limit_mib(Path::new("/sys/fs/cgroup/memory.max"))
        .or_else(|| {
            read_cgroup_mem_limit_mib(Path::new(
                "/sys/fs/cgroup/memory/memory.limit_in_bytes",
            ))
        });

    let process_rss_bytes = read_process_rss_bytes();

    SystemResources {
        arch: std::env::consts::ARCH.to_string(),
        os: std::env::consts::OS.to_string(),
        logical_cpus,
        cgroup_cpu_quota,
        effective_cpus,
        total_mem_mib,
        cgroup_mem_limit_mib,
        process_rss_bytes,
    }
}

/// Read the current process resident set size (RSS) in bytes from `/proc/self/status` (`VmRSS`).
pub fn read_process_rss_bytes() -> Option<u64> {
    let text = fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

/// Parse cgroup v2 `cpu.max` content (e.g., `"150000 100000"` or `"max 100000"`).
pub fn parse_cgroup_v2_cpu_max(content: &str) -> Option<f64> {
    let mut parts = content.split_whitespace();
    let quota_str = parts.next()?;
    if quota_str == "max" {
        return None;
    }
    let period_str = parts.next()?;
    let quota: u64 = quota_str.parse().ok()?;
    let period: u64 = period_str.parse().ok()?;
    if period == 0 || quota == 0 {
        return None;
    }
    Some(quota as f64 / period as f64)
}

fn read_cgroup_v2_cpu_quota(path: &Path) -> Option<f64> {
    let content = fs::read_to_string(path).ok()?;
    parse_cgroup_v2_cpu_max(&content)
}

fn read_cgroup_v1_cpu_quota(quota_path: &Path, period_path: &Path) -> Option<f64> {
    let quota: i64 = fs::read_to_string(quota_path).ok()?.trim().parse().ok()?;
    if quota <= 0 {
        return None;
    }
    let period: u64 = fs::read_to_string(period_path).ok()?.trim().parse().ok()?;
    if period == 0 {
        return None;
    }
    Some(quota as f64 / period as f64)
}

fn read_cgroup_mem_limit_mib(path: &Path) -> Option<u64> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed == "max" {
        return None;
    }
    let bytes: u64 = trimmed.parse().ok()?;
    // Ignore sentinel "unlimited" values (~2^63) used by cgroup v1.
    if bytes > (1_u64 << 50) {
        return None;
    }
    Some(bytes / (1024 * 1024))
}

fn read_proc_meminfo_total_mib(path: &Path) -> Option<u64> {
    let content = fs::read_to_string(path).ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb / 1024);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cgroup_v2_cpu_max_values() {
        assert_eq!(parse_cgroup_v2_cpu_max("max 100000\n"), None);
        assert_eq!(parse_cgroup_v2_cpu_max("200000 100000\n"), Some(2.0));
        assert_eq!(parse_cgroup_v2_cpu_max("50000 100000\n"), Some(0.5));
        assert_eq!(parse_cgroup_v2_cpu_max("invalid"), None);
    }

    #[test]
    fn detects_local_system_resources() {
        let res = detect_resources();
        assert!(res.logical_cpus >= 1);
        assert!(res.effective_cpus >= 1);
        assert!(res.effective_cpus <= res.logical_cpus);
        if cfg!(target_os = "linux") {
            assert!(res.process_rss_bytes.unwrap_or(0) > 0);
        }
    }
}
