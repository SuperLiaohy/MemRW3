use super::fft::{FftResult, FftWindowType};
use super::legend::ChartLegend;
use crate::dwarf::types::ExtendType;
use crate::model::VariablePool;
use crate::model::VariableReadClass;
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
    pub removed_var_ids: Vec<usize>,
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
            removed_var_ids: Vec::new(),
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
        pool: &VariablePool,
        curve_name: String,
        color: Color32,
    ) {
        if let Some(var) = pool.get(variable_id) {
            let mut legend = ChartLegend::new(variable_id, var.name.clone());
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
            let var_id = self.legends[index].variable_id;
            self.removed_var_ids.push(var_id);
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

        for var_id in self.removed_var_ids.drain(..) {
            actions.push(PluginAction::RemoveVariable {
                var_id,
                was_enabled: true,
                read_class: VariableReadClass::Stream,
            });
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
            let variable_id = if let Some(variable) = pool.find_compatible(
                &candidate.name,
                candidate.address,
                &candidate.ext_type,
                candidate.size,
            ) {
                variable.id
            } else {
                pool.add(&candidate.to_config())
            };
            self.add_legend(variable_id, pool, curve_name, chart_color);
            pool.bind(variable_id, true, VariableReadClass::Stream);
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

            let mut legend = ChartLegend::new(var_id, saved.curve_name);
            legend.color = Color32::from_rgba_premultiplied(
                saved.color[0],
                saved.color[1],
                saved.color[2],
                saved.color[3],
            );
            legend.visible = saved.visible;
            legend.buffer_size = saved.buffer_size;
            self.legends.push(legend);
            pool.bind(var_id, true, VariableReadClass::Stream);
        }
        Ok(())
    }
}

pub fn chart_add_config_ui(
    ui: &mut Ui,
    node_name: &str,
    out_name: &mut String,
    out_color: &mut Color32,
) {
    if out_name.is_empty() {
        *out_name = node_name.to_string();
    }
    ui.horizontal(|ui| {
        ui.label(tr!("曲线名:", "Curve name:"));
        ui.text_edit_singleline(out_name);
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(tr!("颜色:", "Color:"));
        color_pick(ui, out_color);
    });
}

fn color_pick(ui: &mut Ui, current: &mut Color32) {
    ui.vertical(|ui| {
        ui.color_edit_button_srgba(current);
        let colors = super::legend::preset_colors();
        egui::Grid::new("add_color_grid").show(ui, |ui| {
            for (i, &c) in colors.iter().enumerate() {
                let fill = if *current == c {
                    c
                } else {
                    c.linear_multiply(0.5)
                };
                if ui
                    .add_sized([18.0, 18.0], egui::Button::new("").fill(fill))
                    .clicked()
                {
                    *current = c;
                }
                if (i + 1) % 6 == 0 {
                    ui.end_row();
                }
            }
        });
    });
}

fn update_chart_data(
    state: &mut ChartPluginState,
    pool: &VariablePool,
    frame_data: &HashMap<usize, Vec<(f64, [u8; 8])>>,
    running: bool,
    acquisition_requested: bool,
) {
    if acquisition_requested {
        if !state.was_running {
            state.acq_frame_count = 0;
            state.acq_last_reset = Instant::now();
            state.was_running = true;
            if let Some(log_file) = &state.log_file {
                match std::fs::File::create(log_file) {
                    Ok(file) => {
                        let mut writer = BufWriter::new(file);
                        let _ = write!(writer, "timestamp");
                        for legend in &state.legends {
                            let _ = write!(writer, ",{}", legend.curve_name);
                        }
                        let _ = writeln!(writer);
                        state.log_writer = Some(writer);
                        state.logging_active = true;
                        state.log_started = true;
                    }
                    Err(_) => state.logging_active = false,
                }
            }
        }
        if running {
            for legend in &mut state.legends {
                if let Some(data) = frame_data.get(&legend.variable_id) {
                    let Some(variable) = pool.get(legend.variable_id) else {
                        continue;
                    };
                    let sample_count = data.len() as u64;
                    let skip = legend.prepare_batch(data.len());
                    for (timestamp, raw) in data.iter().skip(skip) {
                        let value = decode_value_f64(raw, &variable.ext_type);
                        legend.push_prepared(*timestamp, value);
                    }
                    state.acq_frame_count += sample_count;
                }
            }
        }
        let elapsed = state.acq_last_reset.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            state.acq_hz = state.acq_frame_count as f64 / elapsed;
            state.acq_frame_count = 0;
            state.acq_last_reset = Instant::now();
        }
    } else {
        if state.logging_active {
            state.log_writer = None;
            state.logging_active = false;
            state.log_stopped = true;
        }
        state.was_running = false;
    }

    if running && state.logging_active {
        if let Some(writer) = &mut state.log_writer {
            write_log_frame(
                writer,
                &mut state.log_positions,
                &state.legends,
                pool,
                frame_data,
            );
            let _ = writer.flush();
        }
    }
}

