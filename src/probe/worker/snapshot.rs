use super::inspect_memory::Inspection;
use super::*;

use super::code::*;
use super::source_step::*;
use super::variables::*;

impl ProbeWorker {
    pub(super) fn poll_target_status(
        &mut self,
        core: &mut probe_rs::Core<'_>,
    ) -> Result<(), String> {
        let status = core
            .status()
            .map_err(|error| format!("轮询目标状态失败: {error}"))?;
        let new_state = target_state(status);
        let became_halted = new_state.is_halted() && !self.target_state.is_halted();
        // Preserve custom halt reasons (SourceStep / UserBreakpoint / UserInterrupt)
        // while the core remains halted instead of overwriting them 50ms later.
        if self.target_state.is_halted() && new_state.is_halted() {
            return Ok(());
        }
        let changed = new_state != self.target_state;
        self.target_state = new_state;
        if changed {
            self.sync_acquisition_with_target();
        }
        if became_halted {
            self.stop_id = self.stop_id.wrapping_add(1);
            let cleanup = self.clear_temporary_breakpoint(core);
            match cleanup.and(self.refresh_halted_data(core)) {
                Ok(()) => self.publish_debug(None),
                Err(error) => self.publish_debug_error(None, error),
            }
        } else if changed {
            if !self.target_state.is_halted() {
                self.invalidate_halted_data();
            }
            self.publish_debug(None);
        }
        Ok(())
    }

    pub(super) fn refresh_halted_data(
        &mut self,
        core: &mut probe_rs::Core<'_>,
    ) -> Result<(), String> {
        self.refresh_halted_data_at(core, None)
    }

    pub(super) fn refresh_halted_data_at(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        known_pc: Option<u64>,
    ) -> Result<(), String> {
        if !self.target_state.is_halted() {
            return Err("目标运行时不能读取调试快照".to_owned());
        }
        self.latest_debug_warnings.clear();
        self.local_value_overrides.clear();
        let debug_info = self.debug_info.as_ref();
        core.spill_registers()
            .map_err(|error| format!("保存窗口寄存器失败: {error}"))?;
        let runtime_isa = core.instruction_set().ok();
        self.instruction_set = runtime_isa.map(TargetIsa::from);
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
            .filter(|_| self.remote_image.is_none())
            .map(|stack_pointer| read_stack_memory(core, stack_pointer))
        {
            Some(Ok(memory)) => memory,
            Some(Err(error)) => {
                warnings.push(error);
                Vec::new()
            }
            None => Vec::new(),
        };
        let little_endian = self
            .program_code
            .as_ref()
            .map(|code| code.little_endian)
            .or_else(|| debug_info.map(|info| info.endianness() == gimli::RunTimeEndian::Little))
            .unwrap_or(true);
        let instructions = if let Some(pc) = pc {
            if let Some(instructions) = self
                .program_code
                .as_ref()
                .filter(|code| code.contains_address(pc, runtime_isa))
                .and_then(|code| code.disassemble(Some(pc), debug_info, runtime_isa).ok())
            {
                instructions
            } else {
                if self.remote_image.is_some() {
                    Vec::new()
                } else {
                    match disassemble_around_pc(core, debug_info, pc, little_endian) {
                        Ok(instructions) => instructions,
                        Err(error) => {
                            warnings.push(error);
                            Vec::new()
                        }
                    }
                }
            }
        } else {
            self.program_code
                .as_ref()
                .and_then(|code| code.disassemble(None, debug_info, runtime_isa).ok())
                .unwrap_or_default()
        };
        self.stack = if let Some(debug_info) = debug_info {
            unwind::capture(
                core,
                registers,
                debug_info,
                self.program_code.as_ref(),
                self.remote_image.as_ref().map(|(_, ram)| ram.as_slice()),
                runtime_isa,
                64,
            )
            .unwrap_or_else(|error| unwind::StackTrace {
                frames: Vec::new(),
                warning: Some(error),
            })
        } else {
            Default::default()
        };
        if let Some(warning) = &self.stack.warning {
            warnings.push(format!("调用栈展开不完整: {warning}"));
        }
        self.selected_frame = 0;
        self.latest_pc = pc;
        self.latest_registers = register_views;
        self.latest_instructions = instructions;
        self.latest_stack_memory = stack_memory;
        if let Err(error) = self.expand_frame_root(core, 0) {
            warnings.push(error);
        }
        self.latest_debug_warnings = warnings;
        Ok(())
    }

