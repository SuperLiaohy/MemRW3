use super::*;

use crate::probe::{ProbeCommand, WriteKind};
use crate::tr;
use crate::ui::plugin::{PluginAction, ToastLevel};
use std::time::Duration;

impl MemRW3App {
    pub(super) fn handle_plugin_actions(&mut self, actions: Vec<PluginAction>) {
        let mut rebuild_slots = false;
        for action in actions {
            match action {
                PluginAction::OpenVariableTree {
                    plugin_id,
                    viewport_id,
                } => {
                    self.variable_tree.open(plugin_id, viewport_id);
                }
                PluginAction::LoadProgram { path } => {
                    match self.variable_tree.load_program_path(path) {
                        Ok(()) => {
                            self.sync_program_to_worker();
                            self.toasts
                                .success(tr!("ELF 与调试信息已加载", "ELF and debug info loaded"))
                                .duration(Some(Duration::from_secs(3)));
                        }
                        Err(error) => {
                            self.toasts
                                .error(error)
                                .duration(Some(Duration::from_secs(8)))
                                .closable(true);
                        }
                    }
                }
                PluginAction::RemoveVariable {
                    var_id,
                    was_enabled,
                    read_class,
                } => {
                    self.unbind_variable(var_id, was_enabled, read_class);
                    rebuild_slots = true;
                }
                PluginAction::SetVariableEnabled {
                    var_id,
                    enabled,
                    read_class,
                } => {
                    if self
                        .session
                        .config
                        .pool
                        .set_binding_enabled(var_id, enabled, read_class)
                    {
                        if !enabled {
                            if let Some(variable) = self.session.config.pool.get(var_id) {
                                if variable.active_readers == 0 {
                                    variable.incoming.discard_all();
                                }
                            }
                        }
                        rebuild_slots = true;
                    }
                }
                PluginAction::WriteVariable { var_id, value } => {
                    if self.is_flashing() {
                        self.toasts
                            .error(tr!(
                                "固件烧录期间不能写变量",
                                "Cannot write variables while flashing"
                            ))
                            .duration(Some(Duration::from_secs(3)));
                        continue;
                    }
                    if !self.write_variable(var_id, value) {
                        self.toasts
                            .error(tr!(
                                "无法提交写入请求",
                                "Failed to submit the write request"
                            ))
                            .duration(Some(Duration::from_secs(3)));
                    }
                }
                PluginAction::ReadRegisters { requests } => {
                    if requests.is_empty() || !self.session.connected || self.is_flashing() {
                        continue;
                    }
                    let request_id = self.next_request_id();
                    if let Err(error) = self.probe_worker.send(ProbeCommand::ReadRegisters {
                        request_id,
                        requests,
                    }) {
                        self.show_plugin_toast(ToastLevel::Error, error);
                    }
                }
                PluginAction::WriteRegister { request } => {
                    if !self.session.connected {
                        self.toasts
                            .error(tr!("请先连接目标设备", "Connect the target device first"))
                            .duration(Some(Duration::from_secs(3)));
                        continue;
                    }
                    if self.is_flashing() {
                        self.toasts
                            .error(tr!(
                                "固件烧录期间不能写寄存器",
                                "Cannot write registers while flashing"
                            ))
                            .duration(Some(Duration::from_secs(3)));
                        continue;
                    }
                    let request_id = self.next_request_id();
                    if let Err(error) = self.probe_worker.send(ProbeCommand::WriteValue {
                        request_id,
                        address: request.address,
                        size: u32::from(request.size_bytes),
                        value: request.value,
                        kind: WriteKind::Register,
                    }) {
                        self.show_plugin_toast(ToastLevel::Error, error);
                    }
                }
                PluginAction::ResetTimer => {
                    if !self.is_flashing() {
                        self.clear_all_buffers();
                    }
                }
                PluginAction::RebuildSlots => {
                    rebuild_slots = true;
                }
                PluginAction::Debug(command) => {
                    if self.is_flashing() {
                        self.toasts
                            .error(tr!(
                                "固件烧录期间不能执行调试命令",
                                "Cannot run debug commands while flashing"
                            ))
                            .duration(Some(Duration::from_secs(3)));
                        continue;
                    }
                    let request_id = self.next_request_id();
                    if let Err(error) = self.probe_worker.send(ProbeCommand::Debug {
                        request_id,
                        command,
                    }) {
                        self.show_plugin_toast(ToastLevel::Error, error);
                    }
                }
                PluginAction::Toast { level, message } => {
                    self.show_plugin_toast(level, message);
                }
            }
        }
        if rebuild_slots {
            if self.is_flashing() {
                self.rebuild_after_flash = true;
            } else {
                self.rebuild_slots();
            }
        }
    }

    pub(super) fn show_plugin_toast(&mut self, level: ToastLevel, message: String) {
        match level {
            ToastLevel::Success => {
                self.toasts
                    .success(message)
                    .duration(Some(Duration::from_secs(2)));
            }
            ToastLevel::Error => {
                self.toasts
                    .error(message)
                    .duration(Some(Duration::from_secs(3)));
            }
        }
    }
}
