use probe_rs::{Core, MemoryInterface, Session};
use std::path::Path;
use std::time::Instant;

use super::AcqPlan;
use crate::model::{
    ProbeDescriptor, ProbeSelector, ProbeSettings, RegisterReadRequest, RegisterWidth,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FirmwareImageKind {
    Elf,
    Hex,
    Bin,
    Uf2,
}

impl FirmwareImageKind {
    pub(super) fn from_path(path: &Path) -> Result<Self, String> {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| "无法识别固件格式：文件没有扩展名".to_owned())?;

        match extension.as_str() {
            "elf" | "axf" | "out" => Ok(Self::Elf),
            "hex" | "ihex" => Ok(Self::Hex),
            "bin" => Ok(Self::Bin),
            "uf2" => Ok(Self::Uf2),
            _ => Err(format!("不支持的固件格式: .{extension}")),
        }
    }
}

/// Worker-owned sampling state and scope-bound probe operations.
/// The live Session and Core stay on the worker's stack.
pub(super) struct ProbeSession {
    acq_plan: AcqPlan,
    pub timer: Instant,
}

impl Default for ProbeSession {
    fn default() -> Self {
        Self {
            acq_plan: AcqPlan::default(),
            timer: Instant::now(),
        }
    }
}

impl ProbeSession {
    pub fn list_probes() -> Vec<ProbeDescriptor> {
        probe_rs::probe::list::Lister::new()
            .list_all()
            .iter()
            .map(|info| ProbeDescriptor {
                selector: info.into(),
            })
            .collect()
    }

    pub fn set_acq_plan(&mut self, plan: AcqPlan) {
        self.acq_plan.replace(plan);
    }

    pub fn has_full_speed(&self) -> bool {
        self.acq_plan.has_full_speed()
    }

    pub fn next_periodic(&self) -> Option<Instant> {
        self.acq_plan.next_periodic()
    }

    pub fn has_latest_slots(&self) -> bool {
        self.acq_plan.has_latest_slots()
    }

    pub fn acquire_from_slots(&mut self, core: &mut Core<'_>) -> Result<bool, String> {
        self.acq_plan.acquire(core, &self.timer, true)
    }

    pub fn acquire_latest_from_slots(&mut self, core: &mut Core<'_>) -> Result<bool, String> {
        self.acq_plan.acquire(core, &self.timer, false)
    }

    pub fn connect(settings: &ProbeSettings) -> Result<Session, String> {
        let protocol = Some(settings.protocol.into());

        if let Some(target_selector) = &settings.selected_probe {
            let lister = probe_rs::probe::list::Lister::new();
            let probes = lister.list_all();
            if probes.is_empty() {
                return Err("连接失败: 未检测到任何调试器".to_owned());
            }
            let probe_info = probes
                .into_iter()
                .find(|probe| ProbeSelector::from(probe) == *target_selector)
                .ok_or_else(|| "连接失败: 找不到指定的调试器（可能已被拔出）".to_owned())?;
            let mut probe = probe_info
                .open()
                .map_err(|error| format!("打开调试器失败: {error}, 请多次尝试或检查连接"))?;
            if let Some(proto) = protocol {
                probe
                    .select_protocol(proto)
                    .map_err(|error| format!("协议设置失败: {error}"))?;
            }
            probe
                .set_speed(settings.speed_khz)
                .map_err(|error| format!("速率设置失败: {error}"))?;
            probe
                .attach(settings.chip_name.clone(), Default::default())
                .map_err(|error| format!("连接芯片失败: {error}"))
        } else {
            let config = probe_rs::SessionConfig {
                speed: Some(settings.speed_khz),
                protocol,
                ..Default::default()
            };
            Session::auto_attach(&settings.chip_name, config)
                .map_err(|error| format!("连接失败: {error}, 请多次尝试或检查连接"))
        }
    }

