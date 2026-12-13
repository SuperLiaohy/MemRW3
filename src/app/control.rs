use super::MemRW3App;
use crate::model::ConnectionState;
use crate::ui::{ControlAction, ControlBarView, plugin::ToastLevel};
use eframe::egui::Ui;

impl MemRW3App {
    pub(super) fn show_controls(&mut self, ui: &mut Ui) {
        let session = &self.session;
        let agent = self.server.as_ref().map(|s| s.controller.status());
        let view = ControlBarView {
            agent: agent.as_ref(),
            probe: &session.probe,
            all_chips: &session.all_chips,
            recovery: self.service.recovery(),
            connected: self.service.phase().is_connected(),
            busy: self.service.phase().is_busy() || self.mcp_blocks_gui(),
            halted: self.debug_snapshot.target_state.is_halted(),
            running: session.acquisition.is_running(),
            acquisition_requested: session.acquisition.is_requested(),
            delay_us: session.acquisition.delay_us(),
            variable_count: session.pool.iter().count(),
            slot_count: session.slot_count,
            sampling_hz: session.sampling_hz,
        };
        for action in self.control_bar.show(ui, view) {
            self.handle_control_action(action);
        }
    }

    fn handle_control_action(&mut self, action: ControlAction) {
        if self.mcp_blocks_gui() && !matches!(action, ControlAction::Mcp | ControlAction::TakeOver)
        {
            return;
        }
        match action {
            ControlAction::Mcp => self.mcp.request_open(),
            ControlAction::TakeOver => self.take_over_mcp(),
            ControlAction::SetConnected(connected) => self.set_connected(connected),
            ControlAction::RefreshProbes => self.request_probe_list(),
            ControlAction::ApplyProbeSettings(settings) => {
                if *self.service.phase() == ConnectionState::Disconnected {
                    self.session.probe = settings;
                }
            }
            ControlAction::SetAcquisition(true) => self.start_acquisition(),
            ControlAction::SetAcquisition(false) => {
                if let Err(error) = self.stop_acquisition(None) {
                    self.show_toast(ToastLevel::Error, error);
                }
            }
            ControlAction::SetDelay(delay) => {
                if !self.session.acquisition.is_requested() && !self.service.phase().is_busy() {
                    self.session.acquisition.set_delay_us(delay);
                }
            }
            ControlAction::Reset => self.request_reset(),
            ControlAction::Flash(path) => {
                if let Err(error) = self.start_flash_firmware(path) {
                    self.show_toast(ToastLevel::Error, error);
                }
            }
            ControlAction::SaveConfig => self.save_config(),
            ControlAction::LoadConfig => self.load_config(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Acquisition;

    #[test]
    fn startup_requires_an_explicit_mcu_before_connecting() {
        let mut app = MemRW3App::new_for_test();
        assert!(app.session.probe.chip_name.is_empty());
        app.handle_control_action(ControlAction::SetConnected(true));
        assert_eq!(*app.service.phase(), ConnectionState::Disconnected);
        assert!(app.probe_worker.try_event().is_none());
    }

    #[test]
    fn stale_actions_cannot_reconfigure_or_disconnect_a_live_session() {
        let mut app = MemRW3App::new_for_test();
        let original = app.session.probe.clone();
        let mut settings = original.clone();
        settings.speed_khz = 500;
        app.service.set_for_test(ConnectionState::Connecting);
        app.handle_control_action(ControlAction::ApplyProbeSettings(settings.clone()));
        assert_eq!(app.session.probe, original);
        app.service.set_for_test(ConnectionState::Connected);
        app.handle_control_action(ControlAction::ApplyProbeSettings(settings));
        app.handle_control_action(ControlAction::SetConnected(true));
        assert_eq!(app.session.probe, original);
        assert_eq!(*app.service.phase(), ConnectionState::Connected);
    }

    #[test]
    fn delay_is_bounded_and_cannot_change_mid_stream() {
        let mut app = MemRW3App::new_for_test();
        app.handle_control_action(ControlAction::SetDelay(u64::MAX));
        app.session.acquisition.start(false);
        app.handle_control_action(ControlAction::SetDelay(1));
        assert_eq!(
            app.session.acquisition.delay_us(),
            Acquisition::MAX_DELAY_US
        );
    }
}
