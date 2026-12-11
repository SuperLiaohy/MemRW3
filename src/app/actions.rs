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
                PluginAction::RemoveVariable { binding_id } => {
                    self.unbind_variable(binding_id);
                    rebuild_slots = true;
                }
                PluginAction::SetVariableEnabled {
                    binding_id,
                    enabled,
                } => {
                    let var_id = self.session.config.pool.binding_var_id(binding_id);
                    if self
                        .session
                        .config
                        .pool
                        .set_binding_enabled(binding_id, enabled)
                    {
                        if !enabled
                            && let Some(var_id) = var_id
                            && let Some(variable) = self.session.config.pool.get(var_id)
                            && variable.stream_readers() == 0
                        {
                            variable.incoming.discard_all();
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
                PluginAction::ReadRegisters {
                    request_id,
                    requests,
                } => {
                    if requests.is_empty() || !self.session.connected || self.is_flashing() {
                        self.register_data.mark_completed(request_id);
                        continue;
                    }
                    if let Err(error) = self.probe_worker.send(ProbeCommand::ReadRegisters {
                        request_id,
                        requests,
                    }) {
                        self.register_data.mark_completed(request_id);
                        self.show_plugin_toast(ToastLevel::Error, error);
                    }
                }
                PluginAction::ClearRegisterCache => {
                    self.register_data.clear_results();
                }
                PluginAction::ClearStreamBuffers { var_ids } => {
                    self.clear_stream_buffers(&var_ids);
                }
                PluginAction::ResetAcquisitionTimer => {
                    self.reset_acquisition_timer();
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
                        size: request.width.bytes_u32(),
                        value: request.value,
                        kind: WriteKind::Register,
                    }) {
                        self.show_plugin_toast(ToastLevel::Error, error);
                    }
                }
                PluginAction::RebuildSlots => {
                    rebuild_slots = true;
                }
                PluginAction::Debug {
                    request_id,
                    command,
                } => {
                    if self.is_flashing() {
                        let message = tr!(
                            "固件烧录期间不能执行调试命令",
                            "Cannot run debug commands while flashing"
                        )
                        .to_owned();
                        self.debug_snapshot.last_handled_request_id = Some(request_id);
                        self.debug_snapshot.last_error = Some(message.clone());
                        self.toasts
                            .error(message)
                            .duration(Some(Duration::from_secs(3)));
                        continue;
                    }
                    if let Err(error) = self.probe_worker.send(ProbeCommand::Debug {
                        request_id,
                        command,
                    }) {
                        self.debug_snapshot.last_handled_request_id = Some(request_id);
                        self.debug_snapshot.last_error = Some(error.clone());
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
