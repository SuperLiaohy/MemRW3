use super::*;

use crate::probe::{AcqSlot, ProbeCommand, ProbeSession, VarSlotMapping, WriteKind};
use std::sync::atomic::Ordering;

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
            }
            self.reset_active_plugin_data();
            self.reset_timer();
            self.session.timer_was_started = true;
        }
        self.session.set_running(true);
    }

    pub fn clear_all_buffers(&mut self) {
        self.session.timer_was_started = self.session.is_running();
        self.reset_plugin_data();
        self.reset_timer();
        for var in self.session.config.pool.iter() {
            var.incoming.discard_all();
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
            if var.active_readers == 0 {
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
                        needed_for_latest: var.latest_readers > 0,
                    });
                    slot_map.insert(addr, index);
                    index
                };
                if var.latest_readers > 0 {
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
                stream_enabled: var.stream_readers > 0,
                latest_enabled: var.latest_readers > 0,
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

    pub fn unbind_variable(
        &mut self,
        var_id: usize,
        was_enabled: bool,
        read_class: crate::model::VariableReadClass,
    ) {
        self.session
            .config
            .pool
            .unbind(var_id, was_enabled, read_class);
    }
}
