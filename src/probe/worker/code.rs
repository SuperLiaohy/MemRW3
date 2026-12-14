use super::*;

use super::source_step::*;
use object::ObjectSymbol;

pub(super) struct ProgramCode {
    pub(super) instruction_set: InstructionSet,
    pub(super) little_endian: bool,
    pub(super) sections: Vec<CodeSection>,
    pub(super) stack_top: Option<u64>,
    // Symbol extents let us reject a stale live LR from a completed Thumb BL.
    functions: BTreeMap<u64, u64>,
}

pub(super) struct CodeSection {
    address: u64,
    bytes: Vec<u8>,
}

/// Structured machine-code metadata produced directly from Capstone without
/// round-tripping through UI display strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DecodedInstruction {
    pub(super) address: u64,
    pub(super) raw_bytes: Vec<u8>,
    pub(super) is_call: bool,
    pub(super) thumb_target: Option<u64>,
}

impl DecodedInstruction {
    pub(super) fn fallthrough_address(&self, isa: Option<TargetIsa>) -> Option<u64> {
        let len = u64::try_from(self.raw_bytes.len()).ok()?;
        (len > 0)
            .then(|| normalize_code_address_for_isa(self.address, isa).checked_add(len))
            .flatten()
    }
}

impl ProgramCode {
    pub(super) fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| format!("读取 ELF 失败: {error}"))?;
        Self::from_bytes(&bytes)
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let object =
            object::File::parse(bytes).map_err(|error| format!("解析 ELF 代码段失败: {error}"))?;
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
        let mut functions = BTreeMap::new();
        let mut stack_top = None;
        for symbol in object.symbols().filter(|symbol| !symbol.is_undefined()) {
            if matches!(
                symbol.name(),
                Ok("_estack" | "__StackTop" | "__initial_sp" | "__stack")
            ) && symbol.address() != 0
            {
                stack_top = Some(symbol.address());
            }
            if symbol.kind() == object::SymbolKind::Text && symbol.size() > 0 {
                let entry = symbol.address() & !1;
                functions.insert(entry, entry.saturating_add(symbol.size()));
            }
        }
        Ok(Self {
            instruction_set,
            little_endian: object.endianness() == object::Endianness::Little,
            sections,
            stack_top,
            functions,
        })
    }

    /// probe-rs reports a Thumb call site at return_pc - 2, including for a
    /// four-byte BL. A live LR must follow a call, not just point into Flash.
    pub(super) fn valid_thumb_link(&self, debug: &DebugInfo, callee: u64, site: u64) -> bool {
        let Some(resume) = site.checked_add(2) else {
            return false;
        };
        [4, 2].into_iter().any(|width| {
            let Some(call) = resume
                .checked_sub(width)
                .and_then(|pc| self.decode_instruction_at(pc, Some(InstructionSet::Thumb2)))
            else {
                return false;
            };
            if !call.is_call || call.raw_bytes.len() as u64 != width {
                return false;
            }
            // A register-indirect call cannot corroborate a live LR. A saved
            // LR from an explicit CFI rule does not require this heuristic.
            let Some(entry) = call.thumb_target else {
                return false;
            };
            let direct = self.functions.get(&entry).map_or_else(
                || debug.same_physical_function(callee, entry),
                |end| (entry..*end).contains(&callee),
            );
            // A tail branch keeps the caller's LR. Only accept a mismatch if
            // the compiler and the instruction independently identify the edge.
            direct
                || debug
                    .has_tail_call_to(entry, callee, |site, target| {
                        self.confirm_thumb_tail_branch(site, target)
                    })
                    .unwrap_or(false)
        })
    }

    fn confirm_thumb_tail_branch(&self, site: probe_rs_debug::TailCallSite, target: u64) -> bool {
        use probe_rs_debug::TailCallSite;
        let matches = |address: u64, width: Option<u64>| {
            address & 1 == 0
                && self
                    .decode_instruction_at(address, Some(InstructionSet::Thumb2))
                    .is_some_and(|insn| {
                        !insn.is_call
                            && insn.thumb_target == Some(target)
                            && width.is_none_or(|len| insn.raw_bytes.len() as u64 == len)
                    })
        };
        match site {
            TailCallSite::Branch(pc) => matches(pc, None),
            TailCallSite::AfterBranch(end) => [4, 2].into_iter().any(|width| {
                end.checked_sub(width)
                    .is_some_and(|pc| matches(pc, Some(width)))
            }),
        }
    }

    pub(super) fn effective_isa(&self, runtime_isa: Option<InstructionSet>) -> InstructionSet {
        runtime_isa.unwrap_or(self.instruction_set)
    }

    pub(super) fn disassemble(
        &self,
        around: Option<u64>,
        debug_info: Option<&DebugInfo>,
        runtime_isa: Option<InstructionSet>,
    ) -> Result<Vec<InstructionView>, String> {
        let instruction_set = self.effective_isa(runtime_isa);
        let target_isa = Some(TargetIsa::from(instruction_set));
        let normalized = around.map(|address| normalize_code_address_for_isa(address, target_isa));
        let section = match normalized {
            Some(address) => self
                .sections
                .iter()
                .find(|section| {
                    address >= section.address
                        && address < section.address.saturating_add(section.bytes.len() as u64)
                })
                .ok_or_else(|| format!("地址 0x{address:08X} 不在 ELF 可执行代码段内"))?,
            None => self
                .sections
                .first()
                .ok_or_else(|| "ELF 中没有可反汇编的代码段".to_owned())?,
        };
        let alignment = u64::from(instruction_set.get_minimum_instruction_size()).max(1);
        let function = normalized.and_then(|pc| {
            debug_info
                .and_then(|info| info.physical_function_range(pc))
                .or_else(|| {
                    let (&start, &end) = self.functions.range(..=pc).next_back()?;
                    (pc < end).then_some(start..end)
                })
        });
        let lower = function
            .as_ref()
            .map_or(section.address, |r| r.start.max(section.address));
        let requested = normalized.unwrap_or(section.address).saturating_sub(64);
        let start = (requested / alignment * alignment).max(lower);
        let offset = (start - section.address) as usize;
        let section_end = section.address.saturating_add(section.bytes.len() as u64);
        let upper = function.map_or(section_end, |r| r.end.min(section_end));
        let end = offset
            .saturating_add(512)
            .min((upper - section.address) as usize);
        let mut decoded = disassemble_bytes(
            instruction_set,
            self.little_endian,
            start,
            &section.bytes[offset..end],
            debug_info,
            160,
        )?;
        // Variable-length ISAs (Thumb-2 / RV32C) can desynchronize when backing
        // up by a fixed 64 bytes into the second halfword of a 32-bit opcode.
        // If `normalized` did not land on an instruction boundary, re-decode
        // cleanly forward from `normalized` and splice onto the prefix before it.
        if let Some(target_pc) = normalized
            && !decoded
                .iter()
                .any(|instruction| instruction.address == target_pc)
            && let Ok(anchor_offset) = usize::try_from(target_pc.saturating_sub(section.address))
            && anchor_offset < section.bytes.len()
        {
            let anchor_end = anchor_offset.saturating_add(448).min(end);
            if let Ok(tail) = disassemble_bytes(
                instruction_set,
                self.little_endian,
                target_pc,
                &section.bytes[anchor_offset..anchor_end],
                debug_info,
                160,
            ) {
                decoded.retain(|instruction| instruction.address < target_pc);
                decoded.extend(tail);
                decoded.truncate(160);
            }
        }
        Ok(decoded)
    }

    pub(super) fn contains_address(
        &self,
        address: u64,
        runtime_isa: Option<InstructionSet>,
    ) -> bool {
        let isa = Some(TargetIsa::from(self.effective_isa(runtime_isa)));
        let address = normalize_code_address_for_isa(address, isa);
        self.sections.iter().any(|section| {
            address >= section.address
                && address < section.address.saturating_add(section.bytes.len() as u64)
        })
    }

    /// Decode a single instruction directly at a known PC boundary for
    /// hardware-accelerated Step Over call detection without relying on display
    /// strings or a fixed forward window.
    pub(super) fn decode_instruction_at(
        &self,
        address: u64,
        runtime_isa: Option<InstructionSet>,
    ) -> Option<DecodedInstruction> {
        let instruction_set = self.effective_isa(runtime_isa);
        let isa = Some(TargetIsa::from(instruction_set));
        let address = normalize_code_address_for_isa(address, isa);
        let section = self.sections.iter().find(|section| {
            address >= section.address
                && address < section.address.saturating_add(section.bytes.len() as u64)
        })?;
        let offset = usize::try_from(address.saturating_sub(section.address)).ok()?;
        let end = offset.saturating_add(16).min(section.bytes.len());
        decode_single_instruction(
            instruction_set,
            self.little_endian,
            address,
            &section.bytes[offset..end],
        )
        .ok()
        .flatten()
    }
}

