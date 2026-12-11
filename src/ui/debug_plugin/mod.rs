use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};
use serde::{Deserialize, Serialize};

use crate::model::{
    BreakpointSpec, BreakpointView, CodeLocation, DebugCommand, DebugSettings, DebugSnapshot,
    DebugStartMode, InstructionView, LogicalBreakpoint, SourceLocationView, SourcePathMappingRule,
    StepExecutionMethod, StepKind, TargetIsa, TargetState, VariablePool, VariableView,
};
use crate::tr;
use crate::ui::plugin::{
    MemRWPlugin, PluginAction, PluginRenderContext, PluginUpdateContext, VariableCandidate,
};

mod workspace;

use workspace::{WorkspaceLayoutState, show_pane};

mod code;
mod inspector;
mod navigation;
mod navigator;
mod source_paths;
#[cfg(test)]
mod tests;
mod toolbar;

use code::render_code;
use inspector::{render_inspector, render_locals, render_registers_panel};
use navigation::handle_debug_shortcuts;
use navigator::render_navigator;
use source_paths::{build_source_tree, resolve_local_source_path, short_path};
use toolbar::{DebugIcon, debug_icon_button, render_toolbar, stabilize_debug_style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeView {
    Assembly,
    Source,
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavigatorTab {
    Project,
    Breakpoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InspectorTab {
    CallStack,
    StackMemory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceNavigation {
    path: String,
    line: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SourceLoadError {
    pub(super) path: String,
    pub(super) detail: String,
}

impl SourceLoadError {
    pub(super) fn message(&self) -> String {
        tr!(
            "无法读取源码文件 {}: {}",
            "Unable to read source file {}: {}",
            self.path,
            self.detail
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InlineAsmEntry {
    Pending,
    Loaded(Vec<InstructionView>),
    Empty,
    Failed(String),
}

pub struct DebugPluginState {
    snapshot: DebugSnapshot,
    connected: bool,
    acquisition_requested: bool,
    pending: Vec<(u64, DebugCommand)>,
    next_command_id: u64,
    pending_request_id: Option<u64>,
    next_breakpoint_id: u64,
    code_view: CodeView,
    expanded_variables: HashSet<(usize, i64)>,
    variable_edits: HashMap<i64, String>,
    queued_after_load: Vec<LogicalBreakpoint>,
    queued_settings_sync: bool,
    source_cache: HashMap<String, Result<Arc<[String]>, SourceLoadError>>,
    resolved_path_cache: HashMap<String, String>,
    executable_line_index: HashMap<String, BTreeMap<u64, u64>>,
    project_tree: SourceTreeNode,
    project_generation: u64,
    debug_source_root: String,
    path_mapping_rules: Vec<SourcePathMappingRule>,
    debug_settings: DebugSettings,
    show_settings_modal: bool,
    selected_source_path: Option<String>,
    source_tabs: Vec<String>,
    navigation_history: Vec<SourceNavigation>,
    navigation_index: Option<usize>,
    source_scroll_target: Option<usize>,
    navigator_tab: NavigatorTab,
    inspector_tab: InspectorTab,
    source_cursor: Option<(String, u64)>,
    assembly_cursor: Option<u64>,
    assembly_scroll_target: Option<u64>,
    pending_assembly_source: Option<(String, u64)>,
    source_filter: String,
    expanded_source_assembly: HashSet<(String, u64)>,
    inline_assembly_cache: HashMap<(String, u64), InlineAsmEntry>,
    workspace_layout: WorkspaceLayoutState,
    start_mode: DebugStartMode,
}

impl Default for DebugPluginState {
    fn default() -> Self {
        Self {
            snapshot: DebugSnapshot::default(),
            connected: false,
            acquisition_requested: false,
            pending: Vec::new(),
            next_command_id: 1,
            pending_request_id: None,
            next_breakpoint_id: 1,
            code_view: CodeView::Assembly,
            expanded_variables: HashSet::new(),
            variable_edits: HashMap::new(),
            queued_after_load: Vec::new(),
            queued_settings_sync: false,
            source_cache: HashMap::new(),
            resolved_path_cache: HashMap::new(),
            executable_line_index: HashMap::new(),
            project_tree: SourceTreeNode::root(),
            project_generation: 0,
            debug_source_root: String::new(),
            path_mapping_rules: Vec::new(),
            debug_settings: DebugSettings::default(),
            show_settings_modal: false,
            selected_source_path: None,
            source_tabs: Vec::new(),
            navigation_history: Vec::new(),
            navigation_index: None,
            source_scroll_target: None,
            navigator_tab: NavigatorTab::Project,
            inspector_tab: InspectorTab::CallStack,
            source_cursor: None,
            assembly_cursor: None,
            assembly_scroll_target: None,
            pending_assembly_source: None,
            source_filter: String::new(),
            expanded_source_assembly: HashSet::new(),
            inline_assembly_cache: HashMap::new(),
            workspace_layout: WorkspaceLayoutState::default(),
            start_mode: DebugStartMode::Attach,
        }
    }
}

impl DebugPluginState {
    pub(super) fn is_command_pending(&self) -> bool {
        self.pending_request_id.is_some()
    }

    pub(super) fn enqueue_command(&mut self, command: DebugCommand) -> u64 {
        let request_id = self.next_command_id;
        self.next_command_id = self.next_command_id.saturating_add(1).max(1);
        let blocks_toolbar = !matches!(
            command,
            DebugCommand::DisassembleInline { .. } | DebugCommand::UpdateSettings(_)
        );
        if blocks_toolbar {
            self.pending_request_id = Some(
                self.pending_request_id
                    .map_or(request_id, |cur| cur.max(request_id)),
            );
        }
        self.pending.push((request_id, command));
        request_id
    }

    pub(super) fn invalidate_source_caches(&mut self) {
        self.source_cache.clear();
        self.resolved_path_cache.clear();
    }

    pub(super) fn resolve_local_path_cached(&mut self, debug_path: &str) -> String {
        if let Some(cached) = self.resolved_path_cache.get(debug_path) {
            return cached.clone();
        }
        let resolved = resolve_local_source_path(debug_path, &self.path_mapping_rules);
        self.resolved_path_cache
            .insert(debug_path.to_owned(), resolved.clone());
        resolved
    }

    fn drain_pending_actions(&mut self) -> Vec<PluginAction> {
        self.pending
            .drain(..)
            .map(|(request_id, command)| PluginAction::Debug {
                request_id,
                command,
            })
            .collect()
    }

    fn reset_program_state(&mut self) {
        let (tree, common_root) = build_source_tree(&self.snapshot.source_files);
        self.executable_line_index.clear();
        for line in self.snapshot.executable_lines.iter() {
            self.executable_line_index
                .entry(line.path.clone())
                .or_default()
                .entry(line.line)
                .or_insert(line.address);
        }
        self.project_tree = tree;
        self.debug_source_root = common_root;
        self.project_generation = self.snapshot.program_generation;
        self.invalidate_source_caches();
        self.source_tabs.clear();
        self.selected_source_path = None;
        self.navigation_history.clear();
        self.navigation_index = None;
        self.source_cursor = None;
        self.assembly_cursor = None;
        self.source_scroll_target = None;
        self.assembly_scroll_target = None;
        self.pending_assembly_source = None;
        self.expanded_source_assembly.clear();
        self.inline_assembly_cache.clear();
        self.expanded_variables.clear();
        self.variable_edits.clear();
    }
}

#[derive(Clone, Default)]
struct SourceTreeNode {
    name: String,
    debug_path: Option<String>,
    children: BTreeMap<String, SourceTreeNode>,
}

impl SourceTreeNode {
    fn root() -> Self {
        Self {
            name: "Sources".to_owned(),
            ..Default::default()
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct SavedDebugConfig {
    #[serde(default)]
    breakpoints: Vec<LogicalBreakpoint>,
    #[serde(default)]
    path_mapping_rules: Vec<SourcePathMappingRule>,
    #[serde(default)]
    workspace_layout: WorkspaceLayoutState,
    #[serde(default)]
    start_mode: DebugStartMode,
    #[serde(default)]
    settings: DebugSettings,
}

impl MemRWPlugin for DebugPluginState {
    fn id(&self) -> &'static str {
        "debug"
    }

    fn title(&self) -> &'static str {
        tr!("Debug 调试器", "Debug")
    }

    fn viewport_size(&self) -> egui::Vec2 {
        egui::vec2(1160.0, 720.0)
    }

    fn min_viewport_size(&self) -> egui::Vec2 {
        egui::vec2(800.0, 500.0)
    }

    fn update(&mut self, ctx: PluginUpdateContext<'_>) -> Vec<PluginAction> {
        let snapshot_changed = self.snapshot.revision != ctx.debug_snapshot.revision
            || self.snapshot.program_generation != ctx.debug_snapshot.program_generation
            || self.snapshot.last_handled_request_id != ctx.debug_snapshot.last_handled_request_id;
        let old_stop_id = self.snapshot.stop_id;
        let old_selected_frame = self.snapshot.selected_frame;
        let was_connected = self.connected;
        let was_active = self.snapshot.active;

        if snapshot_changed {
            self.snapshot = ctx.debug_snapshot.clone();
            if let (Some(pending), Some(handled)) = (
                self.pending_request_id,
                self.snapshot.last_handled_request_id,
            ) && handled >= pending
            {
                self.pending_request_id = None;
            }
        }

        // Handle program_generation reset BEFORE capturing inline disassembly or scroll targets.
        if self.project_generation != self.snapshot.program_generation {
            self.reset_program_state();
        }

        if snapshot_changed {
            self.capture_inline_assembly();
            self.resolve_pending_assembly_scroll();
        }

        if (was_connected && !ctx.connected) || (was_active && !self.snapshot.active) {
            self.pending_request_id = None;
        }

        if old_stop_id != self.snapshot.stop_id {
            self.expanded_variables.clear();
            self.variable_edits.clear();
            if let Some(pc) = self.snapshot.pc {
                let normalized_pc =
                    code::normalize_code_address_for_isa(pc, self.snapshot.instruction_set);
                self.assembly_cursor = Some(normalized_pc);
                self.assembly_scroll_target = Some(normalized_pc);
            }
        } else if old_selected_frame != self.snapshot.selected_frame {
            self.variable_edits.clear();
        }

        self.connected = ctx.connected;
        self.acquisition_requested = ctx.acquisition_requested;
        if self.snapshot.active
            && !self.acquisition_requested
            && !self.is_command_pending()
            && !self
                .pending
                .iter()
                .any(|(_, command)| matches!(command, DebugCommand::Stop))
        {
            self.enqueue_command(DebugCommand::Stop);
        }

        if old_stop_id != self.snapshot.stop_id
            || old_selected_frame != self.snapshot.selected_frame
        {
            if let Some(source) = self
                .snapshot
                .frames
                .get(self.snapshot.selected_frame)
                .and_then(|frame| frame.source.clone())
            {
                let current_view = self.code_view;
                self.navigate_to_source(source.path.clone(), source.line, false);
                self.code_view = current_view;
            }
        }

        if !self.queued_after_load.is_empty() {
            let breakpoints = self.queued_after_load.drain(..).collect();
            self.enqueue_command(DebugCommand::ReplaceBreakpoints(breakpoints));
        }
        if self.queued_settings_sync {
            self.queued_settings_sync = false;
            let settings = self.debug_settings;
            self.enqueue_command(DebugCommand::UpdateSettings(settings));
        }

        self.drain_pending_actions()
    }

    fn reset_data(&mut self) {
        self.expanded_variables.clear();
        self.variable_edits.clear();
    }

    fn on_enabled_changed(&mut self, enabled: bool) -> Vec<PluginAction> {
        if enabled {
            Vec::new()
        } else {
            let request_id = self.enqueue_command(DebugCommand::Stop);
            self.pending.retain(|(id, _)| *id != request_id);
            vec![PluginAction::Debug {
                request_id,
                command: DebugCommand::Stop,
            }]
        }
    }

    fn is_dialog_open(&self) -> bool {
        self.show_settings_modal
    }

    fn render(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        let original_widgets = ui.visuals().widgets.clone();
        let original_scroll = ui.spacing().scroll;
        stabilize_debug_style(ui.style_mut());
        handle_debug_shortcuts(ui, self);
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| render_toolbar(ui, self));
        let program_bar_width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(program_bar_width, 26.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                if ui.button(tr!("加载调试 ELF", "Load debug ELF")).clicked()
                    && let Some(path) = crate::ui::file_dialog()
                        .add_filter("ELF/AXF", &["elf", "axf", "out"])
                        .pick_file()
                {
                    actions.push(PluginAction::LoadProgram {
                        path: path.display().to_string(),
                    });
                }
                if ui
                    .button(tr!("静态变量树", "Static variable tree"))
                    .clicked()
                {
                    actions.push(PluginAction::OpenVariableTree {
                        plugin_id: self.id().to_owned(),
                        viewport_id: ctx.viewport_id,
                    });
                }
                ui.separator();
                if debug_icon_button(
                    ui,
                    DebugIcon::Split,
                    self.selected_source_path.is_some(),
                    self.code_view == CodeView::Split,
                    tr!(
                        "源码与汇编并排显示",
                        "Show source and disassembly side by side"
                    ),
                )
                .clicked()
                {
                    if self.code_view == CodeView::Split {
                        self.code_view = CodeView::Source;
                    } else {
                        self.code_view = CodeView::Split;
                        self.jump_selected_line_to_assembly();
                    }
                }
                if debug_icon_button(
                    ui,
                    DebugIcon::Assembly,
                    self.source_cursor.is_some(),
                    self.code_view == CodeView::Assembly,
                    tr!(
                        "将选中源码行跳转到汇编视图",
                        "Jump the selected line to disassembly"
                    ),
                )
                .clicked()
                {
                    self.jump_selected_line_to_assembly();
                }
                if debug_icon_button(
                    ui,
                    DebugIcon::Source,
                    self.selected_assembly_source().is_some(),
                    false,
                    tr!(
                        "将选中汇编指令跳转到对应源码",
                        "Jump the selected instruction to source"
                    ),
                )
                .clicked()
                {
                    self.jump_selected_instruction_to_source();
                }
                if debug_icon_button(
                    ui,
                    DebugIcon::Forward,
                    self.can_navigate_forward(),
                    false,
                    tr!("前进", "Forward"),
                )
                .clicked()
                {
                    self.navigate_forward();
                }
                if debug_icon_button(
                    ui,
                    DebugIcon::Back,
                    self.can_navigate_back(),
                    false,
                    tr!("后退", "Back"),
                )
                .clicked()
                {
                    self.navigate_back();
                }
                let program = if self.snapshot.program_generation == 0 {
                    tr!("尚未加载 ELF 调试信息", "No ELF debug information loaded").to_owned()
                } else {
                    let name = self
                        .snapshot
                        .program_path
                        .as_deref()
                        .map(short_path)
                        .unwrap_or("ELF");
                    tr!(
                        "{} · {} 个源码文件",
                        "{} · {} source files",
                        name,
                        self.snapshot.source_files.len()
                    )
                };
                let color = if self.snapshot.program_generation == 0 {
                    ui.visuals().warn_fg_color
                } else {
                    ui.visuals().text_color()
                };
                ui.add_sized(
                    [ui.available_width(), 22.0],
                    egui::Label::new(RichText::new(program).color(color)).truncate(),
                );
            },
        );
        ui.separator();

        let workspace_size = ui.available_size().max(egui::vec2(1.0, 1.0));
        let (workspace_rect, _) = ui.allocate_exact_size(workspace_size, egui::Sense::hover());
        let rects = self.workspace_layout.layout(workspace_rect);
        show_pane(
            ui,
            ("debug_navigator", ctx.viewport_id),
            rects.navigator,
            |ui| render_navigator(ui, self),
        );
        show_pane(ui, ("debug_editor", ctx.viewport_id), rects.editor, |ui| {
            render_code(ui, self)
        });
        show_pane(
            ui,
            ("debug_inspector", ctx.viewport_id),
            rects.inspector,
            |ui| render_inspector(ui, self),
        );
        show_pane(
            ui,
            ("debug_bottom_locals", ctx.viewport_id),
            rects.bottom_left,
            |ui| render_locals(ui, self),
        );
        show_pane(
            ui,
            ("debug_bottom_registers", ctx.viewport_id),
            rects.bottom_right,
            |ui| render_registers_panel(ui, self),
        );
        self.workspace_layout
            .show_splitters(ui, ctx.viewport_id, rects);

        actions.extend(self.drain_pending_actions());
        ui.style_mut().visuals.widgets = original_widgets;
        ui.style_mut().spacing.scroll = original_scroll;
        actions
    }

    fn add_variable_ui(
        &mut self,
        _ui: &mut Ui,
        _node_id: usize,
        _default_name: &str,
        _candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        _pool: &mut VariablePool,
    ) -> Result<bool, String> {
        Ok(false)
    }

    fn save_config(&self, _pool: &VariablePool) -> serde_json::Value {
        let breakpoints = self
            .snapshot
            .breakpoints
            .iter()
            .map(|breakpoint| LogicalBreakpoint {
                id: breakpoint.id,
                spec: breakpoint.spec.clone(),
                enabled: breakpoint.enabled,
            })
            .collect();
        serde_json::to_value(SavedDebugConfig {
            breakpoints,
            path_mapping_rules: self.path_mapping_rules.clone(),
            workspace_layout: self.workspace_layout,
            start_mode: self.start_mode,
            settings: self.debug_settings,
        })
        .unwrap_or_default()
    }

    fn load_config(
        &mut self,
        payload: &serde_json::Value,
        _pool: &mut VariablePool,
    ) -> Result<(), String> {
        if payload.is_null() {
            return Ok(());
        }
        let config: SavedDebugConfig =
            serde_json::from_value(payload.clone()).map_err(|error| error.to_string())?;
        self.next_breakpoint_id = config
            .breakpoints
            .iter()
            .map(|breakpoint| breakpoint.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.queued_after_load = config.breakpoints;
        self.path_mapping_rules = config.path_mapping_rules;
        self.invalidate_source_caches();
        self.workspace_layout = config.workspace_layout;
        self.start_mode = config.start_mode;
        self.debug_settings = config.settings;
        self.queued_settings_sync = true;
        Ok(())
    }
}
