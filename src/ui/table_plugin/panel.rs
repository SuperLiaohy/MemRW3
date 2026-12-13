use std::path::PathBuf;

use eframe::egui::{self, RichText, Ui};
use serde::{Deserialize, Serialize};

use super::svd_panel::{SavedSvdRegister, SvdPanelState, render_svd_panel};
use super::tree::{CheckState, MAX_SAMPLE_HZ, SavedTableNodeV2, TableLeaf, TableNode, sample_rate};
use crate::model::ScalarType;
use crate::model::{BindingId, SamplingDemand};
use crate::tr;
use crate::ui::plugin::{
    CompositeTarget, Config, LatestSink, Lifecycle, Panel, Plugin, PluginAction,
    PluginRenderContext, RegisterSink, RestoreBindings, Samples, ScalarTarget, ToastLevel,
    VariableBinder, VariableCandidate, temp_text_value,
};
use crate::ui::theme;
use crate::ui::widgets::{
    PaneIcon, TOOLBAR_BUTTON_HEIGHT, chevron_button, left_truncated_label, pane_toggle_button,
    relative_drag_value, toolbar_divider,
};

const TABLE_SPLITTER_WIDTH: f32 = 5.0;
const DEFAULT_SVD_SPLIT_RATIO: f32 = 0.56;
const VALUE_COL_WIDTH: f32 = 128.0;
const RATE_COL_WIDTH: f32 = 76.0;
const WRITE_INPUT_WIDTH: f32 = 68.0;
const WRITE_BTN_WIDTH: f32 = 34.0;
const WRITE_COL_WIDTH: f32 = WRITE_INPUT_WIDTH + WRITE_BTN_WIDTH + 4.0;
const DELETE_COL_WIDTH: f32 = 48.0;
const COL_GAP: f32 = 6.0;
const MIN_NAME_COL_WIDTH: f32 = 170.0;

#[derive(Debug, Clone, Copy)]
struct TableColumns {
    name_w: f32,
    value_w: f32,
    rate_w: f32,
    write_w: f32,
    delete_w: f32,
    total_w: f32,
}

impl TableColumns {
    fn compute(available_width: f32) -> Self {
        let fixed =
            VALUE_COL_WIDTH + RATE_COL_WIDTH + WRITE_COL_WIDTH + DELETE_COL_WIDTH + COL_GAP * 4.0;
        let name_w = (available_width - fixed).max(MIN_NAME_COL_WIDTH);
        Self {
            name_w,
            value_w: VALUE_COL_WIDTH,
            rate_w: RATE_COL_WIDTH,
            write_w: WRITE_COL_WIDTH,
            delete_w: DELETE_COL_WIDTH,
            total_w: name_w + fixed,
        }
    }
}

pub struct TablePluginState {
    roots: Vec<TableNode>,
    next_node_id: u64,
    pending_removals: Vec<BindingId>,
    pending_enabled: Vec<(BindingId, bool)>,
    pending_variable_actions: Vec<PluginAction>,
    pending_svd_actions: Vec<PluginAction>,
    errors: Vec<String>,
    svd: SvdPanelState,
    show_svd_panel: bool,
    svd_split_ratio: f32,
}

impl Default for TablePluginState {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            next_node_id: 1,
            pending_removals: Vec::new(),
            pending_enabled: Vec::new(),
            pending_variable_actions: Vec::new(),
            pending_svd_actions: Vec::new(),
            errors: Vec::new(),
            svd: SvdPanelState::default(),
            show_svd_panel: false,
            svd_split_ratio: DEFAULT_SVD_SPLIT_RATIO,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedTableConfigV2 {
    roots: Vec<SavedTableNodeV2>,
    #[serde(default)]
    svd_path: Option<String>,
    #[serde(default)]
    svd_registers: Vec<SavedSvdRegister>,
    #[serde(default)]
    show_svd_panel: Option<bool>,
    #[serde(default = "default_svd_split_ratio")]
    svd_split_ratio: f32,
}

fn default_svd_split_ratio() -> f32 {
    DEFAULT_SVD_SPLIT_RATIO
}

impl Panel for TablePluginState {
    fn id(&self) -> &'static str {
        "table"
    }