pub(super) fn disassemble_around_pc(
    core: &mut probe_rs::Core<'_>,
    debug_info: Option<&DebugInfo>,
    pc: u64,
    little_endian: bool,
) -> Result<Vec<InstructionView>, String> {
    let instruction_set = core
        .instruction_set()
        .map_err(|error| format!("读取指令集失败: {error}"))?;
    let isa = Some(TargetIsa::from(instruction_set));
    let normalized_pc = normalize_code_address_for_isa(pc, isa);
    let alignment = u64::from(instruction_set.get_minimum_instruction_size()).max(1);
    let mut region = core
        .memory_regions()
        .find(|region| region.contains(normalized_pc))
        .map(|region| region.address_range());
    if let Some(function) = debug_info.and_then(|info| info.physical_function_range(normalized_pc))
    {
        region = Some(match region {
            Some(range) => range.start.max(function.start)..range.end.min(function.end),
            None => function,
        });
    }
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
        Ok(()) => {
            let mut decoded = disassemble_bytes(
                instruction_set,
                little_endian,
                start,
                &bytes,
                debug_info,
                64,
            )?;
            if !decoded
                .iter()
                .any(|instruction| instruction.address == normalized_pc)
                && let Ok(anchor) = usize::try_from(normalized_pc.saturating_sub(start))
                && anchor < bytes.len()
                && let Ok(tail) = disassemble_bytes(
                    instruction_set,
                    little_endian,
                    normalized_pc,
                    &bytes[anchor..],
                    debug_info,
                    64,
                )
            {
                decoded.retain(|instruction| instruction.address < normalized_pc);
                decoded.extend(tail);
                decoded.truncate(64);
            }
            Ok(decoded)
        }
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
                little_endian,
                fallback_start,
                &bytes,
                debug_info,
                32,
            )
        }
    }
}

