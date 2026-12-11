use super::*;

use super::code::*;
use super::source_step::*;
use super::variables::*;

impl ProbeWorker {
    pub(super) fn poll_target_status(&mut self) {
        let status = self.probe.core_mut().and_then(|core| core.status());
        let Ok(status) = status else {
            return;
        };
        let new_state = target_state(status);
        let became_halted = new_state.is_halted() && !self.target_state.is_halted();
        let changed = new_state != self.target_state;
        self.target_state = new_state;
        if became_halted {
            self.running.store(false, Ordering::Release);
            self.clear_temporary_breakpoint();
            self.stop_id = self.stop_id.wrapping_add(1);
            match self.refresh_halted_data() {
                Ok(()) => self.publish_debug(None),
                Err(error) => {
                    self.debug_revision = self.debug_revision.wrapping_add(1);
                    let mut snapshot = self.build_snapshot();
                    snapshot.last_error = Some(error);
                    self.emit(ProbeEvent::DebugUpdated {
                        request_id: None,
                        snapshot: Box::new(snapshot),
                    });
                }
            }
        } else if changed {
            if !self.target_state.is_halted() {
                self.invalidate_halted_data();
            }
            self.publish_debug(None);
        }
    }

    pub(super) fn refresh_halted_data(&mut self) -> Result<(), String> {
        self.refresh_halted_data_at(None)
    }

