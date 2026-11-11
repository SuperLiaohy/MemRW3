use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use serde::{Deserialize, Serialize};

use super::svd::{SvdTree, load_svd};
use crate::model::{RegisterData, RegisterReadRequest};
use crate::tr;
use crate::ui::plugin::PluginAction;

mod register;
mod render;
#[cfg(test)]
mod tests;

use register::*;
#[cfg(test)]
use render::peripheral_matches;
pub(crate) use render::render_svd_panel;

const DEFAULT_REGISTER_HZ: u32 = 5;
const MIN_REGISTER_HZ: u32 = 1;
const MAX_REGISTER_HZ: u32 = 30;
static NEXT_REGISTER_READ_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct SavedSvdRegister {
    peripheral_name: String,
    register_name: String,
    address: u64,
    enabled: bool,
    read_hz: u32,
}

struct SvdLoadTask {
    receiver: Receiver<Result<(PathBuf, SvdTree), String>>,
}

struct RegisterRuntime {
    read_id: u64,
    enabled: bool,
    read_hz: u32,
    last_request: Option<Instant>,
    last_sequence: u64,
    value: Option<Result<u64, String>>,
    write_text: String,
}

impl Default for RegisterRuntime {
    fn default() -> Self {
        Self {
            read_id: NEXT_REGISTER_READ_ID.fetch_add(1, Ordering::Relaxed),
            enabled: false,
            read_hz: DEFAULT_REGISTER_HZ,
            last_request: None,
            last_sequence: 0,
            value: None,
            write_text: String::new(),
        }
    }
}

#[derive(Default)]
pub struct SvdPanelState {
    path: Option<PathBuf>,
    tree: Option<SvdTree>,
    task: Option<SvdLoadTask>,
    error: Option<String>,
    search_input: String,
    active_search: String,
    generation: u64,
    collapse_generation: u64,
    registers: HashMap<(usize, usize), RegisterRuntime>,
    pending_settings: Vec<SavedSvdRegister>,
}

impl SvdPanelState {
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }

    pub fn load_path(&mut self, path: PathBuf) {
        if self.task.is_some() {
            return;
        }
        self.error = None;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = load_svd(&path)
                .map(|tree| (path, tree))
                .map_err(|error| format!("{error:#}"));
            let _ = sender.send(result);
        });
        self.task = Some(SvdLoadTask { receiver });
    }

    fn poll(&mut self) {
        let Some(task) = self.task.as_ref() else {
            return;
        };
        let result = match task.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(tr!(
                "SVD 解析线程意外结束",
                "The SVD parsing thread ended unexpectedly."
            )
            .to_owned()),
        };
        self.task = None;
        match result {
            Ok((path, tree)) => {
                self.registers = register_runtimes(&tree);
                let pending_settings = std::mem::take(&mut self.pending_settings);
                apply_saved_settings(&tree, &mut self.registers, &pending_settings);
                self.path = Some(path);
                self.tree = Some(tree);
                self.error = None;
                self.generation = self.generation.wrapping_add(1);
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn commit_search(&mut self) {
        self.active_search = self.search_input.trim().to_ascii_lowercase();
    }

    fn collapse_all(&mut self) {
        self.collapse_generation = self.collapse_generation.wrapping_add(1);
    }

    fn selected_register_count(&self) -> usize {
        self.registers
            .values()
            .filter(|runtime| runtime.enabled)
            .count()
    }

    pub fn update(
        &mut self,
        register_data: &RegisterData,
        connected: bool,
        hardware_busy: bool,
        egui_ctx: &egui::Context,
    ) -> Vec<PluginAction> {
        self.poll();
        if self.task.is_some() {
            egui_ctx.request_repaint_after(Duration::from_millis(50));
        }
        self.apply_results(register_data);
        if !connected || hardware_busy {
            return Vec::new();
        }

        let now = Instant::now();
        let mut requests = Vec::new();
        let mut next_repaint = None;
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        for (peripheral_index, peripheral) in tree.peripherals.iter().enumerate() {
            for (register_index, register) in peripheral.registers.iter().enumerate() {
                let Some(runtime) = self.registers.get_mut(&(peripheral_index, register_index))
                else {
                    continue;
                };
                if !runtime.enabled || !register_is_readable(register) {
                    continue;
                }
                let interval = register_interval(runtime.read_hz);
                let remaining = runtime
                    .last_request
                    .and_then(|last| interval.checked_sub(now.saturating_duration_since(last)));
                if remaining.is_none() {
                    let Ok(size_bytes) = register_size_bytes(register.size_bits) else {
                        runtime.value = Some(Err(tr!(
                            "仅支持 1–64 bit 寄存器",
                            "Only 1–64 bit registers are supported."
                        )
                        .to_owned()));
                        continue;
                    };
                    requests.push(RegisterReadRequest {
                        id: runtime.read_id,
                        address: register.address,
                        size_bytes,
                    });
                    runtime.last_request = Some(now);
                    next_repaint = min_duration(next_repaint, interval);
                } else if let Some(remaining) = remaining {
                    next_repaint = min_duration(next_repaint, remaining);
                }
            }
        }

        if let Some(delay) = next_repaint {
            egui_ctx.request_repaint_after(delay.max(Duration::from_millis(1)));
        }
        if requests.is_empty() {
            Vec::new()
        } else {
            // The follow-up repaint applies results written by the app after this update pass.
            egui_ctx.request_repaint();
            vec![PluginAction::ReadRegisters { requests }]
        }
    }

    pub fn reset_values(&mut self) {
        for runtime in self.registers.values_mut() {
            runtime.last_request = None;
            runtime.last_sequence = 0;
            runtime.value = None;
        }
    }

    pub fn saved_registers(&self) -> Vec<SavedSvdRegister> {
        let Some(tree) = &self.tree else {
            return self.pending_settings.clone();
        };
        tree.peripherals
            .iter()
            .enumerate()
            .flat_map(|(peripheral_index, peripheral)| {
                peripheral.registers.iter().enumerate().filter_map(
                    move |(register_index, register)| {
                        self.registers
                            .get(&(peripheral_index, register_index))
                            .map(|runtime| SavedSvdRegister {
                                peripheral_name: peripheral.name.clone(),
                                register_name: register.name.clone(),
                                address: register.address,
                                enabled: runtime.enabled,
                                read_hz: runtime.read_hz,
                            })
                    },
                )
            })
            .collect()
    }

    pub fn set_saved_registers(&mut self, settings: Vec<SavedSvdRegister>) {
        self.pending_settings = settings;
        if let Some(tree) = &self.tree {
            apply_saved_settings(tree, &mut self.registers, &self.pending_settings);
        }
    }

    fn apply_results(&mut self, register_data: &RegisterData) {
        for runtime in self.registers.values_mut() {
            let Some(result) = register_data.get(&runtime.read_id) else {
                continue;
            };
            if result.sequence > runtime.last_sequence {
                runtime.last_sequence = result.sequence;
                runtime.value = Some(result.value.clone());
            }
        }
    }
}
