use super::*;

use super::code::*;
use super::source_step::*;

impl ProbeWorker {
    pub(super) fn handle_debug_command(&mut self, request_id: u64, command: DebugCommand) {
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
        if requires_active && !self.debug_active {
            self.last_handled_request_id = Some(request_id);
            self.debug_revision = self.debug_revision.wrapping_add(1);
            let mut snapshot = self.build_snapshot();
            snapshot.last_error = Some("请先启动 DebugPlugin".to_owned());
            self.emit(ProbeEvent::DebugUpdated {
                request_id: Some(request_id),
                snapshot: Box::new(snapshot),
            });
            return;
        }
        if requires_active && !self.acquisition_requested.load(Ordering::Acquire) {
            self.last_handled_request_id = Some(request_id);
            self.debug_revision = self.debug_revision.wrapping_add(1);
            let mut snapshot = self.build_snapshot();
            snapshot.last_error = Some("全局采集已停止，Debug 命令已拒绝".to_owned());
            self.emit(ProbeEvent::DebugUpdated {
                request_id: Some(request_id),
                snapshot: Box::new(snapshot),
            });
            return;
        }
        let result = match command {
            DebugCommand::Start(mode) => self.debug_start(mode),
            DebugCommand::Stop => {
                self.step_interrupt
                    .store(STEP_INTERRUPT_NONE, Ordering::Release);
                self.debug_stop()
            }
            DebugCommand::Interrupt => {
                self.step_interrupt
                    .store(STEP_INTERRUPT_NONE, Ordering::Release);
                self.debug_interrupt()
            }
            DebugCommand::Halt => self.debug_halt(),
            DebugCommand::Continue => self.debug_continue(),
            DebugCommand::RunTo(location) => self.debug_run_to(&location),
            DebugCommand::Disassemble(location) => self.debug_disassemble(&location),
            DebugCommand::Step(kind) => self.debug_step(kind),
            DebugCommand::UpdateSettings(settings) => {
                self.debug_settings = settings;
                Ok(())
            }
            DebugCommand::SetBreakpoint(logical) => {
                self.breakpoints.insert(
                    logical.id,
                    BreakpointView {
                        id: logical.id,
                        spec: logical.spec,
                        address: None,
                        enabled: logical.enabled,
                        verified: false,
                        status: if logical.enabled {
                            BreakpointStatus::Pending
                        } else {
                            BreakpointStatus::Disabled
                        },
                        relocation: None,
                        resolved_source: None,
                    },
                );
                self.install_breakpoint(logical.id)
            }
            DebugCommand::RemoveBreakpoint(id) => self.remove_breakpoint(id),
            DebugCommand::SetBreakpointEnabled { id, enabled } => {
                self.set_breakpoint_enabled(id, enabled)
            }
            DebugCommand::ReplaceBreakpoints(breakpoints) => self.replace_breakpoints(breakpoints),
            DebugCommand::SelectFrame {
                stop_id,
                frame_index,
            } => {
                if stop_id != self.stop_id {
                    Err("目标状态已经变化，栈帧切换请求已丢弃".to_owned())
                } else if frame_index < self.stack_frames.len() {
                    self.selected_frame = frame_index;
                    self.expand_frame_root(frame_index)
                } else {
                    Err("栈帧不存在或已失效".to_owned())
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
                    self.expand_variable(frame_index, variable_ref)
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
                    self.write_local_variable(frame_index, variable_ref, value)
                }
            }
            DebugCommand::Refresh => self.refresh_halted_data(),
        };

        self.last_handled_request_id = Some(request_id);
        if let Err(error) = result {
            self.debug_revision = self.debug_revision.wrapping_add(1);
            let mut snapshot = self.build_snapshot();
            snapshot.last_error = Some(error);
            self.emit(ProbeEvent::DebugUpdated {
                request_id: Some(request_id),
                snapshot: Box::new(snapshot),
            });
        } else {
            self.publish_debug(Some(request_id));
        }
    }