    fn title(&self) -> &'static str {
        tr!("Table 变量与寄存器", "Table Variables and Registers")
    }

    fn icon(&self) -> &'static str {
        "📋"
    }

    fn short_label(&self) -> &'static str {
        tr!("表格", "Table")
    }

    fn native_window_title(&self) -> &'static str {
        "Table"
    }

    fn viewport_size(&self) -> egui::Vec2 {
        egui::vec2(1080.0, 620.0)
    }

    fn min_viewport_size(&self) -> egui::Vec2 {
        egui::vec2(720.0, 420.0)
    }

    fn render_header(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        let colors = theme::palette(ui);

        ui.label(
            RichText::new(format!("📋 {}", self.title()))
                .strong()
                .size(13.0)
                .color(colors.text),
        );
        if ui
            .add(
                egui::Button::new(RichText::new(tr!("+ 添加变量", "+ Add variable")).size(11.5))
                    .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
            )
            .on_hover_text(tr!(
                "打开变量树添加静态变量、结构体或数组",
                "Open variable tree to add variables, structs, or arrays"
            ))
            .clicked()
        {
            actions.push(PluginAction::open_tree(ctx.viewport_id));
        }
        let leaf_count = self.roots.iter().map(TableNode::leaf_count).sum::<usize>();
        ui.label(
            RichText::new(tr!(
                "{} 组 · {} 变量",
                "{} groups · {} vars",
                self.roots.len(),
                leaf_count
            ))
            .size(11.0)
            .color(colors.text_muted),
        );

        toolbar_divider(ui);

        let svd_label = if self.svd.has_tree() {
            tr!("SVD ({})", "SVD ({})", self.svd.selected_count())
        } else {
            tr!("SVD 面板", "SVD panel").to_owned()
        };
        if pane_toggle_button(ui, PaneIcon::Right, self.show_svd_panel, Some(&svd_label))
            .on_hover_text(tr!(
                "展开或收起右侧 CMSIS-SVD 外设寄存器面板",
                "Show or hide the right CMSIS-SVD peripheral registers panel"
            ))
            .clicked()
        {
            self.show_svd_panel = !self.show_svd_panel;
        }

        actions
    }

    fn render(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        if table_panel(ui, self, ctx.pool) {
            actions.push(PluginAction::open_tree(ctx.viewport_id));
        }
        actions.extend(
            self.pending_enabled
                .drain(..)
                .map(|(binding_id, enabled)| PluginAction::set_enabled(binding_id, enabled)),
        );
        actions.extend(
            self.pending_removals
                .drain(..)
                .map(|binding_id| PluginAction::remove(binding_id)),
        );
        actions.append(&mut self.pending_variable_actions);
        actions.extend(
            self.errors
                .drain(..)
                .map(|message| PluginAction::toast(ToastLevel::Error, message)),
        );
        actions.append(&mut self.pending_svd_actions);
        actions
    }
}

impl Lifecycle for TablePluginState {
    fn on_enabled_changed(&mut self, enabled: bool) -> Vec<PluginAction> {
        if !enabled {
            self.svd.clear_in_flight();
        }
        let mut bindings = Vec::new();
        for root in &self.roots {
            root.collect_enabled_bindings(&mut bindings);
        }
        bindings
            .into_iter()
            .map(|binding_id| PluginAction::set_enabled(binding_id, enabled))
            .collect()
    }

    fn reset_data(&mut self) {
        for root in &mut self.roots {
            root.reset_values();
        }
        self.svd.reset_values();
    }
}

impl ScalarTarget for TablePluginState {
    fn add_variable_ui(
        &mut self,
        ui: &mut Ui,
        node_id: usize,
        default_name: &str,
        candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        let name_id = ui.make_persistent_id(format!("table_add_name_{node_id}"));
        let name_default_id = ui.make_persistent_id(format!("table_add_name_default_{node_id}"));
        let mut display_name = temp_text_value(ui, name_id, name_default_id, default_name);

        ui.horizontal(|ui| {
            ui.label(tr!("显示名:", "Display name:"));
            ui.text_edit_singleline(&mut display_name);
        });
        let added = ui.button(tr!("添加到 Table", "Add to Table")).clicked();

        ui.data_mut(|data| data.insert_temp(name_id, display_name.clone()));
        if !added {
            return Ok(false);
        }
        let candidate = candidate()?;
        self.add_candidate_root(display_name, candidate, pool)
    }

    fn quick_add_scalar(
        &mut self,
        candidate: VariableCandidate,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        let display_name = candidate.name.clone();
        self.add_candidate_root(display_name, candidate, pool)
    }
}

