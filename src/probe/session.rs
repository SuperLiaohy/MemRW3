use probe_rs::{Core, MemoryInterface, Session};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::model::{
    LatestValue, ProbeDescriptor, ProbeSelector, RegisterReadRequest, RegisterWidth, RingBuffer,
    WireProtocol,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FirmwareImageKind {
    Elf,
    Hex,
    Bin,
    Uf2,
}

impl FirmwareImageKind {
    pub(crate) fn from_path(path: &Path) -> Result<Self, String> {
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

/// A single 32-bit aligned probe read slot.
/// Deduplicated: multiple variables may share the same address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcqSlot {
    pub address: u64,
    pub needed_for_latest: bool,
}

/// Maps one PooledVariable to its set of AcqSlots.
pub struct VarSlotMapping {
    pub slot_indices: Vec<usize>,
    pub size: u32,
    /// Byte offset of the variable's address within the first 32-bit slot.
    pub byte_offset: usize,
    pub incoming: Arc<RingBuffer<(f64, [u8; 8])>>,
    pub latest: Arc<LatestValue>,
    pub stream_enabled: bool,
    pub latest_enabled: bool,
}

/// Validated acquisition schedule pairing deduplicated 32-bit read slots with
/// per-variable assembly mappings.
#[derive(Default)]
pub struct AcqPlan {
    slots: Vec<AcqSlot>,
    slot_values: Vec<[u8; 4]>,
    var_mappings: Vec<VarSlotMapping>,
    has_latest_slots: bool,
}

impl AcqPlan {
    pub fn new(slots: Vec<AcqSlot>, var_mappings: Vec<VarSlotMapping>) -> Result<Self, String> {
        for mapping in &var_mappings {
            if mapping.byte_offset > 3 {
                return Err(format!("非法采集字节偏移: {}", mapping.byte_offset));
            }
            for &slot_index in &mapping.slot_indices {
                let Some(slot) = slots.get(slot_index) else {
                    return Err(format!(
                        "采集槽位索引 {slot_index} 越界（共 {} 个槽位）",
                        slots.len()
                    ));
                };
                if mapping.latest_enabled && !slot.needed_for_latest {
                    return Err(format!(
                        "Latest 映射引用的槽位 {slot_index} 未标记 needed_for_latest"
                    ));
                }
            }
        }
        let has_latest_slots = slots.iter().any(|slot| slot.needed_for_latest);
        let slot_values = vec![[0; 4]; slots.len()];
        Ok(Self {
            slots,
            slot_values,
            var_mappings,
            has_latest_slots,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn has_latest_slots(&self) -> bool {
        self.has_latest_slots
    }

    /// Two-phase acquisition using a live borrowed `Core`:
    /// 1. Read all required 32-bit slots into the reusable `slot_values` array.
    /// 2. Assemble per-variable values from slots and push to stream / latest sinks.
    ///
    /// Returns `Ok(true)` only when at least one probe read actually succeeded,
    /// and `Ok(false)` when no probe I/O was needed (e.g. halted target with
    /// stream-only slots).
    pub fn acquire(
        &mut self,
        core: &mut Core<'_>,
        timer: &Instant,
        publish_stream: bool,
    ) -> Result<bool, String> {
        if self.slots.is_empty() || (!publish_stream && !self.has_latest_slots) {
            return Ok(false);
        }
        let ts = timer.elapsed().as_secs_f64();
        let mut performed_read = false;
        for (index, slot) in self.slots.iter().enumerate() {
            if !publish_stream && !slot.needed_for_latest {
                continue;
            }
            match core.read_word_32(slot.address) {
                Ok(value) => {
                    self.slot_values[index] = value.to_le_bytes();
                    performed_read = true;
                }
                Err(error) => {
                    return Err(format!("读取 {:#010x} 失败: {error}", slot.address));
                }
            }
        }
        if !performed_read {
            return Ok(false);
        }

        for mapping in &self.var_mappings {
            if !(mapping.latest_enabled || (publish_stream && mapping.stream_enabled)) {
                continue;
            }
            let mut val = [0u8; 8];
            let mut pos: usize = 0;
            let size = (mapping.size as usize).min(8);
            for (i, &slot_index) in mapping.slot_indices.iter().enumerate() {
                let sv = &self.slot_values[slot_index];
                if i == 0 {
                    let start = mapping.byte_offset.min(3);
                    let copy_len = (4 - start).min(size - pos);
                    val[pos..pos + copy_len].copy_from_slice(&sv[start..start + copy_len]);
                    pos += copy_len;
                } else {
                    let copy_len = 4.min(size - pos);
                    val[pos..pos + copy_len].copy_from_slice(&sv[..copy_len]);
                    pos += copy_len;
                }
                if pos >= size {
                    break;
                }
            }
            if publish_stream && mapping.stream_enabled {
                let _ = mapping.incoming.push((ts, val));
            }
            if mapping.latest_enabled {
                mapping.latest.store(val);
            }
        }
        Ok(true)
    }
}

/// Probe connection settings, acquisition schedule, and stateless hardware
/// primitives owned by `ProbeWorker` on its dedicated thread.
///
/// The active `probe_rs::Session` and its borrowed `Core<'_>` live on the
/// worker loop's call stack instead of inside a self-referential struct, so
/// this module contains zero `unsafe` code.
pub struct ProbeSession {
    pub chip_name: String,
    pub protocol: WireProtocol,
    pub speed_khz: u32,
    pub selected_probe: Option<ProbeSelector>,
    acq_plan: AcqPlan,
    pub timer: Instant,
}

impl Default for ProbeSession {
    fn default() -> Self {
        Self {
            chip_name: "STM32F407VG".into(),
            protocol: WireProtocol::Swd,
            speed_khz: 10000,
            selected_probe: None,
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
        self.acq_plan = plan;
    }

    pub fn slots_empty(&self) -> bool {
        self.acq_plan.is_empty()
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

    pub fn connect(&self) -> Result<Session, String> {
        let protocol = Some(self.protocol.into());

        if let Some(target_selector) = &self.selected_probe {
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
                .set_speed(self.speed_khz)
                .map_err(|error| format!("速率设置失败: {error}"))?;
            probe
                .attach(self.chip_name.clone(), Default::default())
                .map_err(|error| format!("连接芯片失败: {error}"))
        } else {
            let config = probe_rs::SessionConfig {
                speed: Some(self.speed_khz),
                protocol,
                ..Default::default()
            };
            Session::auto_attach(&self.chip_name, config)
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

    /// Calculate the set of 32-bit aligned addresses covering `[address, address + size)`.
    /// Size is capped at 8 bytes (the maximum pooled scalar width).
    pub fn slot_addresses(address: u64, size: u32) -> Vec<u64> {
        let clamped_size = u64::from(size.min(8));
        if clamped_size == 0 {
            return Vec::new();
        }
        let end = address.saturating_add(clamped_size);
        let mut addrs = Vec::new();
        let mut current = address & !3;
        while current < end {
            addrs.push(current);
            match current.checked_add(4) {
                Some(next) => current = next,
                None => break,
            }
        }
        addrs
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
    use std::path::Path;
    use std::sync::Arc;

    use crate::model::{LatestValue, RingBuffer};

    use super::{AcqPlan, AcqSlot, FirmwareImageKind, ProbeSession, VarSlotMapping};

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

    #[test]
    fn slot_addresses_handles_zero_size_and_high_addresses_without_wrapping() {
        assert!(ProbeSession::slot_addresses(0x2000_0001, 0).is_empty());
        assert_eq!(
            ProbeSession::slot_addresses(0x2000_0003, 4),
            vec![0x2000_0000, 0x2000_0004]
        );
        assert_eq!(
            ProbeSession::slot_addresses(u64::MAX - 2, 4),
            vec![u64::MAX - 3]
        );
    }

    #[test]
    fn acq_plan_validates_slot_indices_and_latest_flags() {
        let valid_mapping = || VarSlotMapping {
            slot_indices: vec![0],
            size: 4,
            byte_offset: 0,
            incoming: Arc::new(RingBuffer::new()),
            latest: Arc::new(LatestValue::default()),
            stream_enabled: true,
            latest_enabled: true,
        };

        assert!(AcqPlan::new(Vec::new(), vec![valid_mapping()]).is_err());
        assert!(
            AcqPlan::new(
                vec![AcqSlot {
                    address: 0x2000_0000,
                    needed_for_latest: false,
                }],
                vec![valid_mapping()],
            )
            .is_err()
        );
        let plan = AcqPlan::new(
            vec![AcqSlot {
                address: 0x2000_0000,
                needed_for_latest: true,
            }],
            vec![valid_mapping()],
        )
        .expect("valid acquisition plan");
        assert!(plan.has_latest_slots());
        assert!(!plan.is_empty());
    }
}
