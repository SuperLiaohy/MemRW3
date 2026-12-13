use super::*;

use super::code::*;
use super::source_step::*;

/// Only the debug lifecycle can install or remove an owner. The Agent's
/// inspection limits expire with its session, even when the ELF is retained.
pub(super) enum DebugOwner {
    Acquisition,
    Agent(Vec<std::ops::Range<u64>>),
}

#[derive(Default)]
pub(super) struct DebugSession {
    owner: Option<DebugOwner>,
    capacity: Option<u32>,
}

impl DebugSession {
    pub(super) fn mode(&self) -> DebugMode {
        match self.owner {
            None => DebugMode::Off,
            Some(DebugOwner::Acquisition) => DebugMode::Acquisition,
            Some(DebugOwner::Agent(_)) => DebugMode::Agent,
        }
    }

    pub(super) fn capacity(&self) -> Option<u32> {
        self.capacity
    }

    pub(super) fn inspection_ram(&self) -> Option<&[std::ops::Range<u64>]> {
        match &self.owner {
            Some(DebugOwner::Agent(ram)) => Some(ram),
            _ => None,
        }
    }
}

impl ProbeWorker {
    pub(super) fn activate_debug(
        &mut self,
        owner: DebugOwner,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) {
        debug_assert_eq!(self.debug.mode(), DebugMode::Off);
        self.debug = DebugSession {
            owner: Some(owner),
            capacity: core
                .as_deref_mut()
                .and_then(|c| c.available_breakpoint_units().ok()),
        };
        self.last_step_method = None;
        self.sync_acquisition_with_target();
        self.reconcile_breakpoints(core);
    }

    /// Called after disarm, including a failed disarm. Retain failed hardware
    /// addresses so the next stop can retry the actual removal.
    pub(super) fn finish_debug_stop(&mut self, target: TargetState) {
        self.debug = DebugSession::default();
        self.last_step_method = None;
        self.invalidate_halted_data();
        self.target_state = target;
        self.sync_acquisition_with_target();
        self.reconcile_breakpoints(None);
    }

    /// There is no longer a live core on which to retry comparator removals.
    pub(super) fn disconnect_debug(&mut self) {
        self.instruction_set = None;
        self.temporary_breakpoint = None;
        self.hw_breakpoints.clear_offline();
        self.finish_debug_stop(TargetState::Disconnected);
    }

