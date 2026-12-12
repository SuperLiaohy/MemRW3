use super::fft::{FftResult, FftWindowType};
use super::legend::{
    ChartLegend, DEFAULT_TD_LINE_WIDTH, LegendId, MAX_LINE_WIDTH, MIN_LINE_WIDTH, preset_colors,
};
use crate::model::ScalarType;
use crate::model::{BindingId, SamplingRequest, VariablePool};
use crate::tr;
use crate::ui::plugin::{
    MemRWPlugin, PluginAction, PluginRenderContext, PluginUpdateContext, ToastLevel,
    VariableBinder, VariableCandidate, temp_text_value,
};
use crate::ui::theme;
use crate::ui::widgets::{TOOLBAR_BUTTON_HEIGHT, status_pill};
use eframe::egui::{self, Color32, RichText, Ui};
use egui_plot::{Line, Plot, PlotBounds, PlotPoint, PlotPoints, Points};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufWriter, Write};

pub(super) const ZOOM_MODE_BUTTON_SIZE: [f32; 2] = [32.0, TOOLBAR_BUTTON_HEIGHT];
pub(super) const FFT_TOGGLE_BUTTON_SIZE: [f32; 2] = [66.0, TOOLBAR_BUTTON_HEIGHT];
const DEFAULT_TD_SPLIT_RATIO: f32 = 0.58;
const SCROLL_ZOOM_STEP: f64 = 1.02;
const MIN_POINT_MARKER_THRESHOLD: usize = 2;
const DEFAULT_POINT_MARKER_THRESHOLD: usize = 32;
const MAX_POINT_MARKER_THRESHOLD: usize = 1000;
type CursorValue = (String, f64, f64, Color32);
type CursorOverlay = (f32, f32, Vec<CursorValue>);
type FftSeries<'a> = (
    LegendId,
    &'a str,
    Color32,
    f32,
    std::sync::Arc<FftResult>,
    f64,
);

#[derive(Clone, PartialEq)]
pub enum YAxisMode {
    Auto,
    Fixed { min: f64, max: f64 },
    None,
}

#[derive(Clone, PartialEq)]
pub enum XAxisMode {
    Auto,
    Fixed(f64),
}