fn build_capstone(
    instruction_set: InstructionSet,
    little_endian: bool,
    detail: bool,
) -> Result<capstone::Capstone, String> {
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
            .detail(detail)
            .build(),
        InstructionSet::A32 => Capstone::new()
            .arm()
            .mode(arch::arm::ArchMode::Arm)
            .endian(endian)
            .detail(detail)
            .build(),
        InstructionSet::A64 => Capstone::new()
            .arm64()
            .mode(arch::arm64::ArchMode::Arm)
            .endian(endian)
            .detail(detail)
            .build(),
        InstructionSet::RV32 => Capstone::new()
            .riscv()
            .mode(arch::riscv::ArchMode::RiscV32)
            .endian(endian)
            .detail(detail)
            .build(),
        InstructionSet::RV32C => Capstone::new()
            .riscv()
            .mode(arch::riscv::ArchMode::RiscV32)
            .extra_mode(std::iter::once(arch::riscv::ArchExtraMode::RiscVC))
            .endian(endian)
            .detail(detail)
            .build(),
        InstructionSet::Xtensa => return Err("当前版本暂不支持 Xtensa 反汇编".to_owned()),
    }
    .map_err(|error| format!("创建反汇编器失败: {error}"))?;
    capstone
        .set_skipdata(true)
        .map_err(|error| format!("配置反汇编器失败: {error}"))?;
    Ok(capstone)
}

