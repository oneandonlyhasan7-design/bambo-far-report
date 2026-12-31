//! Example native Rust plugin implementing `bambo_plugin_api::NativePlugin`.
//!
//! Compile into a host binary or test harness linking `bambo-plugin-api` and `bambo-core`.

use bambo_core::BamboResult;
use bambo_plugin_api::{
    Capabilities, NativePlugin, PLUGIN_API_VERSION, PluginContext, PluginEvent, PluginMetadata,
};

pub struct HelloNativePlugin {
    ticks_seen: u64,
}

impl HelloNativePlugin {
    pub fn new() -> Self {
        Self { ticks_seen: 0 }
    }
}

impl NativePlugin for HelloNativePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "hello-native".to_string(),
            name: "Hello Native".to_string(),
            version: "0.1.0".to_string(),
            api_version: PLUGIN_API_VERSION,
            requested_capabilities: Capabilities::READ_WORLD,
        }
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> BamboResult<()> {
        ctx.require(Capabilities::READ_WORLD)?;
        ctx.log_info("HelloNativePlugin enabled with READ_WORLD capability");
        Ok(())
    }

    fn on_event(&mut self, event: &PluginEvent, ctx: &mut PluginContext<'_>) -> BamboResult<()> {
        if let PluginEvent::TickCompleted { tick, .. } = event {
            self.ticks_seen += 1;
            if tick % 20 == 0 {
                ctx.log_info(format!("observed {tick} ticks (total seen: {})", self.ticks_seen));
            }
        }
        Ok(())
    }
}
