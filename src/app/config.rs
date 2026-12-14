use super::MemRW3App;

use super::program::ProgramLoad;
use crate::i18n::{self, Lang};
use crate::model::{
    ConnectionState, DebugSnapshot, McpSettings, ProbeSettings, ScalarType, VariablePool,
    VariableSpec, WireProtocol,
};
use crate::tr;
use crate::ui::host::PluginHost;
use crate::ui::plugin::SavedPluginConfig;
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
    #[serde(default)]
    mcp: McpSettings,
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
            "配置文件缺少有效的 schema_version（需要版本 {}）",
            "Configuration file is missing a valid schema_version (expected version {})",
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
    let config: SaveConfigV2 = serde_json::from_value(raw)
        .map_err(|e| tr!("配置格式无效: {}", "Invalid configuration format: {}", e))?;
    if config.mcp.port == 0 {
        return Err(tr!("MCP 端口须为 1–65535", "MCP port must be 1–65535").into());
    }
    McpSettings::validate_token(&config.mcp.bearer_token)?;
    Ok(config)
}

fn build_config_v2(
    elf_path: String,
    probe: &ProbeSettings,
    mcp: McpSettings,
    pool: &VariablePool,
    plugins: &PluginHost,
    lang: Lang,
) -> SaveConfigV2 {
    SaveConfigV2 {
        schema_version: CONFIG_SCHEMA_VERSION,
        elf_path,
        probe_chip: probe.chip_name.clone(),
        probe_protocol: probe.protocol,
        probe_speed_khz: probe.speed_khz,
        mcp,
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
    new_plugins: &mut PluginHost,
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

    // Unknown plugins must not leave stale watches that block symbol resolution.
    new_pool.remove_unbound();
    Ok((new_pool, skipped_plugins))
}

impl MemRW3App {
    pub(super) fn save_config(&mut self) {
        let mcp = match self.mcp.settings() {
            Ok(settings) => settings,
            Err(error) => {
                self.toasts
                    .error(tr!("请检查 MCP 设置。{}", "Check MCP settings. {}", error))
                    .duration(Some(Duration::from_secs(5)));
                return;
            }
        };
        let path = crate::ui::file_dialog()
            .add_filter("JSON", &["json"])
            .set_file_name("memrw3_config.json")
            .save_file();
        let Some(path) = path else { return };

        let config = build_config_v2(
            self.program.path().to_owned(),
            &self.session.probe,
            mcp,
            &self.session.pool,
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

    pub(super) fn load_config(&mut self) {
        self.poll_cleanup();
        if self.service.cleanup_pending() {
            self.show_toast(
                crate::ui::plugin::ToastLevel::Error,
                tr!(
                    "正在关闭上一轮录制，请稍后重试",
                    "Waiting for recordings to close. Try again shortly."
                )
                .into(),
            );
            return;
        }
        if self.server.is_some()
            || *self.service.phase() != ConnectionState::Disconnected
            || self.session.acquisition.is_requested()
        {
            self.toasts
                .error(tr!(
                    "加载配置前请关闭 MCP 服务、停止采集并断开目标设备",
                    "Stop MCP and acquisition, then disconnect before loading a configuration"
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

        let mut new_plugins = self
            .registry
            .instantiate()
            .expect("validated plugin registry");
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

        let new_dwarf_state = match self.program.load(
            &self.probe_worker,
            &config.elf_path,
            ProgramLoad::Restore(&mut new_pool),
        ) {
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
        self.mcp.apply_settings(config.mcp);
        self.session.probe.chip_name = config.probe_chip;
        self.session.probe.protocol = config.probe_protocol;
        self.session.probe.speed_khz = config.probe_speed_khz;
        self.session.pool = new_pool;
        i18n::set_lang(config.lang);
        self.debug_snapshot = DebugSnapshot::default();
        self.plugins = new_plugins;
        self.requests.clear();
        self.plugins.flush_bindings(&mut self.session.pool);
        self.reset_sampling_data();
        self.variable_tree
            .set_program(self.program.path(), new_dwarf_state);
        self.variable_tree.close();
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

    use super::{CONFIG_SCHEMA_VERSION, build_config_v2, parse_config_v2, stage_config_v2};
    use crate::i18n::Lang;
    use crate::model::{McpSettings, ProbeSettings, ScalarType, VariablePool, VariableSpec};
    use crate::ui::builtins::registry;
    use crate::ui::host::Bindings;
    use crate::ui::plugin::VariableCandidate;

    #[test]
    fn config_v2_roundtrips_chart_table_and_debug_after_pool_swap_remove() {
        let mut pool = VariablePool::default();
        let removed_id = pool.add(&VariableSpec {
            name: "removed".into(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        });
        let mut plugins = registry().instantiate().unwrap();
        let speed = VariableCandidate {
            label: "speed".into(),
            name: "motor.speed".into(),
            address: 0x2000_0010,
            ext_type: ScalarType::Float,
            size: 4,
            children: vec![],
        };
        plugins
            .by_id("chart")
            .unwrap()
            .quick_add_scalar(speed.clone(), &mut Bindings::new(&mut pool))
            .unwrap();
        pool.remove(removed_id);
        plugins
            .by_id("table")
            .unwrap()
            .add_composite_candidate("Motor".into(), speed, &mut Bindings::new(&mut pool))
            .unwrap();
        let saved = build_config_v2(
            String::new(),
            &ProbeSettings {
                chip_name: "STM32H723VGTx".into(),
                speed_khz: 4000,
                ..Default::default()
            },
            McpSettings {
                port: 18765,
                bearer_token: "client.A-b_+~9/==".into(),
            },
            &pool,
            &plugins,
            Lang::En,
        );
        assert_eq!(saved.schema_version, CONFIG_SCHEMA_VERSION);
        let json = serde_json::to_string_pretty(&saved).unwrap();

        let parsed = parse_config_v2(&json).unwrap();
        let mut restored_plugins = registry().instantiate().unwrap();
        let (restored_pool, skipped) = stage_config_v2(&parsed, &mut restored_plugins).unwrap();
        let mut panel = crate::ui::mcp::Panel::default();
        panel.apply_settings(parsed.mcp);
        let settings = panel.settings().unwrap();
        assert_eq!(settings.port, 18765);
        assert_eq!(settings.bearer_token, "client.A-b_+~9/==");
        assert!(skipped.is_empty());
        assert_eq!(restored_pool.iter().count(), 1);
        let restored_var = restored_pool.get(0).unwrap();
        assert_eq!(restored_var.name, "motor.speed");
        assert_eq!(restored_var.stream_readers(), 1);
        assert_eq!(restored_var.latest_readers(), 1);
    }

    #[test]
    fn skipped_plugin_watches_do_not_block_restore_or_shift_saved_indices() {
        let mut pool = VariablePool::default();
        pool.add(&VariableSpec {
            name: "removed".into(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        });
        let mut plugins = registry().instantiate().unwrap();
        plugins
            .by_id("chart")
            .unwrap()
            .quick_add_scalar(
                VariableCandidate {
                    label: "live".into(),
                    name: "live".into(),
                    address: 0x2000_0004,
                    ext_type: ScalarType::U32,
                    size: 4,
                    children: vec![],
                },
                &mut Bindings::new(&mut pool),
            )
            .unwrap();
        let mut saved = build_config_v2(
            String::new(),
            &ProbeSettings::default(),
            McpSettings::default(),
            &pool,
            &plugins,
            Lang::En,
        );
        assert_eq!(saved.plugins.len(), 3);
        saved.plugins.push(super::SavedPluginConfig {
            plugin_id: "removed_plugin".into(),
            payload: serde_json::json!({"pool_indices":[0,1]}),
        });
        let mut restored = registry().instantiate().unwrap();
        let (pool, skipped) = stage_config_v2(&saved, &mut restored).unwrap();
        assert_eq!(skipped, ["removed_plugin"]);
        assert_eq!(pool.iter().count(), 1);
        let live = pool.get(pool.id_at_index(0).unwrap()).unwrap();
        assert_eq!(live.name, "live");
        assert_eq!(live.stream_readers(), 1);
    }

    #[test]
    fn omitted_mcp_uses_defaults_but_invalid_settings_are_rejected() {
        let mut raw = serde_json::json!({
            "schema_version": 2, "elf_path": "", "probe_chip": "",
            "probe_protocol": "SWD", "probe_speed_khz": 4000, "variables": [], "plugins": []
        });
        let defaults = parse_config_v2(&raw.to_string()).unwrap().mcp;
        assert_eq!(defaults.port, 8765);
        assert_eq!(defaults.bearer_token, "memrw3-local-fixed");
        for port in [0, 65536, -1] {
            raw["mcp"] = serde_json::json!({"port":port, "bearer_token":"test"});
            assert!(parse_config_v2(&raw.to_string()).is_err());
        }
        for token in ["", " ", "abc def", "abc\r\n", "中文", "=foo", "a=b", "==="] {
            raw["mcp"] = serde_json::json!({"port":8765,"bearer_token":token});
            assert!(parse_config_v2(&raw.to_string()).is_err());
        }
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
        let mut plugins = registry().instantiate().unwrap();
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
        let mut plugins = registry().instantiate().unwrap();
        assert!(stage_config_v2(&parsed_bad, &mut plugins).is_err());
    }
}
