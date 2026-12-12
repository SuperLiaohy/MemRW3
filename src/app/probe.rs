use super::MemRW3App;
use crate::model::ConnectionState;

use crate::probe::{ProbeEvent, WriteKind};
use crate::tr;
use crate::ui::plugin::ToastLevel;
use std::time::Duration;

impl MemRW3App {
    pub(super) fn set_connected(&mut self, connected: bool) {
        if connected == self.session.connection.is_connected() || self.session.connection.is_busy()
        {
            return;
        }
        let result = if connected {
            self.probe_worker.connect(&self.session.probe)
        } else {
            self.probe_worker.disconnect()
        };
        if let Err(error) = result {
            self.show_toast(ToastLevel::Error, error);
            return;
        }
        if connected {
            self.session.connection = ConnectionState::Connecting;
            for var in self.session.pool.iter() {
                var.discard_stream();
            }
        } else {
            self.session.connection = ConnectionState::Disconnecting;
            self.session.acquisition.stop();
        }
    }

    pub(super) fn request_probe_list(&mut self) {
        if let Err(error) = self.probe_worker.list_probes() {
            self.control_bar.set_probes(Vec::new());
            self.show_toast(ToastLevel::Error, error);
        }
    }

    pub(super) fn request_reset(&mut self) {
        if self.session.connection != ConnectionState::Connected {
            return;
        }
        if let Err(error) = self.probe_worker.reset() {
            self.show_toast(ToastLevel::Error, error);
        }
    }

    pub(super) fn poll_probe_events(&mut self) {
        while let Some(event) = self.probe_worker.try_event() {
            self.handle_probe_event(event);
        }
    }

    fn handle_probe_event(&mut self, event: ProbeEvent) {
        match event {
            ProbeEvent::ProbesListed(probes) => {
                self.control_bar.set_probes(probes);
            }
            ProbeEvent::ConnectFinished { settings, result } => {
                self.session.connection = if result.is_ok() {
                    ConnectionState::Connected
                } else {
                    ConnectionState::Disconnected
                };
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
                    self.session.acquisition.stop();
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
            ProbeEvent::Disconnected => {
                self.session.connection = ConnectionState::Disconnected;
                self.session.timer_was_started = false;
                self.toasts
                    .info(tr!("已断开连接", "Disconnected"))
                    .duration(Some(Duration::from_secs(5)));
            }
            ProbeEvent::ResetFinished(result) => match result {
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
            },
            ProbeEvent::FlashFinished(result) => {
                let Some((file_name, rebuild_slots)) = self.session.connection.finish_flash()
                else {
                    return;
                };
                // A read already in progress when sampling stopped may have
                // published one last value before the worker handled Flash.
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
                let _ = request_id;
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
                self.register_sequence = self.register_sequence.wrapping_add(1).max(1);
                let sequence = self.register_sequence;
                self.register_data
                    .record_batch(request_id, sequence, results);
            }
            ProbeEvent::LinkLost(error) => {
                self.session.acquisition.stop();
                self.session.connection = ConnectionState::Disconnected;
                self.session.timer_was_started = false;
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
                let _ = request_id;
                let generation_matches = snapshot.program_generation == self.program.generation();
                if generation_matches && snapshot.revision >= self.debug_snapshot.revision {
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
    fn flash_discards_unseen_table_samples_and_trailing_reads() {
        use crate::model::{SamplingRequest, ScalarType, VariableSpec};
        use std::time::Instant;

        let mut app = MemRW3App::new_for_test();
        // Only simulate the GUI state. The test worker has no probe session.
        app.session.connection = ConnectionState::Connected;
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
        app.handle_probe_event(ProbeEvent::FlashFinished(Ok(())));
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
