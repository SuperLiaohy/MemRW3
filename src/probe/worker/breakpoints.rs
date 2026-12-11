use super::*;

use super::source_step::*;

impl ProbeWorker {
    pub(super) fn install_breakpoint(&mut self, id: u64) -> Result<(), String> {
        let Some(view) = self.breakpoints.get(&id) else {
            return Err("断点不存在".to_owned());
        };
        if !view.enabled {
            if let Some(view) = self.breakpoints.get_mut(&id) {
                view.status = BreakpointStatus::Disabled;
            }
            return Ok(());
        }
        let spec = view.spec.clone();
        let resolution = match self.resolve_breakpoint(&spec) {
            Ok(resolution) => resolution,
            Err(error) => {
                if let Some(view) = self.breakpoints.get_mut(&id) {
                    view.address = None;
                    view.verified = false;
                    view.status = BreakpointStatus::Error(error.clone());
                    view.relocation = None;
                    view.resolved_source = None;
                }
                return Err(error);
            }
        };
        let address = resolution.address;
        let relocation = breakpoint_relocation(&spec, &resolution);
        if !self.debug_active {
            if let Some(view) = self.breakpoints.get_mut(&id) {
                view.address = Some(address);
                view.verified = false;
                view.resolved_source = resolution.source;
                view.relocation = relocation;
                view.status = BreakpointStatus::PendingDebugStart;
            }
            return Ok(());
        }
        if !self.probe.connected {
            if let Some(view) = self.breakpoints.get_mut(&id) {
                view.address = Some(address);
                view.verified = false;
                view.resolved_source = resolution.source;
                view.relocation = relocation;
                view.status = BreakpointStatus::PendingConnect;
            }
            return Ok(());
        }
        let result = self.probe.set_hw_breakpoint(address);
        let view = self.breakpoints.get_mut(&id).expect("breakpoint exists");
        view.address = Some(address);
        view.resolved_source = resolution.source;
        view.relocation = relocation;
        match result {
            Ok(()) => {
                view.verified = true;
                view.status = BreakpointStatus::Installed;
                Ok(())
            }
            Err(error) => {
                view.verified = false;
                view.status = BreakpointStatus::Error(error.to_string());
                Err(format!("安装断点失败: {error}"))
            }
        }
    }

    pub(super) fn remove_breakpoint(&mut self, id: u64) -> Result<(), String> {
        let Some(view) = self.breakpoints.remove(&id) else {
            return Err("断点不存在".to_owned());
        };
        if view.verified
            && let Some(address) = view.address
            && self.probe.connected
        {
            self.probe
                .clear_hw_breakpoint(address)
                .map_err(|error| format!("清除断点失败: {error}"))?;
        }
        Ok(())
    }

    pub(super) fn set_breakpoint_enabled(&mut self, id: u64, enabled: bool) -> Result<(), String> {
        let (was_verified, address) = {
            let view = self
                .breakpoints
                .get_mut(&id)
                .ok_or_else(|| "断点不存在".to_owned())?;
            let old = (view.verified, view.address);
            view.enabled = enabled;
            view.verified = false;
            if !enabled {
                view.status = BreakpointStatus::Disabled;
            }
            old
        };
        if enabled {
            self.install_breakpoint(id)
        } else if was_verified && self.probe.connected {
            if let Some(address) = address {
                self.probe
                    .clear_hw_breakpoint(address)
                    .map_err(|error| format!("禁用断点失败: {error}"))?;
            }
            Ok(())
        } else {
            Ok(())
        }
    }

    pub(super) fn resolve_breakpoint(
        &self,
        spec: &BreakpointSpec,
    ) -> Result<BreakpointResolution, String> {
        let location = CodeLocation::from(spec);
        self.resolve_code_location(&location, true)
    }