impl XAxisMode {
    fn window(&self, xr: f64) -> f64 {
        match self {
            XAxisMode::Auto => xr.max(6.0),
            XAxisMode::Fixed(w) => *w,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum FftScrollMode {
    Both,
    X,
    Y,
}

impl FftScrollMode {
    fn label(&self) -> &'static str {
        match self {
            FftScrollMode::Both => "Both",
            FftScrollMode::X => "X",
            FftScrollMode::Y => "Y",
        }
    }
}

pub struct ChartPluginState {
    pub legends: Vec<ChartLegend>,
    next_legend_id: u64,
    pub editing_legend: Option<LegendId>,
    pub show_line_dialog: bool,
    pub auto_scroll: bool,
    pub x_mode: XAxisMode,
    pub y_mode: YAxisMode,
    x_width_draft: String,
    y_min_draft: String,
    y_max_draft: String,
    fft_samples_draft: String,
    pub removed_binding_ids: Vec<BindingId>,
    pending_toasts: Vec<(ToastLevel, String)>,
    pub edit_curve_name: String,
    pub edit_color: Color32,
    pub edit_line_width: Option<f32>,
    pub edit_buffer_size: usize,
    pub edit_visible: bool,
    pub line_width: f32,
    pub legend_collapsed: bool,
    pub td_split_ratio: f32,
    pub log_file: Option<std::path::PathBuf>,
    log_writer: Option<(std::path::PathBuf, BufWriter<std::fs::File>)>,
    log_positions: Vec<usize>,
    pub cursor_txt: String,
    pub show_fft: bool,
    pub show_sparse_points: bool,
    pub sparse_point_threshold: usize,
    pub fft_sample_count: usize,
    pub fft_window_type: FftWindowType,
    pub fft_scroll_mode: FftScrollMode,
    fft_plot_bounds: Option<(f64, f64, f64, f64)>,
    fft_manual_bounds: bool,
    fft_reset_auto_bounds: bool,
    pub td_scroll_mode: FftScrollMode,
    td_plot_bounds: Option<(f64, f64, f64, f64)>,
    was_requested: bool,
    paused: bool,
    needs_monotonic_check: bool,
}

impl Default for ChartPluginState {
    fn default() -> Self {
        Self {
            legends: Vec::new(),
            next_legend_id: 1,
            editing_legend: None,
            show_line_dialog: false,
            auto_scroll: true,
            x_mode: XAxisMode::Auto,
            y_mode: YAxisMode::Auto,
            x_width_draft: "6.000".to_owned(),
            y_min_draft: "0.00".to_owned(),
            y_max_draft: "10.00".to_owned(),
            fft_samples_draft: "1024".to_owned(),
            removed_binding_ids: Vec::new(),
            pending_toasts: Vec::new(),
            edit_curve_name: String::new(),
            edit_color: Color32::WHITE,
            edit_line_width: None,
            edit_buffer_size: 10000,
            edit_visible: true,
            line_width: DEFAULT_TD_LINE_WIDTH,
            legend_collapsed: false,
            td_split_ratio: DEFAULT_TD_SPLIT_RATIO,
            log_file: None,
            log_writer: None,
            log_positions: Vec::new(),
            cursor_txt: String::new(),
            show_fft: false,
            show_sparse_points: false,
            sparse_point_threshold: DEFAULT_POINT_MARKER_THRESHOLD,
            fft_sample_count: 1024,
            fft_window_type: FftWindowType::Hann,
            fft_scroll_mode: FftScrollMode::Both,
            fft_plot_bounds: None,
            fft_manual_bounds: false,
            fft_reset_auto_bounds: false,
            td_scroll_mode: FftScrollMode::Both,
            td_plot_bounds: None,
            was_requested: false,
            paused: false,
            needs_monotonic_check: false,
        }
    }
}

impl ChartPluginState {
    fn alloc_legend_id(&mut self) -> LegendId {
        let id = LegendId(self.next_legend_id);
        self.next_legend_id = self.next_legend_id.wrapping_add(1).max(1);
        id
    }

    pub fn legend_by_id(&self, id: LegendId) -> Option<&ChartLegend> {
        self.legends.iter().find(|legend| legend.id == id)
    }

    pub fn legend_by_id_mut(&mut self, id: LegendId) -> Option<&mut ChartLegend> {
        self.legends.iter_mut().find(|legend| legend.id == id)
    }

    pub fn add_legend(
        &mut self,
        variable_id: usize,
        binding_id: Option<BindingId>,
        pool: &VariablePool,
        curve_name: String,
        color: Color32,
    ) -> Option<LegendId> {
        let var = pool.get(variable_id)?;
        let id = self.alloc_legend_id();
        let mut legend = match binding_id {
            Some(binding_id) => {
                ChartLegend::with_binding(id, variable_id, binding_id, var.name.clone())
            }
            None => ChartLegend::new(id, variable_id, var.name.clone()),
        };
        legend.curve_name = if curve_name.is_empty() {
            var.name.clone()
        } else {
            curve_name
        };
        legend.color = color;
        self.legends.push(legend);
        Some(id)
    }

    pub fn remove_legend_by_id(&mut self, id: LegendId) -> bool {
        let Some(index) = self.legends.iter().position(|legend| legend.id == id) else {
            return false;
        };
        if let Some(binding_id) = self.legends[index].binding_id {
            self.removed_binding_ids.push(binding_id);
        }
        self.legends.remove(index);
        if self.editing_legend == Some(id) {
            self.editing_legend = None;
            self.show_line_dialog = false;
        }
        true
    }

    pub(super) fn clear_history_only(&mut self) {
        for legend in &mut self.legends {
            legend.clear_history();
        }
        self.cursor_txt.clear();
        self.auto_scroll = true;
        self.td_plot_bounds = None;
        self.fft_plot_bounds = None;
        self.fft_manual_bounds = false;
        self.fft_reset_auto_bounds = true;
    }

    pub(super) fn legend_variable_ids(&self) -> Vec<usize> {
        let mut var_ids: Vec<usize> = self.legends.iter().map(|l| l.variable_id).collect();
        var_ids.sort_unstable();
        var_ids.dedup();
        var_ids
    }

    fn is_logging(&self) -> bool {
        self.log_writer.is_some()
    }

    fn displayed_log_path(&self) -> Option<&std::path::PathBuf> {
        self.log_writer
            .as_ref()
            .map(|(path, _)| path)
            .or(self.log_file.as_ref())
    }

    fn stop_logging(&mut self) -> Option<(ToastLevel, String)> {
        self.was_requested = false;
        let (_, mut writer) = self.log_writer.take()?;
        match writer.flush() {
            Err(err) => Some((
                ToastLevel::Error,
                tr!("CSV 日志刷盘失败: {}", "Failed to flush CSV log: {}", err),
            )),
            _ => Some((
                ToastLevel::Success,
                tr!("Log 停止", "Log stopped.").to_owned(),
            )),
        }
    }

    fn drain_toasts(&mut self, actions: &mut Vec<PluginAction>) {
        actions.extend(
            self.pending_toasts
                .drain(..)
                .map(|(level, message)| PluginAction::Toast { level, message }),
        );
    }

    fn open_legend_editor(&mut self, id: LegendId) {
        if let Some((curve_name, color, line_width, buffer_size, visible)) =
            self.legend_by_id(id).map(|legend| {
                (
                    legend.curve_name.clone(),
                    legend.color,
                    legend.line_width,
                    legend.buffer_size,
                    legend.visible,
                )
            })
        {
            self.editing_legend = Some(id);
            self.show_line_dialog = true;
            self.edit_curve_name = curve_name;
            self.edit_color = color;
            self.edit_line_width = line_width;
            self.edit_buffer_size = buffer_size;
            self.edit_visible = visible;
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedChartLegendV2 {
    pool_index: usize,
    curve_name: String,
    color: [u8; 4],
    visible: bool,
    buffer_size: usize,
    #[serde(default)]
    line_width: Option<f32>,
}

#[derive(Serialize, Deserialize)]
struct SavedChartConfigV2 {
    legends: Vec<SavedChartLegendV2>,
    #[serde(default)]
    show_sparse_points: bool,
    #[serde(default = "default_point_marker_threshold")]
    sparse_point_threshold: usize,
    #[serde(default = "default_line_width")]
    line_width: f32,
    #[serde(default = "default_td_split_ratio")]
    td_split_ratio: f32,
}

fn default_point_marker_threshold() -> usize {
    DEFAULT_POINT_MARKER_THRESHOLD
}

fn default_line_width() -> f32 {
    DEFAULT_TD_LINE_WIDTH
}

fn default_td_split_ratio() -> f32 {
    DEFAULT_TD_SPLIT_RATIO
}

impl MemRWPlugin for ChartPluginState {
    fn id(&self) -> &'static str {
        "chart"
    }

    fn title(&self) -> &'static str {
        tr!("Chart 实时数据", "Chart live data")
    }

    fn icon(&self) -> &'static str {
        "📈"
    }

    fn short_label(&self) -> &'static str {
        tr!("图表", "Chart")
    }

    fn native_window_title(&self) -> &'static str {
        "Chart"
    }

