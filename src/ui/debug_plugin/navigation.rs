use super::*;

use super::code::{
    can_set_source_breakpoint, current_cursor_spec, find_breakpoint_for_spec,
    normalize_code_address_for_isa,
};
use super::source_paths::canonical_source_path;

impl DebugPluginState {
    pub(super) fn open_source(&mut self, path: String) {
        self.navigate_to_source(path, None, true);
    }

    pub(super) fn navigate_to_source(&mut self, path: String, line: Option<u64>, record: bool) {
        let path = canonical_source_path(&path);
        let changed = self.selected_source_path.as_deref() != Some(path.as_str());
        if !self.source_tabs.iter().any(|open| open == &path) {
            self.source_tabs.push(path.clone());
        }
        self.selected_source_path = Some(path.clone());
        if self.code_view != CodeView::Split {
            self.code_view = CodeView::Source;
        }
        if changed {
            self.source_scroll_target = None;
            self.source_cursor = None;
        }
        if let Some(line) = line {
            self.source_scroll_target = Some(line as usize);
            self.source_cursor = Some((path.clone(), line));
        }
        if record {
            self.push_navigation(path, line);
        }
    }

    pub(super) fn push_navigation(&mut self, path: String, line: Option<u64>) {
        let point = SourceNavigation { path, line };
        if self
            .navigation_index
            .and_then(|index| self.navigation_history.get(index))
            == Some(&point)
        {
            return;
        }
        let keep = self.navigation_index.map_or(0, |index| index + 1);
        self.navigation_history.truncate(keep);
        self.navigation_history.push(point);
        self.navigation_index = Some(self.navigation_history.len() - 1);
    }

    pub(super) fn can_navigate_back(&self) -> bool {
        self.navigation_index.is_some_and(|index| index > 0)
    }

    pub(super) fn can_navigate_forward(&self) -> bool {
        self.navigation_index
            .is_some_and(|index| index + 1 < self.navigation_history.len())
    }

    pub(super) fn navigate_back(&mut self) {
        let Some(index) = self.navigation_index.filter(|index| *index > 0) else {
            return;
        };
        let index = index - 1;
        self.navigation_index = Some(index);
        if let Some(point) = self.navigation_history.get(index).cloned() {
            self.navigate_to_source(point.path, point.line, false);
        }
    }

    pub(super) fn navigate_forward(&mut self) {
        let Some(index) = self
            .navigation_index
            .filter(|index| *index + 1 < self.navigation_history.len())
        else {
            return;
        };
        let index = index + 1;
        self.navigation_index = Some(index);
        if let Some(point) = self.navigation_history.get(index).cloned() {
            self.navigate_to_source(point.path, point.line, false);
        }
    }

    pub(super) fn jump_selected_line_to_assembly(&mut self) {
        let Some((path, line)) = self.source_cursor.clone() else {
            return;
        };
        let isa = self.snapshot.instruction_set;
        self.pending_assembly_source = Some((path.clone(), line));
        if let Some(address) = self
            .snapshot
            .executable_lines
            .iter()
            .find(|record| record.path == path && record.line == line)
            .map(|record| normalize_code_address_for_isa(record.address, isa))
        {
            self.assembly_cursor = Some(address);
            self.assembly_scroll_target = Some(address);
        }
        self.enqueue_command(DebugCommand::Disassemble(CodeLocation::Source {
            path,
            line,
            column: None,
        }));
        if self.code_view != CodeView::Split {
            self.code_view = CodeView::Assembly;
        }
    }

    pub(super) fn selected_assembly_source(&self) -> Option<SourceLocationView> {
        let isa = self.snapshot.instruction_set;
        let address = self.assembly_cursor.or(self.snapshot.pc)?;
        let normalized = normalize_code_address_for_isa(address, isa);
        self.snapshot
            .instructions
            .iter()
            .find(|instruction| {
                normalize_code_address_for_isa(instruction.address, isa) == normalized
            })
            .and_then(|instruction| instruction.source.clone())
    }