    pub(super) fn expand_frame_root(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        frame_index: usize,
    ) -> Result<(), String> {
        if frame_index >= self.stack.frames.len() {
            return Ok(());
        }
        let debug_info = self
            .debug_info
            .as_ref()
            .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
        let frame = &mut self.stack.frames[frame_index];
        let Some(cache) = frame.local_variables.as_mut() else {
            return Ok(());
        };
        let registers = frame.registers.clone();
        let frame_info = StackFrameInfo {
            registers: &registers,
            frame_base: frame.frame_base,
            canonical_frame_address: frame.canonical_frame_address,
        };
        cache.recurse_deferred_variables(
            debug_info,
            &mut Inspection {
                core,
                ram: self.remote_image.as_ref().map(|(_, ram)| ram.as_slice()),
            },
            2,
            frame_info,
        );
        if self.remote_image.is_some() {
            return Ok(());
        }
        self.refresh_cpp_local_values(core, frame_index)
    }

    pub(super) fn expand_variable(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        frame_index: usize,
        variable_ref: i64,
    ) -> Result<(), String> {
        let debug_info = self
            .debug_info
            .as_ref()
            .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
        let frame = self
            .stack
            .frames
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
        debug_info
            .cache_deferred_variables(
                cache,
                &mut Inspection {
                    core,
                    ram: self.remote_image.as_ref().map(|(_, ram)| ram.as_slice()),
                },
                &mut variable,
                frame_info,
            )
            .map_err(|error| format!("展开局部变量失败: {error}"))?;
        if self.remote_image.is_some() {
            return Ok(());
        }
        self.refresh_cpp_local_values(core, frame_index)
    }

    pub(super) fn write_local_variable(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        frame_index: usize,
        variable_ref: i64,
        new_value: String,
    ) -> Result<(), String> {
        if !self.target_state.is_halted() {
            return Err("目标运行时不能写入局部变量".to_owned());
        }
        let endian = self
            .debug_info
            .as_ref()
            .map(DebugInfo::endianness)
            .unwrap_or(gimli::RunTimeEndian::Little);
        let frame = self
            .stack
            .frames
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
        let has_children =
            cache.has_children(&variable) || variable.variable_node_type.is_deferred();
        if !is_variable_writable(&variable, has_children) {
            return Err(format!(
                "局部变量 {} 当前不可写（仅支持非 const 内存标量/位域）",
                variable.name
            ));
        }
        let VariableLocation::Address(address) = variable.memory_location else {
            return Err(format!(
                "局部变量 {} 不在可写内存中，当前位置为 {}",
                variable.name, variable.memory_location
            ));
        };

        if is_cpp_language(variable.language) {
            let size = variable
                .byte_size
                .and_then(|s| usize::try_from(s).ok())
                .ok_or_else(|| format!("局部变量 {} 缺少字节大小元数据", variable.name))?;
            let existing_raw = if matches!(variable.type_name.inner(), VariableType::Bitfield(_, _))
            {
                let mut existing = vec![0u8; size];
                core.read(address, &mut existing)
                    .map_err(|error| format!("读取位域原值失败: {error}"))?;
                if endian == gimli::RunTimeEndian::Big {
                    existing.reverse();
                }
                Some(existing.iter().enumerate().fold(0u128, |acc, (idx, byte)| {
                    acc | (u128::from(*byte) << (idx * 8))
                }))
            } else {
                None
            };
            let encoded = encode_cpp_scalar_write(
                variable.type_name.inner(),
                size,
                &new_value,
                existing_raw,
                endian,
            )?;
            core.write_8(address, &encoded)
                .map_err(|error| format!("写入 C++ 局部变量内存失败: {error}"))?;
            self.local_value_overrides
                .remove(&(frame_index, variable_ref));
            return self.refresh_cpp_local_values(core, frame_index);
        }

        let writable_variable = variable;
        writable_variable
            .update_value(core, cache, new_value.trim().to_owned())
            .map_err(|error| format!("写入局部变量失败: {error}"))?;
        self.local_value_overrides
            .remove(&(frame_index, variable_ref));
        self.refresh_cpp_local_values(core, frame_index)
    }

