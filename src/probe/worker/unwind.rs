//! Shared unwind policy for stop snapshots, MCP and source stepping.
use super::inspect_memory::Inspection;
use super::source_step::unwind_caller_resume_address;
use super::*;
use probe_rs::{CoreType, RegisterRole};
use probe_rs_debug::{UnwindOptions, UnwindStop};
use std::ops::Range;

const FRAME_LIMIT: usize = 64;

#[derive(Default)]
pub(super) struct StackTrace {
    pub frames: Vec<StackFrame>,
    pub warning: Option<String>,
    pub step_out_target: Option<u64>,
}

impl StackTrace {
    pub(super) fn depth(&self) -> Result<usize, String> {
        if let Some(reason) = &self.warning {
            return Err(format!("调用栈不完整，无法可靠判断步进深度: {reason}"));
        }
        if self.frames.is_empty() {
            return Err("没有可用的调用栈".into());
        }
        Ok(self.frames.len())
    }
}

pub(super) fn capture(
    core: &mut probe_rs::Core<'_>,
    registers: DebugRegisters,
    debug_info: &DebugInfo,
    code: Option<&ProgramCode>,
    ram: Option<&[Range<u64>]>,
    isa: Option<InstructionSet>,
) -> StackTrace {
    let core_type = core.core_type();
    let banks: Vec<_> = core
        .memory_regions()
        .filter(|r| r.is_ram())
        .map(|r| r.address_range())
        .collect();
    let context = Context {
        core_type,
        isa: isa.or_else(|| code.map(|code| code.instruction_set)),
        code,
        banks: ram.unwrap_or(&banks),
    };
    // Agent memory policy also applies to expression reads and exception frames.
    context.walk(&mut Inspection { core, ram }, registers, debug_info)
}

struct Context<'a> {
    core_type: CoreType,
    isa: Option<InstructionSet>,
    code: Option<&'a ProgramCode>,
    banks: &'a [Range<u64>],
}

impl Context<'_> {
    fn stack_range(
        &self,
        registers: &DebugRegisters,
        sp: u64,
    ) -> Result<Option<Range<u64>>, String> {
        // Only Cortex-M uses the downward-growing MSP/PSP policy here.
        if !matches!(
            self.core_type,
            CoreType::Armv6m | CoreType::Armv7m | CoreType::Armv7em | CoreType::Armv8m
        ) {
            return Ok(None);
        }
        if sp & 3 != 0 {
            return Err(format!("SP 0x{sp:08X} 未对齐"));
        }
        let process_stack = registers
            .get_register_value_by_role(&RegisterRole::ProcessStackPointer)
            .ok()
            == Some(sp);
        let top = self
            .code
            .and_then(|c| c.stack_top)
            .filter(|&top| !process_stack && top >= sp && top & 3 == 0);
        let bank = self
            .banks
            .iter()
            .find(|bank| bank.contains(&sp))
            .or_else(|| self.banks.iter().find(|bank| bank.end == sp));
        match bank {
            Some(bank) => Ok(Some(bank.start..top.unwrap_or(bank.end).min(bank.end))),
            None if self.banks.is_empty() => Ok(top.map(|end| 0..end)),
            None => Err(format!("SP 0x{sp:08X} 不在可读 RAM 中")),
        }
    }

    fn walk(
        &self,
        memory: &mut impl MemoryInterface,
        registers: DebugRegisters,
        debug_info: &DebugInfo,
    ) -> StackTrace {
        let result = debug_info.unwind(
            memory,
            registers,
            self.core_type,
            self.isa,
            UnwindOptions {
                max_frames: FRAME_LIMIT,
                stack_range: &|regs, sp| self.stack_range(regs, sp),
                valid_caller: &|callee, site, live_lr| {
                    self.code.map_or(!live_lr, |code| {
                        code.contains_address(site, self.isa)
                            && (!live_lr
                                || self.isa != Some(InstructionSet::Thumb2)
                                || code.valid_thumb_link(debug_info, callee, site))
                    })
                },
            },
        );
        let warning = match result.stop {
            UnwindStop::NoReturnAddress | UnwindStop::StackTop => None,
            UnwindStop::InvalidStack(reason) | UnwindStop::Error(reason) => Some(reason),
            UnwindStop::MissingUnwindInfo(pc) => Some(format!("0x{pc:08X} 缺少栈展开信息")),
            UnwindStop::InvalidCaller(pc) => Some(format!("无法验证调用位置 0x{pc:08X}")),
            UnwindStop::RepeatedFrame(pc) => Some(format!("栈展开在 0x{pc:08X} 重复访问同一帧")),
            UnwindStop::FrameLimit => Some(format!("已达到 {FRAME_LIMIT} 帧展开上限")),
        };
        let step_out_target = result
            .first_call_site
            .filter(|_| warning.is_none() && result.frames.len() > 1)
            .and_then(|pc| unwind_caller_resume_address(pc, self.isa?))
            .filter(|&pc| {
                self.code
                    .is_some_and(|code| code.contains_address(pc, self.isa))
            });
        StackTrace {
            frames: result.frames,
            warning,
            step_out_target,
        }
    }
}

#[cfg(test)]
mod tests;
