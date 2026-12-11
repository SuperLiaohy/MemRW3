use super::*;

use crate::probe::{AcqSlot, ProbeCommand, ProbeSession, VarSlotMapping, WriteKind};
use crate::tr;
use std::sync::atomic::Ordering;
use std::time::Duration;

impl MemRW3App {
    pub fn reset_timer(&self) {
        let _ = self.probe_worker.send(ProbeCommand::ResetTimer);
    }

    pub(super) fn reset_plugin_data(&mut self) {
        for plugin in &mut self.plugins {
            plugin.reset_data();
        }
    }

    pub(super) fn reset_active_plugin_data(&mut self) {
        for plugin in &mut self.plugins {
            if !self.dock.is_plugin_paused(plugin.id()) {
                plugin.reset_data();
            }
        }
    }

    pub fn set_acquisition_running(&mut self, running: bool) {
        if !running {
            self.session
                .acquisition_requested
                .store(false, Ordering::Release);
            self.session.set_running(false);
            return;
        }
        if !self.session.connected || self.is_flashing() {
            return;
        }

        self.session
            .acquisition_requested
            .store(true, Ordering::Release);
        if self.debug_snapshot.target_state.is_halted() {
            return;
        }
        self.rebuild_slots();
        if !self.session.timer_was_started {
            for variable in self.session.config.pool.iter() {
                variable.incoming.discard_all();
                variable.latest.clear();
            }
            self.pending_stream_clear_vars.clear();
            self.reset_active_plugin_data();
            self.reset_timer();
            self.session.timer_was_started = true;
        } else if !self.pending_stream_clear_vars.is_empty() {
            for var_id in self.pending_stream_clear_vars.drain() {
                if let Some(variable) = self.session.config.pool.get(var_id) {
                    variable.incoming.discard_all();
                }
            }
        }
        self.session.set_running(true);
    }

    pub(super) fn clear_stream_buffers(&mut self, var_ids: &[usize]) {
        for &var_id in var_ids {
            if let Some(variable) = self.session.config.pool.get(var_id) {
                variable.incoming.discard_all();
            }
            if let Some(samples) = self.frame_data.get_mut(&var_id) {
                samples.clear();
            }
        }
        if !self.session.is_running() {
            self.pending_stream_clear_vars
                .extend(var_ids.iter().copied());
        }
    }

    pub(super) fn reset_acquisition_timer(&mut self) {
        for variable in self.session.config.pool.iter() {
            variable.incoming.discard_all();
        }
        for samples in self.frame_data.values_mut() {
            samples.clear();
        }
        self.reset_timer();
        if self.session.is_running() {
            self.toasts
                .success(tr!("采集计时器已归零", "Acquisition timer reset to 0s"))
                .duration(Some(Duration::from_secs(2)));
        } else {
            self.session.timer_was_started = false;
            self.pending_stream_clear_vars.clear();
            self.toasts
                .success(tr!(
                    "计时器已归零，下次开始采集将从 0s 计时",
                    "Timer reset; next start will begin at 0s"
                ))
                .duration(Some(Duration::from_secs(3)));
        }
    }

    pub(super) fn next_request_id(&mut self) -> u64 {
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        request_id
    }

    pub fn write_variable(&mut self, var_id: usize, value: u64) -> bool {
        let var = match self.session.config.pool.get(var_id) {
            Some(v) => v,
            None => return false,
        };
        let addr = var.address;
        let size = var.size;
        let request_id = self.next_request_id();
        self.probe_worker
            .send(ProbeCommand::WriteValue {
                request_id,
                address: addr,
                size,
                value,
                kind: WriteKind::Variable,
            })
            .is_ok()
    }

    pub fn rebuild_slots(&self) {
        let pool = &self.session.config.pool;
        let mut slot_map: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
        let mut slots: Vec<AcqSlot> = Vec::new();
        let mut mappings: Vec<VarSlotMapping> = Vec::new();

        for var in pool.iter() {
            if var.active_readers() == 0 {
                continue;
            }
            let addrs = ProbeSession::slot_addresses(var.address, var.size);
            let byte_offset = (var.address & 3) as usize;
            let mut slot_indices: Vec<usize> = Vec::with_capacity(addrs.len());
            for addr in addrs {
                let slot_index = if let Some(&index) = slot_map.get(&addr) {
                    index
                } else {
                    let index = slots.len();
                    slots.push(AcqSlot {
                        address: addr,
                        needed_for_latest: var.latest_readers() > 0,
                    });
                    slot_map.insert(addr, index);
                    index
                };
                if var.latest_readers() > 0 {
                    slots[slot_index].needed_for_latest = true;
                }
                slot_indices.push(slot_index);
            }
            mappings.push(VarSlotMapping {
                slot_indices,
                size: var.size,
                byte_offset,
                incoming: var.incoming.clone(),
                latest: var.latest.clone(),
                stream_enabled: var.stream_readers() > 0,
                latest_enabled: var.latest_readers() > 0,
            });
        }

        let slot_n = slots.len() as u64;
        if self
            .probe_worker
            .send(ProbeCommand::ConfigureSlots { slots, mappings })
            .is_ok()
        {
            self.session.slot_count.store(slot_n, Ordering::Relaxed);
        }
    }

