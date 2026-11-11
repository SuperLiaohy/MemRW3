use super::*;

use super::data::{
    compute_td_scroll_zoom, find_point_at, fmt_time, sparse_visible_points, visible_history_bounds,
    y_axis_fmt,
};
use super::fft_view::confined_overlay_rect;

pub(super) fn render_chart(ui: &mut Ui, state: &mut ChartPluginState) {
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

pub(super) fn legend_overlay(ui: &mut Ui, state: &mut ChartPluginState, plot_rect: egui::Rect) {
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

pub(super) fn right_aligned_legend_rect(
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