    pub(super) fn resolve_code_location(
        &self,
        location: &CodeLocation,
        for_breakpoint: bool,
    ) -> Result<BreakpointResolution, String> {
        match location {
            CodeLocation::Instruction { address } => Ok(BreakpointResolution {
                address: normalize_code_address(*address),
                source: self
                    .debug_info
                    .as_ref()
                    .and_then(|debug_info| debug_info.get_source_location(*address))
                    .as_ref()
                    .map(source_location_view),
            }),
            CodeLocation::Source { path, line, column } => {
                let debug_info = self
                    .debug_info
                    .as_ref()
                    .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
                let candidates = source_path_candidates(path, &self.source_files)?;
                let mut resolved = Vec::new();
                let mut errors = Vec::new();
                for candidate in candidates {
                    let candidate_result = match debug_info.get_breakpoint_location(
                        typed_path::TypedPath::derive(candidate.as_bytes()),
                        *line,
                        *column,
                    ) {
                        Ok(verified) => Some(BreakpointResolution {
                            address: normalize_code_address(verified.address),
                            source: Some(source_location_view(&verified.source_location)),
                        }),
                        Err(error) => {
                            errors.push(error.to_string());
                            nearest_executable_source_line(
                                &self.source_lines,
                                &candidate,
                                *line,
                                32,
                            )
                            .map(|record| BreakpointResolution {
                                address: normalize_code_address(record.address),
                                source: Some(SourceLocationView {
                                    path: record.path.clone(),
                                    line: Some(record.line),
                                    column: None,
                                }),
                            })
                        }
                    };
                    if let Some(result) = candidate_result
                        && !resolved.iter().any(|existing: &BreakpointResolution| {
                            existing.address == result.address
                        })
                    {
                        resolved.push(result);
                    }
                }
                match resolved.len() {
                    1 => Ok(resolved.remove(0)),
                    0 => {
                        let subject = if for_breakpoint {
                            "源码断点"
                        } else {
                            "源码位置"
                        };
                        Err(format!(
                            "{subject}无法解析：{}:{}。该行及之后 32 行没有可执行指令。{}",
                            path,
                            line,
                            errors
                                .first()
                                .map(|error| format!(" 首次错误：{error}"))
                                .unwrap_or_default()
                        ))
                    }
                    count => Err(format!(
                        "源码路径不唯一：{path}:{line} 可解析到 {count} 个不同地址，请从工程树选择完整路径"
                    )),
                }
            }
        }
    }

    pub(super) fn reconcile_breakpoints(&mut self) {
        let ids: Vec<u64> = self.breakpoints.keys().copied().collect();
        for id in ids {
            if let Some(view) = self.breakpoints.get_mut(&id) {
                view.verified = false;
                view.address = None;
                view.status = if view.enabled {
                    BreakpointStatus::Pending
                } else {
                    BreakpointStatus::Disabled
                };
                view.relocation = None;
                view.resolved_source = None;
            }
            let _ = self.install_breakpoint(id);
        }
    }

    pub(super) fn clear_installed_breakpoints(&mut self) {
        let addresses: Vec<u64> = self
            .breakpoints
            .values()
            .filter(|breakpoint| breakpoint.verified)
            .filter_map(|breakpoint| breakpoint.address)
            .collect();
        if self.probe.connected {
            for address in addresses {
                let _ = self.probe.clear_hw_breakpoint(address);
            }
        }
        for breakpoint in self.breakpoints.values_mut() {
            breakpoint.verified = false;
            breakpoint.address = None;
            breakpoint.resolved_source = None;
        }
    }

    pub(super) fn replace_breakpoints(
        &mut self,
        breakpoints: Vec<crate::model::LogicalBreakpoint>,
    ) -> Result<(), String> {
        let old_ids: Vec<u64> = self.breakpoints.keys().copied().collect();
        for id in old_ids {
            let _ = self.remove_breakpoint(id);
        }
        self.breakpoints = breakpoints
            .into_iter()
            .map(|logical| {
                (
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
                )
            })
            .collect();
        self.reconcile_breakpoints();
        Ok(())
    }

    pub(super) fn invalidate_halted_data(&mut self) {
        self.stack_frames.clear();
        self.selected_frame = 0;
        self.latest_pc = None;
        self.latest_registers.clear();
        self.latest_stack_memory.clear();
        self.latest_debug_warnings.clear();
        self.local_value_overrides.clear();
    }
}

pub(super) struct BreakpointResolution {
    pub(super) address: u64,
    pub(super) source: Option<SourceLocationView>,
}

pub(super) fn breakpoint_relocation(
    spec: &BreakpointSpec,
    resolution: &BreakpointResolution,
) -> Option<BreakpointRelocation> {
    let BreakpointSpec::Source { path, line, .. } = spec else {
        return None;
    };
    let source = resolution.source.as_ref()?;
    let resolved_line = source.line.unwrap_or_default();
    let path_changed = normalized_source_path(path) != normalized_source_path(&source.path);
    (path_changed || resolved_line != *line).then(|| BreakpointRelocation {
        requested_path: path.clone(),
        requested_line: *line,
        resolved_path: source.path.clone(),
        resolved_line,
        address: resolution.address,
    })
}
