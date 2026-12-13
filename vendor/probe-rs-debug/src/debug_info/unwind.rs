//! Bounded physical-frame walk. Keep the valid prefix and the reason we
//! stopped separate: a failure to find a caller does not invalidate the callee.
use super::*;
use std::{collections::HashSet, ops::Range};

pub struct UnwindOptions<'a> {
    pub max_frames: usize,
    /// Resolve the active stack again after an exception (MSP/PSP can switch).
    /// None means that the target has no known bounds.
    pub stack_range: &'a dyn Fn(&DebugRegisters, u64) -> Result<Option<Range<u64>>, String>,
    /// Callee PC, caller call site, whether the live LR supplied the address.
    pub valid_caller: &'a dyn Fn(u64, u64, bool) -> bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UnwindStop {
    StackTop,
    NoReturnAddress,
    MissingUnwindInfo(u64),
    InvalidStack(String),
    InvalidCaller(u64),
    RepeatedFrame(u64),
    FrameLimit,
    Error(String),
}

pub struct UnwindReport {
    pub frames: Vec<StackFrame>,
    pub stop: UnwindStop,
    /// Only set for an ordinary call from the first physical, non-inline frame.
    pub first_call_site: Option<u64>,
}

impl DebugInfo {
    pub fn unwind(
        &self,
        memory: &mut impl MemoryInterface,
        mut registers: DebugRegisters,
        core_type: probe_rs::CoreType,
        instruction_set: Option<InstructionSet>,
        options: UnwindOptions<'_>,
    ) -> UnwindReport {
        use UnwindStop::*;
        let exception_handler = crate::exception_handler_for_core(core_type);
        let mut frames = Vec::new();
        let mut context = Box::new(UnwindContext::new());
        let mut visited = HashSet::new();
        let mut innermost = true;
        let mut first_call_site = None;
        let mut bounds = None;

        let stop = 'walk: loop {
            let Some(raw_pc) = registers
                .get_program_counter()
                .filter(|pc| !pc.is_zero() && !pc.is_max_value())
                .and_then(|r| r.value)
            else {
                break NoReturnAddress;
            };
            let Ok(pc): Result<u64, _> = raw_pc.try_into() else {
                break Error("Invalid PC".into());
            };
            if frames.len() >= options.max_frames {
                break FrameLimit;
            }
            let sp = registers
                .get_stack_pointer()
                .and_then(|r| r.value)
                .and_then(|value| TryInto::<u64>::try_into(value).ok());
            // A recursive call may revisit a PC with a different SP. Inline
            // frames share both and are emitted together, outside this check.
            if !visited.insert((pc, sp)) {
                break RepeatedFrame(pc);
            }
            let row = get_unwind_info(&mut context, &self.frame_section, pc);
            let cfa = row
                .as_ref()
                .map_or(Ok(None), |row| determine_cfa(&registers, row));
            let frame_cfa = cfa.as_ref().ok().copied().flatten();
            let current = self.get_stackframe_info(memory, pc, frame_cfa, &registers);
            match current {
                Ok(current) if !current.is_empty() => {
                    for frame in current.into_iter().rev() {
                        if frames.len() >= options.max_frames {
                            break 'walk FrameLimit;
                        }
                        frames.push(frame);
                    }
                }
                result => {
                    frames.push(StackFrame {
                        id: get_object_reference(),
                        function_name: format!("<unknown function @ {pc:#010x}>"),
                        source_location: self.get_source_location(pc),
                        registers: registers.clone(),
                        pc: raw_pc,
                        frame_base: None,
                        is_inlined: false,
                        local_variables: None,
                        canonical_frame_address: frame_cfa,
                    });
                    if let Err(error) = result {
                        break Error(error.to_string());
                    }
                }
            }
            let cfa = match cfa {
                Ok(value) => value,
                Err(error) => break Error(error.to_string()),
            };
            // Only the live SP can be compared to the banked PSP register.
            // Keep its bounds until an exception restores another context.
            if sp.is_none() && instruction_set == Some(InstructionSet::Thumb2) {
                break InvalidStack("Missing SP".into());
            }
            if innermost {
                bounds = match sp
                    .map(|sp| (options.stack_range)(&registers, sp))
                    .transpose()
                {
                    Ok(range) => range.flatten(),
                    Err(reason) => break InvalidStack(reason),
                };
            }
            if let (Some(range), Some(sp)) = (&bounds, sp) {
                if let Some(cfa) = cfa
                    && (cfa < sp || cfa > range.end || cfa & 3 != 0)
                {
                    break InvalidStack(format!("SP={sp:#010x}, CFA={cfa:#010x}, RAM={range:#x?}"));
                }
            }

            let saved = registers.clone();
            let live_lr;
            let at_top = bounds
                .as_ref()
                .is_some_and(|range| cfa.or(sp) == Some(range.end));
            if let Err(error) = &row
                && *error != gimli::Error::NoUnwindInfoForAddress
            {
                break Error(format!("CFI at {pc:#010x}: {error}"));
            }
            if let Ok(row) = row {
                if cfa.is_none() {
                    break InvalidStack(format!("No CFA at {pc:#010x}"));
                }
                live_lr = registers
                    .get_return_address()
                    .and_then(|lr| lr.dwarf_id)
                    .is_none_or(|id| {
                        matches!(row.register(gimli::Register(id)), RegisterRule::Undefined)
                    });
                // No spilled LR at the stack boundary: do not follow an old
                // link left by a completed BL. EXC_RETURN may switch stacks.
                let exception_return = matches!(instruction_set, Some(InstructionSet::Thumb2))
                    && matches!(registers.get_return_address().and_then(|r| r.value),
                        Some(RegisterValue::U32(lr)) if lr & 0xff00_0000 == 0xff00_0000 && lr != u32::MAX);
                if at_top && live_lr && !exception_return {
                    break StackTop;
                }
                if live_lr && !innermost && !exception_return {
                    break NoReturnAddress;
                }

                for reg in &mut registers.0 {
                    if reg
                        .core_register
                        .register_has_role(RegisterRole::ProgramCounter)
                    {
                        continue;
                    }
                    // Check the actual read, not just the CFA. A valid CFA may
                    // equal the exclusive end; dereferencing that end is invalid.
                    if let (Some(range), Some(id), Some(cfa)) = (&bounds, reg.dwarf_id, cfa)
                        && let RegisterRule::Offset(offset) = row.register(gimli::Register(id))
                    {
                        let width = saved.get_address_size_bytes() as u64;
                        let address = cfa.checked_add_signed(offset);
                        if !address.is_some_and(|a| {
                            range.contains(&a)
                                && a.checked_add(width).is_some_and(|end| end <= range.end)
                        }) {
                            break 'walk InvalidStack(format!(
                                "CFA={cfa:#010x}, offset={offset}, RAM={range:#x?}"
                            ));
                        }
                    }
                    match unwind_register(reg, &saved, row, cfa, memory) {
                        Ok(value) => reg.value = value,
                        Err(error) => break 'walk Error(error.to_string()),
                    }
                }

