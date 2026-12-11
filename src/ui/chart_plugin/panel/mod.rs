use super::fft::{FftResult, FftWindowType};
use super::legend::ChartLegend;
use crate::dwarf::types::ExtendType;
use crate::model::{BindingId, VariablePool, VariableReadClass};
use crate::tr;
use crate::ui::plugin::{
    MemRWPlugin, PluginAction, PluginRenderContext, PluginUpdateContext, ToastLevel,
    VariableCandidate, temp_text_value,
};
use crate::ui::theme;
use eframe::egui::{self, Color32, RichText, Ui};
use egui_plot::{Line, Plot, PlotBounds, PlotPoint, PlotPoints, Points};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::time::Instant;

const ZOOM_MODE_BUTTON_SIZE: [f32; 2] = [42.0, 22.0];
const FFT_TOGGLE_BUTTON_SIZE: [f32; 2] = [80.0, 22.0];
const SCROLL_ZOOM_STEP: f64 = 1.02;
const MIN_POINT_MARKER_THRESHOLD: usize = 2;
const DEFAULT_POINT_MARKER_THRESHOLD: usize = 32;
const MAX_POINT_MARKER_THRESHOLD: usize = 1000;
type CursorValue = (String, f64, f64, Color32);
type CursorOverlay = (f32, f32, Vec<CursorValue>);
type FftSeries<'a> = (&'a str, Color32, std::sync::Arc<FftResult>, f64);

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
    pub editing_legend: Option<usize>,
    pub show_line_dialog: bool,
    pub auto_scroll: bool,
    pub x_mode: XAxisMode,
    pub y_mode: YAxisMode,
    pub acq_hz: f64,
    pub removed_binding_ids: Vec<BindingId>,
    pub reset_timer: bool,
    pub edit_curve_name: String,
    pub edit_color: Color32,
    pub edit_buffer_size: usize,
    pub edit_visible: bool,
    pub log_file: Option<std::path::PathBuf>,
    log_writer: Option<BufWriter<std::fs::File>>,
    log_positions: Vec<usize>,
    logging_active: bool,
    pub log_started: bool,
    pub log_stopped: bool,
    pub cursor_txt: String,
    pub show_fft: bool,
    pub show_sparse_points: bool,
    pub sparse_point_threshold: usize,
    pub fft_sample_count: usize,
    pub fft_window_type: FftWindowType,
    pub fft_scroll_mode: FftScrollMode,
    fft_plot_bounds: Option<(f64, f64, f64, f64)>,
    pub td_scroll_mode: FftScrollMode,
    td_plot_bounds: Option<(f64, f64, f64, f64)>,
    acq_frame_count: u64,
    acq_last_reset: Instant,
    was_running: bool,
}

impl Default for ChartPluginState {
    fn default() -> Self {
        Self {
            legends: Vec::new(),
            editing_legend: None,
            show_line_dialog: false,
            auto_scroll: true,
            x_mode: XAxisMode::Auto,
            y_mode: YAxisMode::Auto,
            acq_hz: 0.0,
            removed_binding_ids: Vec::new(),
            reset_timer: false,
            edit_curve_name: String::new(),
            edit_color: Color32::WHITE,
            edit_buffer_size: 10000,
            edit_visible: true,
            log_file: None,
            log_writer: None,
            log_positions: Vec::new(),
            logging_active: false,
            log_started: false,
            log_stopped: false,
            cursor_txt: String::new(),
            show_fft: false,
            show_sparse_points: false,
            sparse_point_threshold: DEFAULT_POINT_MARKER_THRESHOLD,
            fft_sample_count: 1024,
            fft_window_type: FftWindowType::Hann,
            fft_scroll_mode: FftScrollMode::Both,
            fft_plot_bounds: None,
            td_scroll_mode: FftScrollMode::Both,
            td_plot_bounds: None,
            acq_frame_count: 0,
            acq_last_reset: Instant::now(),
            was_running: false,
        }
    }
}

