use super::*;

use super::source_step::*;

pub(super) struct ProgramCode {
    pub(super) instruction_set: InstructionSet,
    pub(super) little_endian: bool,
    pub(super) sections: Vec<CodeSection>,
}

pub(super) struct CodeSection {
    address: u64,
    bytes: Vec<u8>,
}

impl ProgramCode {
    pub(super) fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| format!("读取 ELF 失败: {error}"))?;
        let object = object::File::parse(bytes.as_slice())
            .map_err(|error| format!("解析 ELF 代码段失败: {error}"))?;
        let instruction_set = match object.architecture() {
            object::Architecture::Arm => InstructionSet::Thumb2,
            object::Architecture::Aarch64 | object::Architecture::Aarch64_Ilp32 => {
                InstructionSet::A64
            }
            object::Architecture::Riscv32 => InstructionSet::RV32C,
            other => return Err(format!("暂不支持 {other:?} ELF 的离线反汇编")),
        };
        let sections = object
            .sections()
            .filter(|section| section.kind() == object::SectionKind::Text && section.size() > 0)
            .filter_map(|section| {
                section.data().ok().map(|data| CodeSection {
                    address: section.address(),
                    bytes: data.to_vec(),
                })
            })
            .collect::<Vec<_>>();
        if sections.is_empty() {
            return Err("ELF 中没有可反汇编的代码段".to_owned());
        }
        Ok(Self {
            instruction_set,
            little_endian: object.endianness() == object::Endianness::Little,
            sections,
        })
    }

    pub(super) fn disassemble(
        &self,
        around: Option<u64>,
        debug_info: Option<&DebugInfo>,
    ) -> Result<Vec<InstructionView>, String> {
        let normalized = around.map(normalize_code_address);
        let section = normalized
            .and_then(|address| {
                self.sections.iter().find(|section| {
                    address >= section.address
                        && address < section.address.saturating_add(section.bytes.len() as u64)
                })
            })
            .or_else(|| self.sections.first())
            .ok_or_else(|| "ELF 中没有可反汇编的代码段".to_owned())?;
        let alignment = u64::from(self.instruction_set.get_minimum_instruction_size());
        let requested_start = normalized
            .unwrap_or(section.address)
            .saturating_sub(64)
            .max(section.address);
        let start = requested_start & !(alignment.saturating_sub(1));
        let offset = usize::try_from(start.saturating_sub(section.address))
            .unwrap_or_default()
            .min(section.bytes.len());
        let end = offset.saturating_add(512).min(section.bytes.len());
        disassemble_bytes(
            self.instruction_set,
            self.little_endian,
            start,
            &section.bytes[offset..end],
            debug_info,
            160,
        )
    }

    pub(super) fn contains_address(&self, address: u64) -> bool {
        let address = normalize_code_address(address);
        self.sections.iter().any(|section| {
            address >= section.address
                && address < section.address.saturating_add(section.bytes.len() as u64)
        })
    }

    /// Decode forward from a known PC boundary for source-step call detection.
    /// This avoids starting in the second half of a 32-bit Thumb instruction.
    pub(super) fn disassemble_from(
        &self,
        address: u64,
        debug_info: Option<&DebugInfo>,
    ) -> Result<Vec<InstructionView>, String> {
        let address = normalize_code_address(address);
        let section = self
            .sections
            .iter()
            .find(|section| {
                address >= section.address
                    && address < section.address.saturating_add(section.bytes.len() as u64)
            })
            .ok_or_else(|| format!("PC 0x{address:08X} 不在 ELF 代码段内"))?;
        let offset = usize::try_from(address.saturating_sub(section.address))
            .unwrap_or_default()
            .min(section.bytes.len());
        let end = offset.saturating_add(512).min(section.bytes.len());
        disassemble_bytes(
            self.instruction_set,
            self.little_endian,
            address,
            &section.bytes[offset..end],
            debug_info,
            160,
        )
    }
}