                let Some(lr) = registers.get_return_address().and_then(|r| r.value) else {
                    break NoReturnAddress;
                };
                // On v6/v7-M the handler runs on MSP even when the hardware
                // saved the interrupted thread on PSP. Check that bank before
                // the exception decoder reads the eight core registers.
                if matches!(
                    core_type,
                    probe_rs::CoreType::Armv6m
                        | probe_rs::CoreType::Armv7m
                        | probe_rs::CoreType::Armv7em
                ) && let RegisterValue::U32(value) = lr
                    && value & 0xf000_0000 == 0xf000_0000
                    && value != u32::MAX
                {
                    if value & 0xffff_ffe3 != 0xffff_ffe1 || value & 0xc == 4 {
                        break InvalidCaller(value.into());
                    }
                    if value & 4 != 0 {
                        let Ok(psp) = registers
                            .get_register_value_by_role(&RegisterRole::ProcessStackPointer)
                        else {
                            break InvalidStack("Missing exception PSP".into());
                        };
                        let Ok(active) =
                            registers.get_register_mut_by_role(&RegisterRole::StackPointer)
                        else {
                            break InvalidStack("Missing SP".into());
                        };
                        active.value = Some(RegisterValue::U32(psp as u32));
                    }
                    let Ok(base) =
                        registers.get_register_value_by_role(&RegisterRole::StackPointer)
                    else {
                        break InvalidStack("Missing exception SP".into());
                    };
                    let bytes = if value & 0x10 == 0 { 0x68 } else { 0x20 };
                    match (options.stack_range)(&registers, base) {
                        Err(reason) => break InvalidStack(reason),
                        Ok(Some(range)) if base + bytes > range.end => {
                            break InvalidStack(format!(
                                "Exception frame at {base:#010x} exceeds {range:#x?}"
                            ));
                        }
                        _ => {}
                    }
                }
                match exception_handler.exception_details(memory, &registers, self) {
                    Ok(Some(exception)) => {
                        if frames.len() >= options.max_frames {
                            break FrameLimit;
                        }
                        registers = exception.handler_frame.registers.clone();
                        frames.push(exception.handler_frame);
                        innermost = true;
                        continue;
                    }
                    Ok(None) => {}
                    Err(error) => break Error(error.to_string()),
                }
                if at_top {
                    break StackTop;
                }
                if matches!(instruction_set, Some(InstructionSet::Thumb2))
                    && let RegisterValue::U32(value) = lr
                    && value != 0
                    && (value & 1 == 0 || value < 3)
                {
                    break InvalidCaller(value.into());
                }
                let caller =
                    unwind_program_counter_register(lr, pc, instruction_set, &mut String::new());
                let Some(pc_register) = registers.get_program_counter_mut() else {
                    break Error("Missing PC register".into());
                };
                pc_register.value = caller;
            } else {
                if at_top {
                    break StackTop;
                }
                if !innermost || matches!(instruction_set, Some(InstructionSet::Thumb2)) {
                    // Without a row, even a plausible Thumb LR says nothing
                    // about which SP or saved registers the caller needs.
                    break MissingUnwindInfo(pc);
                }
                live_lr = true;
                if let ControlFlow::Break(error) = exception_handler.unwind_without_debuginfo(
                    &mut registers,
                    pc,
                    &frames,
                    instruction_set,
                    memory,
                ) {
                    break error.map_or(MissingUnwindInfo(pc), |err| Error(err.to_string()));
                }
            }
            let Some(caller) = registers
                .get_program_counter()
                .and_then(|r| r.value)
                .and_then(|value| TryInto::<u64>::try_into(value).ok())
            else {
                break NoReturnAddress;
            };
            if !(options.valid_caller)(pc, caller, live_lr) {
                break InvalidCaller(caller);
            }
            if frames.len() == 1 && !frames[0].is_inlined {
                first_call_site = Some(caller);
            }
            innermost = false;
        };
        UnwindReport {
            frames,
            stop,
            first_call_site,
        }
    }
}
