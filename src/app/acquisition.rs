use super::MemRW3App;
use crate::model::ConnectionState;

use crate::tr;
use crate::ui::plugin::ToastLevel;
use std::time::Duration;

impl MemRW3App {
    pub(super) fn reset_sampling_data(&mut self) {
        self.session.timer_was_started = false;
        self.frame_data.clear();
        self.pending_stream_clear_vars.clear();
        self.register_data.clear_results();
        for variable in self.session.pool.iter() {
            variable.discard_stream();
            variable.clear_latest();
        }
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

    /// Finish local resources even if the worker already stopped the atomic
    /// stream on link loss. Keep the last displayed data until a new epoch.
    pub(super) fn finish_acquisition(&mut self) {
        self.session.acquisition.stop();
        self.session.reset_sampling_rate();
        let actions = self
            .plugins
            .iter_mut()
            .flat_map(|plugin| plugin.on_acquisition_stopped())
            .collect();
        self.handle_plugin_actions(actions);
    }

    pub(super) fn stop_acquisition(
        &mut self,
        transfer: Option<crate::automation::Handoff>,
    ) -> Result<(), String> {
        if transfer.is_none() && self.mcp_blocks_gui() {
            return Err(tr!("控制权已移交", "Agent has control").into());
        }
        self.service
            .submit(ConnectionState::StoppingAcquisition, |id| {
                self.probe_worker.stop_acquisition(id, transfer.as_ref())
            })?;
        self.handoff = transfer;
        self.finish_acquisition();
        Ok(())
    }

    pub(super) fn start_acquisition(&mut self) {
        if !self.service.ready() || self.session.acquisition.is_requested() || self.mcp_blocks_gui()
        {
            return;
        }
        let reset_timer = !self.session.timer_was_started;
        // Clear old deliveries before the sole producer can publish a new frame.
        for variable in self.session.pool.iter() {
            variable.discard_stream();
            variable.clear_latest();
        }
        self.pending_stream_clear_vars.clear();
        match self.service.submit(ConnectionState::Starting, |id| {
            self.probe_worker
                .start_acquisition(id, &self.session.pool, reset_timer)
        }) {
            Ok(count) => self.session.slot_count = count,
            Err(error) => self.show_toast(ToastLevel::Error, error),
        }
    }

    pub(super) fn acquisition_started(&mut self) {
        if !self.session.timer_was_started {
            self.reset_active_plugin_data();
            self.session.timer_was_started = true;
        }
        self.session.reset_sampling_rate();
    }

    #[cfg(test)]
    pub(super) fn simulate_start_ack(&mut self) {
        assert_eq!(*self.service.phase(), ConnectionState::Starting);
        self.session
            .acquisition
            .start(self.debug_snapshot.target_state.is_halted());
        self.handle_probe_event(crate::probe::ProbeEvent::AcquisitionStarted(
            self.service.ticket(),
            Ok(()),
        ));
    }

    pub(super) fn clear_stream_buffers(&mut self, var_ids: &[usize]) {
        for &var_id in var_ids {
            if let Some(variable) = self.session.pool.get(var_id) {
                variable.discard_stream();
            }
            if let Some(samples) = self.frame_data.get_mut(&var_id) {
                samples.clear();
            }
        }
        if !self.session.acquisition.is_running() {
            self.pending_stream_clear_vars
                .extend(var_ids.iter().copied());
        }
    }

    pub(super) fn reset_acquisition_timer(&mut self) {
        if let Err(error) = self.probe_worker.reset_timer() {
            self.show_toast(ToastLevel::Error, error);
            return;
        }
        for variable in self.session.pool.iter() {
            variable.discard_stream();
        }
        for samples in self.frame_data.values_mut() {
            samples.clear();
        }
        if self.session.acquisition.is_requested() {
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

    pub(super) fn rebuild_slots(&mut self) -> bool {
        match self.probe_worker.configure_sampling(&self.session.pool) {
            Ok(count) => {
                self.session.slot_count = count;
                true
            }
            Err(error) => {
                self.show_toast(ToastLevel::Error, error);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{SamplingRequest, ScalarType, VariableSpec};

    use super::{ConnectionState, MemRW3App};

    fn test_app() -> MemRW3App {
        MemRW3App::new_for_test()
    }

    #[test]
    fn clear_stream_buffers_discards_paused_and_trailing_samples_before_next_start() {
        let mut app = test_app();
        app.service.set_for_test(ConnectionState::Connected);
        app.session.timer_was_started = true;
        let (var_id, _binding) = app.session.pool.intern_and_bind(
            &VariableSpec {
                name: "sig".into(),
                address: 0x2000_0000,
                scalar_type: ScalarType::U32,
                size: 4,
            },
            true,
            SamplingRequest::FULL_SPEED_STREAM,
        );
        let var = app.session.pool.get(var_id).unwrap();
        var.stream_buffer().unwrap().push((1.0, [1; 8]));
        var.stream_buffer().unwrap().push((2.0, [2; 8]));

        // Clearing while paused discards existing buffered samples immediately.
        app.clear_stream_buffers(&[var_id]);
        let mut drained = Vec::new();
        app.session
            .pool
            .get(var_id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .drain_into(&mut drained);
        assert!(drained.is_empty());

        // Simulate a trailing in-flight SWD sample arriving after Clear while still paused.
        app.session
            .pool
            .get(var_id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .push((2.1, [9; 8]));

        // Starting acquisition flushes any trailing samples before running begins.
        app.start_acquisition();
        app.simulate_start_ack();
        app.session
            .pool
            .get(var_id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .drain_into(&mut drained);
        assert!(drained.is_empty());
        assert!(app.session.acquisition.is_running());
    }

    #[test]
    fn reset_acquisition_timer_disarms_timer_until_next_start_when_paused() {
        let mut app = test_app();
        app.service.set_for_test(ConnectionState::Connected);
        app.session.timer_was_started = true;
        let (var_id, _binding) = app.session.pool.intern_and_bind(
            &VariableSpec {
                name: "sig".into(),
                address: 0x2000_0000,
                scalar_type: ScalarType::U32,
                size: 4,
            },
            true,
            SamplingRequest::FULL_SPEED_STREAM,
        );
        app.session
            .pool
            .get(var_id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .push((5.0, [5; 8]));

        app.reset_acquisition_timer();
        assert!(!app.session.timer_was_started);

        let mut drained = Vec::new();
        app.session
            .pool
            .get(var_id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .drain_into(&mut drained);
        assert!(drained.is_empty());

        // Next start re-arms the timer from 0s.
        app.start_acquisition();
        app.simulate_start_ack();
        assert!(app.session.timer_was_started);
    }
}