pub(super) fn decode_single_instruction(
    instruction_set: InstructionSet,
    little_endian: bool,
    address: u64,
    bytes: &[u8],
) -> Result<Option<DecodedInstruction>, String> {
    let capstone = build_capstone(instruction_set, little_endian, true)?;
    let instructions = capstone
        .disasm_count(bytes, address, 1)
        .map_err(|error| format!("反汇编单条指令失败: {error}"))?;
    let Some(instruction) = instructions.first() else {
        return Ok(None);
    };
    let mnemonic = instruction.mnemonic().unwrap_or("");
    let operands = instruction.op_str().unwrap_or("");
    let detail = capstone.insn_detail(instruction).ok();
    let is_call_group = detail.as_ref().is_some_and(|detail| {
        detail
            .groups()
            .iter()
            .any(|group| group.0 == capstone::InsnGroupType::CS_GRP_CALL as u8)
    });
    let is_call = is_call_instruction(instruction_set, mnemonic, operands, is_call_group);
    // Only direct calls and unconditional immediate branches have a target
    // here. Conditional branches, BX and BLX Rm cannot prove a tail call.
    let thumb_target = if instruction_set == InstructionSet::Thumb2
        && (is_call || matches!(mnemonic, "b" | "b.w" | "b.n"))
    {
        use capstone::arch::{DetailsArchInsn, arm::ArmOperandType};
        detail.as_ref().and_then(|detail| {
            detail
                .arch_detail()
                .arm()?
                .operands()
                .find_map(|operand| match operand.op_type {
                    ArmOperandType::Imm(target) => Some(u64::from(target as u32 & !1)),
                    _ => None,
                })
        })
    } else {
        None
    };
    Ok(Some(DecodedInstruction {
        address: instruction.address(),
        raw_bytes: instruction.bytes().to_vec(),
        is_call,
        thumb_target,
    }))
}

pub(super) fn is_call_instruction(
    instruction_set: InstructionSet,
    mnemonic: &str,
    operands: &str,
    capstone_call_group: bool,
) -> bool {
    let lower = mnemonic.to_ascii_lowercase();
    match instruction_set {
        InstructionSet::Thumb2 | InstructionSet::A32 => {
            if capstone_call_group {
                return true;
            }
            let base = lower.split('.').next().unwrap_or(&lower);
            // ARM/Thumb branch-with-link (including conditional variants like bleq, blxne, bl.w).
            base == "bl"
                || base == "blx"
                || (base.starts_with("bl") && is_arm_condition_suffix(&base[2..]))
                || (base.starts_with("blx") && is_arm_condition_suffix(&base[3..]))
        }
        InstructionSet::A64 => capstone_call_group || matches!(lower.as_str(), "bl" | "blr"),
        InstructionSet::RV32 | InstructionSet::RV32C => {
            if matches!(lower.as_str(), "call" | "c.jal" | "c.jalr") {
                return true;
            }
            if matches!(lower.as_str(), "jal" | "jalr") {
                // `jal zero, target` (`j`) and `jalr zero, 0(ra)` (`ret`) are jumps/returns, not calls.
                let first_operand = operands
                    .split(',')
                    .next()
                    .map(str::trim)
                    .unwrap_or_default();
                let has_explicit_rd = operands.contains(',');
                if has_explicit_rd {
                    return !matches!(first_operand, "zero" | "x0");
                }
                return true;
            }
            capstone_call_group && !matches!(lower.as_str(), "j" | "jr" | "ret" | "c.j" | "c.jr")
        }
        InstructionSet::Xtensa => capstone_call_group,
    }
}

fn is_arm_condition_suffix(suffix: &str) -> bool {
    matches!(
        suffix,
        "eq" | "ne"
            | "cs"
            | "hs"
            | "cc"
            | "lo"
            | "mi"
            | "pl"
            | "vs"
            | "vc"
            | "hi"
            | "ls"
            | "ge"
            | "lt"
            | "gt"
            | "le"
            | "al"
    )
}

pub(super) fn disassemble_bytes(
    instruction_set: InstructionSet,
    little_endian: bool,
    start: u64,
    bytes: &[u8],
    debug_info: Option<&DebugInfo>,
    instruction_limit: usize,
) -> Result<Vec<InstructionView>, String> {
    let capstone = build_capstone(instruction_set, little_endian, false)?;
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