    pub(super) fn handle_debug_command(
        &mut self,
        request_id: u64,
        command: DebugCommand,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) {
        let requires_active = matches!(
            &command,
            DebugCommand::Interrupt
                | DebugCommand::Halt
                | DebugCommand::Continue
                | DebugCommand::RunTo(_)
                | DebugCommand::Step(_)
                | DebugCommand::SelectFrame { .. }
                | DebugCommand::ExpandVariable { .. }
                | DebugCommand::WriteVariable { .. }
                | DebugCommand::Refresh
        );
        if requires_active && self.debug.mode() == DebugMode::Off {
            self.last_handled_request_id = Some(request_id);
            self.publish_debug_error(Some(request_id), "请先启动 DebugPlugin".to_owned());
            return;
        }
        if requires_active
            && self.debug.mode() == DebugMode::Acquisition
            && !self.acquisition.is_requested()
        {
            self.last_handled_request_id = Some(request_id);
            self.publish_debug_error(
                Some(request_id),
                "全局采集已停止，Debug 命令已拒绝".to_owned(),
            );
            return;
        }
        self.latest_inline_disassembly = None;
        let result = match command {
            DebugCommand::Start(mode) => match core.as_deref_mut() {
                Some(active_core) => self.debug_start(active_core, mode),
                None => Err("请先连接目标设备".to_owned()),
            },
            DebugCommand::Stop => self.debug_stop(core),
            DebugCommand::Interrupt => match core.as_deref_mut() {
                Some(active_core) => self.debug_interrupt(active_core),
                None => Err("请先连接目标设备".to_owned()),
            },
            DebugCommand::Halt => match core.as_deref_mut() {
                Some(active_core) => self.debug_halt(active_core),
                None => Err("请先连接目标设备".to_owned()),
            },
            DebugCommand::Continue => match core.as_deref_mut() {
                Some(active_core) => self.debug_continue(active_core),
                None => Err("请先连接目标设备".to_owned()),
            },
            DebugCommand::RunTo(location) => match core.as_deref_mut() {
                Some(active_core) => self.debug_run_to(active_core, &location),
                None => Err("请先连接目标设备".to_owned()),
            },
            DebugCommand::Disassemble(location) => self.debug_disassemble(core, &location),
            DebugCommand::DisassembleInline { path, line } => {
                self.debug_disassemble_inline(core, &path, line);
                Ok(())
            }
            DebugCommand::Step(kind) => match core.as_deref_mut() {
                Some(active_core) => self.debug_step(active_core, kind),
                None => Err("请先连接目标设备".to_owned()),
            },
            DebugCommand::UpdateSettings(settings) => {
                self.debug_settings = settings;
                Ok(())
            }
            DebugCommand::SetBreakpoint(logical) => self.set_breakpoint(logical, core),
            DebugCommand::RemoveBreakpoint(id) => self.remove_breakpoint(id, core),
            DebugCommand::SetBreakpointEnabled { id, enabled } => {
                self.set_breakpoint_enabled(id, enabled, core)
            }
            DebugCommand::ReplaceBreakpoints(breakpoints) => {
                self.replace_breakpoints(breakpoints, core)
            }
            DebugCommand::SelectFrame {
                stop_id,
                frame_index,
            } => {
                if stop_id != self.stop_id {
                    Err("目标状态已经变化，栈帧切换请求已丢弃".to_owned())
                } else if frame_index >= self.stack.frames.len() {
                    Err("栈帧不存在或已失效".to_owned())
                } else {
                    match core.as_deref_mut() {
                        Some(active_core) => {
                            // Expand first; only switch selected_frame if expansion succeeds.
                            self.expand_frame_root(active_core, frame_index)
                                .map(|()| self.selected_frame = frame_index)
                        }
                        None => Err("请先连接目标设备".to_owned()),
                    }
                }
            }
            DebugCommand::ExpandVariable {
                stop_id,
                frame_index,
                variable_ref,
            } => {
                if stop_id != self.stop_id {
                    Err("目标状态已经变化，局部变量请求已丢弃".to_owned())
                } else {
                    match core.as_deref_mut() {
                        Some(active_core) => {
                            self.expand_variable(active_core, frame_index, variable_ref)
                        }
                        None => Err("请先连接目标设备".to_owned()),
                    }
                }
            }
            DebugCommand::WriteVariable {
                stop_id,
                frame_index,
                variable_ref,
                value,
            } => {
                if stop_id != self.stop_id {
                    Err("目标状态已经变化，局部变量写入请求已丢弃".to_owned())
                } else {
                    match core.as_deref_mut() {
                        Some(active_core) => {
                            self.write_local_variable(active_core, frame_index, variable_ref, value)
                        }
                        None => Err("请先连接目标设备".to_owned()),
                    }
                }
            }
            DebugCommand::Refresh => match core {
                Some(active_core) => self.refresh_halted_data(active_core),
                None => Err("请先连接目标设备".to_owned()),
            },
        };

        self.last_handled_request_id = Some(request_id);
        if let Err(error) = result {
            self.publish_debug_error(Some(request_id), error);
        } else {
            self.publish_debug(Some(request_id));
        }
    }

    pub(super) fn sync_acquisition_with_target(&self) {
        if matches!(
            self.target_state,
            TargetState::Running | TargetState::Sleeping | TargetState::Unknown
        ) {
            self.acquisition.resume();
        } else {
            self.acquisition.suspend();
        }
    }