impl CompositeTarget for TablePluginState {
    fn add_composite_candidate(
        &mut self,
        display_name: String,
        candidate: VariableCandidate,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        self.add_candidate_root(display_name, candidate, pool)
    }
}

impl Config for TablePluginState {
    fn save_config(&self, pool: &dyn Samples) -> serde_json::Value {
        let config = SavedTableConfigV2 {
            roots: self.roots.iter().map(|root| root.to_saved(pool)).collect(),
            svd_path: self.svd.path().map(|path| path.display().to_string()),
            svd_registers: self.svd.saved_registers(),
            show_svd_panel: Some(self.show_svd_panel),
            svd_split_ratio: self.svd_split_ratio,
        };
        serde_json::to_value(config).unwrap_or(serde_json::Value::Null)
    }

    fn load_config(
        &mut self,
        payload: &serde_json::Value,
        pool: &mut dyn RestoreBindings,
    ) -> Result<(), String> {
        let config: SavedTableConfigV2 =
            serde_json::from_value(payload.clone()).map_err(|error| error.to_string())?;

        self.roots.clear();
        self.next_node_id = 1;
        for saved in config.roots {
            self.roots
                .push(TableNode::from_saved(saved, pool, &mut self.next_node_id)?);
        }
        self.svd.set_saved_registers(config.svd_registers);
        let has_svd_path = config
            .svd_path
            .as_deref()
            .is_some_and(|path| !path.is_empty());
        if let Some(path) = config.svd_path.filter(|path| !path.is_empty()) {
            self.svd.queue_load_path(PathBuf::from(path));
        }
        self.show_svd_panel = config.show_svd_panel.unwrap_or(has_svd_path);
        self.svd_split_ratio = if config.svd_split_ratio.is_finite() {
            config.svd_split_ratio.clamp(0.25, 0.78)
        } else {
            DEFAULT_SVD_SPLIT_RATIO
        };
        Ok(())
    }
}

impl Plugin for TablePluginState {
    fn scalar(&mut self) -> Option<&mut dyn ScalarTarget> {
        Some(self)
    }
    fn composite(&mut self) -> Option<&mut dyn CompositeTarget> {
        Some(self)
    }
    fn latest(&mut self) -> Option<&mut dyn LatestSink> {
        Some(self)
    }
    fn registers(&mut self) -> Option<&mut dyn RegisterSink> {
        Some(self)
    }
}

impl LatestSink for TablePluginState {
    fn on_latest(&mut self, samples: &dyn Samples) {
        for root in &mut self.roots {
            root.update_values(samples, format_value_into);
        }
    }
}
impl RegisterSink for TablePluginState {
    fn on_registers(
        &mut self,
        data: &crate::model::RegisterData,
        connected: bool,
        busy: bool,
        ctx: &egui::Context,
    ) -> Vec<PluginAction> {
        self.svd.update(data, connected, busy, ctx)
    }
}