pub fn chart_panel(
    ui: &mut Ui,
    state: &mut ChartPluginState,
    pool: &VariablePool,
    running: bool,
) -> bool {
    let mut open_tree = false;

    ui.vertical(|ui| {
        let dialog_is_open = state.show_line_dialog;

        ui.add_enabled_ui(!dialog_is_open, |ui| {
            ui.horizontal(|ui| {
                ui.heading(RichText::new(tr!("📈 实时数据图表", "📈 Live data chart")).size(16.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(!state.logging_active, |ui| {
                        if ui
                            .button(RichText::new(tr!("📋 打开变量树", "📋 Open variable tree")).size(12.0))
                            .clicked()
                        {
                            open_tree = true;
                        }
                    });
                    if !state.cursor_txt.is_empty() {
                        ui.label(
                            RichText::new(&state.cursor_txt)
                                .size(11.0)
                                .color(theme::muted_text(ui)),
                        );
                    }
                });
            });
            ui.add_space(2.0);

            ui.horizontal(|ui| {
                if ui.button(tr!("清空", "Clear")).clicked() {
                    for legend in &mut state.legends {
                        legend.data_history.clear();
                    }
                    state.auto_scroll = true;
                    state.td_plot_bounds = None;
                    state.acq_hz = 0.0;
                    state.acq_frame_count = 0;
                    state.reset_timer = true;
                }
                if ui.button(tr!("回到最新", "Go to latest")).clicked() {
                    state.auto_scroll = true;
                    state.td_plot_bounds = None;
                }
                ui.separator();
                if fft_toggle_button(ui, state.show_fft).clicked() {
                    state.show_fft = !state.show_fft;
                }
                ui.checkbox(&mut state.show_sparse_points, tr!("标注点", "Point markers"))
                    .on_hover_text(tr!(
                        "当前 Plot 视图内的点数小于临界值时，在可见曲线上绘制采样点",
                        "Draw sampling points on visible lines when the point count in the current Plot view is below the threshold."
                    ));
                if state.show_sparse_points {
                    ui.add(
                        egui::DragValue::new(&mut state.sparse_point_threshold)
                            .range(MIN_POINT_MARKER_THRESHOLD..=MAX_POINT_MARKER_THRESHOLD)
                            .prefix(tr!("临界 ", "limit "))
                            .suffix(tr!(" 点", " pts")),
                    );
                }
                ui.separator();
                ui.label(tr!("缩放:", "Zoom:"));
                for &mode in &[FftScrollMode::X, FftScrollMode::Y, FftScrollMode::Both] {
                    if zoom_mode_button(ui, state.td_scroll_mode == mode, mode).clicked() {
                        state.td_scroll_mode = mode;
                        state.td_plot_bounds = None;
                    }
                }
                ui.separator();
                egui::ComboBox::from_label(tr!("X轴", "X axis"))
                    .selected_text(x_mode_label(&state.x_mode))
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(state.x_mode == XAxisMode::Auto, tr!("自动", "Auto"))
                            .clicked()
                        {
                            state.x_mode = XAxisMode::Auto;
                        }
                        if ui
                            .selectable_label(
                                matches!(state.x_mode, XAxisMode::Fixed(_)),
                                tr!("固定", "Fixed"),
                            )
                            .clicked()
                        {
                            let xr = visible_history_bounds(&state.legends)
                                .map(|(x_min, x_max, _, _)| (x_max - x_min).max(6.0))
                                .unwrap_or(6.0);
                            state.x_mode = XAxisMode::Fixed(xr.max(6.0));
                        }
                    });
                if let XAxisMode::Fixed(w) = &mut state.x_mode {
                    let mut w_str = format!("{:.3}", *w);
                    if ui
                        .add_sized(
                            [65.0, 20.0],
                            egui::TextEdit::singleline(&mut w_str).hint_text("s"),
                        )
                        .changed()
                    {
                        if let Ok(v) = w_str.parse::<f64>() {
                            *w = v.max(0.001);
                        }
                    }
                    ui.label("s");
                }
                egui::ComboBox::from_label(tr!("Y轴", "Y axis"))
                    .selected_text(y_mode_label(&state.y_mode))
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(state.y_mode == YAxisMode::Auto, tr!("自动", "Auto"))
                            .clicked()
                        {
                            state.y_mode = YAxisMode::Auto;
                        }
                        if ui
                            .selectable_label(
                                matches!(state.y_mode, YAxisMode::Fixed { .. }),
                                tr!("固定", "Fixed"),
                            )
                            .clicked()
                        {
                            let (lo, hi) = visible_history_bounds(&state.legends)
                                .map(|(_, _, y_min, y_max)| (y_min, y_max))
                                .unwrap_or((0.0, 0.0));
                            let range = (hi - lo).max(10.0);
                            state.y_mode = YAxisMode::Fixed {
                                min: lo - range * 0.1,
                                max: hi + range * 0.1,
                            };
                        }
                        if ui
                            .selectable_label(state.y_mode == YAxisMode::None, tr!("无", "None"))
                            .clicked()
                        {
                            state.y_mode = YAxisMode::None;
                        }
                    });
                if let YAxisMode::Fixed { min, max } = &mut state.y_mode {
                    ui.label("min:");
                    let mut min_str = format!("{:.2}", *min);
                    if ui
                        .add_sized([55.0, 20.0], egui::TextEdit::singleline(&mut min_str))
                        .changed()
                    {
                        if let Ok(v) = min_str.parse::<f64>() {
                            *min = v;
                        }
                    }
                    ui.label("max:");
                    let mut max_str = format!("{:.2}", *max);
                    if ui
                        .add_sized([55.0, 20.0], egui::TextEdit::singleline(&mut max_str))
                        .changed()
                    {
                        if let Ok(v) = max_str.parse::<f64>() {
                            *max = v;
                        }
                    }
                }
                if !state.auto_scroll {
                    ui.colored_label(theme::palette(ui).accent_hover, tr!("手动查看中", "Manual view"));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Log:");
                    ui.add_enabled_ui(!state.logging_active, |ui| {
                        if ui.button(tr!("选择文件", "Choose file")).clicked() {
                            if let Some(p) = crate::ui::file_dialog()
                                .add_filter("CSV", &["csv"])
                                .set_file_name("data.csv")
                                .save_file()
                            {
                                state.log_file = Some(p);
                            }
                        }
                        if state.log_file.is_some() && ui.button(tr!("清除", "Clear")).clicked() {
                            state.log_file = None;
                        }
                    });
                    if let Some(ref p) = state.log_file {
                        ui.label(
                            p.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string(),
                        );
                    } else {
                        ui.label(tr!("不 log", "No logging"));
                    }
                });
            });
            ui.add_space(2.0);

            if state.legends.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.label(
                        RichText::new(tr!("暂无监控变量", "No variables monitored yet."))
                            .size(13.0)
                            .color(theme::muted_text(ui)),
                    );
                    ui.add_enabled_ui(!state.logging_active, |ui| {
                        if ui.button(tr!("📋 打开变量树", "📋 Open variable tree")).clicked() {
                            open_tree = true;
                        }
                    });
                });
            } else if state.show_fft {
                let total_h = ui.available_height();
                let td_h = (total_h * 0.55).max(120.0);
                let fft_h = (total_h - td_h - 6.0).max(80.0);

                let (td_rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), td_h),
                    egui::Sense::hover(),
                );
                let mut td_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(td_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                render_chart(&mut td_ui, state);

                ui.add_space(4.0);

                let (fft_rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), fft_h),
                    egui::Sense::hover(),
                );
                let mut fft_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(fft_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                render_fft_chart(&mut fft_ui, state);
            } else {
                render_chart(ui, state);
            }
        });

        if state.show_line_dialog {
            if let Some(edit_idx) = state.editing_legend {
                let (ext_info, win_title) = {
                    let legend = &state.legends[edit_idx];
                    let ext_info = pool
                        .get(legend.variable_id)
                        .map(|v| (v.name.clone(), v.address, v.ext_type.clone(), v.size));
                    (ext_info, legend.curve_name.clone())
                };
                let mut action: Option<super::line_dialog::DialogAction> = None;
                egui::Modal::new(egui::Id::new("line_dialog_modal")).show(ui.ctx(), |ui| {
                    ui.set_width(320.0);
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: 20,
                            right: 20,
                            top: 16,
                            bottom: 16,
                        })
                        .show(ui, |ui| {
                            ui.heading(tr!("曲线属性 - {}", "Curve properties - {}", win_title));
                            ui.separator();
                            let (ext_name, ext_addr, ext_type, ext_size) =
                                ext_info.unwrap_or((String::new(), 0, ExtendType::U32, 0));
                            action = super::line_dialog::line_dialog_ui(
                                ui,
                                &mut state.edit_curve_name,
                                &mut state.edit_color,
                                &mut state.edit_buffer_size,
                                &mut state.edit_visible,
                                &ext_name,
                                ext_addr,
                                &ext_type,
                                ext_size,
                                running,
                                state.logging_active,
                            );
                        });
                });
                if let Some(act) = action {
                    match act {
                        super::line_dialog::DialogAction::Delete => {
                            state.remove_legend(edit_idx);
                        }
                        super::line_dialog::DialogAction::Cancel => {}
                        super::line_dialog::DialogAction::Confirm => {
                            let legend = &mut state.legends[edit_idx];
                            legend.curve_name = std::mem::take(&mut state.edit_curve_name);
                            legend.color = state.edit_color;
                            legend.visible = state.edit_visible;
                            if legend.buffer_size != state.edit_buffer_size {
                                legend.buffer_size = state.edit_buffer_size;
                                legend.data_history = std::collections::VecDeque::with_capacity(
                                    state.edit_buffer_size,
                                );
                            }
                        }
                    }
                    state.show_line_dialog = false;
                }
            } else {
                state.show_line_dialog = false;
            }
        }
    });
    open_tree
}

