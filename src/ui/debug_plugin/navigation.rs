use super::*;

use super::code::{current_cursor_spec, normalize_code_address};
use super::source_paths::indexed_source_path;

impl DebugPluginState {
    pub(super) fn open_source(&mut self, path: String) {
        self.navigate_to_source(path, None, true);
    }

    pub(super) fn navigate_to_source(&mut self, path: String, line: Option<u64>, record: bool) {
        let path = indexed_source_path(&path, &self.snapshot.source_files);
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
        self.pending_assembly_source = Some((path.clone(), line));
        if let Some(address) = self
            .snapshot
            .executable_lines
            .iter()
            .find(|record| record.path == path && record.line == line)
            .map(|record| record.address)
        {
            self.assembly_cursor = Some(address);
            self.assembly_scroll_target = Some(address);
        }
        self.pending
            .push(DebugCommand::Disassemble(BreakpointSpec::Source {
                path,
                line,
                column: None,
            }));
        if self.code_view != CodeView::Split {
            self.code_view = CodeView::Assembly;
        }
    }

    pub(super) fn selected_assembly_source(&self) -> Option<SourceLocationView> {
        let address = self.assembly_cursor.or(self.snapshot.pc)?;
        self.snapshot
            .instructions
            .iter()
            .find(|instruction| {
                normalize_code_address(instruction.address) == normalize_code_address(address)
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
            .map(|instruction| instruction.address);
        if let Some(address) = address {
            self.assembly_cursor = Some(address);
            self.assembly_scroll_target = Some(address);
            self.pending_assembly_source = None;
        }
    }

    pub(super) fn capture_inline_assembly(&mut self) {
        for key in self.expanded_source_assembly.clone() {
            self.cache_inline_assembly(&key);
        }
    }

    pub(super) fn cache_inline_assembly(&mut self, key: &(String, u64)) {
        let instructions = self
            .snapshot
            .instructions
            .iter()
            .filter(|instruction| {
                instruction
                    .source
                    .as_ref()
                    .is_some_and(|source| source.path == key.0 && source.line == Some(key.1))
            })
            .cloned()
            .collect::<Vec<_>>();
        if !instructions.is_empty() {
            self.inline_assembly_cache.insert(key.clone(), instructions);
        }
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

    pub(super) fn add_breakpoint(&mut self, spec: BreakpointSpec) {
        let id = self.next_breakpoint_id;
        self.next_breakpoint_id = self.next_breakpoint_id.saturating_add(1);
        self.pending
            .push(DebugCommand::SetBreakpoint(LogicalBreakpoint {
                id,
                spec,
                enabled: true,
            }));
    }

    pub(super) fn focus_breakpoint(&mut self, breakpoint: &crate::model::BreakpointView) {
        self.assembly_cursor = breakpoint.address;
        if let Some(source) = breakpoint.resolved_source.as_ref()
            && let Some(line) = source.line
        {
            self.navigate_to_source(source.path.clone(), Some(line), true);
        } else if let Some(address) = breakpoint.address.or(match breakpoint.spec {
            BreakpointSpec::Instruction { address } => Some(address),
            BreakpointSpec::Source { .. } => None,
        }) {
            self.code_view = CodeView::Assembly;
            self.pending
                .push(DebugCommand::Disassemble(BreakpointSpec::Instruction {
                    address,
                }));
        }
    }
}

pub(super) fn handle_debug_shortcuts(ui: &Ui, state: &mut DebugPluginState) {
    if ui.ctx().egui_wants_keyboard_input() || state.command_pending || !state.snapshot.active {
        return;
    }

    let halted = state.snapshot.target_state.is_halted();
    let top_frame_selected = state.snapshot.selected_frame == 0;
    let command = ui.ctx().input_mut(|input| {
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
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::F9) {
            current_cursor_spec(state).map(|spec| {
                if let Some(id) = breakpoint_id_for_spec(state, &spec) {
                    DebugCommand::RemoveBreakpoint(id)
                } else {
                    let id = state.next_breakpoint_id;
                    state.next_breakpoint_id = state.next_breakpoint_id.saturating_add(1);
                    DebugCommand::SetBreakpoint(LogicalBreakpoint {
                        id,
                        spec,
                        enabled: true,
                    })
                }
            })
        } else {
            None
        }
    });
    if let Some(command) = command {
        state.pending.push(command);
    }
}

pub(super) fn breakpoint_id_for_spec(
    state: &DebugPluginState,
    spec: &BreakpointSpec,
) -> Option<u64> {
    state.snapshot.breakpoints.iter().find_map(|breakpoint| {
        if &breakpoint.spec == spec {
            Some(breakpoint.id)
        } else {
            None
        }
    })
}