    pub(super) fn jump_selected_instruction_to_source(&mut self) {
        let Some(source) = self.selected_assembly_source() else {
            return;
        };
        self.navigate_to_source(source.path, source.line, true);
    }

    pub(super) fn resolve_pending_assembly_scroll(&mut self) {
        let Some((path, line)) = self.pending_assembly_source.clone() else {
            return;
        };
        let isa = self.snapshot.instruction_set;
        let address = self
            .snapshot
            .instructions
            .iter()
            .find(|instruction| {
                instruction
                    .source
                    .as_ref()
                    .is_some_and(|source| source.path == path && source.line == Some(line))
            })
            .map(|instruction| normalize_code_address_for_isa(instruction.address, isa));
        if let Some(address) = address {
            self.assembly_cursor = Some(address);
            self.assembly_scroll_target = Some(address);
            self.pending_assembly_source = None;
        } else if !self.is_command_pending() {
            // Command completed without returning matching instructions; clear pending target.
            self.pending_assembly_source = None;
        }
    }

    pub(super) fn request_inline_assembly(&mut self, key: (String, u64)) {
        // Try fast path from already-loaded main instructions first.
        let matching = self.matching_main_instructions(&key);
        if !matching.is_empty() {
            self.inline_assembly_cache
                .insert(key, InlineAsmEntry::Loaded(matching));
            return;
        }
        self.inline_assembly_cache
            .insert(key.clone(), InlineAsmEntry::Pending);
        self.enqueue_command(DebugCommand::DisassembleInline {
            path: key.0,
            line: key.1,
        });
    }

    pub(super) fn capture_inline_assembly(&mut self) {
        if let Some(response) = self.snapshot.inline_disassembly.clone() {
            let key = (response.path, response.line);
            if self.expanded_source_assembly.contains(&key) {
                let entry = match response.result {
                    Ok(insns) if insns.is_empty() => InlineAsmEntry::Empty,
                    Ok(insns) => InlineAsmEntry::Loaded(insns),
                    Err(error) => InlineAsmEntry::Failed(error),
                };
                self.inline_assembly_cache.insert(key, entry);
            }
        }

        // Also opportunistic backfill from main instructions for any still-pending expanded line.
        for key in self.expanded_source_assembly.clone() {
            if !matches!(
                self.inline_assembly_cache.get(&key),
                None | Some(InlineAsmEntry::Pending)
            ) {
                continue;
            }
            let matching = self.matching_main_instructions(&key);
            if !matching.is_empty() {
                self.inline_assembly_cache
                    .insert(key, InlineAsmEntry::Loaded(matching));
            }
        }
    }

    fn matching_main_instructions(&self, key: &(String, u64)) -> Vec<InstructionView> {
        self.snapshot
            .instructions
            .iter()
            .filter(|instruction| {
                instruction
                    .source
                    .as_ref()
                    .is_some_and(|source| source.path == key.0 && source.line == Some(key.1))
            })
            .cloned()
            .collect()
    }

    pub(super) fn close_source(&mut self, index: usize) {
        if index >= self.source_tabs.len() {
            return;
        }
        let was_selected =
            self.selected_source_path.as_deref() == self.source_tabs.get(index).map(String::as_str);
        self.source_tabs.remove(index);
        if was_selected {
            self.source_scroll_target = None;
            self.source_cursor = None;
            self.selected_source_path = self
                .source_tabs
                .get(index.min(self.source_tabs.len().saturating_sub(1)))
                .cloned();
            if self.selected_source_path.is_none() {
                self.code_view = CodeView::Assembly;
                self.source_cursor = None;
            }
        }
    }