fn write_log_frame(
    writer: &mut impl Write,
    positions: &mut Vec<usize>,
    legends: &[ChartLegend],
    pool: &VariablePool,
    frame_data: &HashMap<usize, Vec<(f64, [u8; 8])>>,
) {
    positions.clear();
    positions.resize(legends.len(), 0);

    loop {
        let next_timestamp = legends
            .iter()
            .enumerate()
            .filter_map(|(index, legend)| {
                frame_data
                    .get(&legend.variable_id)
                    .and_then(|samples| samples.get(positions[index]))
                    .map(|(timestamp, _)| *timestamp)
            })
            .min_by(f64::total_cmp);
        let Some(timestamp) = next_timestamp else {
            break;
        };

        let _ = write!(writer, "{timestamp:.6}");
        for (index, legend) in legends.iter().enumerate() {
            let sample = frame_data
                .get(&legend.variable_id)
                .and_then(|samples| samples.get(positions[index]));
            if let Some((sample_timestamp, raw)) = sample {
                let same_timestamp = sample_timestamp.total_cmp(&timestamp).is_eq()
                    || (*sample_timestamp - timestamp).abs() < 1e-9;
                if same_timestamp {
                    positions[index] += 1;
                    if let Some(var) = pool.get(legend.variable_id) {
                        let value = decode_value_f64(raw, &var.ext_type);
                        let _ = write!(writer, ",{value:.6}");
                        continue;
                    }
                }
            }
            let _ = write!(writer, ",");
        }
        let _ = writeln!(writer);
    }
}