impl TablePluginState {
    fn add_candidate_root(
        &mut self,
        display_name: String,
        candidate: VariableCandidate,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        if self
            .roots
            .iter()
            .any(|root| root.matches_root(&candidate, pool.variables()))
        {
            return Err(tr!(
                "{} 已添加到 Table",
                "{} is already added to Table.",
                candidate.name
            ));
        }
        match TableNode::from_candidate(&candidate, display_name, pool, &mut self.next_node_id) {
            Ok(root) => {
                self.roots.push(root);
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }
}

fn table_panel(ui: &mut Ui, state: &mut TablePluginState, pool: &dyn Samples) -> bool {
    let total_size = ui.available_size().max(egui::vec2(1.0, 1.0));
    let (total_rect, _) = ui.allocate_exact_size(total_size, egui::Sense::hover());

    if !state.show_svd_panel {
        let mut left_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("table_vars_only", ui.ctx().viewport_id()))
                .max_rect(total_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        left_ui.set_clip_rect(total_rect);
        return render_variable_panel(&mut left_ui, state, pool);
    }

    let content_w = (total_rect.width() - TABLE_SPLITTER_WIDTH).max(1.0);
    let min_side = 260.0_f32.min(content_w * 0.45);
    let ratio = state.svd_split_ratio.clamp(0.25, 0.78);
    let left_w = (content_w * ratio).clamp(min_side, (content_w - min_side).max(min_side));
    let split_x = total_rect.left() + left_w;
    let right_x = (split_x + TABLE_SPLITTER_WIDTH).min(total_rect.right());

    let left_rect =
        egui::Rect::from_min_max(total_rect.min, egui::pos2(split_x, total_rect.bottom()));
    let splitter_rect = egui::Rect::from_min_max(
        egui::pos2(split_x, total_rect.top()),
        egui::pos2(right_x, total_rect.bottom()),
    );
    let right_rect =
        egui::Rect::from_min_max(egui::pos2(right_x, total_rect.top()), total_rect.max);

    let mut left_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("table_vars_split", ui.ctx().viewport_id()))
            .max_rect(left_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    left_ui.set_clip_rect(left_rect);
    let open_tree = render_variable_panel(&mut left_ui, state, pool);

    let splitter_id = ui.make_persistent_id(("table_svd_splitter", ui.ctx().viewport_id()));
    let splitter = ui
        .interact(
            splitter_rect.expand2(egui::vec2(2.0, 0.0)),
            splitter_id,
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if content_w > 1.0 {
        let min_ratio = (min_side / content_w).clamp(0.25, 0.78);
        let max_ratio = (1.0 - min_side / content_w).clamp(min_ratio, 0.78);
        let effective_ratio = (left_w / content_w).clamp(min_ratio, max_ratio);
        if let Some(target_ratio) = relative_drag_value(
            ui,
            splitter_id,
            &splitter,
            |pos| pos.x,
            effective_ratio,
            1.0 / content_w,
        ) {
            state.svd_split_ratio = target_ratio.clamp(min_ratio, max_ratio);
        }
    }
    let colors = theme::palette(ui);
    let active = splitter.dragged() || splitter.hovered();
    ui.painter().line_segment(
        [
            egui::pos2(splitter_rect.center().x, splitter_rect.top()),
            egui::pos2(splitter_rect.center().x, splitter_rect.bottom()),
        ],
        egui::Stroke::new(
            if active { 2.0_f32 } else { 1.0_f32 },
            if active { colors.accent } else { colors.border },
        ),
    );

    let mut right_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("table_svd_split", ui.ctx().viewport_id()))
            .max_rect(right_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    right_ui.set_clip_rect(right_rect);
    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: 6,
            right: 0,
            top: 0,
            bottom: 0,
        })
        .show(&mut right_ui, |ui| {
            state
                .pending_svd_actions
                .extend(render_svd_panel(ui, &mut state.svd));
        });

    open_tree
}

fn render_variable_panel(ui: &mut Ui, state: &mut TablePluginState, pool: &dyn Samples) -> bool {
    let mut open_tree = false;
    let colors = theme::palette(ui);
    let cols = TableColumns::compute((ui.available_width() - 12.0).max(1.0));

    // Fixed, pixel-aligned column header (left-aligned)
    egui::Frame::NONE
        .fill(colors.surface_bg)
        .inner_margin(egui::Margin::symmetric(4, 3))
        .show(ui, |ui| {
            ui.set_min_width(cols.total_w.max(ui.available_width()));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = COL_GAP;
                left_truncated_label(
                    ui,
                    egui::vec2(cols.name_w, 18.0),
                    RichText::new(tr!("名称", "Name")).strong().size(11.5),
                );
                left_truncated_label(
                    ui,
                    egui::vec2(cols.value_w, 18.0),
                    RichText::new(tr!("当前值", "Current Value"))
                        .strong()
                        .size(11.5),
                );
                left_truncated_label(
                    ui,
                    egui::vec2(cols.rate_w, 18.0),
                    RichText::new(tr!("采集率", "Sample Hz"))
                        .strong()
                        .size(11.5),
                );
                left_truncated_label(
                    ui,
                    egui::vec2(cols.write_w, 18.0),
                    RichText::new(tr!("写入", "Write")).strong().size(11.5),
                );
                left_truncated_label(
                    ui,
                    egui::vec2(cols.delete_w, 18.0),
                    RichText::new(tr!("操作", "Action")).strong().size(11.5),
                );
            });
        });
    ui.separator();

    if state.roots.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(48.0);
            ui.label(
                RichText::new(tr!(
                    "暂无监控变量、结构体或数组",
                    "No variables, structs, or arrays yet"
                ))
                .size(12.5)
                .color(theme::muted_text(ui)),
            );
            ui.add_space(6.0);
            if ui
                .button(tr!("📋 打开变量树添加变量", "📋 Open Variable Tree"))
                .clicked()
            {
                open_tree = true;
            }
        });
        return open_tree;
    }

    let mut remove_root = None;
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    let mut row_counter = 0usize;
    egui::ScrollArea::both()
        .id_salt("table_variable_tree_scroll")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(cols.total_w.max(ui.available_width()));
            for (index, root) in state.roots.iter_mut().enumerate() {
                if render_node(
                    ui,
                    root,
                    0,
                    true,
                    cols,
                    &mut row_counter,
                    pool,
                    &mut state.pending_enabled,
                    &mut state.pending_variable_actions,
                    &mut state.errors,
                ) {
                    remove_root = Some(index);
                }
            }
        });
    if let Some(index) = remove_root {
        let root = state.roots.remove(index);
        root.collect_removals(&mut state.pending_removals);
    }
    open_tree
}