    fn viewport_size(&self) -> egui::Vec2 {
        egui::vec2(720.0, 420.0)
    }

    fn min_viewport_size(&self) -> egui::Vec2 {
        egui::vec2(360.0, 240.0)
    }

    fn update(&mut self, ctx: PluginUpdateContext<'_>) -> Vec<PluginAction> {
        update_chart_data(
            self,
            ctx.pool,
            ctx.frame_data,
            ctx.running,
            ctx.acquisition_requested,
        );
        let mut actions = Vec::new();
        self.drain_toasts(&mut actions);
        actions
    }

    fn on_acquisition_stopped(&mut self) -> Vec<PluginAction> {
        self.stop_logging()
            .map(|(level, message)| PluginAction::Toast { level, message })
            .into_iter()
            .collect()
    }

    fn on_enabled_changed(&mut self, enabled: bool) -> Vec<PluginAction> {
        self.paused = !enabled;
        let mut actions = if enabled {
            Vec::new()
        } else {
            self.needs_monotonic_check = true;
            self.on_acquisition_stopped()
        };
        for legend in &self.legends {
            if let Some(binding_id) = legend.binding_id {
                actions.push(PluginAction::SetVariableEnabled {
                    binding_id,
                    enabled,
                });
            }
        }
        actions
    }

