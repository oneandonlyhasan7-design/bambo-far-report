//! First-class native Rust plugin API with capability-based permissions and panic isolation.
//!
//! Note: WASM sandboxing and dynamic library (`.so`) ABI loading are planned for Phase 7+.
//! Legacy JVM Bukkit/Spigot/Paper compatibility is planned as a separate sidecar JVM bridge
//! (Phase 8, see `DECISIONS.md` ADR-006).

use bambo_core::{BamboError, BamboResult, BlockPos, WorldId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Current native plugin API version.
pub const PLUGIN_API_VERSION: u32 = 1;

/// Capability bitflags controlling what engine operations a plugin may perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Capabilities(pub u32);

impl Capabilities {
    /// Read-only access to world state and metrics.
    pub const READ_WORLD: Self = Self(1 << 0);
    /// Mutate blocks/entities via validated commands.
    pub const WRITE_WORLD: Self = Self(1 << 1);
    /// Register server console/chat commands.
    pub const COMMANDS: Self = Self(1 << 2);
    /// Access plugin-scoped persistent storage.
    pub const STORAGE: Self = Self(1 << 3);
    /// Schedule parallel-safe asynchronous tasks.
    pub const PARALLEL_TASKS: Self = Self(1 << 4);

    /// Combine two capability sets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Check whether `self` grants every bit in `required`.
    pub const fn allows(self, required: Self) -> bool {
        (self.0 & required.0) == required.0
    }
}

/// Static metadata declared by every native plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMetadata {
    /// Unique lowercase plugin ID.
    pub id: String,
    /// Human-readable plugin name.
    pub name: String,
    /// Semantic version string.
    pub version: String,
    /// Target `PLUGIN_API_VERSION`.
    pub api_version: u32,
    /// Requested capability flags.
    pub requested_capabilities: Capabilities,
}

/// Read-only or capability-gated event dispatched to plugins.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PluginEvent {
    /// Fired after the server finishes booting.
    ServerStarted,
    /// Fired immediately before graceful shutdown begins.
    ServerStopping,
    /// Fired when a simulation tick completes.
    TickCompleted {
        /// World ID.
        world_id: WorldId,
        /// Completed tick number.
        tick: u64,
    },
    /// Fired when a block changes inside a region.
    BlockChanged {
        /// World ID.
        world_id: WorldId,
        /// World block position.
        pos: BlockPos,
    },
}

/// Execution context passed to plugins, enforcing granted capabilities.
pub struct PluginContext<'a> {
    plugin_id: &'a str,
    granted: Capabilities,
    logs: &'a mut Vec<String>,
}

impl<'a> PluginContext<'a> {
    /// Write a plugin-scoped diagnostic message.
    pub fn log_info(&mut self, msg: impl AsRef<str>) {
        self.logs
            .push(format!("[plugin:{}] {}", self.plugin_id, msg.as_ref()));
    }

    /// Verify that the plugin holds `required` before performing a privileged action.
    pub fn require(&self, required: Capabilities) -> BamboResult<()> {
        if self.granted.allows(required) {
            Ok(())
        } else {
            Err(BamboError::Security(format!(
                "plugin '{}' lacks required capability {:?}",
                self.plugin_id, required
            )))
        }
    }
}

/// Trait implemented by native Rust plugins.
pub trait NativePlugin: Send + Sync {
    /// Return static metadata for registration and compatibility checking.
    fn metadata(&self) -> PluginMetadata;

    /// Called once when loaded and granted `granted` capabilities.
    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> BamboResult<()>;

    /// Called on engine events. Must not assume global main-thread world locking.
    fn on_event(&mut self, _event: &PluginEvent, _ctx: &mut PluginContext<'_>) -> BamboResult<()> {
        Ok(())
    }

    /// Called during graceful shutdown.
    fn on_disable(&mut self, _ctx: &mut PluginContext<'_>) {}
}

struct RegisteredPlugin {
    meta: PluginMetadata,
    granted: Capabilities,
    instance: Box<dyn NativePlugin>,
    faulted: bool,
}

/// Panic-isolated host managing native plugins and capability checks.
pub struct PluginHost {
    plugins: BTreeMap<String, RegisteredPlugin>,
    /// Collected diagnostic logs from plugins.
    pub logs: Vec<String>,
}

impl Default for PluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost {
    /// Create an empty plugin host.
    pub fn new() -> Self {
        Self {
            plugins: BTreeMap::new(),
            logs: Vec::new(),
        }
    }