fn sampling_tooltip(ui: &mut Ui, leaf: &TableLeaf, pool: &dyn Samples) {
    ui.label(tr!(
        "目标采集率：{} Hz",
        "Target sampling rate: {} Hz",
        leaf.sample_hz
    ));
    if !leaf.enabled {
        ui.label(tr!("未启用", "Disabled"));
        return;
    }
    match pool.get(leaf.variable_id).and_then(|v| v.demand) {
        Some(SamplingDemand::FullSpeed) => {
            ui.label(tr!(
                "复用全速采样，按设定频率取值",
                "Using the full-speed stream at the requested rate"
            ));
        }
        Some(SamplingDemand::Periodic(hz)) => {
            ui.label(tr!(
                "变量池周期请求：{} Hz",
                "Pooled periodic request: {} Hz",
                hz
            ));
        }
        None => {
            ui.label(tr!("未启用", "Disabled"));
        }
    }
    if let Some(rate) = leaf.measured_hz {
        ui.label(tr!(
            "最近实测供样率：{:.2} Hz",
            "Last measured delivery rate: {:.2} Hz",
            rate
        ));
    }
    if let Some(last) = leaf.last_sample_at {
        ui.label(tr!(
            "最近样本：{} ms 前",
            "Last sample: {} ms ago",
            last.elapsed().as_millis()
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    ui: &mut Ui,
    node: &mut TableNode,
    depth: usize,
    is_root: bool,
    cols: TableColumns,
    row_counter: &mut usize,
    pool: &dyn Samples,
    enabled_changes: &mut Vec<(BindingId, bool)>,
    pending_variable_actions: &mut Vec<PluginAction>,
    errors: &mut Vec<String>,
) -> bool {
    let mut remove = false;
    let row_index = *row_counter;
    *row_counter += 1;

    ui.push_id(node.id, |ui| {
        let bg = if row_index % 2 == 1 {
            theme::palette(ui).surface_bg.gamma_multiply(0.55)
        } else {
            egui::Color32::TRANSPARENT
        };
        egui::Frame::NONE
            .fill(bg)
            .inner_margin(egui::Margin::symmetric(4, 1))
            .show(ui, |ui| {
                ui.set_min_width(cols.total_w.max(ui.available_width()));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = COL_GAP;

                    // Column 1: fixed-width Name cell that absorbs ALL tree indentation internally
                    ui.allocate_ui_with_layout(
                        egui::vec2(cols.name_w, 22.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_size(egui::vec2(cols.name_w, 22.0));
                            ui.set_max_size(egui::vec2(cols.name_w, 22.0));
                            ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let indent = (depth as f32 * 14.0).min((cols.name_w - 80.0).max(0.0));
                            if indent > 0.0 {
                                ui.add_space(indent);
                            }
                            if node.children.is_empty() {
                                ui.allocate_space(egui::vec2(16.0, 16.0));
                            } else if chevron_button(ui, node.expanded).clicked() {
                                node.expanded = !node.expanded;
                            }

                            // Unified native checkbox for both leaves and parent composite groups
                            if let Some(leaf) = &mut node.leaf {
                                if ui
                                    .add(egui::Checkbox::without_text(&mut leaf.enabled))
                                    .changed()
                                {
                                    enabled_changes.push((leaf.binding_id, leaf.enabled));
                                }
                            } else {
                                let state = node.check_state();
                                let mut checked = state == CheckState::All;
                                let cb = egui::Checkbox::without_text(&mut checked)
                                    .indeterminate(state == CheckState::Partial);
                                if ui
                                    .add_enabled(state != CheckState::Unavailable, cb)
                                    .changed()
                                {
                                    let target = state != CheckState::All;
                                    node.set_enabled_recursive(target, enabled_changes);
                                }
                            }

                            let hover_text = if let Some(leaf) = &node.leaf
                                && let Some(variable) = pool.get(leaf.variable_id)
                            {
                                format!(
                                    "{} ({}) @ 0x{:X}",
                                    variable.name,
                                    variable.ext_type.label(),
                                    variable.address
                                )
                            } else {
                                format!(
                                    "{} @ 0x{:X}",
                                    node.live_name(pool),
                                    node.live_address(pool)
                                )
                            };
                            let remaining_name_w = ui.available_width().max(24.0);
                            left_truncated_label(
                                ui,
                                egui::vec2(remaining_name_w, 20.0),
                                RichText::new(&node.label).size(12.0),
                            )
                            .on_hover_text(hover_text);
                        },
                    );

                    // Columns 2..4: strictly aligned Value / Refresh Rate / Write
                    if let Some(leaf) = &mut node.leaf {
                        left_truncated_label(
                            ui,
                            egui::vec2(cols.value_w, 22.0),
                            RichText::new(&leaf.current_value)
                                .monospace()
                                .size(11.5)
                                .color(if leaf.enabled {
                                    theme::palette(ui).text
                                } else {
                                    theme::muted_text(ui)
                                }),
                        );
                        ui.allocate_ui_with_layout(
                            egui::vec2(cols.rate_w, 22.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_size(egui::vec2(cols.rate_w, 22.0));
                                ui.set_max_size(egui::vec2(cols.rate_w, 22.0));
                                let response = ui.add_sized(
                                    [cols.rate_w, 20.0],
                                    egui::DragValue::new(&mut leaf.sample_hz)
                                        .range(1..=MAX_SAMPLE_HZ)
                                        .speed(1)
                                        .suffix(" Hz"),
                                );
                                if response.changed() {
                                    leaf.reset_rate();
                                    pending_variable_actions.push(PluginAction::set_rate(leaf.binding_id,sample_rate(leaf.sample_hz)));
                                }
                                response.on_hover_ui(|ui| sampling_tooltip(ui, leaf, pool));
                            },
                        );
                        ui.allocate_ui_with_layout(
                            egui::vec2(cols.write_w, 22.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_size(egui::vec2(cols.write_w, 22.0));
                                ui.set_max_size(egui::vec2(cols.write_w, 22.0));
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let edit_response = ui.add_sized(
                                    [WRITE_INPUT_WIDTH, 20.0],
                                    egui::TextEdit::singleline(&mut leaf.edit_buffer)
                                        .id(egui::Id::new(("table_write", node.id)))
                                        .font(egui::TextStyle::Monospace),
                                );
                                let submit = ui
                                    .add_sized(
                                        [WRITE_BTN_WIDTH, 20.0],
                                        egui::Button::new(
                                            RichText::new(tr!("写", "Set")).size(11.0),
                                        ),
                                    )
                                    .on_hover_text(tr!(
                                        "写入变量值（支持十进制或 0x 十六进制，按 Enter 也可写入）",
                                        "Write variable value (decimal or 0x hex; Enter also submits)"
                                    ))
                                    .clicked()
                                    || (edit_response.lost_focus()
                                        && ui.input(|input| input.key_pressed(egui::Key::Enter)));
                                if submit
                                    && let Some(variable) = pool.get(leaf.variable_id)
                                {
                                    match validate_write(&leaf.edit_buffer, &variable.ext_type) {
                                        Ok(value) => pending_variable_actions.push(PluginAction::write_variable(leaf.binding_id,value)),
                                        Err(error) => errors.push(error),
                                    }
                                }
                            },
                        );
                    } else {
                        left_truncated_label(
                            ui,
                            egui::vec2(cols.value_w, 22.0),
                            RichText::new(tr!("{} 个变量", "{} vars", node.leaf_count()))
                                .size(11.0)
                                .color(theme::muted_text(ui)),
                        );
                        ui.allocate_space(egui::vec2(cols.rate_w, 22.0));
                        ui.allocate_space(egui::vec2(cols.write_w, 22.0));
                    }

                    // Column 5: clearly visible framed delete button on roots only
                    if is_root {
                        let colors = theme::palette(ui);
                        let del_fill = colors.danger.gamma_multiply(if ui.visuals().dark_mode {
                            0.18
                        } else {
                            0.10
                        });
                        let del_stroke =
                            egui::Stroke::new(1.0_f32, colors.danger.gamma_multiply(0.55));
                        if ui
                            .add_sized(
                                [cols.delete_w, 20.0],
                                egui::Button::new(
                                    RichText::new(tr!("删除", "Del"))
                                        .size(11.5)
                                        .color(colors.danger),
                                )
                                .fill(del_fill)
                                .stroke(del_stroke),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(tr!("从 Table 移除该变量组", "Remove from Table"))
                            .clicked()
                        {
                            remove = true;
                        }
                    } else {
                        ui.allocate_space(egui::vec2(cols.delete_w, 20.0));
                    }
                });
            });
    });

    if node.expanded {
        for child in &mut node.children {
            render_node(
                ui,
                child,
                depth + 1,
                false,
                cols,
                row_counter,
                pool,
                enabled_changes,
                pending_variable_actions,
                errors,
            );
        }
    }
    remove
}

fn parse_unsigned_radix(input: &str) -> Result<u64, std::num::ParseIntError> {
    if let Some(hex) = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
    } else {
        input.parse::<u64>()
    }
}

fn parse_signed_radix(input: &str) -> Result<i64, std::num::ParseIntError> {
    if let Some(hex) = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16)
    } else if let Some(hex) = input
        .strip_prefix("-0x")
        .or_else(|| input.strip_prefix("-0X"))
    {
        i64::from_str_radix(&format!("-{hex}"), 16)
    } else {
        input.parse::<i64>()
    }
}