    pub(super) fn debug_start(&mut self, mode: DebugStartMode) -> Result<(), String> {
        self.last_step_method = None;
        if self.debug_active {
            return Ok(());
        }
        if !self.probe.connected {
            return Err("请先连接目标设备".to_owned());
        }
        if !self.acquisition_requested.load(Ordering::Acquire) {
            return Err("请先点击全局“开始”，再启动 DebugPlugin".to_owned());
        }

        self.clear_temporary_breakpoint();
        let (status, known_pc) = {
            let core = self
                .probe
                .core_mut()
                .map_err(|error| format!("启动调试时获取核心失败: {error}"))?;
            match mode {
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
            }
        };

        self.debug_active = true;
        self.breakpoint_capacity = self.probe.breakpoint_capacity().ok();
        self.target_state = target_state(status);
        self.reconcile_breakpoints();
        if self.target_state.is_halted() {
            self.running.store(false, Ordering::Release);
            self.stop_id = self.stop_id.wrapping_add(1);
            self.refresh_halted_data_at(known_pc)?;
        } else {
            self.invalidate_halted_data();
        }
        Ok(())
    }

    pub(super) fn debug_stop(&mut self) -> Result<(), String> {
        self.last_step_method = None;
        if !self.debug_active {
            return Ok(());
        }
        self.clear_temporary_breakpoint();
        self.clear_installed_breakpoints();
        self.debug_active = false;
        self.breakpoint_capacity = None;
        self.invalidate_halted_data();
        self.reconcile_breakpoints();
        Ok(())
    }

    pub(super) fn debug_halt(&mut self) -> Result<(), String> {
        if !self.probe.connected {
            return Err("请先连接目标设备".to_owned());
        }
        self.running.store(false, Ordering::Release);
        let (info, status) = {
            let core = self
                .probe
                .core_mut()
                .map_err(|error| format!("获取核心失败: {error}"))?;
            let info = core
                .halt(Duration::from_millis(200))
                .map_err(|error| format!("暂停目标失败: {error}"))?;
            let status = core
                .status()
                .map_err(|error| format!("读取暂停后状态失败: {error}"))?;
            (info, status)
        };
        self.clear_temporary_breakpoint();
        self.target_state = target_state(status);
        if !self.target_state.is_halted() {
            return Err(format!(
                "暂停命令完成后目标状态异常：{:?}",
                self.target_state
            ));
        }
        self.stop_id = self.stop_id.wrapping_add(1);
        self.refresh_halted_data_at(Some(info.pc))
    }