    pub(super) fn refresh_halted_data_at(&mut self, known_pc: Option<u64>) -> Result<(), String> {
        if !self.target_state.is_halted() {
            return Err("目标运行时不能读取调试快照".to_owned());
        }
        self.latest_debug_warnings.clear();
        let debug_info = self.debug_info.as_ref();
        let core = self
            .probe
            .core_mut()
            .map_err(|error| format!("获取核心失败: {error}"))?;
        core.spill_registers()
            .map_err(|error| format!("保存窗口寄存器失败: {error}"))?;
        let registers = DebugRegisters::from_core(core);
        let mut warnings = Vec::new();
        // The register snapshot is authoritative. Stepping helpers may report an
        // intermediate or Thumb-tagged address while the core has already halted elsewhere.
        let pc = registers
            .get_program_counter()
            .and_then(|register| register.value)
            .and_then(register_value_u64)
            .or(known_pc);
        let register_views = registers
            .0
            .iter()
            .map(|register| RegisterView {
                name: register.get_register_name(),
                value: register.value.map(|value| value.to_string()),
            })
            .collect();
        let stack_memory = match registers
            .get_stack_pointer()
            .and_then(|register| register.value)
            .and_then(register_value_u64)
            .map(|stack_pointer| read_stack_memory(core, stack_pointer))
        {
            Some(Ok(memory)) => memory,
            Some(Err(error)) => {
                warnings.push(error);
                Vec::new()
            }
            None => Vec::new(),
        };
        let instructions = if let Some(pc) = pc {
            if let Some(instructions) = self
                .program_code
                .as_ref()
                .filter(|code| code.contains_address(pc))
                .and_then(|code| code.disassemble(Some(pc), debug_info).ok())
            {
                instructions
            } else {
                match disassemble_around_pc(core, debug_info, pc) {
                    Ok(instructions) => instructions,
                    Err(error) => {
                        warnings.push(error);
                        Vec::new()
                    }
                }
            }
        } else {
            self.program_code
                .as_ref()
                .and_then(|code| code.disassemble(None, debug_info).ok())
                .unwrap_or_default()
        };
        let stack_frames = if let Some(debug_info) = debug_info {
            let exception_handler = exception_handler_for_core(core.core_type());
            let instruction_set = core.instruction_set().ok();
            match debug_info.unwind(
                core,
                registers.clone(),
                exception_handler.as_ref(),
                instruction_set,
                64,
            ) {
                Ok(frames) => frames,
                Err(error) => {
                    warnings.push(format!("调用栈展开失败: {error}"));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        self.stack_frames = stack_frames;
        self.selected_frame = 0;
        self.latest_pc = pc;
        self.latest_registers = register_views;
        self.latest_instructions = instructions;
        self.latest_stack_memory = stack_memory;
        if let Err(error) = self.expand_frame_root(0) {
            warnings.push(error);
        }
        self.latest_debug_warnings = warnings;
        Ok(())
    }

    pub(super) fn expand_frame_root(&mut self, frame_index: usize) -> Result<(), String> {
        if frame_index >= self.stack_frames.len() {
            return Ok(());
        }
        let debug_info = self
            .debug_info
            .as_ref()
            .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
        let frame = &mut self.stack_frames[frame_index];
        let Some(cache) = frame.local_variables.as_mut() else {
            return Ok(());
        };
        let registers = frame.registers.clone();
        let frame_info = StackFrameInfo {
            registers: &registers,
            frame_base: frame.frame_base,
            canonical_frame_address: frame.canonical_frame_address,
        };
        let core = self
            .probe
            .core_mut()
            .map_err(|error| format!("获取核心失败: {error}"))?;
        cache.recurse_deferred_variables(debug_info, core, 2, frame_info);
        self.refresh_cpp_local_values(frame_index)
    }

    pub(super) fn expand_variable(
        &mut self,
        frame_index: usize,
        variable_ref: i64,
    ) -> Result<(), String> {
        let debug_info = self
            .debug_info
            .as_ref()
            .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
        let frame = self
            .stack_frames
            .get_mut(frame_index)
            .ok_or_else(|| "栈帧不存在或已失效".to_owned())?;
        let cache = frame
            .local_variables
            .as_mut()
            .ok_or_else(|| "该栈帧没有局部变量信息".to_owned())?;
        let key = ObjectRef::from(variable_ref);
        let mut variable = cache
            .get_variable_by_key(key)
            .ok_or_else(|| "局部变量不存在或已失效".to_owned())?;
        let registers = frame.registers.clone();
        let frame_info = StackFrameInfo {
            registers: &registers,
            frame_base: frame.frame_base,
            canonical_frame_address: frame.canonical_frame_address,
        };
        let core = self
            .probe
            .core_mut()
            .map_err(|error| format!("获取核心失败: {error}"))?;
        debug_info
            .cache_deferred_variables(cache, core, &mut variable, frame_info)
            .map_err(|error| format!("展开局部变量失败: {error}"))?;
        self.refresh_cpp_local_values(frame_index)
    }

    pub(super) fn write_local_variable(
        &mut self,
        frame_index: usize,
        variable_ref: i64,
        new_value: String,
    ) -> Result<(), String> {
        if !self.target_state.is_halted() {
            return Err("目标运行时不能写入局部变量".to_owned());
        }
        let frame = self
            .stack_frames
            .get_mut(frame_index)
            .ok_or_else(|| "栈帧不存在或已失效".to_owned())?;
        let cache = frame
            .local_variables
            .as_mut()
            .ok_or_else(|| "该栈帧没有局部变量信息".to_owned())?;
        let key = ObjectRef::from(variable_ref);
        let variable = cache
            .get_variable_by_key(key)
            .ok_or_else(|| "局部变量不存在或已失效".to_owned())?;
        if !matches!(variable.memory_location, VariableLocation::Address(_)) {
            return Err(format!(
                "局部变量 {} 不在可写内存中，当前位置为 {}",
                variable.name, variable.memory_location
            ));
        }
        if cache.has_children(&variable) {
            return Err("当前只支持写入标量局部变量".to_owned());
        }

        let original_language = variable.language;
        let original_type = variable.type_name.clone();
        let mut writable_variable = variable;
        if is_cpp_language(writable_variable.language) {
            writable_variable.language = gimli::DW_LANG_C;
            if matches!(&writable_variable.type_name, VariableType::Base(name) if name == "bool") {
                writable_variable.type_name = VariableType::Base("_Bool".to_owned());
            }
            writable_variable.set_value(VariableValue::Valid(new_value.trim().to_owned()));
        }
        let core = self
            .probe
            .core_mut()
            .map_err(|error| format!("写入局部变量时获取核心失败: {error}"))?;
        writable_variable
            .update_value(core, cache, new_value.trim().to_owned())
            .map_err(|error| format!("写入局部变量失败: {error}"))?;
        if is_cpp_language(original_language)
            && let Some(mut updated) = cache.get_variable_by_key(key)
        {
            updated.language = original_language;
            updated.type_name = original_type;
            cache
                .update_variable(&updated)
                .map_err(|error| format!("恢复 C++ 局部变量元数据失败: {error}"))?;
        }
        self.local_value_overrides.remove(&variable_ref);
        self.refresh_cpp_local_values(frame_index)
    }

    pub(super) fn refresh_cpp_local_values(&mut self, frame_index: usize) -> Result<(), String> {
        let variables = self
            .stack_frames
            .get(frame_index)
            .and_then(|frame| frame.local_variables.as_ref())
            .map(all_cached_variables)
            .unwrap_or_default();
        let debug_info = self
            .debug_info
            .as_ref()
            .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
        let endian = debug_info.endianness();
        let core = self
            .probe
            .core_mut()
            .map_err(|error| format!("获取核心失败: {error}"))?;
        self.local_value_overrides.clear();
        for variable in variables {
            if !is_cpp_language(variable.language) {
                continue;
            }
            if let Some(value) = read_cpp_variable_value(core, &variable, endian) {
                self.local_value_overrides
                    .insert(i64::from(variable.variable_key()), value);
            }
        }
        Ok(())
    }

    pub(super) fn clear_temporary_breakpoint(&mut self) {
        if let Some(address) = self.temporary_breakpoint.take()
            && self.probe.connected
        {
            let _ = self.probe.clear_hw_breakpoint(address);
        }
    }

    pub(super) fn publish_debug(&mut self, request_id: Option<u64>) {
        self.debug_revision = self.debug_revision.wrapping_add(1);
        self.emit(ProbeEvent::DebugUpdated {
            request_id,
            snapshot: Box::new(self.build_snapshot()),
        });
    }

    pub(super) fn build_snapshot(&self) -> DebugSnapshot {
        let frames = self
            .stack_frames
            .iter()
            .enumerate()
            .map(|(index, frame)| StackFrameView {
                index,
                function: frame.function_name.clone(),
                pc: register_value_u64(frame.pc).unwrap_or_default(),
                source: frame.source_location.as_ref().map(source_location_view),
                is_inline: frame.is_inlined,
            })
            .collect();
        let variables = self
            .stack_frames
            .get(self.selected_frame)
            .and_then(|frame| frame.local_variables.as_ref())
            .map(|cache| flatten_variables(cache, &self.local_value_overrides))
            .unwrap_or_default();
        DebugSnapshot {
            revision: self.debug_revision,
            last_handled_request_id: self.last_handled_request_id,
            program_generation: self.program_generation,
            stop_id: self.stop_id,
            target_state: self.target_state,
            active: self.debug_active,
            instruction_set: self.instruction_set,
            pc: self.latest_pc,
            last_step_method: self.last_step_method,
            registers: self.latest_registers.clone(),
            frames,
            selected_frame: self.selected_frame,
            variables,
            breakpoints: self.breakpoints.values().cloned().collect(),
            instructions: self.latest_instructions.clone(),
            stack_memory: self.latest_stack_memory.clone(),
            warnings: self.latest_debug_warnings.clone(),
            breakpoint_capacity: self.breakpoint_capacity,
            program_path: self.program_path.clone(),
            source_files: self.source_files.clone(),
            executable_lines: self.source_lines.clone(),
            ..Default::default()
        }
    }

    pub(super) fn observe_link_health(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.link_failures = 0,
            Err(error) => {
                self.link_failures = self.link_failures.saturating_add(1);
                if self.link_failures >= Self::FAILURE_LIMIT {
                    self.running.store(false, Ordering::Release);
                    self.acquisition_requested.store(false, Ordering::Release);
                    self.debug_active = false;
                    self.probe.disconnect();
                    self.target_state = TargetState::Disconnected;
                    self.invalidate_halted_data();
                    self.breakpoint_capacity = None;
                    self.publish_debug(None);
                    self.emit(ProbeEvent::LinkLost(error));
                }
            }
        }
    }

    pub(super) fn emit(&self, event: ProbeEvent) {
        let _ = self.event_sender.send(event);
        self.repaint_ctx.request_repaint();
    }
}
