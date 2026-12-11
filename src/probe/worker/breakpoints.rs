use std::collections::{BTreeSet, HashMap};

use super::*;

use super::source_step::*;

/// Reference-counted hardware breakpoint comparator table.
///
/// Multiple logical breakpoints (e.g. adjacent source lines resolving to the
/// same instruction) or a temporary `RunTo` breakpoint may share one hardware
/// address. We install the hardware comparator on `0 -> 1` and clear it only
/// on `1 -> 0` so removing one holder never silently disarms another.
#[derive(Default)]
pub(super) struct HwBreakpointTable {
    ref_counts: HashMap<u64, usize>,
}

impl HwBreakpointTable {
    pub(super) fn acquire(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        address: u64,
    ) -> Result<(), probe_rs::Error> {
        if let Some(count) = self.ref_counts.get_mut(&address) {
            *count += 1;
            return Ok(());
        }
        core.set_hw_breakpoint(address)?;
        self.ref_counts.insert(address, 1);
        Ok(())
    }

    pub(super) fn release(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        address: u64,
    ) -> Result<(), probe_rs::Error> {
        match self.ref_counts.get_mut(&address) {
            Some(count) if *count > 1 => {
                *count -= 1;
                Ok(())
            }
            Some(_) => {
                core.clear_hw_breakpoint(address)?;
                self.ref_counts.remove(&address);
                Ok(())
            }
            None => Ok(()),
        }
    }

