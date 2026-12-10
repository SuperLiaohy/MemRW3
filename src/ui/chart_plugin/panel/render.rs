use super::*;

use super::data::{visible_history_bounds, x_mode_label, y_mode_label};
use super::fft_view::{fft_toggle_button, render_fft_chart, zoom_mode_button};
use super::td_view::render_chart;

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

pub(super) fn color_pick(ui: &mut Ui, current: &mut Color32) {
    ui.vertical(|ui| {
        ui.color_edit_button_srgba(current);
        let colors = super::super::legend::preset_colors();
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
                egui::ComboBox::new("chart_x_axis", tr!("X轴", "X axis"))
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
                egui::ComboBox::new("chart_y_axis", tr!("Y轴", "Y axis"))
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
                let mut action: Option<super::super::line_dialog::DialogAction> = None;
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
                            action = super::super::line_dialog::line_dialog_ui(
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
                        super::super::line_dialog::DialogAction::Delete => {
                            state.remove_legend(edit_idx);
                        }
                        super::super::line_dialog::DialogAction::Cancel => {}
                        super::super::line_dialog::DialogAction::Confirm => {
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