    pub fn unbind_variable(&mut self, binding_id: crate::model::BindingId) {
        self.session.config.pool.unbind(binding_id);
    }

    #[cfg(test)]
    pub(super) fn new_for_test() -> Self {
        let session = crate::model::AppSession::default();
        let repaint_ctx = eframe::egui::Context::default();
        let system_theme_monitor = crate::ui::theme::SystemThemeMonitor::new(repaint_ctx.clone());
        let probe_worker = crate::probe::ProbeWorkerHandle::spawn(
            session.acquisition_requested.clone(),
            session.running.clone(),
            session.config.delay_us.clone(),
            session.acq_cycle_count.clone(),
            repaint_ctx,
        );
        Self {
            dock: crate::ui::dock::DockLayoutState::default(),
            session,
            probe_settings: crate::ui::ProbeSettingsModal::default(),
            variable_tree: crate::ui::variable_tree_panel::VariableTreePanel::new(
                crate::dwarf::model::DwarfModel::default(),
            ),
            plugins: Self::default_plugins(),
            probe_worker,
            toasts: egui_notify::Toasts::default(),
            frame_data: Default::default(),
            pending_stream_clear_vars: Default::default(),
            always_on_top: false,
            register_data: Default::default(),
            register_sequence: 0,
            system_theme_monitor,
            flashing: false,
            flashing_file_name: None,
            connection_pending: false,
            next_request_id: 1,
            rebuild_after_flash: false,
            debug_snapshot: Default::default(),
            sent_program_generation: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{ScalarType, VariableReadClass, VariableSpec};

    use super::MemRW3App;

    fn test_app() -> MemRW3App {
        MemRW3App::new_for_test()
    }

    #[test]
    fn clear_stream_buffers_discards_paused_and_trailing_samples_before_next_start() {
        let mut app = test_app();
        app.session.connected = true;
        app.session.timer_was_started = true;
        let (var_id, _binding) = app.session.config.pool.intern_and_bind(
            &VariableSpec {
                name: "sig".into(),
                address: 0x2000_0000,
                scalar_type: ScalarType::U32,
                size: 4,
            },
            true,
            VariableReadClass::Stream,
        );
        let var = app.session.config.pool.get(var_id).unwrap();
        var.incoming.push((1.0, [1; 8]));
        var.incoming.push((2.0, [2; 8]));

        // Clearing while paused discards existing buffered samples immediately.
        app.clear_stream_buffers(&[var_id]);
        let mut drained = Vec::new();
        app.session
            .config
            .pool
            .get(var_id)
            .unwrap()
            .incoming
            .drain_into(&mut drained);
        assert!(drained.is_empty());

        // Simulate a trailing in-flight SWD sample arriving after Clear while still paused.
        app.session
            .config
            .pool
            .get(var_id)
            .unwrap()
            .incoming
            .push((2.1, [9; 8]));

        // Starting acquisition flushes any trailing samples before running begins.
        app.set_acquisition_running(true);
        app.session
            .config
            .pool
            .get(var_id)
            .unwrap()
            .incoming
            .drain_into(&mut drained);
        assert!(drained.is_empty());
        assert!(app.session.is_running());
    }

    #[test]
    fn reset_acquisition_timer_disarms_timer_until_next_start_when_paused() {
        let mut app = test_app();
        app.session.connected = true;
        app.session.timer_was_started = true;
        let (var_id, _binding) = app.session.config.pool.intern_and_bind(
            &VariableSpec {
                name: "sig".into(),
                address: 0x2000_0000,
                scalar_type: ScalarType::U32,
                size: 4,
            },
            true,
            VariableReadClass::Stream,
        );
        app.session
            .config
            .pool
            .get(var_id)
            .unwrap()
            .incoming
            .push((5.0, [5; 8]));

        app.reset_acquisition_timer();
        assert!(!app.session.timer_was_started);

        let mut drained = Vec::new();
        app.session
            .config
            .pool
            .get(var_id)
            .unwrap()
            .incoming
            .drain_into(&mut drained);
        assert!(drained.is_empty());

        // Next start re-arms the timer from 0s.
        app.set_acquisition_running(true);
        assert!(app.session.timer_was_started);
    }
}