    pub(super) fn unique_addresses(&self) -> Vec<u64> {
        self.ref_counts
            .keys()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub(super) fn release_all_best_effort(&mut self, core: &mut probe_rs::Core<'_>) {
        let addresses = self.unique_addresses();
        for address in addresses {
            let _ = core.clear_hw_breakpoint(address);
        }
        self.ref_counts.clear();
    }

    pub(super) fn clear_offline(&mut self) {
        self.ref_counts.clear();
    }

    pub(super) fn remove_address_tracking(&mut self, address: u64) {
        self.ref_counts.remove(&address);
    }

    #[cfg(test)]
    pub(super) fn ref_count(&self, address: u64) -> usize {
        self.ref_counts.get(&address).copied().unwrap_or(0)
    }
}

impl ProbeWorker {
    pub(super) fn install_breakpoint(
        &mut self,
        id: u64,
        core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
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
        let Some(core) = core else {
            if let Some(view) = self.breakpoints.get_mut(&id) {
                view.address = Some(address);
                view.verified = false;
                view.resolved_source = resolution.source;
                view.relocation = relocation;
                view.status = BreakpointStatus::PendingConnect;
            }
            return Ok(());
        };
        let result = self.hw_breakpoints.acquire(core, address);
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

    pub(super) fn set_breakpoint(
        &mut self,
        mut logical: crate::model::LogicalBreakpoint,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        if let BreakpointSpec::Source { path, .. } = &mut logical.spec {
            *path = self.source_index.canonicalize_runtime_path(path);
        }
        if let Some(existing) = self.breakpoints.get(&logical.id)
            && existing.verified
            && let Some(old_address) = existing.address
            && let Some(active_core) = core.as_deref_mut()
        {
            self.hw_breakpoints
                .release(active_core, old_address)
                .map_err(|error| format!("替换前清除旧断点失败: {error}"))?;
        }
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
        self.install_breakpoint(logical.id, core)
    }

    pub(super) fn remove_breakpoint(
        &mut self,
        id: u64,
        core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        let Some((verified, address)) = self
            .breakpoints
            .get(&id)
            .map(|view| (view.verified, view.address))
        else {
            return Err("断点不存在".to_owned());
        };
        // Clear hardware comparator BEFORE mutating memory state so a transient
        // probe failure never orphans an installed hardware breakpoint.
        if verified
            && let Some(address) = address
            && let Some(core) = core
        {
            self.hw_breakpoints
                .release(core, address)
                .map_err(|error| format!("清除断点失败: {error}"))?;
        }
        self.breakpoints.remove(&id);
        Ok(())
    }

    pub(super) fn set_breakpoint_enabled(
        &mut self,
        id: u64,
        enabled: bool,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        let Some((was_enabled, was_verified, address)) = self
            .breakpoints
            .get(&id)
            .map(|view| (view.enabled, view.verified, view.address))
        else {
            return Err("断点不存在".to_owned());
        };
        if !enabled {
            if was_verified
                && let Some(address) = address
                && let Some(active_core) = core.as_deref_mut()
            {
                self.hw_breakpoints
                    .release(active_core, address)
                    .map_err(|error| format!("禁用断点失败: {error}"))?;
            }
            if let Some(view) = self.breakpoints.get_mut(&id) {
                view.enabled = false;
                view.verified = false;
                view.status = BreakpointStatus::Disabled;
            }
            return Ok(());
        }
        if was_enabled && was_verified {
            return Ok(());
        }
        if let Some(view) = self.breakpoints.get_mut(&id) {
            view.enabled = true;
            view.verified = false;
            view.status = BreakpointStatus::Pending;
        }
        self.install_breakpoint(id, core)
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
        let isa = self.instruction_set;
        match location {
            CodeLocation::Instruction { address } => {
                let normalized = normalize_code_address_for_isa(*address, isa);
                Ok(BreakpointResolution {
                    address: normalized,
                    source: self
                        .debug_info
                        .as_ref()
                        .and_then(|debug_info| debug_info.get_source_location(normalized))
                        .as_ref()
                        .map(|loc| {
                            self.source_index
                                .canonicalize_location(source_location_view(loc))
                        }),
                })
            }
            CodeLocation::Source { path, line, column } => {
                let debug_info = self
                    .debug_info
                    .as_ref()
                    .ok_or_else(|| "请先加载 ELF 调试信息".to_owned())?;
                let candidates = self.source_index.raw_candidates_for(path)?;
                let mut resolved = Vec::new();
                let mut errors = Vec::new();
                for candidate in candidates {
                    let candidate_result = match debug_info.get_breakpoint_location(
                        typed_path::TypedPath::derive(candidate.as_bytes()),
                        *line,
                        *column,
                    ) {
                        Ok(verified) => Some(BreakpointResolution {
                            address: normalize_code_address_for_isa(verified.address, isa),
                            source: Some(self.source_index.canonicalize_location(
                                source_location_view(&verified.source_location),
                            )),
                        }),
                        Err(error) => {
                            errors.push(error.to_string());
                            self.source_index
                                .nearest_executable_line(&candidate, *line, 32)
                                .map(|record| BreakpointResolution {
                                    address: normalize_code_address_for_isa(record.address, isa),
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

    pub(super) fn reconcile_breakpoints(&mut self, mut core: Option<&mut probe_rs::Core<'_>>) {
        let ids: Vec<u64> = self.breakpoints.keys().copied().collect();
        // Release any previously verified logical breakpoint holders before re-resolving.
        for id in &ids {
            if let Some(view) = self.breakpoints.get_mut(id) {
                let was_verified = view.verified;
                let old_addr = view.address;
                view.verified = false;
                view.address = None;
                view.status = if view.enabled {
                    BreakpointStatus::Pending
                } else {
                    BreakpointStatus::Disabled
                };
                view.relocation = None;
                view.resolved_source = None;
                if was_verified
                    && let Some(addr) = old_addr
                    && let Some(active_core) = core.as_deref_mut()
                {
                    let _ = self.hw_breakpoints.release(active_core, addr);
                }
            }
        }
        for id in ids {
            let _ = self.install_breakpoint(id, core.as_deref_mut());
        }
    }

    pub(super) fn clear_installed_breakpoints(
        &mut self,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) {
        for breakpoint in self.breakpoints.values_mut() {
            if breakpoint.verified
                && let Some(address) = breakpoint.address
                && let Some(active_core) = core.as_deref_mut()
            {
                let _ = self.hw_breakpoints.release(active_core, address);
            }
            breakpoint.verified = false;
            breakpoint.address = None;
            breakpoint.relocation = None;
            breakpoint.resolved_source = None;
            breakpoint.status = if breakpoint.enabled {
                BreakpointStatus::Pending
            } else {
                BreakpointStatus::Disabled
            };
        }
        if core.is_none() {
            self.hw_breakpoints.clear_offline();
        }
    }

    pub(super) fn replace_breakpoints(
        &mut self,
        breakpoints: Vec<crate::model::LogicalBreakpoint>,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        let old_ids: Vec<u64> = self.breakpoints.keys().copied().collect();
        for id in old_ids {
            let _ = self.remove_breakpoint(id, core.as_deref_mut());
        }
        self.breakpoints.clear();
        for mut logical in breakpoints {
            if let BreakpointSpec::Source { path, .. } = &mut logical.spec {
                *path = self.source_index.canonicalize_runtime_path(path);
            }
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
        }
        self.reconcile_breakpoints(core);
        Ok(())
    }

    pub(super) fn invalidate_halted_data(&mut self) {
        self.stack_frames.clear();
        self.selected_frame = 0;
        self.latest_pc = None;
        self.latest_registers.clear();
        self.latest_stack_memory.clear();
        self.latest_debug_warnings.clear();
        self.latest_inline_disassembly = None;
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
    let path_changed = canonical_source_path(path) != canonical_source_path(&source.path);
    (path_changed || resolved_line != *line).then(|| BreakpointRelocation {
        requested_path: path.clone(),
        requested_line: *line,
        resolved_path: source.path.clone(),
        resolved_line,
        address: resolution.address,
    })
}