    pub(super) fn debug_start(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        mode: DebugStartMode,
    ) -> Result<(), String> {
        self.last_step_method = None;
        if self.debug.mode() != DebugMode::Off {
            return Ok(());
        }
        if !self.acquisition.is_requested() {
            return Err("请先点击全局“开始”，再启动 DebugPlugin".to_owned());
        }

        self.disarm_breakpoints(Some(core))?;
        let (status, known_pc) = match mode {
            DebugStartMode::Attach => {
                let status = core
                    .status()
                    .map_err(|error| format!("Attach 时读取核心状态失败: {error}"))?;
                let pc = if status.is_halted() {
                    core.read_core_reg(core.program_counter().id())
                        .ok()
                        .and_then(register_value_u64)
                } else {
                    None
                };
                (status, pc)
            }
            DebugStartMode::Reset => {
                let information = core
                    .reset_and_halt(Duration::from_millis(500))
                    .map_err(|error| format!("Reset 启动失败: {error}"))?;
                let status = core
                    .status()
                    .map_err(|error| format!("Reset 后读取核心状态失败: {error}"))?;
                (status, Some(information.pc))
            }
        };

        self.instruction_set = core.instruction_set().ok().map(TargetIsa::from);
        self.target_state = target_state(status);
        self.activate_debug(DebugOwner::Acquisition, Some(core));
        if self.target_state.is_halted() {
            self.stop_id = self.stop_id.wrapping_add(1);
            if let Err(error) = self.refresh_halted_data_at(core, known_pc) {
                self.debug_stop(Some(core))?;
                return Err(error);
            }
        } else {
            self.invalidate_halted_data();
        }
        Ok(())
    }

    /// Run on the worker between jobs, including after a late cancellation.
    /// A stopped server cannot leave an orphaned debug session on the probe.
    pub(super) fn finish_returned_debug(&mut self, core: Option<&mut probe_rs::Core<'_>>) {
        if self.debug.mode() == DebugMode::Agent
            && self.observer.upgrade().is_none_or(|c| c.return_pending())
        {
            self.end_sampling(core, None);
        }
    }

    /// A FIFO barrier. Neither direction of control transfer inherits a live debugger.
    pub(super) fn end_sampling(
        &mut self,
        core: Option<&mut probe_rs::Core<'_>>,
        handoff: Option<Handoff>,
    ) {
        if let Err(error) = self.debug_stop(core) {
            self.publish_debug_error(None, error);
            return; // The uncompleted handoff faults the controller.
        }
        self.publish_debug(None);
        if let Some(transfer) = handoff {
            self.observer = transfer.complete(self.build_snapshot(), self.verified_digest.clone());
        }
    }

    pub(super) fn debug_stop(
        &mut self,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        if self.debug.mode() == DebugMode::Off
            && self.temporary_breakpoint.is_none()
            && self.hw_breakpoints.is_empty()
        {
            return Ok(());
        }
        let cleanup = self.disarm_breakpoints(core.as_deref_mut());
        let target = if let Some(active_core) = core {
            active_core
                .status()
                .map(target_state)
                .unwrap_or(TargetState::Unknown)
        } else {
            TargetState::Disconnected
        };
        self.finish_debug_stop(target);
        cleanup
    }

    pub(super) fn debug_halt(&mut self, core: &mut probe_rs::Core<'_>) -> Result<(), String> {
        let info = core
            .halt(Duration::from_millis(200))
            .map_err(|error| format!("暂停目标失败: {error}"))?;
        let status = core
            .status()
            .map_err(|error| format!("读取暂停后状态失败: {error}"))?;
        let new_state = target_state(status);
        if !new_state.is_halted() {
            return Err(format!("暂停命令完成后目标状态异常：{new_state:?}"));
        }
        self.acquisition.suspend();
        self.clear_temporary_breakpoint(core)?;
        self.target_state = new_state;
        self.stop_id = self.stop_id.wrapping_add(1);
        self.refresh_halted_data_at(core, Some(info.pc))
    }

    pub(super) fn debug_interrupt(&mut self, core: &mut probe_rs::Core<'_>) -> Result<(), String> {
        let pc = if core
            .status()
            .map_err(|error| format!("打断步进时读取核心状态失败: {error}"))?
            .is_halted()
        {
            core.read_core_reg(core.program_counter().id())
                .and_then(|value: RegisterValue| value.try_into())
                .map_err(|error| format!("打断步进时读取 PC 失败: {error}"))?
        } else {
            core.halt(Duration::from_millis(500))
                .map_err(|error| format!("打断步进时暂停目标失败: {error}"))?
                .pc
        };
        self.clear_temporary_breakpoint(core)?;
        self.acquisition.suspend();
        self.target_state = TargetState::Halted {
            reason: ModelHaltReason::UserInterrupt,
        };
        self.stop_id = self.stop_id.wrapping_add(1);
        self.refresh_halted_data_at(core, Some(pc))
    }