fn render_chart(ui: &mut Ui, state: &mut ChartPluginState) {
    let available_h = ui.available_height();
    let plot_height = (available_h - 24.0).max(100.0);

    for legend in &mut state.legends {
        legend.refresh_plot_bridge();
    }

    let show_y_axis = !matches!(state.y_mode, YAxisMode::None);

    let auto_bounds: Option<(f64, f64, f64, f64)> = {
        if let Some((t_min, t_max, g_min, g_max)) = visible_history_bounds(&state.legends) {
            let xr = (t_max - t_min).max(6.0);
            let window = state.x_mode.window(xr);
            let x_min = t_max - window;
            let x_max = t_max + window * 0.02;
            let (y_min, y_max) = match &state.y_mode {
                YAxisMode::Auto => {
                    let y_pad = (g_max - g_min).max(10.0) * 0.1;
                    (g_min - y_pad, g_max + y_pad)
                }
                YAxisMode::Fixed { min, max } => (*min, *max),
                YAxisMode::None => {
                    let y_pad = (g_max - g_min).max(10.0) * 0.1;
                    (g_min - y_pad, g_max + y_pad)
                }
            };
            Some((x_min, x_max, y_min, y_max))
        } else if matches!(state.x_mode, XAxisMode::Auto) {
            Some((0.0, 6.0, 0.0, 1.0))
        } else {
            None
        }
    };

    let plot_rect = egui::Rect::from_min_size(
        ui.next_widget_position(),
        egui::vec2(ui.available_width(), plot_height),
    );

    let td_hovered = ui
        .ctx()
        .input(|i| i.pointer.hover_pos().is_some_and(|p| plot_rect.contains(p)));
    let td_scroll = ui.ctx().input(|i| i.smooth_scroll_delta);

    if td_hovered && td_scroll.y != 0.0 {
        state.auto_scroll = false;
        let factor = if td_scroll.y > 0.0 {
            1.0 / SCROLL_ZOOM_STEP
        } else {
            SCROLL_ZOOM_STEP
        };
        let current = state.td_plot_bounds;
        state.td_plot_bounds = Some(compute_td_scroll_zoom(
            current,
            factor,
            state.td_scroll_mode,
            state,
        ));
    } else {
        if let Some(bounds) = &state.td_plot_bounds {
            let range = bounds.3 - bounds.2;
            if range <= 0.0 || !range.is_finite() {
                state.td_plot_bounds = None;
            }
        }
    }

    let mut cursor_labels: Option<CursorOverlay> = None;
    let cursor_line = theme::palette(ui).border_strong.linear_multiply(0.8);

    let plot_response = Plot::new("chart_plot")
        .height(plot_height)
        .show_axes([true, show_y_axis])
        .show_grid([true, true])
        .allow_zoom([true, true])
        .allow_drag([true, true])
        .allow_scroll(false)
        .allow_boxed_zoom(true)
        .allow_double_click_reset(false)
        .x_axis_formatter(|t, _range| fmt_time(t.value))
        .y_axis_formatter(|v, _range| y_axis_fmt(v.value))
        .set_margin_fraction(egui::vec2(0.02, 0.05))
        .show(ui, |plot_ui| {
            for (legend_index, legend) in state.legends.iter().enumerate() {
                if !legend.visible || legend.data_history.len() < 2 {
                    continue;
                }
                let (first, second) = legend.data_history.as_slices();
                plot_ui.line(
                    Line::new(legend.curve_name.clone(), PlotPoints::Borrowed(first))
                        .id(egui::Id::new(("chart_line", legend_index, 0)))
                        .color(legend.color)
                        .width(1.5),
                );
                if let Some(bridge) = legend.plot_bridge.as_ref() {
                    plot_ui.line(
                        Line::new(legend.curve_name.clone(), PlotPoints::Borrowed(bridge))
                            .id(egui::Id::new(("chart_line", legend_index, 1)))
                            .color(legend.color)
                            .width(1.5),
                    );
                }
                if !second.is_empty() {
                    plot_ui.line(
                        Line::new(legend.curve_name.clone(), PlotPoints::Borrowed(second))
                            .id(egui::Id::new(("chart_line", legend_index, 2)))
                            .color(legend.color)
                            .width(1.5),
                    );
                }
            }

            if let Some(cursor) = plot_ui.pointer_coordinate() {
                let t = cursor.x;
                let screen = plot_ui.screen_from_plot(cursor);
                let mut data: Vec<(String, f64, f64, Color32)> = Vec::new();
                for legend in &state.legends {
                    if !legend.visible || legend.data_history.len() < 2 {
                        continue;
                    }
                    let (dt, dv) = find_point_at(&legend.data_history, t);
                    data.push((legend.curve_name.clone(), dt, dv, legend.color));
                }
                if !data.is_empty() {
                    cursor_labels = Some((screen.x, screen.y, data));
                }
                state.cursor_txt = format!("t:{} v:{:.3}", fmt_time(t), cursor.y);
                plot_ui.vline(
                    egui_plot::VLine::new("cursor", t)
                        .color(cursor_line)
                        .width(1.0),
                );
            } else {
                state.cursor_txt.clear();
            }

            if plot_ui.response().drag_started() {
                state.auto_scroll = false;
            }
            if plot_ui.response().double_clicked() {
                state.auto_scroll = true;
                state.td_plot_bounds = None;
            }

            if state.auto_scroll {
                if let Some((x_min, x_max, y_min, y_max)) = auto_bounds {
                    plot_ui
                        .set_plot_bounds(PlotBounds::from_min_max([x_min, y_min], [x_max, y_max]));
                }
            } else if let Some((x_min, x_max, y_min, y_max)) = state.td_plot_bounds {
                plot_ui.set_plot_bounds(PlotBounds::from_min_max([x_min, y_min], [x_max, y_max]));
            }

            if state.show_sparse_points {
                let bounds = plot_ui.plot_bounds();
                let visible_bounds = [
                    bounds.min()[0],
                    bounds.max()[0],
                    bounds.min()[1],
                    bounds.max()[1],
                ];
                for (legend_index, legend) in state.legends.iter().enumerate() {
                    if let Some(points) =
                        sparse_visible_points(legend, visible_bounds, state.sparse_point_threshold)
                    {
                        plot_ui.points(
                            Points::new(
                                format!("{} visible points", legend.curve_name),
                                PlotPoints::Owned(points),
                            )
                            .id(egui::Id::new(("chart_visible_points", legend_index)))
                            .color(legend.color)
                            .radius(3.0)
                            .allow_hover(false),
                        );
                    }
                }
            }
        });
    let plot_frame = *plot_response.transform.frame();
    let plot_bounds = plot_response.transform.bounds();
    state.td_plot_bounds = Some((
        plot_bounds.min()[0],
        plot_bounds.max()[0],
        plot_bounds.min()[1],
        plot_bounds.max()[1],
    ));

    if let Some((sx, sy, cursor_data)) = &cursor_labels {
        let font_id = egui::FontId::proportional(11.0);
        let mut max_w = 0.0f32;
        let mut total_h = 0.0f32;
        for (name, dt, dv, _) in cursor_data {
            let line = format!("{}: {:.3} @ {}", name, dv, fmt_time(*dt));
            let g = ui
                .painter()
                .layout_no_wrap(line, font_id.clone(), theme::palette(ui).text);
            max_w = max_w.max(g.size().x);
            total_h += g.size().y + 1.0;
        }
        let w = max_w + 8.0;
        let h = total_h + 4.0;
        let r = confined_overlay_rect(plot_frame, egui::pos2(*sx, *sy), egui::vec2(w, h));
        let painter = ui.painter().with_clip_rect(plot_frame);
        painter.rect_filled(
            r,
            egui::CornerRadius::same(3),
            theme::palette(ui).tooltip_bg,
        );
        let mut ty = r.top() + 2.0;
        for (name, dt, dv, color) in cursor_data {
            let line = format!("{}: {} @ {:.3}", name, fmt_time(*dt), dv);
            let g = painter.layout_no_wrap(line, font_id.clone(), *color);
            let gh = g.size().y;
            painter.galley(egui::pos2(r.left() + 4.0, ty), g, *color);
            ty += gh + 1.0;
        }
    }

    legend_overlay(ui, state, plot_frame);
}

