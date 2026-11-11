use super::*;

use crate::dwarf;
use crate::i18n::{self, Lang};
use crate::model::VariablePool;
use crate::probe::ProbeCommand;
use crate::tr;
use crate::ui::plugin::SavedPluginConfig;
use crate::ui::variable_tree_panel::VariableTreePanel;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Serialize, Deserialize)]
struct SaveConfig {
    elf_path: String,
    probe_chip: String,
    probe_protocol: String,
    probe_speed_khz: u32,
    variables: Vec<SavedVariable>,
    plugins: Vec<SavedPluginConfig>,
    /// 界面语言；旧配置文件里没有该字段时保持中文。
    #[serde(default)]
    lang: Lang,
}

#[derive(Serialize, Deserialize)]
struct SavedVariable {
    name: String,
    address: u64,
    ext_type: dwarf::types::ExtendType,
    size: u32,
}

impl MemRW3App {
    pub fn save_config(&mut self) {
        let path = crate::ui::file_dialog()
            .add_filter("JSON", &["json"])
            .set_file_name("memrw3_config.json")
            .save_file();
        let Some(path) = path else { return };

        let config = SaveConfig {
            elf_path: self.variable_tree.elf_path.clone(),
            probe_chip: self.session.config.probe_chip.clone(),
            probe_protocol: self.session.config.probe_protocol.clone(),
            probe_speed_khz: self.session.config.probe_speed_khz,
            variables: self
                .session
                .config
                .pool
                .iter()
                .map(|v| SavedVariable {
                    name: v.name.clone(),
                    address: v.address,
                    ext_type: v.ext_type.clone(),
                    size: v.size,
                })
                .collect(),
            plugins: self
                .plugins
                .iter()
                .map(|plugin| SavedPluginConfig {
                    plugin_id: plugin.id().to_owned(),
                    payload: plugin.save_config(&self.session.config.pool),
                })
                .collect(),
            lang: i18n::lang(),
        };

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
        if self.session.connected || self.session.is_running() || self.is_flashing() {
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
        let config: SaveConfig = match serde_json::from_str(&json) {
            Ok(c) => c,
            Err(e) => {
                self.toasts
                    .error(tr!("解析 JSON 失败: {}", "Failed to parse JSON: {}", e))
                    .duration(Some(Duration::from_secs(5)));
                return;
            }
        };

        i18n::set_lang(config.lang);

        let mut new_pool = VariablePool::default();
        for sv in &config.variables {
            let c = dwarf::types::ExtendConfig {
                name: sv.name.clone(),
                address: sv.address,
                ext_type: sv.ext_type.clone(),
                size: sv.size,
                array_index: None,
                array_count: None,
            };
            new_pool.add(&c);
        }

        let mut new_plugins = Self::default_plugins();
        let mut skipped_plugins = Vec::new();
        let mut seen_plugin_ids = std::collections::HashSet::new();
        for saved_plugin in &config.plugins {
            if !seen_plugin_ids.insert(saved_plugin.plugin_id.as_str()) {
                self.toasts
                    .error(tr!(
                        "配置包含重复插件项: {}",
                        "Duplicate plugin entry in configuration: {}",
                        saved_plugin.plugin_id
                    ))
                    .duration(Some(Duration::from_secs(8)));
                return;
            }
            match new_plugins
                .iter_mut()
                .find(|plugin| plugin.id() == saved_plugin.plugin_id)
            {
                Some(plugin) => {
                    if let Err(e) = plugin.load_config(&saved_plugin.payload, &mut new_pool) {
                        self.toasts
                            .error(e)
                            .duration(Some(Duration::from_secs(10)))
                            .closable(true);
                        return;
                    }
                }
                None => skipped_plugins.push(saved_plugin.plugin_id.clone()),
            }
        }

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

        self.session.config.probe_chip = config.probe_chip;
        self.session.config.probe_protocol = config.probe_protocol;
        self.session.config.probe_speed_khz = config.probe_speed_khz;
        self.session.config.pool = new_pool;
        let request_id = self.next_request_id();
        let _ = self.probe_worker.send(ProbeCommand::Debug {
            request_id,
            command: crate::model::DebugCommand::ReplaceBreakpoints(Vec::new()),
        });
        self.plugins = new_plugins;
        self.variable_tree
            .apply_config_source(config.elf_path, new_dwarf_state);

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
        self.rebuild_slots();
    }
}
