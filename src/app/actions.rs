use super::MemRW3App;
use crate::model::ConnectionState;

use super::program::ProgramLoad;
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
                PluginAction::LoadProgram { path, trace } => {
                    match self.program.load(
                        &self.probe_worker,
                        &path,
                        if trace {
                            ProgramLoad::Trace(&mut self.session.pool)
                        } else {
                            ProgramLoad::Symbols
                        },
                    ) {
                        Ok(model) => {
                            self.variable_tree.set_program(self.program.path(), model);
                            rebuild_slots |= trace;
                            let message = if trace {
                                tr!(
                                    "追踪完成，所有变量已更新",
                                    "Trace complete. All variables updated."
                                )
                            } else {
                                tr!("ELF 符号已加载", "ELF symbols loaded")
                            };
                            self.show_toast(ToastLevel::Success, message.to_owned());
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
                    self.session.pool.unbind(binding_id);
                    rebuild_slots = true;
                }
                PluginAction::SetVariableEnabled {
                    binding_id,
                    enabled,
                } => {
                    rebuild_slots |= self.session.pool.set_binding_enabled(binding_id, enabled);
                }
                PluginAction::WriteVariable { var_id, value } => {
                    if let Err(error) = self.require_write_access() {
                        self.show_toast(ToastLevel::Error, error);
                        continue;
                    }
                    if let Some(var) = self.session.pool.get(var_id) {
                        if let Err(error) = self.probe_worker.write_variable(var, value) {
                            self.show_toast(ToastLevel::Error, error);
                        }
                    } else {
                        self.show_toast(
                            ToastLevel::Error,
                            tr!("变量已移除", "Variable was removed").to_owned(),
                        );
                    }
                }
                PluginAction::ReadRegisters {
                    request_id,
                    requests,
                } => {
                    if requests.is_empty() || self.session.connection != ConnectionState::Connected
                    {
                        self.register_data.mark_completed(request_id);
                        continue;
                    }
                    if let Err(error) = self.probe_worker.read_registers(request_id, requests) {
                        self.register_data.mark_completed(request_id);
                        self.show_toast(ToastLevel::Error, error);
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
                    if let Err(error) = self.require_write_access() {
                        self.show_toast(ToastLevel::Error, error);
                        continue;
                    }
                    if let Err(error) = self.probe_worker.write_register(request) {
                        self.show_toast(ToastLevel::Error, error);
                    }
                }
                PluginAction::RebuildSlots => {
                    rebuild_slots = true;
                }
                PluginAction::Debug {
                    request_id,
                    command,
                } => {
                    if self.session.connection.is_flashing() {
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
                    if let Err(error) = self.probe_worker.debug(request_id, command) {
                        self.debug_snapshot.last_handled_request_id = Some(request_id);
                        self.debug_snapshot.last_error = Some(error.clone());
                        self.show_toast(ToastLevel::Error, error);
                    }
                }
                PluginAction::Toast { level, message } => {
                    self.show_toast(level, message);
                }
            }
        }
        if rebuild_slots {
            if let ConnectionState::Flashing { rebuild_slots, .. } = &mut self.session.connection {
                *rebuild_slots = true;
            } else {
                self.rebuild_slots();
            }
        }
    }

    fn require_write_access(&self) -> Result<(), String> {
        match self.session.connection {
            ConnectionState::Connected => Ok(()),
            ConnectionState::Flashing { .. } => {
                Err(tr!("固件烧录期间不能写入", "Cannot write while flashing").to_owned())
            }
            _ => Err(tr!("请先连接目标设备", "Connect the target device first").to_owned()),
        }
    }

    pub(super) fn show_toast(&mut self, level: ToastLevel, message: String) {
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