fn render_fft_chart(ui: &mut Ui, state: &mut ChartPluginState) {
    let mut fft_series: Vec<FftSeries<'_>> = Vec::new();

    for legend in &mut state.legends {
        if !legend.visible || legend.data_history.len() < 4 {
            continue;
        }
        if let Some(fft) = legend.fft_cache.get(
            &legend.data_history,
            state.fft_sample_count,
            state.fft_window_type,
        ) {
            fft_series.push((
                legend.curve_name.as_str(),
                legend.color,
                std::sync::Arc::clone(&fft),
                fft.sample_rate,
            ));
        }
    }

    if fft_series.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(10.0);
            ui.label(
                RichText::new(tr!(
                    "FFT: 需要至少 4 个连续有效数据点",
                    "FFT: at least 4 consecutive valid samples are required."
                ))
                .size(12.0)
                .color(theme::muted_text(ui)),
            );
        });
        return;
    }

    let min_sample_rate = fft_series
        .iter()
        .map(|series| series.3)
        .fold(f64::INFINITY, f64::min);
    let max_sample_rate = fft_series
        .iter()
        .map(|series| series.3)
        .fold(f64::NEG_INFINITY, f64::max);
    let sample_rate_text = if max_sample_rate - min_sample_rate <= max_sample_rate.max(1.0) * 0.01 {
        tr!(
            "采样率 ≈ {:.1} Hz",
            "Sample rate ≈ {:.1} Hz",
            (min_sample_rate + max_sample_rate) * 0.5
        )
    } else {
        tr!(
            "采样率 {:.1}–{:.1} Hz",
            "Sample rate {:.1}–{:.1} Hz",
            min_sample_rate,
            max_sample_rate
        )
    };

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("📊 FFT | {sample_rate_text}"))
                .size(11.0)
                .color(theme::muted_text(ui)),
        );
        ui.add_space(8.0);
        egui::ComboBox::from_id_salt("fft_window_cfg")
            .selected_text(state.fft_window_type.label())
            .width(80.0)
            .show_ui(ui, |ui| {
                for &w in FftWindowType::ALL {
                    if ui
                        .selectable_label(state.fft_window_type == w, w.label())
                        .clicked()
                    {
                        state.fft_window_type = w;
                        state.fft_plot_bounds = None;
                    }
                }
            });
        ui.label(tr!("取样:", "Samples:"));
        let mut sc_str = state.fft_sample_count.to_string();
        if ui
            .add_sized(
                [50.0, 18.0],
                egui::TextEdit::singleline(&mut sc_str).hint_text("1024"),
            )
            .changed()
        {
            if let Ok(v) = sc_str.parse::<usize>() {
                state.fft_sample_count = v.clamp(4, 65536);
                state.fft_plot_bounds = None;
            }
        }
        ui.separator();
        ui.label(tr!("缩放:", "Zoom:"));
        for &mode in &[FftScrollMode::X, FftScrollMode::Y, FftScrollMode::Both] {
            if zoom_mode_button(ui, state.fft_scroll_mode == mode, mode).clicked() {
                state.fft_scroll_mode = mode;
            }
        }
    });

    let available_h = ui.available_height();
    let plot_height = (available_h - 4.0).max(60.0);

    let plot_pos = ui.next_widget_position();
    let plot_rect =
        egui::Rect::from_min_size(plot_pos, egui::vec2(ui.available_width(), plot_height));

    let hovered = ui
        .ctx()
        .input(|i| i.pointer.hover_pos().is_some_and(|p| plot_rect.contains(p)));
    let scroll_delta = ui.ctx().input(|i| i.smooth_scroll_delta);

    if hovered && scroll_delta.y != 0.0 {
        let factor = if scroll_delta.y > 0.0 {
            1.0 / SCROLL_ZOOM_STEP
        } else {
            SCROLL_ZOOM_STEP
        };
        let current_bounds = state.fft_plot_bounds;
        let new_bounds =
            compute_scroll_zoom(current_bounds, factor, state.fft_scroll_mode, &fft_series);
        state.fft_plot_bounds = Some(new_bounds);
    } else {
        if let Some(bounds) = &state.fft_plot_bounds {
            let range = bounds.3 - bounds.2;
            if range <= 0.0 || !range.is_finite() {
                state.fft_plot_bounds = None;
            }
        }
    }

    let mut cursor_labels: Option<CursorOverlay> = None;
    let cursor_line = theme::palette(ui).border_strong.linear_multiply(0.8);

    let plot_response = Plot::new("fft_plot")
        .height(plot_height)
        .show_axes([true, true])
        .show_grid([true, true])
        .allow_zoom([true, true])
        .allow_drag([true, true])
        .allow_scroll(false)
        .allow_boxed_zoom(true)
        .x_axis_formatter(|f, _range| format!("{:.0} Hz", f.value))
        .y_axis_formatter(|v, _range| {
            if v.value.abs() < 0.001 && v.value != 0.0 {
                format!("{:.5}", v.value)
            } else {
                format!("{:.3}", v.value)
            }
        })
        .set_margin_fraction(egui::vec2(0.02, 0.05))
        .show(ui, |plot_ui| {
            if let Some((x_min, x_max, y_min, y_max)) = state.fft_plot_bounds {
                plot_ui.set_plot_bounds(PlotBounds::from_min_max([x_min, y_min], [x_max, y_max]));
            }

            for (name, color, fft, _sr) in &fft_series {
                plot_ui.line(
                    Line::new(*name, PlotPoints::Borrowed(&fft.points))
                        .color(*color)
                        .width(1.2),
                );
            }

            if let Some(cursor) = plot_ui.pointer_coordinate() {
                let freq = cursor.x;
                let screen = plot_ui.screen_from_plot(cursor);
                let mut data: Vec<(String, f64, f64, Color32)> = Vec::new();
                for (name, color, fft, _sr) in &fft_series {
                    let mag = nearest_mag(&fft.points, freq);
                    data.push((name.to_string(), freq, mag, *color));
                }
                if !data.is_empty() {
                    cursor_labels = Some((screen.x, screen.y, data));
                }
                state.cursor_txt = format!("FFT: {:.1} Hz | {:.3}", freq, cursor.y);
                plot_ui.vline(
                    egui_plot::VLine::new("fft_cursor", freq)
                        .color(cursor_line)
                        .width(1.0),
                );
            }
        });
    let plot_frame = *plot_response.transform.frame();
    let plot_bounds = plot_response.transform.bounds();
    state.fft_plot_bounds = Some((
        plot_bounds.min()[0],
        plot_bounds.max()[0],
        plot_bounds.min()[1],
        plot_bounds.max()[1],
    ));

    if let Some((sx, sy, cursor_data)) = &cursor_labels {
        let font_id = egui::FontId::proportional(11.0);
        let mut max_w = 0.0f32;
        let mut total_h = 0.0f32;
        for (name, freq, mag, _) in cursor_data {
            let line = format!("{}: {:.1} Hz → {:.3}", name, freq, mag);
            let g = ui
                .painter()
                .layout_no_wrap(line, font_id.clone(), theme::palette(ui).text);
            max_w = max_w.max(g.size().x);
            total_h += g.size().y + 1.0;
        }
        let w = max_w + 8.0;
        let h = total_h + 4.0;
        let r = confined_overlay_rect(plot_frame, egui::pos2(*sx, *sy), egui::vec2(w, h));
        let painter = ui.painter().with_clip_rect(plot_frame);
        painter.rect_filled(
            r,
            egui::CornerRadius::same(3),
            theme::palette(ui).tooltip_bg,
        );
        let mut ty = r.top() + 2.0;
        for (name, freq, mag, color) in cursor_data {
            let line = format!("{}: {:.1} Hz → {:.3}", name, freq, mag);
            let g = painter.layout_no_wrap(line, font_id.clone(), *color);
            let gh = g.size().y;
            painter.galley(egui::pos2(r.left() + 4.0, ty), g, *color);
            ty += gh + 1.0;
        }
    }
}

fn confined_overlay_rect(
    plot_rect: egui::Rect,
    anchor: egui::Pos2,
    desired_size: egui::Vec2,
) -> egui::Rect {
    let size = egui::vec2(
        desired_size.x.min(plot_rect.width()).max(0.0),
        desired_size.y.min(plot_rect.height()).max(0.0),
    );
    let mut x = anchor.x + 16.0;
    if x + size.x > plot_rect.right() {
        x = anchor.x - 16.0 - size.x;
    }
    let mut y = anchor.y + 8.0;
    if y + size.y > plot_rect.bottom() {
        y = anchor.y - 8.0 - size.y;
    }
    let max_x = plot_rect.right() - size.x;
    let max_y = plot_rect.bottom() - size.y;
    egui::Rect::from_min_size(
        egui::pos2(
            x.clamp(plot_rect.left(), max_x),
            y.clamp(plot_rect.top(), max_y),
        ),
        size,
    )
}

fn zoom_mode_button(ui: &mut Ui, selected: bool, mode: FftScrollMode) -> egui::Response {
    ui.add_sized(
        ZOOM_MODE_BUTTON_SIZE,
        egui::Button::new(RichText::new(mode.label()).size(12.0))
            .selected(selected)
            .frame(true)
            .frame_when_inactive(true),
    )
}

