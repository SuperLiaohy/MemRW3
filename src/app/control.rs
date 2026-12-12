use super::MemRW3App;
use crate::model::ConnectionState;
use crate::ui::{ControlAction, ControlBarView, plugin::ToastLevel};
use eframe::egui::Ui;

impl MemRW3App {
    pub(super) fn show_controls(&mut self, ui: &mut Ui) {
        let session = &self.session;
        let view = ControlBarView {
            probe: &session.probe,
            all_chips: &session.all_chips,
            connected: session.connection.is_connected(),
            busy: session.connection.is_busy(),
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
        match action {
            ControlAction::SetConnected(connected) => self.set_connected(connected),
            ControlAction::RefreshProbes => self.request_probe_list(),
            ControlAction::ApplyProbeSettings(settings) => {
                if self.session.connection == ConnectionState::Disconnected {
                    self.session.probe = settings;
                }
            }
            ControlAction::SetAcquisition(running) => self.set_acquisition_running(running),
            ControlAction::SetDelay(delay) => {
                if !self.session.acquisition.is_running() {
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
    fn stale_actions_cannot_reconfigure_or_disconnect_a_live_session() {
        let mut app = MemRW3App::new_for_test();
        let original = app.session.probe.clone();
        let mut settings = original.clone();
        settings.speed_khz = 500;
        app.session.connection = ConnectionState::Connecting;
        app.handle_control_action(ControlAction::ApplyProbeSettings(settings.clone()));
        assert_eq!(app.session.probe, original);
        app.session.connection = ConnectionState::Connected;
        app.handle_control_action(ControlAction::ApplyProbeSettings(settings));
        app.handle_control_action(ControlAction::SetConnected(true));
        assert_eq!(app.session.probe, original);
        assert_eq!(app.session.connection, ConnectionState::Connected);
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
