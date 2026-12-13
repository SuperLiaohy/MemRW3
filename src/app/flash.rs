use super::MemRW3App;
use crate::model::ConnectionState;

use crate::tr;

impl MemRW3App {
    pub(super) fn start_flash_firmware(&mut self, path: std::path::PathBuf) -> Result<(), String> {
        if self.service.phase().is_flashing() {
            return Err(tr!("已有烧录任务正在执行", "A flash task is already running").to_owned());
        }
        if *self.service.phase() != ConnectionState::Connected {
            return Err(tr!("请先连接目标设备", "Connect the target device first").to_owned());
        }
        if self.session.acquisition.is_requested() {
            return Err(tr!(
                "烧录固件前请先停止采集",
                "Stop acquisition before flashing firmware"
            )
            .to_owned());
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("firmware")
            .to_owned();
        self.service.submit(
            ConnectionState::Flashing {
                file_name,
                rebuild_slots: false,
            },
            |id| self.probe_worker.flash(id, path),
        )?;
        self.reset_sampling_data();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{ConnectionState, MemRW3App};

    #[test]
    fn invalid_format_or_disconnection_does_not_reset_data() {
        let mut app = MemRW3App::new_for_test();
        app.session.timer_was_started = true;
        app.service.set_for_test(ConnectionState::Connected);
        assert!(app.start_flash_firmware("firmware.txt".into()).is_err());
        assert_eq!(*app.service.phase(), ConnectionState::Connected);
        assert!(app.session.timer_was_started);
        app.service.set_for_test(ConnectionState::Disconnecting);
        assert!(app.start_flash_firmware("firmware.elf".into()).is_err());
        assert_eq!(*app.service.phase(), ConnectionState::Disconnecting);
        assert!(app.session.timer_was_started);
    }

    #[test]
    fn start_flash_firmware_rejects_active_acquisition_without_mutating_running() {
        let mut app = MemRW3App::new_for_test();
        app.service.set_for_test(ConnectionState::Connected);
        app.session.acquisition.start(false);

        let err = app.start_flash_firmware(PathBuf::from("firmware.elf"));
        assert!(err.is_err());
        assert!(app.session.acquisition.is_running());
        assert!(app.session.acquisition.is_requested());
        assert_eq!(*app.service.phase(), ConnectionState::Connected);

        // Also reject when acquisition_requested is still active (e.g. halted in Debug).
        app.session.acquisition.suspend();
        let err = app.start_flash_firmware(PathBuf::from("firmware.elf"));
        assert!(err.is_err());
        assert!(app.session.acquisition.is_requested());
        assert_eq!(*app.service.phase(), ConnectionState::Connected);
    }
}
