use super::*;

pub(super) fn normalized_source_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let absolute = replaced.starts_with('/');
    let mut components = Vec::new();
    for component in replaced.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop();
            }
            other => components.push(other),
        }
    }
    let normalized = components.join("/");
    if absolute {
        format!("/{normalized}")
    } else {
        normalized
    }
}

pub(super) fn source_path_candidates(
    requested: &str,
    source_files: &[String],
) -> Result<Vec<String>, String> {
    let requested_normalized = normalized_source_path(requested);
    let exact: Vec<String> = source_files
        .iter()
        .filter(|candidate| normalized_source_path(candidate) == requested_normalized)
        .cloned()
        .collect();
    if !exact.is_empty() {
        return Ok(exact);
    }

    let requested_components: Vec<&str> = requested_normalized.split('/').collect();
    for suffix_len in (1..=requested_components.len()).rev() {
        let suffix = requested_components[requested_components.len() - suffix_len..].join("/");
        let candidates: Vec<String> = source_files
            .iter()
            .filter(|candidate| {
                let candidate = normalized_source_path(candidate);
                candidate == suffix || candidate.ends_with(&format!("/{suffix}"))
            })
            .cloned()
            .collect();
        if candidates.len() == 1 {
            return Ok(candidates);
        }
        if candidates.len() > 1 {
            if suffix_len > 1 {
                return Ok(candidates);
            }
            return Err(format!(
                "源码文件名不唯一，请从工程树选择完整路径：{}",
                candidates.join(", ")
            ));
        }
    }

    // Still try the exact user input so DebugInfo can report its authoritative error.
    Ok(vec![requested.to_owned()])
}

pub(super) fn nearest_executable_source_line<'a>(
    source_lines: &'a [SourceLineRecord],
    path: &str,
    requested_line: u64,
    forward_limit: u64,
) -> Option<&'a SourceLineRecord> {
    let normalized_path = normalized_source_path(path);
    let max_line = requested_line.saturating_add(forward_limit);
    source_lines
        .iter()
        .filter(|record| {
            normalized_source_path(&record.path) == normalized_path
                && record.line >= requested_line
                && record.line <= max_line
        })
        .min_by_key(|record| (record.line, record.address))
}

#[allow(dead_code)]
pub(super) fn _assert_worker_payloads_are_send(_buffer: Arc<RingBuffer<(f64, [u8; 8])>>) {}

pub(super) fn target_state(status: CoreStatus) -> TargetState {
    match status {
        CoreStatus::Running => TargetState::Running,
        CoreStatus::Sleeping => TargetState::Sleeping,
        CoreStatus::Halted(reason) => TargetState::Halted {
            reason: ModelHaltReason::from_probe_rs(reason),
        },
        CoreStatus::LockedUp => TargetState::LockedUp,
        CoreStatus::Unknown => TargetState::Unknown,
    }
}

pub(super) fn normalize_code_address(address: u64) -> u64 {
    address & !1
}

pub(super) struct SourceStepPlan<'a> {
    pub(super) kind: StepKind,
    pub(super) origin_pc: u64,
    pub(super) instructions: &'a [InstructionView],
    pub(super) step_out_target: Option<u64>,
}

