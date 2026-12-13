//! The only composition point for built-in panels.
#[path = "statistics_plugin/mod.rs"]
mod statistics_plugin;

use super::host::{Grants, PluginRegistry};

pub fn registry() -> PluginRegistry {
    let mut plugins = PluginRegistry::default();
    plugins.register::<super::chart_plugin::ChartPluginState>(Grants {
        timer: true,
        recording: true,
        ..Default::default()
    });
    plugins.register::<super::table_plugin::TablePluginState>(Grants {
        write: true,
        registers: true,
        ..Default::default()
    });
    plugins.register::<statistics_plugin::StatisticsPlugin>(Grants::default());
    plugins.debug::<super::debug_plugin::DebugPluginState>();
    plugins
}