    /// Register and enable a plugin, granting at most `allowed_mask`.
    pub fn load_plugin(
        &mut self,
        mut plugin: Box<dyn NativePlugin>,
        allowed_mask: Capabilities,
    ) -> BamboResult<()> {
        let meta = plugin.metadata();
        if meta.api_version != PLUGIN_API_VERSION {
            return Err(BamboError::Config(format!(
                "plugin '{}' targets API v{}, host supports v{}",
                meta.id, meta.api_version, PLUGIN_API_VERSION
            )));
        }
        let granted = Capabilities(meta.requested_capabilities.0 & allowed_mask.0);
        let id = meta.id.clone();

        let res = {
            let mut ctx = PluginContext {
                plugin_id: &id,
                granted,
                logs: &mut self.logs,
            };
            catch_unwind(AssertUnwindSafe(|| plugin.on_enable(&mut ctx)))
        };

        match res {
            Ok(Ok(())) => {
                self.plugins.insert(
                    id,
                    RegisteredPlugin {
                        meta,
                        granted,
                        instance: plugin,
                        faulted: false,
                    },
                );
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(BamboError::Scheduler(format!(
                "plugin '{id}' panicked during on_enable (isolated)"
            ))),
        }
    }

    /// Dispatch an event to every healthy plugin inside `catch_unwind` isolation.
    /// Returns the number of plugins that faulted during dispatch.
    pub fn dispatch(&mut self, event: &PluginEvent) -> usize {
        let mut faults = 0usize;
        for (id, entry) in self.plugins.iter_mut() {
            if entry.faulted {
                continue;
            }
            let mut ctx = PluginContext {
                plugin_id: id,
                granted: entry.granted,
                logs: &mut self.logs,
            };
            let res = catch_unwind(AssertUnwindSafe(|| entry.instance.on_event(event, &mut ctx)));
            match res {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    self.logs
                        .push(format!("[plugin:{id}] error handling event: {e}"));
                }
                Err(_) => {
                    entry.faulted = true;
                    faults += 1;
                    self.logs.push(format!(
                        "[plugin:{id}] PANIC isolated during event dispatch; plugin disabled"
                    ));
                }
            }
        }
        faults
    }

    /// List metadata and fault status for all loaded plugins.
    pub fn list(&self) -> Vec<(PluginMetadata, Capabilities, bool)> {
        self.plugins
            .values()
            .map(|p| (p.meta.clone(), p.granted, p.faulted))
            .collect()
    }

    /// Gracefully disable all loaded plugins.
    pub fn shutdown(&mut self) {
        for (id, entry) in self.plugins.iter_mut() {
            if entry.faulted {
                continue;
            }
            let mut ctx = PluginContext {
                plugin_id: id,
                granted: entry.granted,
                logs: &mut self.logs,
            };
            let _ = catch_unwind(AssertUnwindSafe(|| entry.instance.on_disable(&mut ctx)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct PanickingPlugin;
    impl NativePlugin for PanickingPlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "bad-plugin".into(),
                name: "Bad".into(),
                version: "0.1.0".into(),
                api_version: PLUGIN_API_VERSION,
                requested_capabilities: Capabilities::WRITE_WORLD,
            }
        }
        fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> BamboResult<()> {
            // Host only granted READ_WORLD -> WRITE_WORLD must be denied!
            assert!(ctx.require(Capabilities::WRITE_WORLD).is_err());
            Ok(())
        }
        fn on_event(
            &mut self,
            _event: &PluginEvent,
            _ctx: &mut PluginContext<'_>,
        ) -> BamboResult<()> {
            panic!("boom inside plugin");
        }
    }

    #[test]
    fn enforces_capabilities_and_isolates_plugin_panic() {
        let mut host = PluginHost::new();
        host.load_plugin(Box::new(PanickingPlugin), Capabilities::READ_WORLD)
            .unwrap();
        let faults = host.dispatch(&PluginEvent::ServerStarted);
        assert_eq!(faults, 1);
        assert!(host.list()[0].2);
        // Subsequent dispatch skips faulted plugin.
        assert_eq!(host.dispatch(&PluginEvent::ServerStopping), 0);
    }
}