    pub(super) fn debug_continue(&mut self, core: &mut probe_rs::Core<'_>) -> Result<(), String> {
        self.last_step_method = None;
        if !self.target_state.is_halted() {
            return Err("目标未处于暂停状态".to_owned());
        }
        self.clear_temporary_breakpoint(core)?;
        core.run()
            .map_err(|error| format!("继续运行失败: {error}"))?;
        let status = core
            .status()
            .map_err(|error| format!("读取继续后状态失败: {error}"))?;
        self.target_state = target_state(status);
        if self.target_state.is_halted() {
            self.acquisition.suspend();
            self.stop_id = self.stop_id.wrapping_add(1);
            self.refresh_halted_data(core)
        } else {
            self.invalidate_halted_data();
            self.sync_acquisition_with_target();
            Ok(())
        }
    }

    pub(super) fn debug_run_to(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        location: &CodeLocation,
    ) -> Result<(), String> {
        self.last_step_method = None;
        if !self.target_state.is_halted() {
            return Err("运行到光标前必须先暂停目标".to_owned());
        }
        self.clear_temporary_breakpoint(core)?;
        let resolution = self.resolve_code_location(location, false)?;
        let address = resolution.address;
        self.hw_breakpoints
            .acquire(core, address)
            .map_err(|error| format!("设置临时断点失败: {error}"))?;
        self.temporary_breakpoint = Some(address);

        let run_result = (|| {
            core.run()?;
            core.status()
        })();
        let status = match run_result {
            Ok(status) => status,
            Err(error) => {
                self.clear_temporary_breakpoint(core)?;
                return Err(format!("运行到光标失败: {error}"));
            }
        };
        self.target_state = target_state(status);
        if self.target_state.is_halted() {
            self.acquisition.suspend();
            self.clear_temporary_breakpoint(core)?;
            self.stop_id = self.stop_id.wrapping_add(1);
            self.refresh_halted_data(core)
        } else {
            self.invalidate_halted_data();
            self.sync_acquisition_with_target();
            Ok(())
        }
    }

    pub(super) fn debug_disassemble(
        &mut self,
        core: Option<&mut probe_rs::Core<'_>>,
        location: &CodeLocation,
    ) -> Result<(), String> {
        self.latest_instructions = self.disassemble_location(core, location)?;
        Ok(())
    }

    pub(super) fn debug_disassemble_inline(
        &mut self,
        core: Option<&mut probe_rs::Core<'_>>,
        path: &str,
        line: u64,
    ) {
        let canonical_path = self.source_index.canonicalize_runtime_path(path);
        let location = CodeLocation::Source {
            path: canonical_path.clone(),
            line,
            column: None,
        };
        let result = self.disassemble_location(core, &location).map(|insns| {
            insns
                .into_iter()
                .map(|mut insn| {
                    if let Some(src) = insn.source.take() {
                        insn.source = Some(self.source_index.canonicalize_location(src));
                    }
                    insn
                })
                .filter(|insn| {
                    insn.source
                        .as_ref()
                        .is_some_and(|src| src.path == canonical_path && src.line == Some(line))
                })
                .collect::<Vec<_>>()
        });
        self.latest_inline_disassembly = Some(InlineDisassemblyResponse {
            path: canonical_path,
            line,
            result,
        });
    }

    fn disassemble_location(
        &self,
        mut core: Option<&mut probe_rs::Core<'_>>,
        location: &CodeLocation,
    ) -> Result<Vec<InstructionView>, String> {
        let address = self.resolve_code_location(location, false)?.address;
        let debug_info = self.debug_info.as_ref();
        let runtime_isa = core
            .as_deref_mut()
            .and_then(|active_core| active_core.instruction_set().ok());
        let little_endian = self
            .program_code
            .as_ref()
            .map(|code| code.little_endian)
            .or_else(|| debug_info.map(|info| info.endianness() == gimli::RunTimeEndian::Little))
            .unwrap_or(true);
        let from_elf = self
            .program_code
            .as_ref()
            .filter(|code| code.contains_address(address, runtime_isa))
            .and_then(|code| {
                code.disassemble(Some(address), debug_info, runtime_isa)
                    .ok()
            });
        let live = || {
            if !self.target_state.is_halted() {
                return None;
            }
            core.as_deref_mut().and_then(|active_core| {
                disassemble_around_pc(active_core, debug_info, address, little_endian).ok()
            })
        };
        from_elf
            .or_else(live)
            .ok_or_else(|| format!("无法读取或反汇编 0x{address:08X} 附近的代码"))
    }