fn fft_toggle_button(ui: &mut Ui, enabled: bool) -> egui::Response {
    let label = if enabled {
        tr!("📊 FFT 关", "📊 FFT Off")
    } else {
        "📊 FFT"
    };
    ui.add_sized(
        FFT_TOGGLE_BUTTON_SIZE,
        egui::Button::new(RichText::new(label).size(12.0))
            .selected(enabled)
            .frame(true)
            .frame_when_inactive(true),
    )
}

fn compute_scroll_zoom(
    current: Option<(f64, f64, f64, f64)>,
    factor: f64,
    mode: FftScrollMode,
    fft_series: &[FftSeries<'_>],
) -> (f64, f64, f64, f64) {
    let (x_min, x_max, y_min, y_max) = current.unwrap_or_else(|| {
        let x_min = fft_series
            .iter()
            .filter_map(|s| s.2.points.first().map(|point| point.x))
            .fold(f64::MAX, f64::min);
        let x_max = fft_series
            .iter()
            .filter_map(|s| s.2.points.last().map(|point| point.x))
            .fold(0.0, f64::max);
        let y_min = fft_series
            .iter()
            .flat_map(|s| s.2.points.iter().map(|point| point.y))
            .fold(f64::MAX, f64::min);
        let y_max = fft_series
            .iter()
            .flat_map(|s| s.2.points.iter().map(|point| point.y))
            .fold(f64::NEG_INFINITY, f64::max);
        let y_pad = ((y_max - y_min).max(0.001) * 0.1).max(0.001);
        (x_min, x_max, y_min - y_pad, y_max + y_pad)
    });

    match mode {
        FftScrollMode::Both => {
            let cx = (x_min + x_max) / 2.0;
            let hx = (x_max - x_min) / 2.0 * factor;
            let cy = (y_min + y_max) / 2.0;
            let hy = (y_max - y_min) / 2.0 * factor;
            (cx - hx, cx + hx, cy - hy, cy + hy)
        }
        FftScrollMode::X => {
            let cx = (x_min + x_max) / 2.0;
            let hx = (x_max - x_min) / 2.0 * factor;
            (cx - hx, cx + hx, y_min, y_max)
        }
        FftScrollMode::Y => {
            let cy = (y_min + y_max) / 2.0;
            let hy = (y_max - y_min) / 2.0 * factor;
            (x_min, x_max, cy - hy, cy + hy)
        }
    }
}

fn visible_history_bounds(legends: &[ChartLegend]) -> Option<(f64, f64, f64, f64)> {
    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut found = false;

    for legend in legends
        .iter()
        .filter(|legend| legend.visible && legend.data_history.len() >= 2)
    {
        if let (Some(first), Some(last)) = (legend.data_history.front(), legend.data_history.back())
        {
            x_min = x_min.min(first.x);
            x_max = x_max.max(last.x);
        }
        for point in &legend.data_history {
            y_min = y_min.min(point.y);
            y_max = y_max.max(point.y);
        }
        found = true;
    }

    found.then_some((x_min, x_max, y_min, y_max))
}

/// Return points that are actually inside the current plot viewport, but only
/// while their count is strictly below the configured threshold. The scan uses
/// timestamp partitioning and exits as soon as the threshold is reached.
fn sparse_visible_points(
    legend: &ChartLegend,
    [x_min, x_max, y_min, y_max]: [f64; 4],
    threshold: usize,
) -> Option<Vec<PlotPoint>> {
    if !legend.visible || threshold < MIN_POINT_MARKER_THRESHOLD {
        return None;
    }
    let mut points = Vec::with_capacity(threshold.min(legend.data_history.len()));
    let (first, second) = legend.data_history.as_slices();
    for slice in [first, second] {
        let start = slice.partition_point(|point| point.x < x_min);
        let end = slice.partition_point(|point| point.x <= x_max);
        for point in &slice[start..end] {
            if point.x.is_finite() && point.y.is_finite() && (y_min..=y_max).contains(&point.y) {
                points.push(*point);
                if points.len() >= threshold {
                    return None;
                }
            }
        }
    }
    (!points.is_empty()).then_some(points)
}

fn compute_td_scroll_zoom(
    current: Option<(f64, f64, f64, f64)>,
    factor: f64,
    mode: FftScrollMode,
    state: &ChartPluginState,
) -> (f64, f64, f64, f64) {
    let (x_min, x_max, y_min, y_max) = current.unwrap_or_else(|| {
        let (x_min, x_max, y_min, y_max) =
            visible_history_bounds(&state.legends).unwrap_or((0.0, 6.0, 0.0, 1.0));
        let y_pad = ((y_max - y_min).max(10.0) * 0.1).max(0.001);
        (x_min, x_max, y_min - y_pad, y_max + y_pad)
    });

    match mode {
        FftScrollMode::Both => {
            let cx = (x_min + x_max) / 2.0;
            let hx = (x_max - x_min) / 2.0 * factor;
            let cy = (y_min + y_max) / 2.0;
            let hy = (y_max - y_min) / 2.0 * factor;
            (cx - hx, cx + hx, cy - hy, cy + hy)
        }
        FftScrollMode::X => {
            let cx = (x_min + x_max) / 2.0;
            let hx = (x_max - x_min) / 2.0 * factor;
            (cx - hx, cx + hx, y_min, y_max)
        }
        FftScrollMode::Y => {
            let cy = (y_min + y_max) / 2.0;
            let hy = (y_max - y_min) / 2.0 * factor;
            (x_min, x_max, cy - hy, cy + hy)
        }
    }
}

fn nearest_mag(points: &[egui_plot::PlotPoint], target: f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let idx = points.partition_point(|point| point.x < target);
    if idx == 0 {
        return points[0].y;
    }
    if idx >= points.len() {
        return points[points.len() - 1].y;
    }
    let left = points[idx - 1].x;
    let right = points[idx].x;
    if (target - left).abs() <= (right - target).abs() {
        points[idx - 1].y
    } else {
        points[idx].y
    }
}

fn legend_overlay(ui: &mut Ui, state: &mut ChartPluginState, plot_rect: egui::Rect) {
    let colors = theme::palette(ui);
    let mut toggle = None;
    let mut edit = None;
    let mut y = plot_rect.top() + 9.0;
    for (i, legend) in state.legends.iter().enumerate() {
        let op = if legend.visible { 1.0 } else { 0.35 };
        let tc = if legend.visible {
            colors.text
        } else {
            colors.text_muted
        };
        let text = legend.curve_name.clone();
        let g = ui
            .painter()
            .layout_no_wrap(text, egui::FontId::proportional(11.0), tc);
        let w = g.rect.width() + 24.0;
        let h = g.rect.height() + 6.0;
        let r = right_aligned_legend_rect(plot_rect, y, egui::vec2(w, h));
        let resp = ui.interact(r, egui::Id::new(("chart_legend", i)), egui::Sense::click());
        let bg = if resp.hovered() {
            colors.elevated_bg
        } else {
            colors.tooltip_bg
        };
        ui.painter().rect_filled(r, egui::CornerRadius::same(3), bg);
        let bar = egui::Rect::from_min_size(
            egui::pos2(r.left() + 4.0, r.top() + 3.0),
            egui::vec2(8.0, h - 6.0),
        );
        ui.painter().rect_filled(
            bar,
            egui::CornerRadius::same(2),
            legend.color.linear_multiply(op),
        );
        ui.painter()
            .galley(egui::pos2(r.left() + 14.0, r.top() + 3.0), g, tc);
        if resp.clicked() {
            toggle = Some(i);
        }
        if resp.secondary_clicked() {
            edit = Some(i);
        }
        y += h + 3.0;
    }
    if let Some(i) = toggle {
        state.legends[i].visible = !state.legends[i].visible;
    }
    if let Some(i) = edit {
        state.editing_legend = Some(i);
        state.show_line_dialog = true;
        let legend = &state.legends[i];
        state.edit_curve_name = legend.curve_name.clone();
        state.edit_color = legend.color;
        state.edit_buffer_size = legend.buffer_size;
        state.edit_visible = legend.visible;
    }
}

fn right_aligned_legend_rect(
    plot_rect: egui::Rect,
    y: f32,
    desired_size: egui::Vec2,
) -> egui::Rect {
    let right = plot_rect.right() - 5.0;
    let available_width = (right - plot_rect.left() - 5.0).max(0.0);
    let width = desired_size.x.min(available_width);
    egui::Rect::from_min_size(
        egui::pos2(right - width, y),
        egui::vec2(width, desired_size.y),
    )
}

fn decode_value_f64(data: &[u8], ext_type: &crate::dwarf::types::ExtendType) -> f64 {
    use crate::dwarf::types::ExtendType::*;
    if data.is_empty() {
        return 0.0;
    }
    match ext_type {
        U8 => *data.first().unwrap_or(&0) as f64,
        I8 => *data.first().unwrap_or(&0) as i8 as f64,
        U16 => {
            if data.len() >= 2 {
                u16::from_le_bytes([data[0], data[1]]) as f64
            } else {
                0.0
            }
        }
        I16 => {
            if data.len() >= 2 {
                i16::from_le_bytes([data[0], data[1]]) as f64
            } else {
                0.0
            }
        }
        U32 => {
            if data.len() >= 4 {
                u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as f64
            } else {
                0.0
            }
        }
        I32 => {
            if data.len() >= 4 {
                i32::from_le_bytes([data[0], data[1], data[2], data[3]]) as f64
            } else {
                0.0
            }
        }
        U64 => {
            if data.len() >= 8 {
                u64::from_le_bytes([
                    data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
                ]) as f64
            } else {
                0.0
            }
        }
        I64 => {
            if data.len() >= 8 {
                i64::from_le_bytes([
                    data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
                ]) as f64
            } else {
                0.0
            }
        }
        Float => {
            if data.len() >= 4 {
                f32::from_le_bytes([data[0], data[1], data[2], data[3]]) as f64
            } else {
                0.0
            }
        }
        Double => {
            if data.len() >= 8 {
                f64::from_le_bytes([
                    data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
                ])
            } else {
                0.0
            }
        }
        Other => 0.0,
    }
}

fn find_point_at(data: &std::collections::VecDeque<egui_plot::PlotPoint>, t: f64) -> (f64, f64) {
    if data.is_empty() {
        return (t, 0.0);
    }
    let idx = data.partition_point(|point| point.x < t);
    if idx == 0 {
        let point = data[0];
        return (point.x, point.y);
    }
    if idx >= data.len() {
        let point = data[data.len() - 1];
        return (point.x, point.y);
    }
    let p0 = data[idx - 1];
    let p1 = data[idx];
    let point = if (t - p0.x).abs() < (p1.x - t).abs() {
        p0
    } else {
        p1
    };
    (point.x, point.y)
}

fn y_axis_fmt(v: f64) -> String {
    if v.abs() < 0.01 && v != 0.0 {
        format!("{v:.5}")
    } else {
        format!("{v:.3}")
    }
}

fn fmt_time(t: f64) -> String {
    let s = format!("{:.6}", t);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0s".to_string()
    } else {
        format!("{}s", trimmed)
    }
}