pub(super) fn single_step_source(
    core: &mut probe_rs::Core<'_>,
    debug_info: &DebugInfo,
    step_interrupt: &AtomicU8,
    plan: SourceStepPlan<'_>,
    step_method: &mut StepExecutionMethod,
) -> Result<(CoreStatus, u64), String> {
    let SourceStepPlan {
        kind,
        origin_pc,
        instructions,
        step_out_target,
    } = plan;
    let origin = debug_info
        .get_source_location(origin_pc)
        .as_ref()
        .map(source_location_view)
        .ok_or_else(|| format!("PC 0x{origin_pc:08X} 没有 DWARF 源位置"))?;
    if origin.line.is_none() {
        return Err(format!("PC 0x{origin_pc:08X} 的 DWARF 源位置没有行号"));
    }
    let origin_depth = if kind == StepKind::Into {
        None
    } else {
        Some(current_stack_depth(core, debug_info)?)
    };
    let started = Instant::now();
    let mut previous_pc = normalize_code_address(origin_pc);
    let mut last_location = Some(origin.clone());
    let mut interrupt_mask = mask_interrupts_for_source_step(core)?;
    let result = (|| {
        // Step Out has a reliable unwind-derived return PC in the common case.
        // Running to it avoids thousands of host-driven instruction steps.
        if kind == StepKind::Out
            && let Some(target) = step_out_target.filter(|target| *target != previous_pc)
        {
            restore_interrupt_mask(core, interrupt_mask.take())?;
            if let Some((status, pc, reached_target)) =
                run_to_step_target(core, target, step_interrupt, step_method)?
            {
                return Ok((
                    if reached_target {
                        CoreStatus::Halted(HaltReason::Request)
                    } else {
                        status
                    },
                    pc,
                ));
            }
            interrupt_mask = mask_interrupts_for_source_step(core)?;
        }

        for step_count in 1..=SOURCE_STEP_INSTRUCTION_LIMIT {
            if started.elapsed() >= SOURCE_STEP_TIME_LIMIT {
                return Err(format!(
                    "源码{kind:?}超过 {} 秒仍未到达有效停止位置",
                    SOURCE_STEP_TIME_LIMIT.as_secs()
                ));
            }
            check_step_interrupt(step_interrupt)?;

            // When Step Over reaches a direct call, run to its fall-through
            // address. Interrupts are restored while the function runs so
            // delay/RTOS code can make progress normally.
            if kind == StepKind::Over
                && let Some(target) = direct_call_return_address(instructions, previous_pc)
                && target_instruction_matches(core, instructions, previous_pc)
            {
                restore_interrupt_mask(core, interrupt_mask.take())?;
                if let Some((status, pc, reached_target)) =
                    run_to_step_target(core, target, step_interrupt, step_method)?
                {
                    if !reached_target {
                        return Ok((status, pc));
                    }
                    previous_pc = normalize_code_address(pc);
                    let current = debug_info
                        .get_source_location(previous_pc)
                        .as_ref()
                        .map(source_location_view)
                        .filter(valid_source_location);
                    if current.is_some() && !same_source_line(current.as_ref(), Some(&origin)) {
                        return Ok((CoreStatus::Halted(HaltReason::Request), pc));
                    }
                    last_location = current;
                    interrupt_mask = mask_interrupts_for_source_step(core)?;
                    continue;
                }
                interrupt_mask = mask_interrupts_for_source_step(core)?;
            }

            let information = core.step().map_err(|error| {
                format!("源码{kind:?}的第 {step_count} 次指令步进失败: {error}")
            })?;
            check_step_interrupt(step_interrupt)?;
            let pc = normalize_code_address(information.pc);
            if pc == previous_pc {
                return Err(format!("源码{kind:?}没有前进，目标仍停在 0x{pc:08X}"));
            }
            previous_pc = pc;
            let status = core
                .status()
                .map_err(|error| format!("读取源码步进状态失败: {error}"))?;
            if source_step_was_interrupted(status) {
                return Ok((status, information.pc));
            }
            if !status.is_halted() {
                return Err(format!(
                    "源码{kind:?}的指令步进后目标未暂停，当前状态: {status:?}"
                ));
            }

            let current = debug_info
                .get_source_location(pc)
                .as_ref()
                .map(source_location_view)
                .filter(valid_source_location);
            let location_changed = !same_source_line(current.as_ref(), last_location.as_ref());
            if location_changed {
                last_location = current.clone();
            }
            let left_origin = !same_source_line(current.as_ref(), Some(&origin));
            match kind {
                StepKind::Into if current.is_some() && left_origin => {
                    return Ok((status, information.pc));
                }
                StepKind::Over => {
                    let depth = (current.is_some() && left_origin)
                        .then(|| current_stack_depth(core, debug_info))
                        .transpose()?;
                    if depth.is_some_and(|depth| depth <= origin_depth.unwrap_or(1)) {
                        return Ok((status, information.pc));
                    }
                    // A return can land on the same source line in a caller.
                    // Check periodically even without a line change so Step Over
                    // cannot escape the frame that initiated it.
                    if step_count % 8 == 0
                        && current_stack_depth(core, debug_info)? < origin_depth.unwrap_or(1)
                    {
                        return Ok((status, information.pc));
                    }
                }
                StepKind::Out => {
                    // Check every instruction. Sampling the depth every N steps
                    // can miss a brief return followed by another call.
                    if current_stack_depth(core, debug_info)? < origin_depth.unwrap_or(1) {
                        return Ok((status, information.pc));
                    }
                }
                StepKind::Instruction | StepKind::Into => {}
            }
        }
        Err(format!(
            "源码{kind:?}执行了 {SOURCE_STEP_INSTRUCTION_LIMIT} 条指令后仍未达到新的有效停止位置"
        ))
    })();
    let restore = restore_interrupt_mask(core, interrupt_mask);
    match (result, restore) {
        (Ok(result), Ok(())) => Ok(result),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(restore_error)) => Err(format!("{error}；{restore_error}")),
    }
}

