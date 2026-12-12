use super::*;

use super::data::{visible_history_bounds, x_mode_label, y_mode_label};
use super::fft_view::{fft_toggle_button, render_fft_chart, zoom_mode_segmented};
use super::td_view::render_chart;
use crate::ui::widgets::{
    TOOLBAR_BUTTON_HEIGHT, compact_button, modal_dismissed, popup_pill_button, relative_drag_value,
    stable_selectable_label, toolbar_divider,
};

const CHART_SPLITTER_HEIGHT: f32 = 5.0;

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
        super::super::line_dialog::color_pick(ui, "add_color_grid", out_color);
    });
}

#[derive(Default)]
pub(super) struct ChartPanelOutcome {
    pub open_tree: bool,
    pub clear_stream_buffers: bool,
    pub reset_timer: bool,
}

pub(super) fn chart_panel(
    ui: &mut Ui,
    state: &mut ChartPluginState,
    pool: &VariablePool,
    running: bool,
    timer_started: bool,
) -> ChartPanelOutcome {
    let mut outcome = ChartPanelOutcome::default();

    ui.vertical(|ui| {
        let dialog_is_open = state.show_line_dialog;

        ui.add_enabled_ui(!dialog_is_open, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);

                if compact_button(ui, tr!("清空", "Clear"))
                    .on_hover_text(tr!(
                        "清空 Chart 曲线历史及残留采集缓冲区（不影响 CSV 日志、Table 或寄存器）",
                        "Clear Chart curve history and pending acquisition stream buffers (does not affect CSV logging, Table, or SVD registers)"
                    ))
                    .clicked()
                {
                    state.clear_history_only();
                    outcome.clear_stream_buffers = true;
                }

                let can_reset_timer = timer_started && !state.is_logging();
                let reset_disabled_hint = if state.is_logging() {
                    tr!(
                        "CSV 日志记录期间不可重置计时器",
                        "Cannot reset the timer while CSV logging is active"
                    )
                } else {
                    tr!(
                        "计时器已归零，下次开始采集将从 0s 重新计时",
                        "Timer is already reset; the next start will begin at 0s"
                    )
                };
                let reset_hover_hint = if running {
                    tr!(
                        "立即将采集计时器归零并清空当前曲线重新计时",
                        "Immediately reset the acquisition timer to 0s and restart plotting"
                    )
                } else {
                    tr!(
                        "重置采集计时器，下次点击「开始」时从 0s 重新计时",
                        "Reset the acquisition timer so the next Start begins at 0s"
                    )
                };
                if ui
                    .add_enabled(
                        can_reset_timer,
                        egui::Button::new(RichText::new(tr!("计时归零", "Reset timer")).size(12.0))
                            .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                    )
                    .on_hover_text(reset_hover_hint)
                    .on_disabled_hover_text(reset_disabled_hint)
                    .clicked()
                {
                    outcome.reset_timer = true;
                }

                toolbar_divider(ui);

                if fft_toggle_button(ui, state.show_fft).clicked() {
                    state.show_fft = !state.show_fft;
                }

                toolbar_divider(ui);

                ui.label(
                    RichText::new(tr!("缩放", "Zoom"))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                );
                if zoom_mode_segmented(ui, &mut state.td_scroll_mode) {
                    state.td_plot_bounds = None;
                }

                toolbar_divider(ui);

                // X axis (label on the left!)
                ui.label(
                    RichText::new(tr!("X轴", "X"))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                );
                egui::ComboBox::from_id_salt("chart_x_axis")
                    .selected_text(x_mode_label(&state.x_mode))
                    .width(56.0)
                    .truncate()
                    .show_ui(ui, |ui| {
                        if stable_selectable_label(
                            ui,
                            state.x_mode == XAxisMode::Auto,
                            tr!("自动", "Auto"),
                        )
                        .clicked()
                        {
                            state.x_mode = XAxisMode::Auto;
                        }
                        if stable_selectable_label(
                            ui,
                            matches!(state.x_mode, XAxisMode::Fixed(_)),
                            tr!("固定", "Fixed"),
                        )
                        .clicked()
                        {
                            let xr = visible_history_bounds(&state.legends)
                                .map(|(x_min, x_max, _, _)| (x_max - x_min).max(6.0))
                                .unwrap_or(6.0);
                            let width = xr.max(6.0);
                            state.x_mode = XAxisMode::Fixed(width);
                            state.x_width_draft = format!("{width:.3}");
                        }
                    });
                if let XAxisMode::Fixed(w) = &mut state.x_mode {
                    let resp = ui.add_sized(
                        [58.0, TOOLBAR_BUTTON_HEIGHT],
                        egui::TextEdit::singleline(&mut state.x_width_draft).hint_text("s"),
                    );
                    if resp.changed()
                        && let Ok(v) = state.x_width_draft.trim().parse::<f64>()
                        && v.is_finite()
                        && v >= 0.001
                    {
                        *w = v;
                    }
                    if resp.lost_focus() {
                        state.x_width_draft = format!("{:.3}", *w);
                    }
                    ui.label(RichText::new("s").size(11.5).color(theme::muted_text(ui)));
                }

                // Y axis (label on the left!)
                ui.label(
                    RichText::new(tr!("Y轴", "Y"))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                );
                egui::ComboBox::from_id_salt("chart_y_axis")
                    .selected_text(y_mode_label(&state.y_mode))
                    .width(56.0)
                    .truncate()
                    .show_ui(ui, |ui| {
                        if stable_selectable_label(
                            ui,
                            state.y_mode == YAxisMode::Auto,
                            tr!("自动", "Auto"),
                        )
                        .clicked()
                        {
                            state.y_mode = YAxisMode::Auto;
                        }
                        if stable_selectable_label(
                            ui,
                            matches!(state.y_mode, YAxisMode::Fixed { .. }),
                            tr!("固定", "Fixed"),
                        )
                        .clicked()
                        {
                            let (lo, hi) = visible_history_bounds(&state.legends)
                                .map(|(_, _, y_min, y_max)| (y_min, y_max))
                                .unwrap_or((0.0, 0.0));
                            let range = (hi - lo).max(10.0);
                            let min = lo - range * 0.1;
                            let max = hi + range * 0.1;
                            state.y_mode = YAxisMode::Fixed { min, max };
                            state.y_min_draft = format!("{min:.2}");
                            state.y_max_draft = format!("{max:.2}");
                        }
                        if stable_selectable_label(
                            ui,
                            state.y_mode == YAxisMode::None,
                            tr!("无", "None"),
                        )
                        .clicked()
                        {
                            state.y_mode = YAxisMode::None;
                        }
                    });
                if let YAxisMode::Fixed { min, max } = &mut state.y_mode {
                    ui.label(RichText::new("[").size(11.5).color(theme::muted_text(ui)));
                    let min_resp = ui.add_sized(
                        [52.0, TOOLBAR_BUTTON_HEIGHT],
                        egui::TextEdit::singleline(&mut state.y_min_draft).hint_text("min"),
                    );
                    if min_resp.changed()
                        && let Ok(v) = state.y_min_draft.trim().parse::<f64>()
                        && v.is_finite()
                        && v < *max
                    {
                        *min = v;
                    }
                    if min_resp.lost_focus() {
                        state.y_min_draft = format!("{:.2}", *min);
                    }
                    ui.label(RichText::new("..").size(11.5).color(theme::muted_text(ui)));
                    let max_resp = ui.add_sized(
                        [52.0, TOOLBAR_BUTTON_HEIGHT],
                        egui::TextEdit::singleline(&mut state.y_max_draft).hint_text("max"),
                    );
                    if max_resp.changed()
                        && let Ok(v) = state.y_max_draft.trim().parse::<f64>()
                        && v.is_finite()
                        && v > *min
                    {
                        *max = v;
                    }
                    if max_resp.lost_focus() {
                        state.y_max_draft = format!("{:.2}", *max);
                    }
                    ui.label(RichText::new("]").size(11.5).color(theme::muted_text(ui)));
                }

                toolbar_divider(ui);

                // Display settings popup pill (global line width + point markers)
                let display_label = if state.show_sparse_points {
                    tr!(
                        "线宽 {:.1}px · ●",
                        "Line {:.1}px · ●",
                        state.line_width
                    )
                } else {
                    tr!("线宽 {:.1}px", "Line {:.1}px", state.line_width)
                };
                let display_popup_id =
                    ui.make_persistent_id(("chart_display_popup", ui.ctx().viewport_id()));
                popup_pill_button(
                    ui,
                    display_popup_id,
                    display_label,
                    state.show_sparse_points
                        || (state.line_width - DEFAULT_TD_LINE_WIDTH).abs() > 0.05,
                    tr!(
                        "显示设置：全局线宽与稀疏采样点标注",
                        "Display settings: global line width and sparse point markers"
                    ),
                    |ui| {
                        ui.set_min_width(230.0);
                        ui.strong(tr!("曲线显示设置", "Curve display settings"));
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label(tr!("全局线宽:", "Line width:"));
                            ui.add(
                                egui::Slider::new(
                                    &mut state.line_width,
                                    MIN_LINE_WIDTH..=MAX_LINE_WIDTH,
                                )
                                .step_by(0.1)
                                .suffix(" px"),
                            );
                            if ui
                                .small_button("↺")
                                .on_hover_text(tr!(
                                    "恢复默认线宽 (2.2 px)",
                                    "Reset default line width (2.2 px)"
                                ))
                                .clicked()
                            {
                                state.line_width = DEFAULT_TD_LINE_WIDTH;
                            }
                        });
                        ui.small(
                            RichText::new(tr!(
                                "可在图例中右键或点 ⚙ 为单条曲线单独覆盖线宽",
                                "Right-click or click ⚙ in the legend to override width per curve"
                            ))
                            .color(theme::muted_text(ui)),
                        );
                        ui.add_space(4.0);
                        ui.separator();
                        ui.checkbox(
                            &mut state.show_sparse_points,
                            tr!("稀疏采样点标注", "Show sparse point markers"),
                        )
                        .on_hover_text(tr!(
                            "当前 Plot 视图内的点数小于临界值时，在可见曲线上绘制采样点",
                            "Draw sampling points on visible lines when visible points are below the threshold."
                        ));
                        if state.show_sparse_points {
                            ui.horizontal(|ui| {
                                ui.label(tr!("临界点数:", "Threshold:"));
                                ui.add(
                                    egui::DragValue::new(&mut state.sparse_point_threshold)
                                        .range(
                                            MIN_POINT_MARKER_THRESHOLD
                                                ..=MAX_POINT_MARKER_THRESHOLD,
                                        )
                                        .suffix(tr!(" 点", " pts")),
                                );
                            });
                        }
                    },
                );

                // CSV Log popup pill
                let csv_label = if let Some(p) = state.displayed_log_path() {
                    let fname = p.file_name().unwrap_or_default().to_string_lossy();
                    let short = if fname.chars().count() > 14 {
                        let prefix: String = fname.chars().take(13).collect();
                        format!("{prefix}…")
                    } else {
                        fname.into_owned()
                    };
                    if state.is_logging() {
                        format!("● {short}")
                    } else {
                        format!("📄 {short}")
                    }
                } else {
                    tr!("📄 CSV", "📄 CSV").to_owned()
                };
                let csv_popup_id =
                    ui.make_persistent_id(("chart_csv_popup", ui.ctx().viewport_id()));
                popup_pill_button(
                    ui,
                    csv_popup_id,
                    csv_label,
                    state.log_file.is_some(),
                    tr!(
                        "CSV 数据录制设置（采集开始时自动写入）",
                        "CSV logging settings (writes automatically during acquisition)"
                    ),
                    |ui| {
                        ui.set_min_width(240.0);
                        ui.strong(tr!("CSV 日志录制", "CSV Logging"));
                        ui.separator();
                        if let Some(path) = state.displayed_log_path() {
                            ui.label(
                                RichText::new(path.display().to_string())
                                    .size(11.0)
                                    .monospace()
                                    .color(theme::muted_text(ui)),
                            );
                        } else {
                            ui.label(
                                RichText::new(tr!("未选择输出文件（不记录）", "No file selected"))
                                    .size(11.5)
                                    .color(theme::muted_text(ui)),
                            );
                        }
                        if state.is_logging() {
                            ui.colored_label(
                                theme::palette(ui).success,
                                tr!("● 正在写入 CSV…", "● Recording to CSV…"),
                            );
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(!state.is_logging(), |ui| {
                                if compact_button(ui, tr!("选择文件...", "Choose file...")).clicked()
                                {
                                    if let Some(p) = crate::ui::file_dialog()
                                        .add_filter("CSV", &["csv"])
                                        .set_file_name("data.csv")
                                        .save_file()
                                    {
                                        state.log_file = Some(p);
                                    }
                                }
                                if state.log_file.is_some()
                                    && compact_button(ui, tr!("清除", "Clear")).clicked()
                                {
                                    state.log_file = None;
                                }
                            });
                        });
                    },
                );
            });
            ui.add_space(3.0);

            if state.legends.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(48.0);
                    ui.label(
                        RichText::new(tr!("暂无监控变量", "No variables monitored yet."))
                            .size(13.0)
                            .color(theme::muted_text(ui)),
                    );
                    ui.add_space(6.0);
                    ui.add_enabled_ui(!state.is_logging(), |ui| {
                        if ui
                            .button(tr!("📋 打开变量树添加曲线", "📋 Open variable tree"))
                            .clicked()
                        {
                            outcome.open_tree = true;
                        }
                    });
                });
            } else if state.show_fft {
                let total_h = ui.available_height().max(180.0);
                let total_w = ui.available_width().max(1.0);
                let content_h = (total_h - CHART_SPLITTER_HEIGHT).max(160.0);
                let ratio = state.td_split_ratio.clamp(0.25, 0.80);
                let td_h = (content_h * ratio).clamp(100.0, (content_h - 80.0).max(100.0));
                let fft_h = (content_h - td_h).max(80.0);

                let (td_rect, _) =
                    ui.allocate_exact_size(egui::vec2(total_w, td_h), egui::Sense::hover());
                let mut td_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(td_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                td_ui.set_clip_rect(td_rect);
                render_chart(&mut td_ui, state);

                // Draggable horizontal splitter between TD and FFT charts (relative position)
                let (splitter_rect, _) = ui.allocate_exact_size(
                    egui::vec2(total_w, CHART_SPLITTER_HEIGHT),
                    egui::Sense::hover(),
                );
                let splitter_id =
                    ui.make_persistent_id(("chart_td_fft_splitter", ui.ctx().viewport_id()));
                let splitter_resp = ui
                    .interact(
                        splitter_rect.expand2(egui::vec2(0.0, 2.0)),
                        splitter_id,
                        egui::Sense::drag(),
                    )
                    .on_hover_cursor(egui::CursorIcon::ResizeVertical);
                if content_h > 1.0 {
                    let min_ratio = (100.0 / content_h).clamp(0.25, 0.80);
                    let max_ratio = (1.0 - 80.0 / content_h).clamp(min_ratio, 0.80);
                    let effective_ratio = (td_h / content_h).clamp(min_ratio, max_ratio);
                    if let Some(target_ratio) = relative_drag_value(
                        ui,
                        splitter_id,
                        &splitter_resp,
                        |pos| pos.y,
                        effective_ratio,
                        1.0 / content_h,
                    ) {
                        state.td_split_ratio = target_ratio.clamp(min_ratio, max_ratio);
                    }
                }
                let colors = theme::palette(ui);
                let splitter_color = if splitter_resp.dragged() || splitter_resp.hovered() {
                    colors.accent
                } else {
                    colors.border
                };
                ui.painter().line_segment(
                    [
                        egui::pos2(splitter_rect.left(), splitter_rect.center().y),
                        egui::pos2(splitter_rect.right(), splitter_rect.center().y),
                    ],
                    egui::Stroke::new(
                        if splitter_resp.dragged() || splitter_resp.hovered() {
                            2.0_f32
                        } else {
                            1.0_f32
                        },
                        splitter_color,
                    ),
                );

                let (fft_rect, _) =
                    ui.allocate_exact_size(egui::vec2(total_w, fft_h), egui::Sense::hover());
                let mut fft_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(fft_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                fft_ui.set_clip_rect(fft_rect);
                render_fft_chart(&mut fft_ui, state);
            } else {
                render_chart(ui, state);
            }
        });

        if ui.is_enabled() && state.show_line_dialog {
            if let Some(edit_id) = state.editing_legend
                && let Some(legend) = state.legend_by_id(edit_id)
            {
                let ext_info = pool
                    .get(legend.variable_id)
                    .map(|v| (v.name.clone(), v.address, v.ext_type, v.size));
                let win_title = legend.curve_name.clone();
                let mut action: Option<super::super::line_dialog::DialogAction> = None;
                let modal_resp =
                    egui::Modal::new(egui::Id::new("line_dialog_modal")).show(ui.ctx(), |ui| {
                        ui.set_width(340.0);
                        egui::Frame::NONE
                            .inner_margin(egui::Margin {
                                left: 16,
                                right: 16,
                                top: 12,
                                bottom: 12,
                            })
                            .show(ui, |ui| {
                                ui.heading(tr!(
                                    "曲线属性 - {}",
                                    "Curve properties - {}",
                                    win_title
                                ));
                                ui.separator();
                                let (ext_name, ext_addr, ext_type, ext_size) =
                                    ext_info.unwrap_or((String::new(), 0, ScalarType::U32, 0));
                                let logging_active = state.is_logging();
                                action = super::super::line_dialog::line_dialog_ui(
                                    ui,
                                    &mut state.edit_curve_name,
                                    &mut state.edit_color,
                                    &mut state.edit_line_width,
                                    state.line_width,
                                    &mut state.edit_buffer_size,
                                    &mut state.edit_visible,
                                    &ext_name,
                                    ext_addr,
                                    &ext_type,
                                    ext_size,
                                    running,
                                    logging_active,
                                );
                            });
                    });
                if action.is_none() && modal_dismissed(ui.ctx(), &modal_resp.backdrop_response) {
                    action = Some(super::super::line_dialog::DialogAction::Cancel);
                }
                if let Some(act) = action {
                    match act {
                        super::super::line_dialog::DialogAction::Delete => {
                            if !state.is_logging() {
                                state.remove_legend_by_id(edit_id);
                            }
                        }
                        super::super::line_dialog::DialogAction::Cancel => {}
                        super::super::line_dialog::DialogAction::Confirm => {
                            let logging_active = state.is_logging();
                            let new_name = std::mem::take(&mut state.edit_curve_name);
                            let new_color = state.edit_color;
                            let new_line_width = state.edit_line_width;
                            let new_visible = state.edit_visible;
                            let new_buffer_size = state.edit_buffer_size;
                            if let Some(legend) = state.legend_by_id_mut(edit_id) {
                                if !logging_active && !new_name.is_empty() {
                                    legend.curve_name = new_name;
                                }
                                legend.color = new_color;
                                legend.line_width = new_line_width;
                                legend.visible = new_visible;
                                if legend.buffer_size != new_buffer_size {
                                    legend.resize_buffer(new_buffer_size);
                                }
                            }
                        }
                    }
                    state.show_line_dialog = false;
                }
            } else {
                state.editing_legend = None;
                state.show_line_dialog = false;
            }
        }
    });
    outcome
}