    pub(super) fn debug_step(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        kind: StepKind,
    ) -> Result<(), String> {
        self.last_step_method = None;
        if !self.target_state.is_halted() {
            return Err("单步前必须先暂停目标".to_owned());
        }
        self.clear_temporary_breakpoint(core)?;
        let runtime_isa = core.instruction_set().ok();
        let target_isa = runtime_isa.map(TargetIsa::from).or(self.instruction_set);
        let origin_pc = core
            .read_core_reg(core.program_counter().id())
            .and_then(|value: RegisterValue| value.try_into())
            .map_err(|error| format!("读取单步前 PC 失败: {error}"))?;

        let (status, actual_pc) = if kind == StepKind::Instruction {
            self.last_step_method = Some(StepExecutionMethod::SingleStep);
            let information = core
                .step()
                .map_err(|error| format!("单指令执行失败: {error}"))?;
            let status = core
                .status()
                .map_err(|error| format!("读取单步后状态失败: {error}"))?;
            (status, information.pc)
        } else {
            let installed_breakpoints = self.suspend_user_breakpoints(core)?;
            let mut step_method = StepExecutionMethod::SingleStep;
            let step_out_target = (kind == StepKind::Out)
                .then(|| {
                    if self
                        .stack
                        .frames
                        .first()
                        .is_some_and(|frame| frame.is_inlined)
                    {
                        return None;
                    }
                    // Skip hardware-accelerated Step Out across exception frames
                    // where the stacked PC is an exact return address rather than
                    // a `bl` call-site requiring `+2`.
                    if self
                        .stack
                        .frames
                        .iter()
                        .skip(1)
                        .take_while(|frame| frame.is_inlined || is_exception_frame(frame))
                        .any(is_exception_frame)
                    {
                        return None;
                    }
                    let instruction_set = runtime_isa
                        .or_else(|| self.program_code.as_ref().map(|c| c.instruction_set))?;
                    self.stack
                        .frames
                        .iter()
                        .skip(1)
                        .find(|frame| !frame.is_inlined)
                        .filter(|frame| !is_exception_frame(frame))
                        .and_then(|frame| register_value_u64(frame.pc))
                        .and_then(|pc| unwind_caller_resume_address(pc, instruction_set))
                        .filter(|target| {
                            self.program_code
                                .as_ref()
                                .is_some_and(|code| code.contains_address(*target, runtime_isa))
                        })
                })
                .flatten();
            let step_result = (|| -> Result<(CoreStatus, u64), String> {
                let debug_info = self
                    .debug_info
                    .as_ref()
                    .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
                single_step_source(
                    core,
                    debug_info,
                    &self.step_interrupt,
                    SourceStepPlan {
                        kind,
                        origin_pc,
                        program_code: self.program_code.as_ref(),
                        ram: self.debug.inspection_ram(),
                        step_out_target,
                        force_mask_primask: self.debug_settings.force_mask_primask,
                        step_breakpoint: &mut self.temporary_breakpoint,
                    },
                    &mut step_method,
                )
            })();
            if let Some(address) = self.temporary_breakpoint {
                self.hw_breakpoints.track_installed(address);
            }
            self.last_step_method = Some(step_method);
            let restore_breakpoints = self.restore_user_breakpoints(core, &installed_breakpoints);
            match (step_result, restore_breakpoints) {
                (Ok(result), Ok(())) => result,
                (Err(error), Ok(())) => return Err(self.refresh_after_step_error(core, error)),
                (Ok(_), Err(error)) => return Err(self.refresh_after_step_error(core, error)),
                (Err(step_error), Err(restore_error)) => {
                    return Err(self
                        .refresh_after_step_error(core, format!("{step_error}；{restore_error}")));
                }
            }
        };
        if kind != StepKind::Instruction
            && status.is_halted()
            && normalize_code_address_for_isa(actual_pc, target_isa)
                == normalize_code_address_for_isa(origin_pc, target_isa)
        {
            return Err(self.refresh_after_step_error(
                core,
                format!(
                    "源码单步没有找到可靠的下一落点，目标仍停在 0x{actual_pc:08X}；请使用指令步进"
                ),
            ));
        }
        self.target_state = target_state(status);
        if self.target_state.is_halted() {
            let normalized_actual = normalize_code_address_for_isa(actual_pc, target_isa);
            let hit_user_breakpoint = self.breakpoints.values().any(|breakpoint| {
                breakpoint.enabled
                    && breakpoint.verified
                    && breakpoint
                        .address
                        .map(|addr| normalize_code_address_for_isa(addr, target_isa))
                        == Some(normalized_actual)
            });
            if let CoreStatus::Halted(reason) = status
                && matches!(
                    reason,
                    HaltReason::Step
                        | HaltReason::Request
                        | HaltReason::Breakpoint(BreakpointCause::Unknown)
                )
            {
                self.target_state = TargetState::Halted {
                    reason: if hit_user_breakpoint {
                        ModelHaltReason::UserBreakpoint
                    } else if kind == StepKind::Instruction {
                        ModelHaltReason::Step
                    } else {
                        ModelHaltReason::SourceStep
                    },
                };
            }
            self.acquisition.suspend();
            self.stop_id = self.stop_id.wrapping_add(1);
            self.refresh_halted_data_at(core, Some(actual_pc))
        } else {
            self.invalidate_halted_data();
            self.sync_acquisition_with_target();
            Err(format!(
                "单步命令结束后目标没有暂停，当前状态：{:?}",
                self.target_state
            ))
        }
    }