pub(super) fn valid_source_location(location: &SourceLocationView) -> bool {
    !location.path.is_empty() && location.line.is_some()
}

pub(super) fn source_step_was_interrupted(status: CoreStatus) -> bool {
    matches!(
        status,
        CoreStatus::Halted(
            HaltReason::Multiple
                | HaltReason::Exception
                | HaltReason::Watchpoint
                | HaltReason::External
                | HaltReason::Unknown
                | HaltReason::Breakpoint(BreakpointCause::Hardware | BreakpointCause::Software)
                | HaltReason::Breakpoint(BreakpointCause::Semihosting(_))
        ) | CoreStatus::LockedUp
    )
}

pub(super) fn direct_call_return_address(instructions: &[InstructionView], pc: u64) -> Option<u64> {
    let instruction = instructions.iter().find(|instruction| {
        normalize_code_address(instruction.address) == normalize_code_address(pc)
    })?;
    let mnemonic = instruction.instruction.split_whitespace().next()?;
    if !matches!(mnemonic, "bl" | "blx" | "blr") {
        return None;
    }
    let size = instruction.bytes.split_whitespace().count() as u64;
    (size > 0)
        .then(|| normalize_code_address(instruction.address).checked_add(size))
        .flatten()
}

pub(super) fn unwind_caller_resume_address(
    pc: u64,
    instruction_set: InstructionSet,
) -> Option<u64> {
    match instruction_set {
        InstructionSet::Thumb2 => (pc & !1).checked_add(2),
        InstructionSet::RV32C => pc.checked_add(2),
        InstructionSet::RV32 => pc.checked_add(4),
        InstructionSet::Xtensa => pc.checked_add(3),
        InstructionSet::A32 | InstructionSet::A64 => Some(pc),
    }
}

pub(super) fn target_instruction_matches(
    core: &mut probe_rs::Core<'_>,
    instructions: &[InstructionView],
    pc: u64,
) -> bool {
    let Some(instruction) = instructions.iter().find(|instruction| {
        normalize_code_address(instruction.address) == normalize_code_address(pc)
    }) else {
        return false;
    };
    let Some(expected) = instruction
        .bytes
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).ok())
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let mut actual = vec![0; expected.len()];
    core.read(normalize_code_address(pc), &mut actual).is_ok() && actual == expected
}

/// Returns `Ok(None)` only when no hardware comparator is available; callers
/// then fall back to instruction stepping. Any partially installed breakpoint
/// is always removed before returning.
pub(super) fn run_to_step_target(
    core: &mut probe_rs::Core<'_>,
    target: u64,
    step_interrupt: &AtomicU8,
    step_method: &mut StepExecutionMethod,
) -> Result<Option<(CoreStatus, u64, bool)>, String> {
    let target = normalize_code_address(target);
    if core.set_hw_breakpoint(target).is_err() {
        return Ok(None);
    }
    *step_method = StepExecutionMethod::HardwareBreakpoint;
    let started = Instant::now();
    let result = (|| {
        core.run()
            .map_err(|error| format!("加速步进启动目标失败: {error}"))?;
        loop {
            if let Err(cancelled) = check_step_interrupt(step_interrupt) {
                let information = core
                    .halt(Duration::from_millis(500))
                    .map_err(|error| format!("{cancelled}；暂停目标失败: {error}"))?;
                let status = core
                    .status()
                    .map_err(|error| format!("打断加速步进后读取状态失败: {error}"))?;
                return Err(format!(
                    "{cancelled}，目标已停在 0x{:08X} ({status:?})",
                    information.pc
                ));
            }
            let status = core
                .status()
                .map_err(|error| format!("读取加速步进状态失败: {error}"))?;
            if status.is_halted() {
                let pc: u64 = core
                    .read_core_reg(core.program_counter().id())
                    .map_err(|error| format!("读取加速步进停止 PC 失败: {error}"))?;
                return Ok((status, pc, normalize_code_address(pc) == target));
            }
            if started.elapsed() >= SOURCE_STEP_TIME_LIMIT {
                let information = core
                    .halt(Duration::from_millis(500))
                    .map_err(|error| format!("加速步进超时且暂停目标失败: {error}"))?;
                return Err(format!(
                    "加速步进超过 {} 秒，目标已停在 0x{:08X}",
                    SOURCE_STEP_TIME_LIMIT.as_secs(),
                    information.pc
                ));
            }
            thread::sleep(Duration::from_millis(2));
        }
    })();
    let clear = core
        .clear_hw_breakpoint(target)
        .map_err(|error| format!("清理加速步进临时断点 0x{target:08X} 失败: {error}"));
    match (result, clear) {
        (Ok(result), Ok(())) => Ok(Some(result)),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(clear_error)) => Err(format!("{error}；{clear_error}")),
    }
}