pub(super) fn disassemble_around_pc(
    core: &mut probe_rs::Core<'_>,
    debug_info: Option<&DebugInfo>,
    pc: u64,
) -> Result<Vec<InstructionView>, String> {
    let instruction_set = core
        .instruction_set()
        .map_err(|error| format!("读取指令集失败: {error}"))?;
    let normalized_pc = normalize_code_address(pc);
    let alignment = u64::from(instruction_set.get_minimum_instruction_size());
    let region = core
        .memory_regions()
        .find(|region| region.contains(normalized_pc))
        .map(|region| region.address_range());
    let desired_start = normalized_pc.saturating_sub(32) & !(alignment.saturating_sub(1));
    let mut start = region
        .as_ref()
        .map(|range| desired_start.max(range.start))
        .unwrap_or(desired_start);
    if start % alignment != 0 {
        start = start.saturating_add(alignment - start % alignment);
    }
    let available = region
        .as_ref()
        .map(|range| range.end.saturating_sub(start))
        .unwrap_or(128)
        .min(128) as usize;
    let byte_count = available - available % alignment as usize;
    if byte_count < alignment as usize {
        return Err(format!("PC 0x{pc:08X} 不在可读取的代码内存区域"));
    }
    let mut bytes = vec![0u8; byte_count];
    match core.read(start, &mut bytes) {
        Ok(()) => disassemble_bytes(instruction_set, true, start, &bytes, debug_info, 64),
        Err(first_error) => {
            let fallback_start = normalized_pc & !(alignment.saturating_sub(1));
            let fallback_available = region
                .as_ref()
                .map(|range| range.end.saturating_sub(fallback_start))
                .unwrap_or(32)
                .min(32) as usize;
            let fallback_count = fallback_available - fallback_available % alignment as usize;
            if fallback_count < alignment as usize || fallback_start == start {
                return Err(format!("PC 0x{pc:08X} 附近的代码内存不可读: {first_error}"));
            }
            bytes.resize(fallback_count, 0);
            core.read(fallback_start, &mut bytes).map_err(|second_error| {
                format!(
                    "PC 0x{pc:08X} 附近的代码内存不可读: {first_error}; 缩小读取范围后仍失败: {second_error}"
                )
            })?;
            disassemble_bytes(
                instruction_set,
                true,
                fallback_start,
                &bytes,
                debug_info,
                32,
            )
        }
    }
}

pub(super) fn disassemble_bytes(
    instruction_set: InstructionSet,
    little_endian: bool,
    start: u64,
    bytes: &[u8],
    debug_info: Option<&DebugInfo>,
    instruction_limit: usize,
) -> Result<Vec<InstructionView>, String> {
    use capstone::arch;
    use capstone::prelude::*;

    let endian = if little_endian {
        capstone::Endian::Little
    } else {
        capstone::Endian::Big
    };
    let mut capstone = match instruction_set {
        InstructionSet::Thumb2 => Capstone::new()
            .arm()
            .mode(arch::arm::ArchMode::Thumb)
            .endian(endian)
            .build(),
        InstructionSet::A32 => Capstone::new()
            .arm()
            .mode(arch::arm::ArchMode::Arm)
            .endian(endian)
            .build(),
        InstructionSet::A64 => Capstone::new()
            .arm64()
            .mode(arch::arm64::ArchMode::Arm)
            .endian(endian)
            .build(),
        InstructionSet::RV32 => Capstone::new()
            .riscv()
            .mode(arch::riscv::ArchMode::RiscV32)
            .endian(endian)
            .build(),
        InstructionSet::RV32C => Capstone::new()
            .riscv()
            .mode(arch::riscv::ArchMode::RiscV32)
            .extra_mode(std::iter::once(arch::riscv::ArchExtraMode::RiscVC))
            .endian(endian)
            .build(),
        InstructionSet::Xtensa => return Err("当前版本暂不支持 Xtensa 反汇编".to_owned()),
    }
    .map_err(|error| format!("创建反汇编器失败: {error}"))?;
    capstone
        .set_skipdata(true)
        .map_err(|error| format!("配置反汇编器失败: {error}"))?;
    let instructions = capstone
        .disasm_all(bytes, start)
        .map_err(|error| format!("反汇编失败: {error}"))?;
    Ok(instructions
        .iter()
        .take(instruction_limit)
        .map(|instruction| {
            let mnemonic = instruction.mnemonic().unwrap_or("<unknown>");
            let operands = instruction.op_str().unwrap_or("");
            InstructionView {
                address: instruction.address(),
                bytes: instruction
                    .bytes()
                    .iter()
                    .map(|byte| format!("{byte:02X}"))
                    .collect::<Vec<_>>()
                    .join(" "),
                instruction: format!("{mnemonic:<8} {operands}"),
                source: debug_info
                    .and_then(|info| info.get_source_location(instruction.address()))
                    .as_ref()
                    .map(source_location_view),
            }
        })
        .collect())
}