    /// A cancelled or failed source step may already have changed PC or registers.
    /// Refresh the real target state before returning the error so the UI never
    /// keeps stale locals, registers, or a stale stop_id.
    pub(super) fn refresh_after_step_error(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        error: String,
    ) -> String {
        let observed = (|| {
            let mut status = core.status()?;
            if !status.is_halted() {
                core.halt(Duration::from_millis(500))?;
                status = core.status()?;
            }
            Ok::<CoreStatus, probe_rs::Error>(status)
        })();

        match observed {
            Ok(status) => {
                self.target_state = target_state(status);
                self.sync_acquisition_with_target();
                if status.is_halted() {
                    self.stop_id = self.stop_id.wrapping_add(1);
                    if let Err(refresh_error) = self.refresh_halted_data(core) {
                        return format!("{error}；刷新实际停止位置失败: {refresh_error}");
                    }
                } else {
                    self.invalidate_halted_data();
                }
                error
            }
            Err(status_error) => {
                self.target_state = TargetState::Unknown;
                self.invalidate_halted_data();
                format!("{error}；无法确认单步后的目标状态: {status_error}")
            }
        }
    }

    pub(super) fn suspend_user_breakpoints(
        &mut self,
        core: &mut probe_rs::Core<'_>,
    ) -> Result<Vec<u64>, String> {
        let addresses = self.hw_breakpoints.unique_addresses();
        let mut cleared = Vec::new();
        for address in &addresses {
            if let Err(error) = core.clear_hw_breakpoint(*address) {
                let message = format!("源码步进前暂时卸载用户断点 0x{address:08X} 失败: {error}");
                return Err(match self.restore_user_breakpoints(core, &cleared) {
                    Ok(()) => message,
                    Err(restore) => format!("{message}；{restore}"),
                });
            }
            cleared.push(*address);
        }
        Ok(addresses)
    }

    pub(super) fn restore_user_breakpoints(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        addresses: &[u64],
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        for address in addresses {
            if self.temporary_breakpoint == Some(*address) {
                // A failed step comparator removal still covers this user address.
                continue;
            }
            if let Err(error) = core.set_hw_breakpoint(*address) {
                errors.push(format!("0x{address:08X}: {error}"));
                self.hw_breakpoints.remove_address_tracking(*address);
                if self.temporary_breakpoint == Some(*address) {
                    self.temporary_breakpoint = None;
                }
                for breakpoint in self.breakpoints.values_mut() {
                    if breakpoint.address == Some(*address) {
                        breakpoint.verified = false;
                        breakpoint.status =
                            BreakpointStatus::Error(format!("源码步进后恢复失败: {error}"));
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("源码步进后恢复用户断点失败: {}", errors.join("；")))
        }
    }
}
