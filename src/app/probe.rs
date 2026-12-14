use super::MemRW3App;
use crate::model::ConnectionState;

use crate::probe::{ProbeEvent, WriteKind};
use crate::tr;
use crate::ui::plugin::ToastLevel;
use std::time::Duration;

impl MemRW3App {
    pub(super) fn set_connected(&mut self, connected: bool) {
        if self.mcp_blocks_gui()
            || !self.service.permits(&if connected {
                ConnectionState::Connecting
            } else {
                ConnectionState::Disconnecting
            })
        {
            return;
        }
        if connected && self.session.probe.chip_name.trim().is_empty() {
            self.show_toast(
                ToastLevel::Error,
                tr!(
                    "请先在探针设置中选择 MCU。",
                    "Select an MCU in Probe settings first."
                )
                .into(),
            );
            return;
        }
        let result = if connected {
            self.service.submit(ConnectionState::Connecting, |id| {
                self.probe_worker.connect(id, &self.session.probe)
            })
        } else {
            self.service.submit(ConnectionState::Disconnecting, |id| {
                self.probe_worker.disconnect(id)
            })
        };
        if let Err(error) = result {
            self.show_toast(ToastLevel::Error, error);
            return;
        }
        if connected {
            for var in self.session.pool.iter() {
                var.discard_stream();
            }
        } else {
            self.finish_acquisition();
        }
    }

    fn finish_connection(&mut self) {
        if let Some(transfer) = self.handoff.take() {
            transfer.disconnected();
        }
        self.target_memory = Default::default();
        if self.requests.has_pending_writes() {
            self.show_toast(
                ToastLevel::Error,
                tr!(
                    "连接中断，未确认的写入结果未知，请核对后再操作。",
                    "Connection lost. Pending writes have unknown results. Verify before retrying."
                )
                .into(),
            );
        }
        self.requests.clear();
        self.finish_acquisition();
        self.session.timer_was_started = false;
        self.clear_registers();

        self.updates.reset(&mut self.plugins);
        if let Some(server) = &self.server {
            server.controller.disconnected();
        }
    }

    pub(super) fn request_probe_list(&mut self) {
        if let Err(error) = self.probe_worker.list_probes() {
            self.control_bar.set_probes(Vec::new());
            self.show_toast(ToastLevel::Error, error);
        }
    }

    pub(super) fn request_reset(&mut self) {
        if !self.service.ready() || self.mcp_blocks_gui() {
            return;
        }
        if let Err(error) = self
            .service
            .submit(ConnectionState::Resetting, |id| self.probe_worker.reset(id))
        {
            self.show_toast(ToastLevel::Error, error);
        }
    }

    fn commit_stop(&mut self) {
        let Some(result) = self.service.finish_stop() else {
            return;
        };
        for variable in self.session.pool.iter() {
            variable.discard_stream();
            variable.clear_latest();
        }
        self.updates.reset(&mut self.plugins);
        self.clear_registers();
        let handoff = self.handoff.take();
        match result {
            Ok(digest) => {
                if let Some(transfer) = handoff {
                    transfer.complete(self.debug_snapshot.clone(), digest);
                }
            }
            Err(error) => self.show_toast(ToastLevel::Error, error),
        }
    }

    pub(super) fn poll_cleanup(&mut self) {
        let report = self.plugins.poll_cleanup();
        self.service.cleanup(report.pending, report.failed);
        self.handle_plugin_actions(report.actions);
        self.commit_stop();
    }

    pub(super) fn poll_probe_events(&mut self) {
        while let Some(event) = self.probe_worker.try_event() {
            self.handle_probe_event(event);
        }
        self.poll_cleanup();
    }