    fn reset_data(&mut self) {
        if let Some(toast) = self.stop_logging() {
            self.pending_toasts.push(toast);
        }
        self.clear_history_only();
        self.needs_monotonic_check = false;
    }

    fn render_header(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        let colors = theme::palette(ui);
        ui.label(
            RichText::new(format!("📈 {}", self.title()))
                .strong()
                .size(13.0)
                .color(colors.text),
        );
        if ui
            .add_enabled(
                !self.is_logging(),
                egui::Button::new(RichText::new(tr!("+ 添加变量", "+ Add variable")).size(11.5))
                    .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
            )
            .on_hover_text(tr!(
                "打开变量树添加监控曲线",
                "Open variable tree to add curves"
            ))
            .on_disabled_hover_text(tr!(
                "CSV 记录期间不可添加曲线",
                "Cannot add curves while CSV logging is active"
            ))
            .clicked()
        {
            actions.push(PluginAction::OpenVariableTree {
                plugin_id: self.id().to_owned(),
                viewport_id: ctx.viewport_id,
            });
        }
        if !self.auto_scroll {
            let pill_resp = status_pill(
                ui,
                tr!("手动查看 · 回到最新", "Manual · Back to latest"),
                colors.accent_hover,
            )
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
            if pill_resp.clicked() {
                self.auto_scroll = true;
                self.td_plot_bounds = None;
            }
        }
        if !self.cursor_txt.is_empty() {
            ui.label(
                RichText::new(&self.cursor_txt)
                    .size(11.0)
                    .monospace()
                    .color(colors.text_muted),
            );
        }
        actions
    }

    fn render(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        let outcome = chart_panel(ui, self, ctx.pool, ctx.running, ctx.timer_started);
        if outcome.open_tree {
            actions.push(PluginAction::OpenVariableTree {
                plugin_id: self.id().to_owned(),
                viewport_id: ctx.viewport_id,
            });
        }
        if outcome.clear_stream_buffers {
            let var_ids = self.legend_variable_ids();
            if !var_ids.is_empty() {
                actions.push(PluginAction::ClearStreamBuffers { var_ids });
            }
        }
        if outcome.reset_timer {
            if ctx.running {
                self.clear_history_only();
                self.needs_monotonic_check = true;
            }
            actions.push(PluginAction::ResetAcquisitionTimer);
        }

        for binding_id in self.removed_binding_ids.drain(..) {
            actions.push(PluginAction::RemoveVariable { binding_id });
        }
        self.drain_toasts(&mut actions);

        actions
    }