    pub(super) fn refresh_cpp_local_values(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        frame_index: usize,
    ) -> Result<(), String> {
        let variables = self
            .stack
            .frames
            .get(frame_index)
            .and_then(|frame| frame.local_variables.as_ref())
            .map(all_cached_variables)
            .unwrap_or_default();
        let debug_info = self
            .debug_info
            .as_ref()
            .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
        let endian = debug_info.endianness();
        // Only clear overrides belonging to `frame_index`; keep other frames intact.
        self.local_value_overrides
            .retain(|(frame, _), _| *frame != frame_index);
        for variable in variables {
            if !is_cpp_language(variable.language) {
                continue;
            }
            if let Some(value) = read_cpp_variable_value(core, &variable, endian) {
                self.local_value_overrides
                    .insert((frame_index, i64::from(variable.variable_key())), value);
            }
        }
        Ok(())
    }

    pub(super) fn clear_temporary_breakpoint(
        &mut self,
        core: &mut probe_rs::Core<'_>,
    ) -> Result<(), String> {
        if let Some(address) = self.temporary_breakpoint {
            self.hw_breakpoints
                .release(core, address)
                .map_err(|error| format!("清除临时断点 0x{address:08X} 失败: {error}"))?;
            self.temporary_breakpoint = None;
        }
        Ok(())
    }

    pub(super) fn publish_debug_error(&mut self, request_id: Option<u64>, error: String) {
        self.debug_revision = self.debug_revision.wrapping_add(1);
        let mut snapshot = self.build_snapshot();
        snapshot.last_error = Some(error);
        self.emit(ProbeEvent::DebugUpdated {
            request_id,
            snapshot: Box::new(snapshot),
        });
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
            .stack
            .frames
            .iter()
            .enumerate()
            .map(|(index, frame)| StackFrameView {
                index,
                function: frame.function_name.clone(),
                pc: register_value_u64(frame.pc).unwrap_or_default(),
                source: frame.source_location.as_ref().map(|loc| {
                    self.source_index
                        .canonicalize_location(source_location_view(loc))
                }),
                is_inline: frame.is_inlined,
            })
            .collect();
        let instructions = self
            .latest_instructions
            .iter()
            .cloned()
            .map(|mut insn| {
                if let Some(source) = insn.source.take() {
                    insn.source = Some(self.source_index.canonicalize_location(source));
                }
                insn
            })
            .collect();
        let breakpoints = self
            .breakpoints
            .values()
            .cloned()
            .map(|mut bp| {
                if let BreakpointSpec::Source { path, .. } = &mut bp.spec {
                    *path = self.source_index.canonicalize_runtime_path(path);
                }
                if let Some(source) = bp.resolved_source.take() {
                    bp.resolved_source = Some(self.source_index.canonicalize_location(source));
                }
                bp
            })
            .collect();
        let variables = self
            .stack
            .frames
            .get(self.selected_frame)
            .and_then(|frame| frame.local_variables.as_ref())
            .map(|cache| flatten_variables(cache, self.selected_frame, &self.local_value_overrides))
            .unwrap_or_default();
        DebugSnapshot {
            revision: self.debug_revision,
            last_handled_request_id: self.last_handled_request_id,
            program_generation: self.program_generation,
            stop_id: self.stop_id,
            target_state: self.target_state,
            active: self.debug_mode != DebugMode::Off,
            remote_image: self.remote_image.is_some(),
            instruction_set: self.instruction_set,
            pc: self.latest_pc,
            last_step_method: self.last_step_method,
            registers: self.latest_registers.clone(),
            frames,
            unwind_incomplete: self.stack.warning.is_some(),
            selected_frame: self.selected_frame,
            variables,
            breakpoints,
            instructions,
            inline_disassembly: self.latest_inline_disassembly.clone(),
            stack_memory: self.latest_stack_memory.clone(),
            warnings: self.latest_debug_warnings.clone(),
            breakpoint_capacity: self.breakpoint_capacity,
            program_path: self.program_path.clone(),
            source_files: self.source_index.files().to_vec(),
            executable_lines: self.source_index.executable_lines(),
            ..Default::default()
        }
    }

    pub(super) fn emit(&self, event: ProbeEvent) {
        if let Some(observer) = self.observer.upgrade()
            && let ProbeEvent::DebugUpdated { snapshot, .. } = &event
        {
            observer.observe((**snapshot).clone())
        }
        let _ = self.event_sender.send(event);
        (self.notify)();
    }
}