    pub fn flash_firmware(session: &mut Session, path: &Path) -> Result<(), String> {
        let image_kind = FirmwareImageKind::from_path(path)?;
        let format = match image_kind {
            FirmwareImageKind::Elf => probe_rs::flashing::Format::Elf(Default::default()),
            FirmwareImageKind::Hex => probe_rs::flashing::Format::Hex,
            FirmwareImageKind::Uf2 => probe_rs::flashing::Format::Uf2,
            FirmwareImageKind::Bin => {
                let base_address = session
                    .target()
                    .memory_map
                    .iter()
                    .filter_map(|region| region.as_nvm_region())
                    .find(|region| region.is_boot_memory() && !region.is_alias)
                    .or_else(|| {
                        session
                            .target()
                            .memory_map
                            .iter()
                            .filter_map(|region| region.as_nvm_region())
                            .find(|region| !region.is_alias)
                    })
                    .map(|region| region.range.start)
                    .ok_or_else(|| "目标芯片没有可用的 NVM 区域，无法确定 BIN 基址".to_owned())?;
                probe_rs::flashing::Format::Bin(probe_rs::flashing::BinOptions {
                    base_address: Some(base_address),
                    skip: 0,
                })
            }
        };

        let mut options = probe_rs::flashing::DownloadOptions::default();
        options.verify = true;
        probe_rs::flashing::download_file_with_options(session, path, format, options)
            .map_err(|error| format!("烧录失败: {error}"))?;

        session
            .core(0)
            .and_then(|mut core| core.reset())
            .map_err(|error| format!("固件已写入，但复位目标失败: {error}"))?;
        Ok(())
    }

    /// Perform a read-only core status request to verify that the physical link is alive.
    pub fn check_link(core: &mut Core<'_>) -> Result<(), String> {
        core.status()
            .map(|_| ())
            .map_err(|error| format!("Probe 链路检测失败: {error}"))
    }

    pub fn write_value(
        core: &mut Core<'_>,
        addr: u64,
        size: u32,
        value: u64,
    ) -> Result<(), probe_rs::Error> {
        match size {
            1 => core.write_word_8(addr, value as u8),
            2 => core.write_word_16(addr, value as u16),
            4 => core.write_word_32(addr, value as u32),
            8 => core.write_word_64(addr, value),
            _ => Err(probe_rs::Error::Other(format!("不支持 {size} 字节写入"))),
        }
    }

    /// Read a group of SVD registers while holding one probe core handle.
    /// Individual failures are returned without cancelling the remaining reads.
    pub fn read_registers(
        core: &mut Core<'_>,
        requests: &[RegisterReadRequest],
    ) -> Vec<(u64, Result<u64, String>)> {
        requests
            .iter()
            .map(|request| {
                let result = match request.width {
                    RegisterWidth::B1 => core.read_word_8(request.address).map(u64::from),
                    RegisterWidth::B2 => core.read_word_16(request.address).map(u64::from),
                    RegisterWidth::B4 => core.read_word_32(request.address).map(u64::from),
                    RegisterWidth::B8 => core.read_word_64(request.address),
                };
                (
                    request.id,
                    result.map_err(|error| format!("读取 0x{:08X} 失败: {error}", request.address)),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::FirmwareImageKind;
    use std::path::Path;

    #[test]
    fn detects_supported_firmware_formats_case_insensitively() {
        assert_eq!(
            FirmwareImageKind::from_path(Path::new("firmware.ELF")),
            Ok(FirmwareImageKind::Elf)
        );
        assert_eq!(
            FirmwareImageKind::from_path(Path::new("firmware.axf")),
            Ok(FirmwareImageKind::Elf)
        );
        assert_eq!(
            FirmwareImageKind::from_path(Path::new("firmware.hex")),
            Ok(FirmwareImageKind::Hex)
        );
        assert_eq!(
            FirmwareImageKind::from_path(Path::new("firmware.bin")),
            Ok(FirmwareImageKind::Bin)
        );
        assert_eq!(
            FirmwareImageKind::from_path(Path::new("firmware.uf2")),
            Ok(FirmwareImageKind::Uf2)
        );
        assert!(FirmwareImageKind::from_path(Path::new("firmware.txt")).is_err());
    }
}