fn validate_write(input: &str, ext_type: &ScalarType) -> Result<u64, String> {
    let value = input.trim();
    if value.is_empty() {
        return Err(tr!("请输入值", "Please enter a value.").to_owned());
    }
    match ext_type {
        ScalarType::U8 => parse_unsigned_radix(value)
            .ok()
            .and_then(|v| u8::try_from(v).ok())
            .map(u64::from)
            .ok_or_else(|| tr!("超出 u8 范围 (0-255)", "Out of u8 range (0-255)").to_owned()),
        ScalarType::I8 => parse_signed_radix(value)
            .ok()
            .and_then(|v| i8::try_from(v).ok())
            .map(|v| v as u64)
            .ok_or_else(|| {
                tr!("超出 i8 范围 (-128~127)", "Out of i8 range (-128..127)").to_owned()
            }),
        ScalarType::U16 => parse_unsigned_radix(value)
            .ok()
            .and_then(|v| u16::try_from(v).ok())
            .map(u64::from)
            .ok_or_else(|| tr!("超出 u16 范围", "Out of u16 range").to_owned()),
        ScalarType::I16 => parse_signed_radix(value)
            .ok()
            .and_then(|v| i16::try_from(v).ok())
            .map(|v| v as u64)
            .ok_or_else(|| tr!("超出 i16 范围", "Out of i16 range").to_owned()),
        ScalarType::U32 => parse_unsigned_radix(value)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
            .map(u64::from)
            .ok_or_else(|| tr!("超出 u32 范围", "Out of u32 range").to_owned()),
        ScalarType::I32 => parse_signed_radix(value)
            .ok()
            .and_then(|v| i32::try_from(v).ok())
            .map(|v| v as u64)
            .ok_or_else(|| tr!("超出 i32 范围", "Out of i32 range").to_owned()),
        ScalarType::U64 => parse_unsigned_radix(value)
            .map_err(|_| tr!("超出 u64 范围", "Out of u64 range").to_owned()),
        ScalarType::I64 => parse_signed_radix(value)
            .map(|v| v as u64)
            .map_err(|_| tr!("超出 i64 范围", "Out of i64 range").to_owned()),
        ScalarType::Float => value
            .parse::<f32>()
            .map(|v| u64::from(v.to_bits()))
            .map_err(|_| tr!("无效的 float", "Invalid float").to_owned()),
        ScalarType::Double => value
            .parse::<f64>()
            .map(f64::to_bits)
            .map_err(|_| tr!("无效的 double", "Invalid double").to_owned()),
        ScalarType::Other => Err(tr!(
            "Other 类型不支持写入",
            "Writing is not supported for the Other type."
        )
        .to_owned()),
    }
}

