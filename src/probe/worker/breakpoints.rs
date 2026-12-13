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
    pub(super) fn track_installed(&mut self, address: u64) {
        *self.ref_counts.entry(address).or_default() += 1;
    }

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
        self.track_installed(address);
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

    pub(super) fn is_empty(&self) -> bool {
        self.ref_counts.is_empty()
    }

    pub(super) fn unique_addresses(&self) -> Vec<u64> {
        self.ref_counts
            .keys()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn clear_all(
        &mut self,
        mut clear: impl FnMut(u64) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        for address in self.unique_addresses() {
            match clear(address) {
                Ok(()) => self.remove_address_tracking(address),
                Err(error) => errors.push(format!("0x{address:08X}: {error}")),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("清除硬件断点失败：{}", errors.join("；")))
        }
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
        if self.debug.mode() == DebugMode::Off {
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

    /// Remove each physical comparator once, even if several source locations
    /// share it. Failed removals stay tracked so a retry can actually clear them.
    pub(super) fn disarm_breakpoints(
        &mut self,
        core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        let result = if let Some(core) = core {
            self.hw_breakpoints.clear_all(|address| {
                core.clear_hw_breakpoint(address)
                    .map_err(|error| error.to_string())
            })
        } else {
            self.hw_breakpoints.clear_offline();
            Ok(())
        };
        if self
            .temporary_breakpoint
            .is_some_and(|a| !self.hw_breakpoints.ref_counts.contains_key(&a))
        {
            self.temporary_breakpoint = None;
        }
        for view in self.breakpoints.values_mut() {
            if view.verified
                && view
                    .address
                    .is_some_and(|a| self.hw_breakpoints.ref_counts.contains_key(&a))
            {
                view.status = BreakpointStatus::Error("硬件断点尚未清除".into());
                continue;
            }
            view.verified = false;
            view.address = None;
            view.relocation = None;
            view.resolved_source = None;
            view.status = if view.enabled {
                BreakpointStatus::Pending
            } else {
                BreakpointStatus::Disabled
            };
        }
        result
    }

    // Call only after disarming the old set. Resolution and installation errors
    // are reported per logical breakpoint in the next debug snapshot.
    pub(super) fn reconcile_breakpoints(&mut self, mut core: Option<&mut probe_rs::Core<'_>>) {
        let ids: Vec<u64> = self
            .breakpoints
            .values()
            .filter(|view| !view.verified)
            .map(|view| view.id)
            .collect();
        for id in ids {
            let _ = self.install_breakpoint(id, core.as_deref_mut());
        }
    }

    pub(super) fn replace_breakpoints(
        &mut self,
        breakpoints: Vec<crate::model::LogicalBreakpoint>,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        let old_ids: Vec<u64> = self.breakpoints.keys().copied().collect();
        for id in old_ids {
            self.remove_breakpoint(id, core.as_deref_mut())?;
        }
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
        self.stack = Default::default();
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

#[cfg(test)]
mod tests {
    use super::HwBreakpointTable;

    #[test]
    fn cleanup_clears_shared_addresses_once_and_retries_failed_removals() {
        let mut table = HwBreakpointTable::default();
        for address in [1, 1, 2, 3] {
            table.track_installed(address);
        }
        let mut seen = vec![];
        let result = table.clear_all(|addr| {
            seen.push(addr);
            if addr == 1 {
                Err("probe busy".into())
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert_eq!(seen, [1, 2, 3]);
        assert_eq!(table.unique_addresses(), [1]);
        assert_eq!(table.ref_count(1), 2);
        table
            .clear_all(|addr| {
                seen.push(addr);
                Ok(())
            })
            .unwrap();
        assert!(table.is_empty());
        assert_eq!(seen, [1, 2, 3, 1]);
    }
}