fn y_mode_label(mode: &YAxisMode) -> String {
    match mode {
        YAxisMode::Auto => tr!("自动", "Auto").to_string(),
        YAxisMode::Fixed { .. } => tr!("固定", "Fixed").to_string(),
        YAxisMode::None => tr!("无", "None").to_string(),
    }
}

fn x_mode_label(mode: &XAxisMode) -> String {
    match mode {
        XAxisMode::Auto => tr!("自动", "Auto").to_string(),
        XAxisMode::Fixed(w) => format!("{:.3}s", w),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use eframe::egui;

    use crate::dwarf::types::{ExtendConfig, ExtendType};
    use crate::model::VariablePool;
    use crate::ui::plugin::MemRWPlugin;

    use super::{
        ChartLegend, ChartPluginState, FFT_TOGGLE_BUTTON_SIZE, FftScrollMode,
        ZOOM_MODE_BUTTON_SIZE, confined_overlay_rect, fft_toggle_button, right_aligned_legend_rect,
        sparse_visible_points, update_chart_data, visible_history_bounds, write_log_frame,
        zoom_mode_button,
    };

    fn add_u8(pool: &mut VariablePool, name: &str, address: u64) -> usize {
        pool.add(&ExtendConfig {
            name: name.to_owned(),
            address,
            ext_type: ExtendType::U8,
            size: 1,
            array_index: None,
            array_count: None,
        })
    }

    #[test]
    fn log_writer_merges_fifo_batches_without_timestamp_scratch() {
        let mut pool = VariablePool::default();
        let first_id = add_u8(&mut pool, "first", 0x1000);
        let second_id = add_u8(&mut pool, "second", 0x1001);
        let legends = vec![
            ChartLegend::new(first_id, "first".to_owned()),
            ChartLegend::new(second_id, "second".to_owned()),
        ];
        let mut frame_data = HashMap::new();
        frame_data.insert(first_id, vec![(1.0, [1; 8]), (2.0, [2; 8])]);
        frame_data.insert(second_id, vec![(1.0, [10; 8]), (3.0, [30; 8])]);

        let mut output = Vec::new();
        let mut positions = Vec::new();
        write_log_frame(&mut output, &mut positions, &legends, &pool, &frame_data);

        assert_eq!(
            String::from_utf8(output).unwrap(),
            "1.000000,1.000000,10.000000\n\
             2.000000,2.000000,\n\
             3.000000,,30.000000\n"
        );
    }

    #[test]
    fn hidden_curves_do_not_affect_view_bounds() {
        let mut visible = ChartLegend::new(0, "visible".to_owned());
        visible.push_prepared(1.0, -2.0);
        visible.push_prepared(3.0, 4.0);

        let mut hidden = ChartLegend::new(1, "hidden".to_owned());
        hidden.push_prepared(-100.0, -1000.0);
        hidden.push_prepared(100.0, 1000.0);
        hidden.visible = false;

        assert_eq!(
            visible_history_bounds(&[visible, hidden]),
            Some((1.0, 3.0, -2.0, 4.0))
        );
    }

    #[test]
    fn point_markers_use_only_points_inside_the_current_plot_view() {
        let mut legend = ChartLegend::new(0, "visible".to_owned());
        for value in 0..10 {
            legend.push_prepared(value as f64, value as f64);
        }

        let points = sparse_visible_points(&legend, [2.0, 7.0, 3.0, 6.0], 5).unwrap();
        assert_eq!(
            points
                .iter()
                .map(|point| (point.x, point.y))
                .collect::<Vec<_>>(),
            vec![(3.0, 3.0), (4.0, 4.0), (5.0, 5.0), (6.0, 6.0)]
        );
        assert!(sparse_visible_points(&legend, [2.0, 7.0, 3.0, 6.0], 4).is_none());

        legend.visible = false;
        assert!(sparse_visible_points(&legend, [0.0, 9.0, 0.0, 9.0], 20).is_none());
    }

    #[test]
    fn sparse_point_settings_are_saved_and_legacy_configs_still_load() {
        let current = serde_json::json!({
            "legends": [],
            "show_sparse_points": true,
            "sparse_point_threshold": 17
        });
        match serde_json::from_value::<super::SavedChartPayload>(current).unwrap() {
            super::SavedChartPayload::Current(config) => {
                assert!(config.show_sparse_points);
                assert_eq!(config.sparse_point_threshold, 17);
            }
            super::SavedChartPayload::Legacy(_) => panic!("expected current chart config"),
        }

        match serde_json::from_value::<super::SavedChartPayload>(serde_json::json!([])).unwrap() {
            super::SavedChartPayload::Legacy(legends) => assert!(legends.is_empty()),
            super::SavedChartPayload::Current(_) => panic!("expected legacy chart config"),
        }
    }

    #[test]
    fn ingests_samples_without_rendering_the_chart() {
        let mut pool = VariablePool::default();
        let variable_id = add_u8(&mut pool, "value", 0x2000_0000);
        let mut state = ChartPluginState::default();
        state.add_legend(variable_id, &pool, "value".to_owned(), egui::Color32::WHITE);
        let mut frame_data = HashMap::new();
        frame_data.insert(variable_id, vec![(0.0, [1; 8]), (0.1, [2; 8])]);

        update_chart_data(&mut state, &pool, &frame_data, true, true);

        assert_eq!(state.legends[0].data_history.len(), 2);
        assert_eq!(state.legends[0].data_history.back().unwrap().y, 2.0);
    }

    #[test]
    fn debug_halt_keeps_the_acquisition_session_open() {
        let pool = VariablePool::default();
        let frame_data = std::collections::HashMap::new();
        let mut state = ChartPluginState::default();

        update_chart_data(&mut state, &pool, &frame_data, true, true);
        assert!(state.was_running);

        update_chart_data(&mut state, &pool, &frame_data, false, true);
        assert!(state.was_running);

        update_chart_data(&mut state, &pool, &frame_data, false, false);
        assert!(!state.was_running);
    }

    #[test]
    fn resetting_data_starts_with_an_empty_time_epoch() {
        let mut pool = VariablePool::default();
        let variable_id = add_u8(&mut pool, "value", 0x2000_0000);
        let mut state = ChartPluginState::default();
        state.add_legend(variable_id, &pool, "value".to_owned(), egui::Color32::WHITE);
        state.legends[0].push_prepared(10.0, 1.0);
        state.was_running = true;

        state.reset_data();

        assert!(state.legends[0].data_history.is_empty());
        assert!(!state.was_running);
        assert!(state.auto_scroll);
    }

    #[test]
    fn zoom_buttons_keep_the_same_allocated_size_in_every_state() {
        egui::__run_test_ui(|ui| {
            let inactive = zoom_mode_button(ui, false, FftScrollMode::X);
            let active = zoom_mode_button(ui, true, FftScrollMode::Both);

            assert_eq!(inactive.rect.size(), active.rect.size());
            assert_eq!(
                inactive.rect.size(),
                egui::Vec2::from(ZOOM_MODE_BUTTON_SIZE)
            );
        });
    }

    #[test]
    fn fft_toggle_keeps_the_same_allocated_size_in_every_state() {
        egui::__run_test_ui(|ui| {
            let inactive = fft_toggle_button(ui, false);
            let active = fft_toggle_button(ui, true);

            assert_eq!(inactive.rect.size(), active.rect.size());
            assert_eq!(
                inactive.rect.size(),
                egui::Vec2::from(FFT_TOGGLE_BUTTON_SIZE)
            );
        });
    }

    #[test]
    fn cursor_overlays_are_confined_to_their_plot_rect() {
        let plot = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(210.0, 140.0));
        for anchor in [
            plot.left_top(),
            plot.right_top(),
            plot.left_bottom(),
            plot.right_bottom(),
            plot.center(),
        ] {
            let overlay = confined_overlay_rect(plot, anchor, egui::vec2(90.0, 50.0));
            assert!(plot.contains_rect(overlay));
        }

        let oversized = confined_overlay_rect(plot, plot.center(), egui::vec2(500.0, 300.0));
        assert_eq!(oversized, plot);
    }

    #[test]
    fn legend_rows_with_different_widths_share_the_plot_right_edge() {
        let plot = egui::Rect::from_min_max(egui::pos2(50.0, 20.0), egui::pos2(450.0, 300.0));
        let short = right_aligned_legend_rect(plot, 30.0, egui::vec2(80.0, 20.0));
        let long = right_aligned_legend_rect(plot, 55.0, egui::vec2(220.0, 20.0));

        assert_eq!(short.right(), plot.right() - 5.0);
        assert_eq!(long.right(), plot.right() - 5.0);
        assert!(short.left() > long.left());

        let oversized = right_aligned_legend_rect(plot, 80.0, egui::vec2(800.0, 20.0));
        assert_eq!(oversized.left(), plot.left() + 5.0);
        assert_eq!(oversized.right(), plot.right() - 5.0);
    }
}
