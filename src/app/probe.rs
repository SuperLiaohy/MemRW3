use super::*;

use crate::model::RegisterReadResult;
use crate::probe::{ProbeCommand, ProbeEvent, WriteKind};
use crate::tr;
use crate::ui::plugin::ToastLevel;
use std::sync::atomic::Ordering;
use std::time::Duration;

impl MemRW3App {
    pub fn sync_connect(&mut self) {
        if self.connection_pending || self.is_flashing() {
            return;
        }
        let chip = self.session.config.probe_chip.clone();
        let protocol = self.session.config.probe_protocol;
        let speed = self.session.config.probe_speed_khz;
        let probe_selector = self.session.probe_selector.clone();
        let connected = self.session.connected;

        if connected {
            self.session
                .acquisition_requested
                .store(false, Ordering::Release);
            self.session.set_running(false);
            self.connection_pending = true;
            if let Err(error) = self.probe_worker.send(ProbeCommand::Disconnect) {
                self.connection_pending = false;
                self.show_plugin_toast(ToastLevel::Error, error);
            }
        } else {
            for var in self.session.config.pool.iter() {
                var.incoming.discard_all();
            }
            self.connection_pending = true;
            if let Err(error) = self.probe_worker.send(ProbeCommand::Connect {
                chip_name: chip,
                protocol,
                speed_khz: speed,
                selected_probe: probe_selector,
            }) {
                self.connection_pending = false;
                self.show_plugin_toast(ToastLevel::Error, error);
            }
        }
    }

    pub fn request_probe_list(&mut self) {
        self.probe_settings.mark_loading();
        if let Err(error) = self.probe_worker.send(ProbeCommand::ListProbes) {
            self.probe_settings.set_probes(Vec::new());
            self.show_plugin_toast(ToastLevel::Error, error);
        }
    }

    pub fn sync_reset(&mut self) {
        if let Err(error) = self.probe_worker.send(ProbeCommand::Reset) {
            self.show_plugin_toast(ToastLevel::Error, error);
        }
    }

    pub fn is_connection_pending(&self) -> bool {
        self.connection_pending
    }

    pub fn is_target_halted(&self) -> bool {
        self.debug_snapshot.target_state.is_halted()
    }

    pub(super) fn poll_probe_events(&mut self) {
        while let Ok(event) = self.probe_worker.event_receiver.try_recv() {
            match event {
                ProbeEvent::ProbesListed(probes) => {
                    self.probe_settings.set_probes(probes);
                }
                ProbeEvent::ConnectFinished {
                    connected,
                    chip_name,
                    speed_khz,
                    protocol,
                    selected_probe,
                    error,
                } => {
                    self.connection_pending = false;
                    self.session.connected = connected;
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
                    if connected {
                        self.toasts
                            .success(tr!("连接成功", "Connected"))
                            .duration(Some(Duration::from_secs(5)));
                        self.rebuild_slots();
                    } else {
                        self.session.set_running(false);
                        self.toasts
                            .error(
                                error.unwrap_or_else(|| {
                                    tr!("连接失败", "Connection failed").to_owned()
                                }),
                            )
                            .duration(Some(Duration::from_secs(5)))
                            .closable(true);
                    }
                }
                ProbeEvent::Disconnected => {
                    self.connection_pending = false;
                    self.session.connected = false;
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
                    self.flashing = false;
                    let file_name = self
                        .flashing_file_name
                        .take()
                        .unwrap_or_else(|| "firmware".to_owned());
                    for variable in self.session.config.pool.iter() {
                        variable.incoming.discard_all();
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
                    if self.rebuild_after_flash {
                        self.rebuild_after_flash = false;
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
                    let _ = request_id;
                    self.register_sequence = self.register_sequence.wrapping_add(1);
                    let sequence = self.register_sequence;
                    for (id, value) in results {
                        self.register_data
                            .insert(id, RegisterReadResult { sequence, value });
                    }
                }
                ProbeEvent::LinkLost(error) => {
                    self.session.set_running(false);
                    self.session.connected = false;
                    self.session.timer_was_started = false;
                    self.connection_pending = false;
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
                    if generation != self.variable_tree.program_generation() {
                        continue;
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
                    let generation_matches = self.sent_program_generation == 0
                        || snapshot.program_generation == self.sent_program_generation;
                    if generation_matches && snapshot.revision >= self.debug_snapshot.revision {
                        self.debug_snapshot = *snapshot;
                    }
                }
            }
        }
    }

    pub(super) fn sync_program_to_worker(&mut self) {
        let generation = self.variable_tree.program_generation();
        if generation == 0 || generation == self.sent_program_generation {
            return;
        }
        let command = match self.variable_tree.loaded_elf_path() {
            Some(path) => ProbeCommand::LoadProgram {
                path: path.into(),
                generation,
            },
            None => ProbeCommand::ClearProgram { generation },
        };
        if self.probe_worker.send(command).is_ok() {
            self.sent_program_generation = generation;
        }
    }
}