    pub(super) fn add_breakpoint(&mut self, mut spec: BreakpointSpec) {
        if let BreakpointSpec::Source { path, .. } = &mut spec {
            *path = canonical_source_path(path);
        }
        let id = self.next_breakpoint_id;
        self.next_breakpoint_id = self.next_breakpoint_id.saturating_add(1);
        self.enqueue_command(DebugCommand::SetBreakpoint(LogicalBreakpoint {
            id,
            spec,
            enabled: true,
        }));
    }

    pub(super) fn focus_breakpoint(&mut self, breakpoint: &BreakpointView) {
        let isa = self.snapshot.instruction_set;
        self.assembly_cursor = breakpoint
            .address
            .map(|addr| normalize_code_address_for_isa(addr, isa));
        if let Some(source) = breakpoint.resolved_source.as_ref()
            && let Some(line) = source.line
        {
            self.navigate_to_source(source.path.clone(), Some(line), true);
        } else if let BreakpointSpec::Source { path, line, .. } = &breakpoint.spec {
            self.navigate_to_source(path.clone(), Some(*line), true);
        } else if let Some(address) = breakpoint.address.or(match breakpoint.spec {
            BreakpointSpec::Instruction { address } => Some(address),
            BreakpointSpec::Source { .. } => None,
        }) {
            let normalized = normalize_code_address_for_isa(address, isa);
            self.assembly_cursor = Some(normalized);
            self.assembly_scroll_target = Some(normalized);
            self.code_view = CodeView::Assembly;
            self.enqueue_command(DebugCommand::Disassemble(CodeLocation::Instruction {
                address: normalized,
            }));
        }
    }
}

pub(super) fn handle_debug_shortcuts(ui: &Ui, state: &mut DebugPluginState) {
    // Respect outer disabled state (flashing, paused plugin, modal overlay).
    if !ui.is_enabled() || ui.ctx().egui_wants_keyboard_input() || state.show_settings_modal {
        return;
    }

    let pending = state.is_command_pending();
    let active = state.snapshot.is_active();
    let halted = active && state.snapshot.target_state.is_halted();
    let top_frame_selected = state.snapshot.selected_frame == 0;

    let command = ui.ctx().input_mut(|input| {
        // F9 toggles breakpoints even offline (before DebugPlugin is started),
        // but only allows creating source breakpoints on executable lines.
        if input.consume_key(egui::Modifiers::NONE, egui::Key::F9) {
            return (!pending)
                .then(|| current_cursor_spec(state))
                .flatten()
                .and_then(|spec| {
                    if let Some(existing) = find_breakpoint_for_spec(state, &spec) {
                        Some(DebugCommand::RemoveBreakpoint(existing.id))
                    } else {
                        let allowed = match &spec {
                            BreakpointSpec::Source { path, line, .. } => {
                                can_set_source_breakpoint(state, path, *line)
                            }
                            BreakpointSpec::Instruction { .. } => true,
                        };
                        allowed.then(|| {
                            let id = state.next_breakpoint_id;
                            state.next_breakpoint_id = state.next_breakpoint_id.saturating_add(1);
                            DebugCommand::SetBreakpoint(LogicalBreakpoint {
                                id,
                                spec,
                                enabled: true,
                            })
                        })
                    }
                });
        }

        if !active || pending {
            return None;
        }

        if input.consume_key(egui::Modifiers::NONE, egui::Key::F5) {
            halted.then_some(DebugCommand::Continue)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::F6) {
            (state.connected && !halted).then_some(DebugCommand::Halt)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::F10) {
            (halted && top_frame_selected).then_some(DebugCommand::Step(StepKind::Over))
        } else if input.consume_key(egui::Modifiers::SHIFT, egui::Key::F11) {
            (halted && top_frame_selected).then_some(DebugCommand::Step(StepKind::Out))
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::F11) {
            (halted && top_frame_selected).then_some(DebugCommand::Step(StepKind::Into))
        } else {
            None
        }
    });
    if let Some(command) = command {
        state.enqueue_command(command);
    }
}
