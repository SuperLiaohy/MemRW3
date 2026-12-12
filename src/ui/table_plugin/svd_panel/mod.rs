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

#[cfg(test)]
use register::extract_field_value;
use register::*;
pub(crate) use render::render_svd_panel;
#[cfg(test)]
use render::{peripheral_matches, register_matches};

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

pub struct SvdPanelState {
    path: Option<PathBuf>,
    pending_load_path: Option<PathBuf>,
    tree: Option<SvdTree>,
    task: Option<SvdLoadTask>,
    error: Option<String>,
    search_input: String,
    active_search: String,
    generation: u64,
    collapse_generation: u64,
    registers: Vec<Vec<RegisterRuntime>>,
    active_registers: Vec<(usize, usize)>,
    pending_settings: Vec<SavedSvdRegister>,
    next_read_request_id: u64,
    in_flight_request_id: Option<u64>,
}

impl Default for SvdPanelState {
    fn default() -> Self {
        Self {
            path: None,
            pending_load_path: None,
            tree: None,
            task: None,
            error: None,
            search_input: String::new(),
            active_search: String::new(),
            generation: 0,
            collapse_generation: 0,
            registers: Vec::new(),
            active_registers: Vec::new(),
            pending_settings: Vec::new(),
            next_read_request_id: 1,
            in_flight_request_id: None,
        }
    }
}

impl SvdPanelState {
    pub fn has_tree(&self) -> bool {
        self.tree.is_some()
    }

    pub fn selected_count(&self) -> usize {
        self.selected_register_count()
    }

    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref().or(self.pending_load_path.as_deref())
    }

    /// Defer spawning the SVD loader thread until the next `update()` tick so
    /// throwaway plugin instances built during transactional config validation
    /// never leak background threads.
    pub fn queue_load_path(&mut self, path: PathBuf) {
        self.pending_load_path = Some(path);
    }

    pub fn load_path(&mut self, path: PathBuf) {
        if self.task.is_some() {
            return;
        }
        self.pending_load_path = None;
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

    pub fn clear_in_flight(&mut self) {
        self.in_flight_request_id = None;
    }

    fn alloc_read_request_id(&mut self) -> u64 {
        let id = self.next_read_request_id;
        self.next_read_request_id = self.next_read_request_id.wrapping_add(1).max(1);
        id
    }

    fn rebuild_active_registers(&mut self) {
        if let Some(tree) = &self.tree {
            self.active_registers = rebuild_active_registers(tree, &self.registers);
        } else {
            self.active_registers.clear();
        }
    }

    fn poll(&mut self) -> bool {
        let Some(task) = self.task.as_ref() else {
            return false;
        };
        let result = match task.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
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
                self.active_registers =
                    apply_saved_settings(&tree, &mut self.registers, &pending_settings);
                self.path = Some(path);
                self.tree = Some(tree);
                self.error = None;
                self.in_flight_request_id = None;
                self.generation = self.generation.wrapping_add(1);
                true
            }
            Err(error) => {
                self.pending_settings.clear();
                self.error = Some(error);
                false
            }
        }
    }

    fn commit_search(&mut self) {
        self.active_search = self.search_input.trim().to_ascii_lowercase();
    }

    fn collapse_all(&mut self) {
        self.collapse_generation = self.collapse_generation.wrapping_add(1);
    }

    fn selected_register_count(&self) -> usize {
        self.active_registers.len()
    }

    pub fn update(
        &mut self,
        register_data: &RegisterData,
        connected: bool,
        hardware_busy: bool,
        egui_ctx: &egui::Context,
    ) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        if self.task.is_none()
            && let Some(path) = self.pending_load_path.take()
        {
            self.load_path(path);
        }
        if self.poll() {
            actions.push(PluginAction::ClearRegisterCache);
        } else {
            self.apply_results(register_data);
        }
        if self.task.is_some() {
            egui_ctx.request_repaint_after(Duration::from_millis(50));
        }
        if let Some(in_flight) = self.in_flight_request_id
            && register_data.last_completed_request_id() == Some(in_flight)
        {
            self.in_flight_request_id = None;
        }
        if !connected || hardware_busy {
            self.in_flight_request_id = None;
            return actions;
        }
        if self.in_flight_request_id.is_some() {
            egui_ctx.request_repaint_after(Duration::from_millis(50));
            return actions;
        }

        let now = Instant::now();
        let mut requests = Vec::new();
        let mut next_repaint = None;
        let Some(tree) = &self.tree else {
            return actions;
        };
        for &(peripheral_index, register_index) in &self.active_registers {
            let Some(register) = tree
                .peripherals
                .get(peripheral_index)
                .and_then(|peripheral| peripheral.registers.get(register_index))
            else {
                continue;
            };
            let Some(runtime) = self
                .registers
                .get_mut(peripheral_index)
                .and_then(|regs| regs.get_mut(register_index))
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
                let Ok(width) = register_width(register.size_bits) else {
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
                    width,
                });
                runtime.last_request = Some(now);
                next_repaint = min_duration(next_repaint, interval);
            } else if let Some(remaining) = remaining {
                next_repaint = min_duration(next_repaint, remaining);
            }
        }

        if let Some(delay) = next_repaint {
            egui_ctx.request_repaint_after(delay.max(Duration::from_millis(1)));
        }
        if !requests.is_empty() {
            let request_id = self.alloc_read_request_id();
            self.in_flight_request_id = Some(request_id);
            // The follow-up repaint applies results written by the app after this update pass.
            egui_ctx.request_repaint();
            actions.push(PluginAction::ReadRegisters {
                request_id,
                requests,
            });
        }
        actions
    }

    pub fn reset_values(&mut self) {
        self.in_flight_request_id = None;
        for peripheral_runtimes in &mut self.registers {
            for runtime in peripheral_runtimes {
                runtime.last_request = None;
                // Keep `last_sequence` intact so stale entries in `RegisterData`
                // cannot resurrect before a newer probe read completes.
                runtime.value = None;
            }
        }
    }

    pub fn saved_registers(&self) -> Vec<SavedSvdRegister> {
        let Some(tree) = &self.tree else {
            return self.pending_settings.clone();
        };
        let mut saved = Vec::new();
        for (peripheral, peripheral_runtimes) in tree.peripherals.iter().zip(self.registers.iter())
        {
            for (register, runtime) in peripheral.registers.iter().zip(peripheral_runtimes.iter()) {
                if runtime.enabled || runtime.read_hz != DEFAULT_REGISTER_HZ {
                    saved.push(SavedSvdRegister {
                        peripheral_name: peripheral.name.clone(),
                        register_name: register.name.clone(),
                        address: register.address,
                        enabled: runtime.enabled,
                        read_hz: runtime.read_hz,
                    });
                }
            }
        }
        saved
    }

    pub fn set_saved_registers(&mut self, settings: Vec<SavedSvdRegister>) {
        self.pending_settings = settings;
        if let Some(tree) = &self.tree {
            self.active_registers =
                apply_saved_settings(tree, &mut self.registers, &self.pending_settings);
        }
    }

    fn apply_results(&mut self, register_data: &RegisterData) {
        for &(peripheral_index, register_index) in &self.active_registers {
            let Some(runtime) = self
                .registers
                .get_mut(peripheral_index)
                .and_then(|regs| regs.get_mut(register_index))
            else {
                continue;
            };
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
