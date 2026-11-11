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
        if self.flashing {
            return Err(tr!("已有烧录任务正在执行", "A flash task is already running").to_owned());
        }

        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("firmware")
            .to_owned();
        self.session.set_running(false);
        self.session
            .acquisition_requested
            .store(false, Ordering::Release);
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
