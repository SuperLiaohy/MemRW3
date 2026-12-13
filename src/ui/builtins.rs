//! The only composition point for built-in panels.
#[path = "chart_plugin/mod.rs"]
mod chart_plugin;
#[path = "debug_plugin/mod.rs"]
mod debug_plugin;
#[path = "statistics_plugin/mod.rs"]
mod statistics_plugin;
#[path = "table_plugin/mod.rs"]
mod table_plugin;

use super::host::{Grants, PluginRegistry};

pub fn registry() -> PluginRegistry {
    let mut plugins = PluginRegistry::default();
    plugins.register::<chart_plugin::ChartPluginState>(Grants {
        timer: true,
        recording: true,
        ..Default::default()
    });
    plugins.register::<table_plugin::TablePluginState>(Grants {
        write: true,
        registers: true,
        ..Default::default()
    });
    plugins.register::<statistics_plugin::StatisticsPlugin>(Grants::default());
    plugins.debug::<debug_plugin::DebugPluginState>();
    plugins
}
