use super::*;

use crate::i18n::{self, Lang};
use crate::model::{
    DebugCommand, DebugSettings, DebugSnapshot, ScalarType, VariablePool, VariableSpec,
    WireProtocol,
};
use crate::probe::ProbeCommand;
use crate::tr;
use crate::ui::plugin::{MemRWPlugin, SavedPluginConfig};
use crate::ui::variable_tree_panel::VariableTreePanel;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Duration;

pub const CONFIG_SCHEMA_VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct SaveConfigV2 {
    schema_version: u32,
    elf_path: String,
    probe_chip: String,
    probe_protocol: WireProtocol,
    probe_speed_khz: u32,
    variables: Vec<SavedVariableV2>,
    plugins: Vec<SavedPluginConfig>,
    #[serde(default)]
    lang: Lang,
}

#[derive(Serialize, Deserialize)]
struct SavedVariableV2 {
    name: String,
    address: u64,
    ext_type: ScalarType,
    size: u32,
}

fn parse_config_v2(json: &str) -> Result<SaveConfigV2, String> {
    let raw: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| tr!("解析 JSON 失败: {}", "Failed to parse JSON: {}", e))?;
    let Some(version) = raw
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
    else {
        return Err(tr!(
            "配置文件缺少有效的 schema_version（需要版本 {}，不再兼容旧版配置）",
            "Configuration file is missing a valid schema_version (expected version {}; legacy configurations are no longer supported)",
            CONFIG_SCHEMA_VERSION
        ));
    };
    if version != CONFIG_SCHEMA_VERSION {
        return Err(tr!(
            "不支持的配置文件版本 {}（需要版本 {}）",
            "Unsupported configuration schema version {} (expected version {})",
            version,
            CONFIG_SCHEMA_VERSION
        ));
    }
    serde_json::from_value(raw)
        .map_err(|e| tr!("配置格式无效: {}", "Invalid configuration format: {}", e))
}

fn build_config_v2(
    elf_path: String,
    probe_chip: String,
    probe_protocol: WireProtocol,
    probe_speed_khz: u32,
    pool: &VariablePool,
    plugins: &[Box<dyn MemRWPlugin>],
    lang: Lang,
) -> SaveConfigV2 {
    SaveConfigV2 {
        schema_version: CONFIG_SCHEMA_VERSION,
        elf_path,
        probe_chip,
        probe_protocol,
        probe_speed_khz,
        variables: pool
            .iter()
            .map(|v| SavedVariableV2 {
                name: v.name.clone(),
                address: v.address,
                ext_type: v.ext_type,
                size: v.size,
            })
            .collect(),
        plugins: plugins
            .iter()
            .map(|plugin| SavedPluginConfig {
                plugin_id: plugin.id().to_owned(),
                payload: plugin.save_config(pool),
            })
            .collect(),
        lang,
    }
}

fn stage_config_v2(
    config: &SaveConfigV2,
    new_plugins: &mut [Box<dyn MemRWPlugin>],
) -> Result<(VariablePool, Vec<String>), String> {
    let mut new_pool = VariablePool::default();
    for sv in &config.variables {
        let spec = VariableSpec {
            name: sv.name.clone(),
            address: sv.address,
            scalar_type: sv.ext_type,
            size: sv.size,
        };
        new_pool.add(&spec);
    }

    let mut skipped_plugins = Vec::new();
    let mut seen_plugin_ids = HashSet::new();
    for saved_plugin in &config.plugins {
        if !seen_plugin_ids.insert(saved_plugin.plugin_id.as_str()) {
            return Err(tr!(
                "配置包含重复插件项: {}",
                "Duplicate plugin entry in configuration: {}",
                saved_plugin.plugin_id
            ));
        }
        match new_plugins
            .iter_mut()
            .find(|plugin| plugin.id() == saved_plugin.plugin_id)
        {
            Some(plugin) => {
                plugin.load_config(&saved_plugin.payload, &mut new_pool)?;
            }
            None => skipped_plugins.push(saved_plugin.plugin_id.clone()),
        }
    }

    Ok((new_pool, skipped_plugins))
}