    fn add_variable_ui(
        &mut self,
        ui: &mut Ui,
        node_id: usize,
        default_name: &str,
        candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        let color_id = ui.make_persistent_id(format!("chart_add_color_{node_id}"));
        let name_id = ui.make_persistent_id(format!("chart_add_name_{node_id}"));
        let name_default_id = ui.make_persistent_id(format!("chart_add_name_default_{node_id}"));
        let default_color = preset_colors()[self.legends.len() % preset_colors().len()];
        let mut chart_color = ui.data_mut(|d| *d.get_temp_mut_or(color_id, default_color));
        let mut curve_name = temp_text_value(ui, name_id, name_default_id, default_name);

        let mut added = false;
        ui.add_enabled_ui(!self.is_logging(), |ui| {
            chart_add_config_ui(ui, default_name, &mut curve_name, &mut chart_color);
            added = ui.button(tr!("添加到 Chart", "Add to Chart")).clicked();
        });
        if self.is_logging() {
            ui.small(
                RichText::new(tr!(
                    "CSV 记录期间不可添加曲线",
                    "Cannot add curves while CSV logging is active."
                ))
                .color(theme::muted_text(ui)),
            );
        }

        ui.data_mut(|d| {
            d.insert_temp(color_id, chart_color);
            d.insert_temp(name_id, curve_name.clone());
        });

        if added && !self.is_logging() {
            let candidate = candidate()?;
            let (variable_id, binding_id) =
                pool.bind_candidate(&candidate, !self.paused, SamplingRequest::FULL_SPEED_STREAM);
            self.add_legend(
                variable_id,
                Some(binding_id),
                pool.variables(),
                curve_name,
                chart_color,
            );
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn quick_add_scalar(
        &mut self,
        candidate: VariableCandidate,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        if self.is_logging() {
            return Err(tr!(
                "CSV 记录期间不可添加曲线",
                "Cannot add curves while CSV logging is active."
            )
            .to_owned());
        }
        let color = preset_colors()[self.legends.len() % preset_colors().len()];
        let curve_name = candidate.name.clone();
        let (variable_id, binding_id) =
            pool.bind_candidate(&candidate, !self.paused, SamplingRequest::FULL_SPEED_STREAM);
        self.add_legend(
            variable_id,
            Some(binding_id),
            pool.variables(),
            curve_name,
            color,
        );
        Ok(true)
    }

    fn is_dialog_open(&self) -> bool {
        self.show_line_dialog
    }

    fn save_config(&self, pool: &VariablePool) -> serde_json::Value {
        let legends: Vec<SavedChartLegendV2> = self
            .legends
            .iter()
            .filter_map(|legend| {
                let pool_index = pool.index_of(legend.variable_id)?;
                Some(SavedChartLegendV2 {
                    pool_index,
                    curve_name: legend.curve_name.clone(),
                    color: [
                        legend.color.r(),
                        legend.color.g(),
                        legend.color.b(),
                        legend.color.a(),
                    ],
                    visible: legend.visible,
                    buffer_size: legend.buffer_size,
                    line_width: legend.line_width,
                })
            })
            .collect();
        serde_json::to_value(SavedChartConfigV2 {
            legends,
            show_sparse_points: self.show_sparse_points,
            sparse_point_threshold: self.sparse_point_threshold,
            line_width: self.line_width,
            td_split_ratio: self.td_split_ratio,
        })
        .unwrap_or(serde_json::Value::Null)
    }

    fn load_config(
        &mut self,
        payload: &serde_json::Value,
        pool: &mut VariablePool,
    ) -> Result<(), String> {
        let config: SavedChartConfigV2 =
            serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;

        self.legends.clear();
        self.next_legend_id = 1;
        self.editing_legend = None;
        self.show_line_dialog = false;
        self.show_sparse_points = config.show_sparse_points;
        self.sparse_point_threshold = config
            .sparse_point_threshold
            .clamp(MIN_POINT_MARKER_THRESHOLD, MAX_POINT_MARKER_THRESHOLD);
        self.line_width = if config.line_width.is_finite() {
            config.line_width.clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH)
        } else {
            DEFAULT_TD_LINE_WIDTH
        };
        self.td_split_ratio = if config.td_split_ratio.is_finite() {
            config.td_split_ratio.clamp(0.25, 0.80)
        } else {
            DEFAULT_TD_SPLIT_RATIO
        };

        for saved in config.legends {
            if saved.buffer_size == 0 {
                return Err(tr!(
                    "图表曲线 \"{}\" 的缓冲区大小无效（必须 >= 1）",
                    "Chart curve \"{}\" has an invalid buffer_size (must be >= 1).",
                    saved.curve_name
                ));
            }
            let var_id = pool.id_at_index(saved.pool_index).ok_or_else(|| {
                tr!(
                    "图表曲线 \"{}\" 引用的变量索引 {} 超出范围",
                    "Chart curve \"{}\" references out-of-range pool index {}.",
                    saved.curve_name,
                    saved.pool_index
                )
            })?;
            let binding_id = pool
                .bind(var_id, true, SamplingRequest::FULL_SPEED_STREAM)
                .ok_or_else(|| {
                    tr!(
                        "图表变量 \"{}\" 绑定失败",
                        "Chart variable \"{}\" could not be bound.",
                        saved.curve_name
                    )
                })?;
            let id = self.alloc_legend_id();
            let mut legend = ChartLegend::with_binding(id, var_id, binding_id, saved.curve_name);
            legend.color = Color32::from_rgba_premultiplied(
                saved.color[0],
                saved.color[1],
                saved.color[2],
                saved.color[3],
            );
            legend.line_width = saved
                .line_width
                .filter(|w| w.is_finite())
                .map(|w| w.clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH));
            legend.visible = saved.visible;
            legend.buffer_size = saved.buffer_size;
            self.legends.push(legend);
        }
        Ok(())
    }
}

mod data;
mod fft_view;
mod render;
mod td_view;
#[cfg(test)]
mod tests;

use data::update_chart_data;
use render::{chart_add_config_ui, chart_panel};
