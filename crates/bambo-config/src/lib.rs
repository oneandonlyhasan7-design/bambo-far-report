//! Typed server configuration loader, validator, and environment override handler.

use bambo_core::{BamboError, BamboResult, ResourceBudget, ResourceProfile, SchedulerKind, SystemResources};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Top-level Bambo.Far configuration persisted in `bambo.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BamboConfig {
    /// Server identity and network listener settings.
    pub server: ServerConfig,
    /// Resource profile and parallel worker tuning.
    pub resources: ResourcesConfig,
    /// World engine and region dimensions.
    pub world: WorldConfig,
    /// Storage durability and queue limits.
    pub storage: StorageConfig,
    /// Authenticated management/metrics HTTP API settings.
    pub management: ManagementConfig,
    /// Logging output settings.
    pub logging: LoggingConfig,
}

impl Default for BamboConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            resources: ResourcesConfig::default(),
            world: WorldConfig::default(),
            storage: StorageConfig::default(),
            management: ManagementConfig::default(),
            logging: LoggingConfig::default(),
        }
    }
}

/// Network and Java Edition server settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Bind address for Java Edition TCP listener.
    pub bind_addr: String,
    /// TCP port for Java Edition connections.
    pub port: u16,
    /// Server MOTD displayed in server list status JSON.
    pub motd: String,
    /// Maximum concurrent players reported and allowed.
    pub max_players: u32,
    /// Whether status ping responses are enabled.
    pub enable_status: bool,
    /// Whether pre-1.7 legacy `0xFE` status pings are answered (26.4+ setting).
    pub enable_legacy_status: bool,
    /// Optional contact details string included in status JSON (26.4+ `contact` field).
    pub status_contact_details: String,
    /// Optional allowed connection IDs checked against `_id` query param in intention host.
    pub allowed_connection_ids: Vec<String>,
    /// Offline mode (when `false`, online auth is required and currently unsupported).
    pub offline_mode: bool,
    /// Compression threshold in bytes (`0` disables compression).
    pub compression_threshold: usize,
    /// Maximum allowed inbound packet frame size in bytes (DoS protection).
    pub max_frame_bytes: usize,
    /// Per-IP max new connections per second (`0` disables rate limiting).
    pub max_connections_per_ip_per_sec: u32,
    /// Target simulation tick rate (TPS).
    pub tick_rate: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: "0.0.0.0".to_string(),
            port: 25565,
            motd: "Bambo.Far Parallel Rust Engine".to_string(),
            max_players: 100,
            enable_status: true,
            enable_legacy_status: true,
            status_contact_details: String::new(),
            allowed_connection_ids: Vec::new(),
            offline_mode: true,
            compression_threshold: 256,
            max_frame_bytes: 2 * 1024 * 1024,
            max_connections_per_ip_per_sec: 20,
            tick_rate: 20,
        }
    }
}

/// Resource profile and scheduler overrides.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourcesConfig {
    /// Selected resource profile.
    pub profile: ResourceProfile,
    /// Optional explicit worker thread override (`None` = derive from profile + cgroup quota).
    pub worker_threads: Option<usize>,
    /// Optional scheduler backend override.
    pub scheduler: Option<SchedulerKind>,
    /// Optional memory budget override in MiB.
    pub memory_budget_mib: Option<u64>,
    /// Optional max loaded chunks override.
    pub max_loaded_chunks: Option<usize>,
}

impl Default for ResourcesConfig {
    fn default() -> Self {
        Self {
            profile: ResourceProfile::Balanced,
            worker_threads: None,
            scheduler: None,
            memory_budget_mib: None,
            max_loaded_chunks: None,
        }
    }
}

/// World partitioning and simulation settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorldConfig {
    /// Directory where worlds and backups are stored.
    pub data_dir: String,
    /// Default world name created on startup.
    pub default_world: String,
    /// Region edge length in chunks (`R x R` chunks per region).
    pub region_size_chunks: i32,
    /// View distance in chunks.
    pub view_distance: u8,
    /// Simulation distance in chunks.
    pub simulation_distance: u8,
}

impl Default for WorldConfig {
    fn default() -> Self {
        Self {
            data_dir: "data".to_string(),
            default_world: "overworld".to_string(),
            region_size_chunks: 8,
            view_distance: 8,
            simulation_distance: 6,
        }
    }
}

/// Storage engine configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// Enable zlib compression for `BFRG` region files.
    pub compress_regions: bool,
    /// Autosave interval in seconds (`0` disables periodic autosave).
    pub autosave_interval_secs: u64,
    /// Bounded queue capacity for background persistence writer.
    pub write_queue_capacity: usize,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            compress_regions: true,
            autosave_interval_secs: 300,
            write_queue_capacity: 512,
        }
    }
}

/// Optional authenticated HTTP management/metrics API settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ManagementConfig {
    /// Disabled by default for secure-by-default operation.
    pub enabled: bool,
    /// Local loopback bind address by default.
    pub bind_addr: String,
    /// Port for the management/metrics HTTP server.
    pub port: u16,
    /// Bearer token required for authenticated endpoints (read from `BAMBO_API_TOKEN` env if unset).
    pub api_token: String,
}

impl Default for ManagementConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: "127.0.0.1".to_string(),
            port: 25575,
            api_token: String::new(),
        }
    }
}

/// Logging configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// Log level filter (e.g., `info`, `debug`, `warn`).
    pub level: String,
    /// Emit structured JSON logs instead of human-readable text.
    pub json: bool,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            json: false,
        }
    }
}

impl BamboConfig {
    /// Load configuration from a TOML file, falling back to defaults if missing,
    /// then apply standard environment variable overrides (`BAMBO_*`, `SERVER_PORT`).
    pub fn load_or_default(path: &Path) -> BamboResult<Self> {
        let mut cfg = if path.exists() {
            let raw = fs::read_to_string(path)?;
            toml::from_str::<Self>(&raw).map_err(|e| BamboError::Config(e.to_string()))?
        } else {
            Self::default()
        };
        cfg.apply_env_overrides()?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Save this configuration as formatted TOML.
    pub fn save_to_file(&self, path: &Path) -> BamboResult<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| BamboError::Config(e.to_string()))?;
        fs::write(path, body)?;
        Ok(())
    }

    /// Apply container/panel-friendly environment variable overrides.
    pub fn apply_env_overrides(&mut self) -> BamboResult<()> {
        if let Ok(port) = std::env::var("BAMBO_PORT").or_else(|_| std::env::var("SERVER_PORT"))
            && !port.is_empty()
        {
            self.server.port = port
                .parse()
                .map_err(|e| BamboError::Config(format!("invalid port env '{port}': {e}")))?;
        }
        if let Ok(bind) = std::env::var("BAMBO_BIND")
            && !bind.is_empty()
        {
            self.server.bind_addr = bind;
        }
        if let Ok(workers) = std::env::var("BAMBO_WORKERS")
            && !workers.is_empty()
        {
            let parsed: usize = workers
                .parse()
                .map_err(|e| BamboError::Config(format!("invalid BAMBO_WORKERS '{workers}': {e}")))?;
            self.resources.worker_threads = Some(parsed);
        }
        if let Ok(profile) = std::env::var("BAMBO_PROFILE")
            && !profile.is_empty()
        {
            self.resources.profile = match profile.to_ascii_lowercase().as_str() {
                "ultra-low" | "ultralow" => ResourceProfile::UltraLow,
                "low" => ResourceProfile::Low,
                "balanced" => ResourceProfile::Balanced,
                "performance" => ResourceProfile::Performance,
                "custom" => ResourceProfile::Custom,
                other => {
                    return Err(BamboError::Config(format!(
                        "unknown BAMBO_PROFILE '{other}'"
                    )));
                }
            };
        }
        if let Ok(token) = std::env::var("BAMBO_API_TOKEN")
            && !token.is_empty()
        {
            self.management.api_token = token;
        }
        if let Ok(data_dir) = std::env::var("BAMBO_DATA_DIR")
            && !data_dir.is_empty()
        {
            self.world.data_dir = data_dir;
        }
        Ok(())
    }

    /// Validate all bounds and security invariants.
    pub fn validate(&self) -> BamboResult<()> {
        if self.server.port == 0 {
            return Err(BamboError::Config("server.port must be >= 1".into()));
        }
        if self.server.tick_rate == 0 || self.server.tick_rate > 240 {
            return Err(BamboError::Config(
                "server.tick_rate must be in 1..=240".into(),
            ));
        }
        if self.server.max_frame_bytes < 1024 || self.server.max_frame_bytes > 16 * 1024 * 1024 {
            return Err(BamboError::Config(
                "server.max_frame_bytes must be between 1024 and 16 MiB".into(),
            ));
        }
        if self.world.region_size_chunks < 1 || self.world.region_size_chunks > 64 {
            return Err(BamboError::Config(
                "world.region_size_chunks must be in 1..=64".into(),
            ));
        }
        if self.storage.write_queue_capacity == 0 {
            return Err(BamboError::Config(
                "storage.write_queue_capacity must be >= 1".into(),
            ));
        }
        if self.management.enabled && self.management.api_token.trim().len() < 12 {
            return Err(BamboError::Security(
                "management.api_token must be at least 12 characters when management API is enabled"
                    .into(),
            ));
        }
        if let Some(w) = self.resources.worker_threads
            && w == 0
        {
            return Err(BamboError::Config(
                "resources.worker_threads must be >= 1".into(),
            ));
        }
        Ok(())
    }

    /// Resolve a concrete `ResourceBudget` from this configuration and detected host limits.
    pub fn resolve_budget(&self, sys: &SystemResources) -> ResourceBudget {
        let avail_mem = sys
            .cgroup_mem_limit_mib
            .or(sys.total_mem_mib)
            .unwrap_or(512);
        let mut budget = self.resources.profile.resolve(sys.effective_cpus, avail_mem);
        if let Some(w) = self.resources.worker_threads {
            budget.worker_threads = w.max(1);
        }
        if let Some(kind) = self.resources.scheduler {
            budget.scheduler_kind = kind;
        }
        if let Some(mem) = self.resources.memory_budget_mib {
            budget.memory_budget_mib = mem.max(32);
        }
        if let Some(chunks) = self.resources.max_loaded_chunks {
            budget.max_loaded_chunks = chunks.max(16);
        }
        budget.max_storage_queue = self.storage.write_queue_capacity.max(1);
        budget
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_round_trips_toml_and_validates() {
        let cfg = BamboConfig::default();
        cfg.validate().expect("default config must be valid");
        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let parsed: BamboConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(parsed.server.port, 25565);
        assert_eq!(parsed.world.region_size_chunks, 8);
    }

    #[test]
    fn management_api_requires_token_when_enabled() {
        let mut cfg = BamboConfig::default();
        cfg.management.enabled = true;
        cfg.management.api_token = "short".into();
        assert!(cfg.validate().is_err());

        cfg.management.api_token = "a-sufficiently-long-secret-token".into();
        assert!(cfg.validate().is_ok());
    }
}