pub(super) fn check_step_interrupt(step_interrupt: &AtomicU8) -> Result<(), String> {
    match step_interrupt.load(Ordering::Acquire) {
        STEP_INTERRUPT_NONE => Ok(()),
        STEP_INTERRUPT_HALT => Err("源码步进已收到手动打断请求".to_owned()),
        STEP_INTERRUPT_STOP => Err("源码步进已收到停止或断开请求".to_owned()),
        STEP_INTERRUPT_RESET => Err("源码步进已收到复位请求".to_owned()),
        STEP_INTERRUPT_SHUTDOWN => Err("源码步进已收到退出请求".to_owned()),
        other => Err(format!("源码步进收到未知中断请求: {other}")),
    }
}

pub(super) fn same_source_line(
    left: Option<&SourceLocationView>,
    right: Option<&SourceLocationView>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            normalized_source_path(&left.path) == normalized_source_path(&right.path)
                && left.line == right.line
        }
        (None, None) => true,
        _ => false,
    }
}

pub(super) fn current_stack_depth(
    core: &mut probe_rs::Core<'_>,
    debug_info: &DebugInfo,
) -> Result<usize, String> {
    core.spill_registers()
        .map_err(|error| format!("源码步进读取调用栈前保存寄存器失败: {error}"))?;
    let registers = DebugRegisters::from_core(core);
    let exception_handler = exception_handler_for_core(core.core_type());
    let instruction_set = core.instruction_set().ok();
    debug_info
        .unwind(
            core,
            registers,
            exception_handler.as_ref(),
            instruction_set,
            32,
        )
        .map(|frames| frames.len().max(1))
        .map_err(|error| format!("源码步进判断调用栈深度失败: {error}"))
}

pub(super) fn mask_interrupts_for_source_step(
    core: &mut probe_rs::Core<'_>,
) -> Result<Option<(RegisterId, RegisterValue)>, String> {
    // Cortex-M exposes PRIMASK as bit 0 of the packed EXTRA/EXTRA_S register.
    // Temporarily mask configurable interrupts so source stepping cannot be
    // diverted into an ISR. Other architectures simply have no such register.
    for name in ["EXTRA", "EXTRA_S"] {
        let Some(register) = core.registers().other_by_name(name) else {
            continue;
        };
        let Ok(original) = core.read_core_reg(register.id()) else {
            continue;
        };
        let Some(masked) = cortex_m_interrupt_masked(original) else {
            continue;
        };
        if core.write_core_reg(register.id(), masked).is_ok() {
            let verified: Option<RegisterValue> = core.read_core_reg(register.id()).ok();
            if verified
                .is_some_and(|value| matches!(value, RegisterValue::U32(value) if value & 1 != 0))
            {
                return Ok(Some((register.id(), original)));
            }
            let _ = core.write_core_reg(register.id(), original);
        }
    }
    if core.core_type().is_cortex_m() {
        Err("无法确认 Cortex-M PRIMASK 已生效，为避免步进进入中断，已取消本次源码步进".to_owned())
    } else {
        Ok(None)
    }
}

pub(super) fn cortex_m_interrupt_masked(value: RegisterValue) -> Option<RegisterValue> {
    match value {
        RegisterValue::U32(value) => Some(RegisterValue::U32(value | 1)),
        RegisterValue::U64(_) | RegisterValue::U128(_) => None,
    }
}

pub(super) fn restore_interrupt_mask(
    core: &mut probe_rs::Core<'_>,
    saved: Option<(RegisterId, RegisterValue)>,
) -> Result<(), String> {
    let Some((register, value)) = saved else {
        return Ok(());
    };
    core.write_core_reg(register, value)
        .map_err(|error| format!("恢复单步前中断屏蔽状态失败: {error}"))
}

pub(super) fn register_value_u64(value: RegisterValue) -> Option<u64> {
    match value {
        RegisterValue::U32(value) => Some(u64::from(value)),
        RegisterValue::U64(value) => Some(value),
        RegisterValue::U128(value) => u64::try_from(value).ok(),
    }
}

pub(super) fn source_location_view(source: &probe_rs_debug::SourceLocation) -> SourceLocationView {
    SourceLocationView {
        path: source.path.to_path().display().to_string(),
        line: source.line,
        column: source.column.map(|column| match column {
            probe_rs_debug::ColumnType::LeftEdge => 0,
            probe_rs_debug::ColumnType::Column(column) => column,
        }),
    }
}