    pub(super) fn handle_probe_event(&mut self, event: ProbeEvent) {
        match event {
            ProbeEvent::ReturnCleanupFailed(epoch) => self.service.return_cleanup_failed(epoch),
            ProbeEvent::WorkerUnavailable => {
                self.service.worker_unavailable();
                self.finish_connection();
                self.show_toast(
                    ToastLevel::Error,
                    tr!(
                        "探针线程已退出，请重启应用。",
                        "Probe worker exited. Restart the application."
                    )
                    .into(),
                );
            }
            ProbeEvent::DebugCancelled(id) => self.plugins.reject(id),
            ProbeEvent::AcquisitionStarted(id, result) => {
                if !self.service.complete(id, ConnectionState::Starting) {
                    return;
                }
                match result {
                    Ok(()) => self.acquisition_started(),
                    Err(error) => {
                        self.finish_acquisition();
                        self.show_toast(ToastLevel::Error, error);
                    }
                }
            }
            ProbeEvent::AcquisitionStopped {
                id,
                revision,
                result,
            } => {
                self.service.acknowledge_stop(
                    id,
                    revision,
                    self.debug_snapshot.revision,
                    self.debug_snapshot.is_active(),
                    result,
                );
                self.commit_stop();
            }
            ProbeEvent::ImageChanged {
                generation,
                path,
                model,
            } => {
                if generation <= self.program.generation() {
                    return;
                }
                self.finish_acquisition();
                self.reset_sampling_data();
                self.session.slot_count = 0;
                let ram = &self.target_memory.ram;
                let mut missing = 0;
                for var in self.session.pool.iter_mut() {
                    let signal = model
                        .as_deref()
                        .and_then(|m| crate::automation::artifact::signal(m, &var.name, ram).ok());
                    let target = signal
                        .filter(|s| s.scalar_type == var.ext_type && s.size == var.size)
                        .map(|s| (s.address, s.scalar_type));
                    var.rebind(target);
                    if !var.is_resolved() {
                        missing += 1;
                    }
                }
                self.program.adopt(path, generation);
                self.variable_tree
                    .set_program(self.program.path(), *model.unwrap_or_default());
                if missing != 0 {
                    self.show_toast(
                        ToastLevel::Error,
                        tr!(
                            "已禁用无法安全追踪的变量，共 {} 项",
                            "Disabled {} unresolved or incompatible variables",
                            missing
                        ),
                    );
                }
            }
            ProbeEvent::ProbesListed(probes) => {
                self.control_bar.set_probes(probes);
            }
            ProbeEvent::ConnectFinished {
                id,
                settings,
                result,
            } => {
                if !self.service.connected(id, result.is_ok()) {
                    return;
                }
                self.target_memory = result.as_ref().ok().cloned().unwrap_or_default();
                let crate::model::ProbeSettings {
                    chip_name,
                    speed_khz,
                    protocol,
                    selected_probe,
                } = settings;
                let probe_label = selected_probe
                    .as_ref()
                    .map(|selector| selector.display_label());
                self.toasts
                    .info(format!(
                        "{}: chip:{chip_name},freq:{speed_khz},protocol:{protocol},id:{}",
                        tr!("连接配置", "Connection"),
                        probe_label.as_deref().unwrap_or("auto")
                    ))
                    .duration(Some(Duration::from_secs(5)))
                    .closable(true);
                if let Err(error) = result {
                    self.finish_acquisition();
                    self.toasts
                        .error(error)
                        .duration(Some(Duration::from_secs(5)))
                        .closable(true);
                } else {
                    self.toasts
                        .success(tr!("连接成功", "Connected"))
                        .duration(Some(Duration::from_secs(5)));
                    self.rebuild_slots();
                }
            }
            ProbeEvent::Disconnected(id) => {
                if !self.service.disconnected(id) {
                    return;
                }
                self.finish_connection();
                self.toasts
                    .info(tr!("已断开连接", "Disconnected"))
                    .duration(Some(Duration::from_secs(5)));
            }
            ProbeEvent::ResetFinished(id, result) => {
                if !self.service.complete(id, ConnectionState::Resetting) {
                    return;
                }
                match result {
                    Ok(()) => {
                        self.toasts
                            .success(tr!("目标已复位", "Target reset"))
                            .duration(Some(Duration::from_secs(2)));
                    }
                    Err(error) => {
                        self.toasts
                            .error(error)
                            .duration(Some(Duration::from_secs(5)));
                    }
                }
            }
            ProbeEvent::FlashFinished(id, result) => {
                let Some((file_name, rebuild_slots)) = self.service.flashed(id) else {
                    return;
                };
                // A read already in progress when sampling stopped may have
                // published one last value before the worker handled Flash.
                self.clear_registers();
                for variable in self.session.pool.iter() {
                    variable.discard_stream();
                    variable.clear_latest();
                }
                match result {
                    Ok(()) => {
                        self.toasts
                            .success(tr!(
                                "固件 {} 烧录并校验成功",
                                "Firmware {} flashed and verified",
                                file_name
                            ))
                            .duration(Some(Duration::from_secs(5)));
                    }
                    Err(error) => {
                        self.toasts
                            .error(error)
                            .duration(Some(Duration::from_secs(8)))
                            .closable(true);
                    }
                }
                if rebuild_slots {
                    self.rebuild_slots();
                }
            }
            ProbeEvent::WriteFinished {
                request_id,
                kind,
                result,
            } => {
                if !self.accept_write(request_id) {
                    return;
                }
                match (kind, result) {
                    (WriteKind::Variable, Ok(())) => {
                        self.toasts
                            .success(tr!("写入成功", "Write succeeded"))
                            .duration(Some(Duration::from_secs(2)));
                    }
                    (WriteKind::Register, Ok(())) => {
                        self.toasts
                            .success(tr!("寄存器写入成功", "Register write succeeded"))
                            .duration(Some(Duration::from_secs(2)));
                    }
                    (_, Err(error)) => {
                        self.toasts
                            .error(error)
                            .duration(Some(Duration::from_secs(3)));
                    }
                }
            }
            ProbeEvent::RegistersRead {
                request_id,
                results,
            } => {
                self.accept_registers(request_id, results);
            }
            ProbeEvent::LinkLost(epoch, error) => {
                if !self.service.lost(epoch) {
                    return;
                }
                self.finish_connection();
                self.toasts
                    .error(tr!(
                        "Probe 物理链路已断开：{}",
                        "Probe link lost: {}",
                        error
                    ))
                    .duration(Some(Duration::from_secs(8)))
                    .closable(true);
            }
            ProbeEvent::ProgramLoaded { generation, result } => {
                if generation != self.program.generation() {
                    return;
                }
                if let Err(error) = result {
                    self.toasts
                        .error(error)
                        .duration(Some(Duration::from_secs(8)))
                        .closable(true);
                }
            }
            ProbeEvent::DebugUpdated {
                request_id,
                snapshot,
            } => {
                let generation_matches = snapshot.program_generation == self.program.generation();
                if generation_matches && snapshot.revision >= self.debug_snapshot.revision {
                    if request_id.is_none()
                        && let Some(error) = &snapshot.last_error
                    {
                        self.show_toast(ToastLevel::Error, error.clone());
                    }
                    self.debug_snapshot = *snapshot;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::program::ProgramLoad;
    use crate::model::DebugSnapshot;

    fn snapshot_event(program_generation: u64, revision: u64) -> ProbeEvent {
        ProbeEvent::DebugUpdated {
            request_id: None,
            snapshot: Box::new(DebugSnapshot {
                program_generation,
                revision,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn halted_sampling_stops_immediately_and_waits_for_worker_before_restarting() {
        use crate::model::{HaltReason, TargetState};
        let mut app = MemRW3App::new_for_test();
        app.service.set_for_test(ConnectionState::Connected);
        app.debug_snapshot.target_state = TargetState::Halted {
            reason: HaltReason::HardwareBreakpoint,
        };
        app.start_acquisition();
        app.simulate_start_ack();
        assert!(app.session.acquisition.is_requested());
        assert!(!app.session.acquisition.is_running());
        let (id, _) = app.session.pool.intern_and_bind(
            &crate::model::VariableSpec {
                name: "trailing".into(),
                address: 0x2000_0000,
                scalar_type: crate::model::ScalarType::U32,
                size: 4,
            },
            true,
            crate::model::SamplingRequest::FULL_SPEED_STREAM,
        );
        app.session.sampling_hz = 99.0;
        app.stop_acquisition(None).unwrap();
        assert_eq!(*app.service.phase(), ConnectionState::StoppingAcquisition);
        app.session.acquisition.resume();
        app.start_acquisition();
        assert!(!app.session.acquisition.is_requested());
        assert_eq!(app.session.sampling_hz, 0.0);
        // Simulate a sample arriving between the stop request and its acknowledgement.
        app.session
            .pool
            .get(id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .push((7.0, [7; 8]));
        app.handle_probe_event(ProbeEvent::AcquisitionStopped {
            id: app.service.ticket(),
            revision: app.debug_snapshot.revision,
            result: Ok(None),
        });
        app.start_acquisition();
        app.simulate_start_ack();
        let mut samples = Vec::new();
        app.session
            .pool
            .get(id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .drain_into(&mut samples);
        assert!(samples.is_empty());
        assert!(app.session.acquisition.is_requested());
        assert!(!app.session.acquisition.is_running());
    }

    #[test]
    fn late_stop_connection_and_image_events_cannot_revive_a_lost_session() {
        let mut app = MemRW3App::new_for_test();
        app.service
            .set_for_test(ConnectionState::StoppingAcquisition);
        app.program.adopt("new.elf".into(), 8);
        app.handle_probe_event(ProbeEvent::LinkLost(0, "offline".into()));
        app.handle_probe_event(ProbeEvent::AcquisitionStopped {
            id: app.service.ticket(),
            revision: app.debug_snapshot.revision,
            result: Ok(None),
        });
        app.handle_probe_event(ProbeEvent::ConnectFinished {
            id: Default::default(),
            settings: Default::default(),
            result: Ok(Default::default()),
        });
        app.handle_probe_event(ProbeEvent::ImageChanged {
            generation: 7,
            path: "old.elf".into(),
            model: None,
        });
        assert_eq!(app.program.path(), "new.elf");
        assert_eq!(*app.service.phase(), ConnectionState::Disconnected);
        app.service.set_for_test(ConnectionState::Connecting);
        app.handle_probe_event(ProbeEvent::Disconnected(Default::default()));
        assert_eq!(*app.service.phase(), ConnectionState::Connecting);
    }

    #[test]
    fn failed_or_mismatched_stop_never_grants_the_handoff() {
        use crate::automation::{Controller, Target};
        for result in [Err("cleanup failed".to_owned()), Ok(None)] {
            let mut app = MemRW3App::new_for_test();
            app.service.set_for_test(ConnectionState::Connected);
            let c = Controller::new(
                Target {
                    chip: "test".into(),
                    memory: Default::default(),
                },
                app.session.acquisition.clone(),
                Default::default(),
                Box::new(|_, _| panic!("unauthorized")),
                Box::new(|| {}),
            );
            app.handoff = Some(c.prepare_control().unwrap());
            let id = app
                .service
                .submit(ConnectionState::StoppingAcquisition, Ok)
                .unwrap();
            let revision = u64::from(result.is_ok());
            app.handle_probe_event(ProbeEvent::AcquisitionStopped {
                id,
                revision,
                result,
            });
            assert!(app.service.recovery());
            assert_eq!(c.describe()["control"], false);
            assert!(app.handoff.is_none());
            app.start_acquisition();
            assert!(app.service.recovery());
        }
    }

    #[test]
    fn image_change_disables_missing_table_watches_and_retires_late_samples() {
        use crate::model::{SamplingRequest, ScalarType, VariableSpec};

        let mut app = MemRW3App::new_for_test();
        let (id, binding) = app.session.pool.intern_and_bind(
            &VariableSpec {
                name: "missing".into(),
                address: 0x2000_0100,
                scalar_type: ScalarType::I16,
                size: 2,
            },
            true,
            SamplingRequest::periodic_latest(10.try_into().unwrap()),
        );
        let old = app
            .session
            .pool
            .get(id)
            .unwrap()
            .latest_subscribers()
            .next()
            .unwrap()
            .1
            .clone();
        app.handle_probe_event(ProbeEvent::ImageChanged {
            generation: app.program.generation() + 1,
            path: "new.elf".into(),
            model: Some(Box::default()),
        });
        old.store([1; 8], std::time::Instant::now());
        let var = app.session.pool.get(id).unwrap();
        assert!(!var.is_resolved());
        assert!(var.effective_demand().is_none());
        assert!(var.latest(binding).unwrap().load().is_none());
    }

    #[test]
    fn flash_discards_unseen_table_samples_and_trailing_reads() {
        use crate::model::{SamplingRequest, ScalarType, VariableSpec};
        use std::time::Instant;

        let mut app = MemRW3App::new_for_test();
        // Only simulate the GUI state. The test worker has no probe session.
        app.service.set_for_test(ConnectionState::Connected);
        let (id, _) = app.session.pool.intern_and_bind(
            &VariableSpec {
                name: "counter".into(),
                address: 0x2000_0000,
                scalar_type: ScalarType::U32,
                size: 4,
            },
            true,
            SamplingRequest::periodic_latest(10.try_into().unwrap()),
        );
        let variable = app.session.pool.get(id).unwrap();
        let (_, mailbox) = variable.latest_subscribers().next().unwrap();
        let mailbox = mailbox.clone();
        mailbox.store([1; 8], Instant::now());
        assert!(app.start_flash_firmware("invalid.txt".into()).is_err());
        assert!(mailbox.load().is_some());
        app.start_flash_firmware("test.elf".into()).unwrap();
        assert!(mailbox.load().is_none());
        mailbox.store([1; 8], Instant::now());
        app.handle_probe_event(ProbeEvent::FlashFinished(app.service.ticket(), Ok(())));
        assert!(mailbox.load().is_none());
        mailbox.store([1; 8], Instant::now());
        assert!(mailbox.load().is_some());
    }

    #[test]
    fn ignores_old_programs_and_out_of_order_debug_snapshots() {
        let mut app = MemRW3App::new_for_test();
        app.program
            .load(
                &app.probe_worker,
                "",
                ProgramLoad::Restore(&mut app.session.pool),
            )
            .unwrap();
        let current = app.program.generation();
        app.handle_probe_event(snapshot_event(current, 5));
        app.handle_probe_event(snapshot_event(current - 1, 99));
        app.handle_probe_event(snapshot_event(current, 4));
        assert_eq!(app.debug_snapshot.program_generation, current);
        assert_eq!(app.debug_snapshot.revision, 5);
    }
}