fn format_value_into(data: &[u8], ext_type: &ScalarType, output: &mut String) {
    if data.is_empty() {
        output.clear();
        output.push_str("--");
        return;
    }
    ext_type.format_le_into(data, output);
}

#[cfg(test)]
mod tests {
    use super::{TableColumns, TablePluginState, validate_write};
    use crate::model::ScalarType;
    use crate::model::{VariablePool, VariableSpec};
    use crate::ui::plugin::{CompositeTarget, Config, Lifecycle, VariableCandidate};

    #[test]
    fn table_columns_always_preserve_minimum_name_and_fixed_right_columns() {
        let wide = TableColumns::compute(900.0);
        let narrow = TableColumns::compute(300.0);
        assert!(wide.name_w > narrow.name_w);
        assert_eq!(wide.value_w, narrow.value_w);
        assert_eq!(wide.rate_w, narrow.rate_w);
        assert_eq!(wide.write_w, narrow.write_w);
        assert_eq!(wide.delete_w, narrow.delete_w);
        assert!(narrow.name_w >= 170.0);
    }

    #[test]
    fn validates_integer_write_ranges_and_hex_inputs() {
        assert_eq!(validate_write("255", &ScalarType::U8), Ok(255));
        assert_eq!(validate_write("0xFF", &ScalarType::U8), Ok(255));
        assert!(validate_write("256", &ScalarType::U8).is_err());
        assert!(validate_write("0x100", &ScalarType::U8).is_err());
        assert_eq!(validate_write("-1", &ScalarType::I8), Ok(u64::MAX));
        assert_eq!(
            validate_write("-0x80", &ScalarType::I8),
            Ok((-128_i8) as u64)
        );
        assert_eq!(
            validate_write("0x1234ABCD", &ScalarType::U32),
            Ok(0x1234_ABCD)
        );
    }

