use super::MemRW3App;
use crate::model::ConnectionState;

use super::program::ProgramLoad;
use crate::tr;
use crate::ui::plugin::{PluginAction, ToastLevel};
use std::time::Duration;

impl MemRW3App {
    fn reject_debug(&mut self, request_id: u64, message: String) {
        for plugin in &mut self.plugins {
            plugin.on_debug_rejected(request_id);
        }
        self.show_toast(ToastLevel::Error, message);
    }

    pub(super) fn handle_plugin_actions(&mut self, actions: Vec<PluginAction>) {
        let mut rebuild_slots = false;
        for action in actions {
            if self.mcp_blocks_gui()
                || self.session.connection == ConnectionState::StoppingAcquisition
            {
                match action {
                    PluginAction::Toast { level, message } => self.show_toast(level, message),
                    PluginAction::ClearRegisterCache => self.register_data.clear_results(),
                    PluginAction::ReadRegisters { request_id, .. } => {
                        self.register_data.mark_completed(request_id)
                    }
                    PluginAction::Debug { request_id, .. } => {
                        self.reject_debug(
                            request_id,
                            tr!(
                                "调试正在交接或停止",
                                "Debug control is being transferred or stopped"
                            )
                            .into(),
                        );
                    }
                    _ => {}
                }
                continue;
            }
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
                PluginAction::SetPeriodicRate { binding_id, hz } => {
                    rebuild_slots |= self.session.pool.set_periodic_rate(binding_id, hz);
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
                        self.reject_debug(request_id, message);
                    } else if let Err(error) = self.probe_worker.debug(request_id, command) {
                        self.reject_debug(request_id, error);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SamplingDemand, ScalarType};
    use crate::ui::plugin::VariableCandidate;

    #[test]
    fn table_rate_survives_chart_promotion_pause_and_removal() {
        let mut app = MemRW3App::new_for_test();
        let candidate = VariableCandidate {
            label: "speed".into(),
            name: "motor.speed".into(),
            address: 0x2000_0010,
            ext_type: ScalarType::Float,
            size: 4,
            children: vec![],
        };
        let table = app.plugins.iter().position(|p| p.id() == "table").unwrap();
        let chart = app.plugins.iter().position(|p| p.id() == "chart").unwrap();
        let demand = |app: &MemRW3App| app.session.pool.iter().next().unwrap().effective_demand();
        let rate = |hz| {
            Some(SamplingDemand::Periodic(
                std::num::NonZeroU32::new(hz).unwrap(),
            ))
        };

        app.plugins[table]
            .quick_add_scalar(candidate.clone(), &mut app.session.pool)
            .unwrap();
        app.handle_plugin_actions(vec![PluginAction::RebuildSlots]);
        assert_eq!(app.session.slot_count, 1);
        assert_eq!(demand(&app), rate(10));

        app.plugins[chart]
            .quick_add_scalar(candidate, &mut app.session.pool)
            .unwrap();
        app.handle_plugin_actions(vec![PluginAction::RebuildSlots]);
        assert_eq!(app.session.pool.iter().count(), 1);
        assert_eq!(demand(&app), Some(SamplingDemand::FullSpeed));
        let actions = app.plugins[table].on_enabled_changed(false);
        let PluginAction::SetVariableEnabled { binding_id, .. } = actions[0] else {
            panic!("expected table binding")
        };
        app.handle_plugin_actions(actions);
        app.handle_plugin_actions(vec![PluginAction::SetPeriodicRate {
            binding_id,
            hz: 25.try_into().unwrap(),
        }]);
        let actions = app.plugins[table].on_enabled_changed(true);
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), Some(SamplingDemand::FullSpeed));

        let actions = app.plugins[chart].on_enabled_changed(false);
        let PluginAction::SetVariableEnabled {
            binding_id: chart_id,
            ..
        } = actions[0]
        else {
            panic!("expected chart binding")
        };
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), rate(25));
        app.handle_plugin_actions(vec![PluginAction::SetPeriodicRate {
            binding_id,
            hz: 7.try_into().unwrap(),
        }]);
        assert_eq!(demand(&app), rate(7));
        let actions = app.plugins[chart].on_enabled_changed(true);
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), Some(SamplingDemand::FullSpeed));
        app.handle_plugin_actions(vec![PluginAction::RemoveVariable {
            binding_id: chart_id,
        }]);
        assert_eq!(demand(&app), rate(7));
        let actions = app.plugins[table].on_enabled_changed(false);
        app.handle_plugin_actions(actions);
        assert_eq!(app.session.slot_count, 0);
        assert_eq!(demand(&app), None);
    }

    #[test]
    fn local_debug_rejections_do_not_forge_worker_acknowledgements() {
        let mut app = MemRW3App::new_for_test();
        app.debug_snapshot.last_handled_request_id = Some(9);
        for state in [
            ConnectionState::StoppingAcquisition,
            ConnectionState::Flashing {
                file_name: "test".into(),
                rebuild_slots: false,
            },
        ] {
            app.session.connection = state;
            app.handle_plugin_actions(vec![PluginAction::Debug {
                request_id: 10,
                command: crate::model::DebugCommand::Halt,
            }]);
            assert_eq!(app.debug_snapshot.last_handled_request_id, Some(9));
            assert!(app.debug_snapshot.last_error.is_none());
        }
    }
}