impl ChartPluginState {
    pub fn add_legend(
        &mut self,
        variable_id: usize,
        binding_id: Option<BindingId>,
        pool: &VariablePool,
        curve_name: String,
        color: Color32,
    ) {
        if let Some(var) = pool.get(variable_id) {
            let mut legend = match binding_id {
                Some(binding_id) => {
                    ChartLegend::with_binding(variable_id, binding_id, var.name.clone())
                }
                None => ChartLegend::new(variable_id, var.name.clone()),
            };
            legend.curve_name = if curve_name.is_empty() {
                var.name.clone()
            } else {
                curve_name
            };
            legend.color = color;
            self.legends.push(legend);
        }
    }
    pub fn remove_legend(&mut self, index: usize) {
        if index < self.legends.len() {
            if let Some(binding_id) = self.legends[index].binding_id {
                self.removed_binding_ids.push(binding_id);
            }
            self.legends.remove(index);
            if self.editing_legend == Some(index) {
                self.editing_legend = None;
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedChartLegend {
    variable_name: String,
    variable_address: u64,
    #[serde(default)]
    variable_type: Option<ExtendType>,
    #[serde(default)]
    variable_size: Option<u32>,
    curve_name: String,
    color: [u8; 4],
    visible: bool,
    buffer_size: usize,
}

#[derive(Serialize, Deserialize)]
struct SavedChartConfig {
    legends: Vec<SavedChartLegend>,
    #[serde(default)]
    show_sparse_points: bool,
    #[serde(default = "default_point_marker_threshold")]
    sparse_point_threshold: usize,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedChartPayload {
    Current(SavedChartConfig),
    Legacy(Vec<SavedChartLegend>),
}

fn default_point_marker_threshold() -> usize {
    DEFAULT_POINT_MARKER_THRESHOLD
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
        Vec::new()
    }

    fn reset_data(&mut self) {
        if self.logging_active {
            self.log_stopped = true;
        }
        for legend in &mut self.legends {
            legend.data_history.clear();
            legend.plot_bridge = None;
        }
        self.auto_scroll = true;
        self.td_plot_bounds = None;
        self.fft_plot_bounds = None;
        self.acq_hz = 0.0;
        self.acq_frame_count = 0;
        self.was_running = false;
        self.log_writer = None;
        self.logging_active = false;
    }

    fn render(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        if chart_panel(ui, self, ctx.pool, ctx.running) {
            actions.push(PluginAction::OpenVariableTree {
                plugin_id: self.id().to_owned(),
                viewport_id: ctx.viewport_id,
            });
        }

        for binding_id in self.removed_binding_ids.drain(..) {
            actions.push(PluginAction::RemoveVariable { binding_id });
        }
        if self.reset_timer {
            self.reset_timer = false;
            actions.push(PluginAction::ResetTimer);
        }
        if self.log_started {
            self.log_started = false;
            actions.push(PluginAction::Toast {
                level: ToastLevel::Success,
                message: tr!("Log 开始", "Log started.").to_owned(),
            });
        }
        if self.log_stopped {
            self.log_stopped = false;
            actions.push(PluginAction::Toast {
                level: ToastLevel::Success,
                message: tr!("Log 停止", "Log stopped.").to_owned(),
            });
        }

        actions
    }

    fn add_variable_ui(
        &mut self,
        ui: &mut Ui,
        node_id: usize,
        default_name: &str,
        candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        pool: &mut VariablePool,
    ) -> Result<bool, String> {
        let color_id = ui.make_persistent_id(format!("chart_add_color_{node_id}"));
        let name_id = ui.make_persistent_id(format!("chart_add_name_{node_id}"));
        let name_default_id = ui.make_persistent_id(format!("chart_add_name_default_{node_id}"));
        let mut chart_color =
            ui.data_mut(|d| *d.get_temp_mut_or(color_id, Color32::from_rgb(66, 133, 244)));
        let mut curve_name = temp_text_value(ui, name_id, name_default_id, default_name);

        chart_add_config_ui(ui, default_name, &mut curve_name, &mut chart_color);
        let added = ui.button(tr!("添加到 Chart", "Add to Chart")).clicked();

        ui.data_mut(|d| {
            d.insert_temp(color_id, chart_color);
            d.insert_temp(name_id, curve_name.clone());
        });

        if added {
            let candidate = candidate()?;
            let (variable_id, binding_id) =
                pool.intern_and_bind(&candidate.to_spec(), true, VariableReadClass::Stream);
            self.add_legend(variable_id, Some(binding_id), pool, curve_name, chart_color);
        }
        Ok(added)
    }

    fn is_dialog_open(&self) -> bool {
        self.show_line_dialog
    }

    fn save_config(&self, pool: &VariablePool) -> serde_json::Value {
        let legends: Vec<SavedChartLegend> = self
            .legends
            .iter()
            .map(|legend| {
                let var = pool.get(legend.variable_id);
                SavedChartLegend {
                    variable_name: var.map(|v| v.name.clone()).unwrap_or_default(),
                    variable_address: var.map(|v| v.address).unwrap_or(0),
                    variable_type: var.map(|v| v.ext_type.clone()),
                    variable_size: var.map(|v| v.size),
                    curve_name: legend.curve_name.clone(),
                    color: [
                        legend.color.r(),
                        legend.color.g(),
                        legend.color.b(),
                        legend.color.a(),
                    ],
                    visible: legend.visible,
                    buffer_size: legend.buffer_size,
                }
            })
            .collect();
        serde_json::to_value(SavedChartConfig {
            legends,
            show_sparse_points: self.show_sparse_points,
            sparse_point_threshold: self.sparse_point_threshold,
        })
        .unwrap_or(serde_json::Value::Null)
    }

    fn load_config(
        &mut self,
        payload: &serde_json::Value,
        pool: &mut VariablePool,
    ) -> Result<(), String> {
        let (legends, show_sparse_points, sparse_point_threshold) = match serde_json::from_value::<
            SavedChartPayload,
        >(payload.clone())
        .map_err(|e| e.to_string())?
        {
            SavedChartPayload::Current(config) => (
                config.legends,
                config.show_sparse_points,
                config
                    .sparse_point_threshold
                    .clamp(MIN_POINT_MARKER_THRESHOLD, MAX_POINT_MARKER_THRESHOLD),
            ),
            SavedChartPayload::Legacy(legends) => (legends, false, DEFAULT_POINT_MARKER_THRESHOLD),
        };

        self.legends.clear();
        self.show_sparse_points = show_sparse_points;
        self.sparse_point_threshold = sparse_point_threshold;
        for saved in legends {
            let var_id = saved
                .variable_type
                .as_ref()
                .zip(saved.variable_size)
                .and_then(|(ext_type, size)| {
                    pool.find_compatible(
                        &saved.variable_name,
                        saved.variable_address,
                        ext_type,
                        size,
                    )
                })
                .or_else(|| pool.find_by_name_addr(&saved.variable_name, saved.variable_address))
                .map(|v| v.id)
                .ok_or_else(|| {
                    tr!(
                        "图表变量 \"{}\" 匹配失败",
                        "Chart variable \"{}\" could not be matched.",
                        saved.variable_name
                    )
                })?;

            let binding_id = pool
                .bind(var_id, true, VariableReadClass::Stream)
                .ok_or_else(|| {
                    tr!(
                        "图表变量 \"{}\" 匹配失败",
                        "Chart variable \"{}\" could not be matched.",
                        saved.variable_name
                    )
                })?;
            let mut legend = ChartLegend::with_binding(var_id, binding_id, saved.curve_name);
            legend.color = Color32::from_rgba_premultiplied(
                saved.color[0],
                saved.color[1],
                saved.color[2],
                saved.color[3],
            );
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
