use super::*;

use crate::probe::ProbeCommand;
use crate::tr;
use std::sync::atomic::Ordering;

impl MemRW3App {
    pub fn is_flashing(&self) -> bool {
        self.flashing
    }

    pub fn start_flash_firmware(&mut self, path: std::path::PathBuf) -> Result<(), String> {
        if !self.session.connected {
            return Err(tr!("请先连接目标设备", "Connect the target device first").to_owned());
        }
        if self.session.is_running() || self.session.acquisition_requested.load(Ordering::Acquire) {
            return Err(tr!(
                "烧录固件前请先暂停采集",
                "Pause acquisition before flashing firmware"
            )
            .to_owned());
        }
        if self.flashing {
            return Err(tr!("已有烧录任务正在执行", "A flash task is already running").to_owned());
        }

        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("firmware")
            .to_owned();
        self.session.timer_was_started = false;
        self.reset_plugin_data();
        for variable in self.session.config.pool.iter() {
            variable.incoming.discard_all();
        }

        self.probe_worker.send(ProbeCommand::Flash { path })?;
        self.flashing = true;
        self.flashing_file_name = Some(file_name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;

    use super::MemRW3App;

    #[test]
    fn start_flash_firmware_rejects_active_acquisition_without_mutating_running() {
        let mut app = MemRW3App::new_for_test();
        app.session.connected = true;
        app.session.set_running(true);
        app.session
            .acquisition_requested
            .store(true, Ordering::Release);

        let err = app.start_flash_firmware(PathBuf::from("firmware.elf"));
        assert!(err.is_err());
        assert!(app.session.is_running());
        assert!(app.session.acquisition_requested.load(Ordering::Acquire));
        assert!(!app.is_flashing());

        // Also reject when acquisition_requested is still active (e.g. halted in Debug).
        app.session.set_running(false);
        let err = app.start_flash_firmware(PathBuf::from("firmware.elf"));
        assert!(err.is_err());
        assert!(app.session.acquisition_requested.load(Ordering::Acquire));
        assert!(!app.is_flashing());
    }
}