    #[test]
    fn pause_disables_only_checked_leaf_bindings_and_resume_restores_them() {
        let mut pool = VariablePool::default();
        let mut state = TablePluginState::default();
        let candidate = VariableCandidate {
            label: "root".into(),
            name: "root".into(),
            address: 0x2000_0000,
            ext_type: ScalarType::Other,
            size: 8,
            children: vec![
                VariableCandidate {
                    label: "a".into(),
                    name: "root.a".into(),
                    address: 0x2000_0000,
                    ext_type: ScalarType::U32,
                    size: 4,
                    children: Vec::new(),
                },
                VariableCandidate {
                    label: "b".into(),
                    name: "root.b".into(),
                    address: 0x2000_0004,
                    ext_type: ScalarType::U32,
                    size: 4,
                    children: Vec::new(),
                },
            ],
        };
        state
            .add_composite_candidate("root".into(), candidate, &mut pool)
            .unwrap();
        let binding_a = state.roots[0].children[0].leaf.as_ref().unwrap().binding_id;
        state.roots[0].children[1].leaf.as_mut().unwrap().enabled = false;

        let pause_actions = state.on_enabled_changed(false);
        assert_eq!(pause_actions.len(), 1);
        assert!(
            pause_actions[0]
                .request::<crate::ui::plugin::SetVariableEnabled>()
                .is_some_and(|a| a.binding_id == binding_a && a.enabled == false)
        );

        let resume_actions = state.on_enabled_changed(true);
        assert_eq!(resume_actions.len(), 1);
        assert!(
            resume_actions[0]
                .request::<crate::ui::plugin::SetVariableEnabled>()
                .is_some_and(|a| a.binding_id == binding_a && a.enabled == true)
        );
    }

    #[test]
    fn table_config_v2_roundtrips_pool_indices_and_rejects_legacy_array() {
        let mut pool = VariablePool::default();
        let mut state = TablePluginState::default();
        let candidate = VariableCandidate {
            label: "counter".into(),
            name: "counter".into(),
            address: 0x2000_0000,
            ext_type: ScalarType::U32,
            size: 4,
            children: Vec::new(),
        };
        state
            .add_composite_candidate("Counter".into(), candidate, &mut pool)
            .unwrap();
        let payload = state.save_config(&pool);

        let mut restored_pool = VariablePool::default();
        restored_pool.add(&VariableSpec {
            name: "counter".into(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        });
        let mut restored = TablePluginState::default();
        restored.load_config(&payload, &mut restored_pool).unwrap();
        assert_eq!(restored.roots.len(), 1);
        assert_eq!(restored.roots[0].label, "Counter");
        assert_eq!(restored.roots[0].leaf.as_ref().unwrap().variable_id, 0);

        let legacy_payload = serde_json::json!([{
            "variable_name": "counter",
            "variable_address": 536870912,
            "display_name": "Counter"
        }]);
        assert!(
            restored
                .load_config(&legacy_payload, &mut restored_pool)
                .is_err()
        );
    }
}