    pub(super) fn debug_interrupt(&mut self) -> Result<(), String> {
        if !self.probe.connected {
            return Err("请先连接目标设备".to_owned());
        }
        let pc = {
            let core = self
                .probe
                .core_mut()
                .map_err(|error| format!("打断步进时获取核心失败: {error}"))?;
            if core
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
            }
        };
        self.running.store(false, Ordering::Release);
        self.target_state = TargetState::Halted {
            reason: ModelHaltReason::UserInterrupt,
        };
        self.stop_id = self.stop_id.wrapping_add(1);
        self.refresh_halted_data_at(Some(pc))
    }

    pub(super) fn debug_continue(&mut self) -> Result<(), String> {
        self.last_step_method = None;
        if !self.target_state.is_halted() {
            return Err("目标未处于暂停状态".to_owned());
        }
        let status = {
            let core = self
                .probe
                .core_mut()
                .map_err(|error| format!("获取核心失败: {error}"))?;
            core.run()
                .map_err(|error| format!("继续运行失败: {error}"))?;
            core.status()
                .map_err(|error| format!("读取继续后状态失败: {error}"))?
        };
        self.target_state = target_state(status);
        if self.target_state.is_halted() {
            self.running.store(false, Ordering::Release);
            self.stop_id = self.stop_id.wrapping_add(1);
            self.refresh_halted_data()
        } else {
            self.invalidate_halted_data();
            if self.acquisition_requested.load(Ordering::Acquire)
                && matches!(
                    self.target_state,
                    TargetState::Running | TargetState::Sleeping
                )
            {
                self.running.store(true, Ordering::Release);
            } else {
                self.running.store(false, Ordering::Release);
            }
            Ok(())
        }
    }

    pub(super) fn debug_run_to(&mut self, location: &CodeLocation) -> Result<(), String> {
        if !self.target_state.is_halted() {
            return Err("运行到光标前必须先暂停目标".to_owned());
        }
        let resolution = self.resolve_code_location(location, false)?;
        let address = resolution.address;
        let already_installed = self.breakpoints.values().any(|breakpoint| {
            breakpoint.enabled && breakpoint.verified && breakpoint.address == Some(address)
        });
        if !already_installed {
            self.probe
                .set_hw_breakpoint(address)
                .map_err(|error| format!("设置临时断点失败: {error}"))?;
            self.temporary_breakpoint = Some(address);
        }
        let run_result = (|| {
            let core = self.probe.core_mut()?;
            core.run()?;
            core.status()
        })();
        let status = match run_result {
            Ok(status) => status,
            Err(error) => {
                self.clear_temporary_breakpoint();
                return Err(format!("运行到光标失败: {error}"));
            }
        };
        self.target_state = target_state(status);
        if self.target_state.is_halted() {
            self.running.store(false, Ordering::Release);
            self.clear_temporary_breakpoint();
            self.stop_id = self.stop_id.wrapping_add(1);
            self.refresh_halted_data()
        } else {
            self.invalidate_halted_data();
            if self.acquisition_requested.load(Ordering::Acquire) {
                self.running.store(true, Ordering::Release);
            }
            Ok(())
        }
    }

    pub(super) fn debug_disassemble(&mut self, location: &CodeLocation) -> Result<(), String> {
        let address = self.resolve_code_location(location, false)?.address;
        let debug_info = self.debug_info.as_ref();
        let from_elf = self
            .program_code
            .as_ref()
            .filter(|code| code.contains_address(address))
            .and_then(|code| code.disassemble(Some(address), debug_info).ok());
        let live = || {
            if !self.target_state.is_halted() {
                return None;
            }
            self.probe
                .core_mut()
                .ok()
                .and_then(|core| disassemble_around_pc(core, debug_info, address).ok())
        };
        self.latest_instructions = from_elf
            .or_else(live)
            .or_else(|| {
                self.program_code
                    .as_ref()
                    .and_then(|code| code.disassemble(Some(address), debug_info).ok())
            })
            .ok_or_else(|| format!("无法读取或反汇编 0x{address:08X} 附近的代码"))?;
        Ok(())
    }

    pub(super) fn debug_step(&mut self, kind: StepKind) -> Result<(), String> {
        self.last_step_method = None;
        if !self.target_state.is_halted() {
            return Err("单步前必须先暂停目标".to_owned());
        }
        let origin_pc = {
            let core = self
                .probe
                .core_mut()
                .map_err(|error| format!("获取核心失败: {error}"))?;
            core.read_core_reg(core.program_counter().id())
                .and_then(|value: RegisterValue| value.try_into())
                .map_err(|error| format!("读取单步前 PC 失败: {error}"))?
        };

        let (status, actual_pc) = if kind == StepKind::Instruction {
            self.last_step_method = Some(StepExecutionMethod::SingleStep);
            let core = self
                .probe
                .core_mut()
                .map_err(|error| format!("获取核心失败: {error}"))?;
            let information = core
                .step()
                .map_err(|error| format!("单指令执行失败: {error}"))?;
            let status = core
                .status()
                .map_err(|error| format!("读取单步后状态失败: {error}"))?;
            (status, information.pc)
        } else {
            let installed_breakpoints = self.suspend_user_breakpoints()?;
            let mut step_method = StepExecutionMethod::SingleStep;
            let source_instructions = self
                .program_code
                .as_ref()
                .and_then(|code| {
                    code.disassemble_from(origin_pc, self.debug_info.as_ref())
                        .ok()
                })
                .unwrap_or_default();
            let step_out_target = (kind == StepKind::Out)
                .then(|| {
                    if self
                        .stack_frames
                        .first()
                        .is_some_and(|frame| frame.is_inlined)
                    {
                        return None;
                    }
                    let instruction_set = self.program_code.as_ref()?.instruction_set;
                    self.stack_frames
                        .iter()
                        .skip(1)
                        .find(|frame| !frame.is_inlined)
                        .and_then(|frame| register_value_u64(frame.pc))
                        .and_then(|pc| unwind_caller_resume_address(pc, instruction_set))
                        .filter(|target| {
                            self.program_code
                                .as_ref()
                                .is_some_and(|code| code.contains_address(*target))
                        })
                })
                .flatten();
            let step_result = (|| -> Result<(CoreStatus, u64), String> {
                let debug_info = self
                    .debug_info
                    .as_ref()
                    .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
                let core = self
                    .probe
                    .core_mut()
                    .map_err(|error| format!("获取核心失败: {error}"))?;
                single_step_source(
                    core,
                    debug_info,
                    &self.step_interrupt,
                    SourceStepPlan {
                        kind,
                        origin_pc,
                        instructions: &source_instructions,
                        step_out_target,
                    },
                    &mut step_method,
                )
            })();
            self.last_step_method = Some(step_method);
            let restore_breakpoints = self.restore_user_breakpoints(&installed_breakpoints);
            match (step_result, restore_breakpoints) {
                (Ok(result), Ok(())) => result,
                (Err(error), Ok(())) => return Err(self.refresh_after_step_error(error)),
                (Ok(_), Err(error)) => return Err(self.refresh_after_step_error(error)),
                (Err(step_error), Err(restore_error)) => {
                    return Err(
                        self.refresh_after_step_error(format!("{step_error}；{restore_error}"))
                    );
                }
            }
        };
        if kind != StepKind::Instruction
            && status.is_halted()
            && normalize_code_address(actual_pc) == normalize_code_address(origin_pc)
        {
            return Err(format!(
                "源码单步没有找到可靠的下一落点，目标仍停在 0x{actual_pc:08X}；请使用指令步进"
            ));
        }
        self.target_state = target_state(status);
        if self.target_state.is_halted() {
            let hit_user_breakpoint = self.breakpoints.values().any(|breakpoint| {
                breakpoint.enabled
                    && breakpoint.verified
                    && breakpoint.address.map(normalize_code_address)
                        == Some(normalize_code_address(actual_pc))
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
            self.running.store(false, Ordering::Release);
            self.stop_id = self.stop_id.wrapping_add(1);
            self.refresh_halted_data_at(Some(actual_pc))
        } else {
            self.invalidate_halted_data();
            if self.acquisition_requested.load(Ordering::Acquire)
                && matches!(
                    self.target_state,
                    TargetState::Running | TargetState::Sleeping
                )
            {
                self.running.store(true, Ordering::Release);
            } else {
                self.running.store(false, Ordering::Release);
            }
            Err(format!(
                "单步命令结束后目标没有暂停，当前状态：{:?}",
                self.target_state
            ))
        }
    }

    /// A cancelled or failed source step may already have changed PC. Refresh
    /// the real target state before returning the error so the UI never keeps
    /// stale locals, registers, or a stale stop_id.
    pub(super) fn refresh_after_step_error(&mut self, error: String) -> String {
        let observed = (|| {
            let core = self.probe.core_mut()?;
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
                self.running.store(false, Ordering::Release);
                if status.is_halted() {
                    self.stop_id = self.stop_id.wrapping_add(1);
                    if let Err(refresh_error) = self.refresh_halted_data() {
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

    pub(super) fn suspend_user_breakpoints(&mut self) -> Result<Vec<u64>, String> {
        let addresses = self
            .breakpoints
            .values()
            .filter(|breakpoint| breakpoint.enabled && breakpoint.verified)
            .filter_map(|breakpoint| breakpoint.address)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let mut cleared = Vec::new();
        for address in &addresses {
            if let Err(error) = self.probe.clear_hw_breakpoint(*address) {
                for cleared_address in &cleared {
                    let _ = self.probe.set_hw_breakpoint(*cleared_address);
                }
                return Err(format!(
                    "源码步进前暂时卸载用户断点 0x{address:08X} 失败: {error}"
                ));
            }
            cleared.push(*address);
        }
        Ok(addresses)
    }

    pub(super) fn restore_user_breakpoints(&mut self, addresses: &[u64]) -> Result<(), String> {
        let mut errors = Vec::new();
        for address in addresses {
            if let Err(error) = self.probe.set_hw_breakpoint(*address) {
                errors.push(format!("0x{address:08X}: {error}"));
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