impl MemRW3App {
    pub fn save_config(&mut self) {
        let path = crate::ui::file_dialog()
            .add_filter("JSON", &["json"])
            .set_file_name("memrw3_config.json")
            .save_file();
        let Some(path) = path else { return };

        let config = build_config_v2(
            self.variable_tree.elf_path.clone(),
            self.session.config.probe_chip.clone(),
            self.session.config.probe_protocol,
            self.session.config.probe_speed_khz,
            &self.session.config.pool,
            &self.plugins,
            i18n::lang(),
        );

        match serde_json::to_string_pretty(&config) {
            Ok(json) => match std::fs::write(&path, json) {
                Ok(()) => {
                    self.toasts
                        .success(tr!("配置已保存", "Configuration saved"))
                        .duration(Some(Duration::from_secs(2)));
                }
                Err(e) => {
                    self.toasts
                        .error(tr!(
                            "保存配置失败: {}",
                            "Failed to save configuration: {}",
                            e
                        ))
                        .duration(Some(Duration::from_secs(5)));
                }
            },
            Err(e) => {
                self.toasts
                    .error(tr!(
                        "序列化配置失败: {}",
                        "Failed to serialize configuration: {}",
                        e
                    ))
                    .duration(Some(Duration::from_secs(5)));
            }
        }
    }

