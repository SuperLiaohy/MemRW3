use super::*;

use super::code::DecodedInstruction;

const SOURCE_STEP_UNWIND_LIMIT: usize = 128;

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

pub(super) fn normalize_code_address_for_isa(address: u64, isa: Option<TargetIsa>) -> u64 {
    match isa {
        Some(isa) => isa.normalize_code_address(address),
        None => address & !1,
    }
}

pub(super) struct SourceStepPlan<'a> {
    pub(super) kind: StepKind,
    pub(super) origin_pc: u64,
    pub(super) program_code: Option<&'a ProgramCode>,
    pub(super) step_out_target: Option<u64>,
    pub(super) force_mask_primask: bool,
}

pub(super) fn single_step_source(
    core: &mut probe_rs::Core<'_>,
    debug_info: &DebugInfo,
    step_interrupt: &StepInterruptState,
    plan: SourceStepPlan<'_>,
    step_method: &mut StepExecutionMethod,
) -> Result<(CoreStatus, u64), String> {
    let SourceStepPlan {
        kind,
        origin_pc,
        program_code,
        step_out_target,
        force_mask_primask,
    } = plan;
    let runtime_isa = core.instruction_set().ok();
    let target_isa = runtime_isa.map(TargetIsa::from_probe_rs);
    let normalized_origin_pc = normalize_code_address_for_isa(origin_pc, target_isa);
    let origin = debug_info
        .get_source_location(normalized_origin_pc)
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
    let mut previous_pc = normalized_origin_pc;
    let mut last_location = Some(origin.clone());

    // Step Out has a reliable unwind-derived return PC in the common non-exception case.
    // Run to it BEFORE masking PRIMASK so interrupts keep servicing RTOS/delays normally.
    if kind == StepKind::Out
        && let Some(target) = step_out_target.filter(|target| *target != previous_pc)
        && let Some(expected_origin_depth) = origin_depth
    {
        if let Some((status, pc, reached_target)) = run_to_step_target(
            core,
            target,
            target_isa,
            step_interrupt,
            step_method,
            started,
        )? {
            if !reached_target {
                return Ok((status, pc));
            }
            // Guard against recursive functions: only stop if stack depth actually
            // shrank below the originating frame.
            let depth = current_stack_depth(core, debug_info)?;
            if depth < expected_origin_depth {
                return Ok((CoreStatus::Halted(HaltReason::Request), pc));
            }
            previous_pc = normalize_code_address_for_isa(pc, target_isa);
            last_location = debug_info
                .get_source_location(previous_pc)
                .as_ref()
                .map(source_location_view)
                .filter(valid_source_location);
        }
    }

    let mut interrupt_mask = if force_mask_primask {
        mask_interrupts_for_source_step(core)?
    } else {
        None
    };

    let result = (|| {
        for step_count in 1..=SOURCE_STEP_INSTRUCTION_LIMIT {
            if started.elapsed() >= SOURCE_STEP_TIME_LIMIT {
                return Err(format!(
                    "源码{kind:?}超过 {} 秒仍未到达有效停止位置",
                    SOURCE_STEP_TIME_LIMIT.as_secs()
                ));
            }
            check_step_interrupt(step_interrupt)?;

            // When Step Over reaches a direct call, run to its fall-through
            // address. Interrupts are restored while the callee runs so
            // delay/RTOS code can make progress normally.
            if kind == StepKind::Over
                && let Some(decoded) = program_code
                    .and_then(|code| code.decode_instruction_at(previous_pc, runtime_isa))
                && decoded.is_call
                && let Some(target) = decoded.fallthrough_address(target_isa)
                && target_instruction_matches_decoded(core, &decoded, target_isa)
            {
                restore_interrupt_mask(core, interrupt_mask.take())?;
                if let Some((status, pc, reached_target)) = run_to_step_target(
                    core,
                    target,
                    target_isa,
                    step_interrupt,
                    step_method,
                    started,
                )? {
                    if !reached_target {
                        return Ok((status, pc));
                    }
                    previous_pc = normalize_code_address_for_isa(pc, target_isa);
                    let current = debug_info
                        .get_source_location(previous_pc)
                        .as_ref()
                        .map(source_location_view)
                        .filter(valid_source_location);
                    let depth = current_stack_depth(core, debug_info)?;
                    if current.is_some()
                        && !same_source_line(current.as_ref(), Some(&origin))
                        && depth <= origin_depth.unwrap_or(1)
                    {
                        return Ok((CoreStatus::Halted(HaltReason::Request), pc));
                    }
                    last_location = current;
                    if force_mask_primask {
                        interrupt_mask = mask_interrupts_for_source_step(core)?;
                    }
                    continue;
                }
                if force_mask_primask {
                    interrupt_mask = mask_interrupts_for_source_step(core)?;
                }
            }

            let information = core.step().map_err(|error| {
                format!("源码{kind:?}的第 {step_count} 次指令步进失败: {error}")
            })?;
            check_step_interrupt(step_interrupt)?;
            let pc = normalize_code_address_for_isa(information.pc, target_isa);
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
                    let expected_depth = origin_depth.unwrap_or(1);
                    let depth = (current.is_some() && left_origin)
                        .then(|| current_stack_depth(core, debug_info))
                        .transpose()?;
                    if depth.is_some_and(|depth| depth <= expected_depth) {
                        return Ok((status, information.pc));
                    }
                    if step_count % 4 == 0
                        && current_stack_depth(core, debug_info)? < expected_depth
                    {
                        return Ok((status, information.pc));
                    }
                }
                StepKind::Out => {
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

pub(super) fn is_exception_frame(frame: &StackFrame) -> bool {
    let name = frame.function_name.to_ascii_lowercase();
    name.contains("exception") || name.contains("handler") && name.starts_with('<')
}

pub(super) fn target_instruction_matches_decoded(
    core: &mut probe_rs::Core<'_>,
    instruction: &DecodedInstruction,
    isa: Option<TargetIsa>,
) -> bool {
    if instruction.raw_bytes.is_empty() {
        return false;
    }
    let address = normalize_code_address_for_isa(instruction.address, isa);
    let mut actual = vec![0u8; instruction.raw_bytes.len()];
    core.read(address, &mut actual).is_ok() && actual == instruction.raw_bytes
}

/// Returns `Ok(None)` only when no hardware comparator is available while the
/// probe link is healthy; callers then fall back to instruction stepping. Any
/// installed breakpoint is always removed before returning.
pub(super) fn run_to_step_target(
    core: &mut probe_rs::Core<'_>,
    target: u64,
    isa: Option<TargetIsa>,
    step_interrupt: &StepInterruptState,
    step_method: &mut StepExecutionMethod,
    started: Instant,
) -> Result<Option<(CoreStatus, u64, bool)>, String> {
    let target = normalize_code_address_for_isa(target, isa);
    if let Err(bp_error) = core.set_hw_breakpoint(target) {
        // Distinguish comparator exhaustion (link alive -> fall back to single-step)
        // from real SWD/USB communication failure (propagate error).
        return match core.status() {
            Ok(_) => Ok(None),
            Err(status_error) => Err(format!(
                "加速步进设置硬件断点失败且链路异常: {bp_error} ({status_error})"
            )),
        };
    }
    *step_method = StepExecutionMethod::HardwareBreakpoint;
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
            if matches!(status, CoreStatus::LockedUp) {
                let pc = core
                    .read_core_reg(core.program_counter().id())
                    .ok()
                    .and_then(register_value_u64)
                    .unwrap_or_default();
                return Ok((status, pc, false));
            }
            if status.is_halted() {
                let pc: u64 = core
                    .read_core_reg(core.program_counter().id())
                    .map_err(|error| format!("读取加速步进停止 PC 失败: {error}"))?;
                let fault_or_special = matches!(
                    status,
                    CoreStatus::Halted(
                        HaltReason::Exception
                            | HaltReason::Watchpoint
                            | HaltReason::Breakpoint(
                                BreakpointCause::Software | BreakpointCause::Semihosting(_)
                            )
                    )
                );
                let reached_target =
                    !fault_or_special && normalize_code_address_for_isa(pc, isa) == target;
                return Ok((status, pc, reached_target));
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

pub(super) fn check_step_interrupt(step_interrupt: &StepInterruptState) -> Result<(), String> {
    match step_interrupt.highest_pending() {
        None => Ok(()),
        Some(StepInterruptKind::Halt) => Err("源码步进已收到手动打断请求".to_owned()),
        Some(StepInterruptKind::Stop) => Err("源码步进已收到停止或断开请求".to_owned()),
        Some(StepInterruptKind::Reset) => Err("源码步进已收到复位请求".to_owned()),
        Some(StepInterruptKind::Shutdown) => Err("源码步进已收到退出请求".to_owned()),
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
            SOURCE_STEP_UNWIND_LIMIT,
        )
        .map(|frames| frames.len().max(1))
        .map_err(|error| format!("源码步进判断调用栈深度失败: {error}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SavedPrimask {
    register: RegisterId,
}

/// Optional Cortex-M `PRIMASK` compatibility masking.
///
/// Only engages when `PRIMASK` (bit 0 of `EXTRA`/`EXTRA_NS`/`EXTRA_S`) is
/// currently `0`, and restores ONLY bit 0 via read-modify-write so changes made
/// during stepping to `CONTROL` (`FPCA`, `SPSEL`, `nPRIV`), `BASEPRI`, and
/// `FAULTMASK` are never clobbered.
pub(super) fn mask_interrupts_for_source_step(
    core: &mut probe_rs::Core<'_>,
) -> Result<Option<SavedPrimask>, String> {
    if !core.core_type().is_cortex_m() {
        return Ok(None);
    }
    for name in ["EXTRA", "EXTRA_NS", "EXTRA_S"] {
        let Some(register) = core.registers().other_by_name(name) else {
            continue;
        };
        let Ok(original) = core.read_core_reg(register.id()) else {
            continue;
        };
        let Some((masked, already_masked)) = cortex_m_primask_set_bit0(original) else {
            continue;
        };
        if already_masked {
            // Target firmware already has PRIMASK == 1; do not alter or unmask it.
            return Ok(None);
        }
        if core.write_core_reg(register.id(), masked).is_ok() {
            let verified: Option<RegisterValue> = core.read_core_reg(register.id()).ok();
            if verified
                .is_some_and(|value| matches!(value, RegisterValue::U32(value) if value & 1 != 0))
            {
                return Ok(Some(SavedPrimask {
                    register: register.id(),
                }));
            }
            // Verification failed; clear bit 0 safely via RMW.
            if let Some(current) = verified.and_then(cortex_m_primask_clear_bit0) {
                let _ = core.write_core_reg(register.id(), current);
            }
        }
    }
    Err("无法确认 Cortex-M PRIMASK 已生效，为避免步进进入中断，已取消本次源码步进".to_owned())
}

pub(super) fn cortex_m_primask_set_bit0(value: RegisterValue) -> Option<(RegisterValue, bool)> {
    match value {
        RegisterValue::U32(raw) => Some((RegisterValue::U32(raw | 1), raw & 1 != 0)),
        RegisterValue::U64(_) | RegisterValue::U128(_) => None,
    }
}

pub(super) fn cortex_m_primask_clear_bit0(value: RegisterValue) -> Option<RegisterValue> {
    match value {
        RegisterValue::U32(raw) => Some(RegisterValue::U32(raw & !1)),
        RegisterValue::U64(_) | RegisterValue::U128(_) => None,
    }
}

pub(super) fn restore_interrupt_mask(
    core: &mut probe_rs::Core<'_>,
    saved: Option<SavedPrimask>,
) -> Result<(), String> {
    let Some(saved) = saved else {
        return Ok(());
    };
    let current: RegisterValue = core
        .read_core_reg(saved.register)
        .map_err(|error| format!("恢复 PRIMASK 前读取 EXTRA 寄存器失败: {error}"))?;
    let restored = cortex_m_primask_clear_bit0(current)
        .ok_or_else(|| "EXTRA 寄存器位宽异常，无法安全恢复 PRIMASK".to_owned())?;
    core.write_core_reg(saved.register, restored)
        .map_err(|error| format!("恢复单步前 PRIMASK 状态失败: {error}"))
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