    pub fn load_config(&mut self) {
        if self.session.connected
            || self.session.is_running()
            || self.is_flashing()
            || self.is_connection_pending()
        {
            self.toasts
                .error(tr!(
                    "请先停止采集并断开目标设备，再加载配置",
                    "Stop acquisition and disconnect the target before loading a configuration"
                ))
                .duration(Some(Duration::from_secs(5)));
            return;
        }
        let path = crate::ui::file_dialog()
            .add_filter("JSON", &["json"])
            .pick_file();
        let Some(path) = path else { return };

        let Ok(json) = std::fs::read_to_string(&path) else {
            self.toasts
                .error(tr!(
                    "读取配置文件失败",
                    "Failed to read the configuration file"
                ))
                .duration(Some(Duration::from_secs(3)));
            return;
        };
        let config = match parse_config_v2(&json) {
            Ok(c) => c,
            Err(error) => {
                self.toasts
                    .error(error)
                    .duration(Some(Duration::from_secs(8)))
                    .closable(true);
                return;
            }
        };

        let mut new_plugins = Self::default_plugins();
        let (mut new_pool, skipped_plugins) = match stage_config_v2(&config, &mut new_plugins) {
            Ok(staged) => staged,
            Err(error) => {
                self.toasts
                    .error(error)
                    .duration(Some(Duration::from_secs(10)))
                    .closable(true);
                return;
            }
        };

        let new_dwarf_state =
            match VariableTreePanel::prepare_config(&config.elf_path, &mut new_pool) {
                Ok(dwarf_state) => dwarf_state,
                Err(error) => {
                    self.toasts
                        .error(error)
                        .duration(Some(Duration::from_secs(10)))
                        .closable(true);
                    return;
                }
            };

        // Commit transaction atomically only after parsing, plugin staging, and ELF tracing succeed.
        self.session.config.probe_chip = config.probe_chip;
        self.session.config.probe_protocol = config.probe_protocol;
        self.session.config.probe_speed_khz = config.probe_speed_khz;
        self.session.config.pool = new_pool;
        i18n::set_lang(config.lang);
        self.dock.reset_paused();
        self.debug_snapshot = DebugSnapshot::default();
        self.sent_program_generation = 0;
        self.register_data.clear_results();

        let bp_req = self.next_request_id();
        let _ = self.probe_worker.send(ProbeCommand::Debug {
            request_id: bp_req,
            command: DebugCommand::ReplaceBreakpoints(Vec::new()),
        });
        let settings_req = self.next_request_id();
        let _ = self.probe_worker.send(ProbeCommand::Debug {
            request_id: settings_req,
            command: DebugCommand::UpdateSettings(DebugSettings::default()),
        });

        self.plugins = new_plugins;
        self.variable_tree
            .apply_config_source(config.elf_path, new_dwarf_state);
        self.sync_program_to_worker();
        self.rebuild_slots();

        for plugin_id in skipped_plugins {
            self.toasts
                .info(tr!(
                    "跳过未知插件配置: {}",
                    "Skipped configuration for unknown plugin: {}",
                    plugin_id
                ))
                .duration(Some(Duration::from_secs(5)));
        }

        self.toasts
            .success(tr!("配置已加载", "Configuration loaded"))
            .duration(Some(Duration::from_secs(2)));
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use crate::i18n::Lang;
    use crate::model::{ScalarType, VariablePool, VariableReadClass, VariableSpec, WireProtocol};
    use crate::ui::chart_plugin::ChartPluginState;
    use crate::ui::debug_plugin::DebugPluginState;
    use crate::ui::plugin::{MemRWPlugin, VariableCandidate};
    use crate::ui::table_plugin::TablePluginState;

    use super::{CONFIG_SCHEMA_VERSION, build_config_v2, parse_config_v2, stage_config_v2};

    #[test]
    fn config_v2_roundtrips_chart_table_and_debug_after_pool_swap_remove() {
        let mut pool = VariablePool::default();
        let removed_id = pool.add(&VariableSpec {
            name: "removed".into(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        });
        let (speed_id, speed_binding) = pool.intern_and_bind(
            &VariableSpec {
                name: "motor.speed".into(),
                address: 0x2000_0010,
                scalar_type: ScalarType::Float,
                size: 4,
            },
            true,
            VariableReadClass::Stream,
        );
        pool.remove(removed_id);

        let mut chart = ChartPluginState::default();
        chart.add_legend(
            speed_id,
            Some(speed_binding),
            &pool,
            "Speed".into(),
            egui::Color32::RED,
        );
        let mut table = TablePluginState::default();
        table
            .add_composite_candidate(
                "Motor".into(),
                VariableCandidate {
                    label: "speed".into(),
                    name: "motor.speed".into(),
                    address: 0x2000_0010,
                    ext_type: ScalarType::Float,
                    size: 4,
                    children: Vec::new(),
                },
                &mut pool,
            )
            .unwrap();
        let debug = DebugPluginState::default();

        let plugins: Vec<Box<dyn MemRWPlugin>> =
            vec![Box::new(chart), Box::new(table), Box::new(debug)];
        let saved = build_config_v2(
            String::new(),
            "STM32H723VGTx".into(),
            WireProtocol::Swd,
            4000,
            &pool,
            &plugins,
            Lang::En,
        );
        assert_eq!(saved.schema_version, CONFIG_SCHEMA_VERSION);
        let json = serde_json::to_string_pretty(&saved).unwrap();

        let parsed = parse_config_v2(&json).unwrap();
        let mut restored_plugins: Vec<Box<dyn MemRWPlugin>> = vec![
            Box::new(ChartPluginState::default()),
            Box::new(TablePluginState::default()),
            Box::new(DebugPluginState::default()),
        ];
        let (restored_pool, skipped) = stage_config_v2(&parsed, &mut restored_plugins).unwrap();
        assert!(skipped.is_empty());
        assert_eq!(restored_pool.iter().count(), 1);
        let restored_var = restored_pool.get(0).unwrap();
        assert_eq!(restored_var.name, "motor.speed");
        assert_eq!(restored_var.stream_readers(), 1);
        assert_eq!(restored_var.latest_readers(), 1);
    }

    #[test]
    fn rejects_missing_and_mismatched_schema_versions() {
        let missing = r#"{
            "elf_path": "",
            "probe_chip": "STM32F407VG",
            "probe_protocol": "SWD",
            "probe_speed_khz": 4000,
            "variables": [],
            "plugins": []
        }"#;
        assert!(parse_config_v2(missing).is_err());

        let v1 = r#"{
            "schema_version": 1,
            "elf_path": "",
            "probe_chip": "STM32F407VG",
            "probe_protocol": "SWD",
            "probe_speed_khz": 4000,
            "variables": [],
            "plugins": []
        }"#;
        assert!(parse_config_v2(v1).is_err());

        let v99 = r#"{
            "schema_version": 99,
            "elf_path": "",
            "probe_chip": "STM32F407VG",
            "probe_protocol": "SWD",
            "probe_speed_khz": 4000,
            "variables": [],
            "plugins": []
        }"#;
        assert!(parse_config_v2(v99).is_err());
    }

    #[test]
    fn rejects_duplicate_plugin_entries_and_bad_pool_indices() {
        let dup = r#"{
            "schema_version": 2,
            "elf_path": "",
            "probe_chip": "STM32F407VG",
            "probe_protocol": "SWD",
            "probe_speed_khz": 4000,
            "variables": [],
            "plugins": [
                { "plugin_id": "chart", "payload": { "legends": [] } },
                { "plugin_id": "chart", "payload": { "legends": [] } }
            ]
        }"#;
        let parsed = parse_config_v2(dup).unwrap();
        let mut plugins: Vec<Box<dyn MemRWPlugin>> = vec![Box::new(ChartPluginState::default())];
        assert!(stage_config_v2(&parsed, &mut plugins).is_err());

        let bad_index = r#"{
            "schema_version": 2,
            "elf_path": "",
            "probe_chip": "STM32F407VG",
            "probe_protocol": "SWD",
            "probe_speed_khz": 4000,
            "variables": [],
            "plugins": [
                {
                    "plugin_id": "chart",
                    "payload": {
                        "legends": [{
                            "pool_index": 3,
                            "curve_name": "missing",
                            "color": [255, 0, 0, 255],
                            "visible": true,
                            "buffer_size": 1000
                        }]
                    }
                }
            ]
        }"#;
        let parsed_bad = parse_config_v2(bad_index).unwrap();
        let mut plugins: Vec<Box<dyn MemRWPlugin>> = vec![Box::new(ChartPluginState::default())];
        assert!(stage_config_v2(&parsed_bad, &mut plugins).is_err());
    }
}
