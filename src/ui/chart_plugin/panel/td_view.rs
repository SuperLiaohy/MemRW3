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

    let legend_metrics_id =
        ui.make_persistent_id(("chart_legend_overlay_metrics", ui.ctx().viewport_id()));
    let prev_legend_rect = if state.legends.is_empty() {
        None
    } else {
        ui.data(|d| d.get_temp::<Option<LegendOverlayMetrics>>(legend_metrics_id))
            .flatten()
            .map(|metrics| metrics.outer_rect)
    };
    let pointer_pos = ui.ctx().input(|i| i.pointer.hover_pos());
    let pointer_over_legend =
        pointer_pos.is_some_and(|p| prev_legend_rect.is_some_and(|rect| rect.contains(p)));
    let td_hovered = ui.is_enabled()
        && !pointer_over_legend
        && pointer_pos.is_some_and(|p| plot_rect.contains(p));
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
            for legend in &state.legends {
                if !legend.visible || legend.data_history.len() < 2 {
                    continue;
                }
                let (first, second) = legend.data_history.as_slices();
                plot_ui.line(
                    Line::new(legend.curve_name.clone(), PlotPoints::Borrowed(first))
                        .id(egui::Id::new(("chart_line", legend.id, 0)))
                        .color(legend.color)
                        .width(1.5_f32),
                );
                if let Some(bridge) = legend.plot_bridge.as_ref() {
                    plot_ui.line(
                        Line::new(legend.curve_name.clone(), PlotPoints::Borrowed(bridge))
                            .id(egui::Id::new(("chart_line", legend.id, 1)))
                            .color(legend.color)
                            .width(1.5_f32),
                    );
                }
                if !second.is_empty() {
                    plot_ui.line(
                        Line::new(legend.curve_name.clone(), PlotPoints::Borrowed(second))
                            .id(egui::Id::new(("chart_line", legend.id, 2)))
                            .color(legend.color)
                            .width(1.5_f32),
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
                        .width(1.0_f32),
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
                for legend in &state.legends {
                    if let Some(points) =
                        sparse_visible_points(legend, visible_bounds, state.sparse_point_threshold)
                    {
                        plot_ui.points(
                            Points::new(
                                format!("{} visible points", legend.curve_name),
                                PlotPoints::Owned(points),
                            )
                            .id(egui::Id::new(("chart_visible_points", legend.id)))
                            .color(legend.color)
                            .radius(3.0_f32)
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
        let painter = ui.painter().with_clip_rect(plot_frame);
        let mut max_w = 0.0_f32;
        let mut total_h = 0.0_f32;
        let mut galleys = Vec::with_capacity(cursor_data.len());
        for (name, dt, dv, color) in cursor_data {
            let line = format_td_cursor_line(name, *dt, *dv);
            let galley = painter.layout_no_wrap(line, font_id.clone(), *color);
            max_w = max_w.max(galley.size().x);
            total_h += galley.size().y + 1.0;
            galleys.push((galley, *color));
        }
        let w = max_w + 8.0;
        let h = total_h + 4.0;
        let r = confined_overlay_rect(plot_frame, egui::pos2(*sx, *sy), egui::vec2(w, h));
        painter.rect_filled(
            r,
            egui::CornerRadius::same(3),
            theme::palette(ui).tooltip_bg,
        );
        let mut ty = r.top() + 2.0;
        for (galley, color) in galleys {
            let gh = galley.size().y;
            painter.galley(egui::pos2(r.left() + 4.0, ty), galley, color);
            ty += gh + 1.0;
        }
    }

    let legend_metrics = legend_overlay(ui, state, plot_frame);
    ui.data_mut(|d| {
        d.insert_temp(legend_metrics_id, legend_metrics);
    });
}

pub(super) fn format_td_cursor_line(name: &str, dt: f64, dv: f64) -> String {
    format!("{name}: {dv:.3} @ {}", fmt_time(dt))
}

pub(super) const LEGEND_OVERLAY_MARGIN: f32 = 8.0;
pub(super) const LEGEND_OVERLAY_WIDTH: f32 = 180.0;
pub(super) const LEGEND_OVERLAY_PADDING_X: f32 = 6.0;
pub(super) const LEGEND_OVERLAY_PADDING_Y: f32 = 6.0;
pub(super) const LEGEND_ROW_HEIGHT: f32 = 20.0;
pub(super) const LEGEND_ROW_GAP: f32 = 2.0;
pub(super) const LEGEND_MAX_VISIBLE_ROWS: usize = 7;
pub(super) const LEGEND_OVERLAY_MAX_HEIGHT: f32 = LEGEND_MAX_VISIBLE_ROWS as f32
    * LEGEND_ROW_HEIGHT
    + (LEGEND_MAX_VISIBLE_ROWS - 1) as f32 * LEGEND_ROW_GAP
    + LEGEND_OVERLAY_PADDING_Y * 2.0;

const LEGEND_ROW_PADDING_X: f32 = 4.0;
const LEGEND_SWATCH_WIDTH: f32 = 8.0;
const LEGEND_SWATCH_GAP: f32 = 6.0;
const LEGEND_SCROLLBAR_WIDTH: f32 = 6.0;
const LEGEND_SCROLLBAR_INNER_MARGIN: f32 = 3.0;
const LEGEND_MIN_INNER_WIDTH: f32 = LEGEND_SWATCH_WIDTH
    + LEGEND_ROW_PADDING_X * 2.0
    + LEGEND_SCROLLBAR_WIDTH
    + LEGEND_SCROLLBAR_INNER_MARGIN;
const LEGEND_FONT_SIZE: f32 = 11.0;
const LEGEND_OVERLAY_BG_ALPHA: f32 = 0.45;
const LEGEND_OVERLAY_BORDER_ALPHA: f32 = 0.65;
const LEGEND_ROW_HOVER_ALPHA: f32 = 0.45;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LegendOverlayLayout {
    pub outer_rect: egui::Rect,
    pub inner_rect: egui::Rect,
    #[cfg(test)]
    pub content_height: f32,
    pub scrollable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LegendOverlayMetrics {
    pub outer_rect: egui::Rect,
    #[cfg(test)]
    pub inner_rect: egui::Rect,
    #[cfg(test)]
    pub row_width: f32,
    #[cfg(test)]
    pub content_size: egui::Vec2,
    #[cfg(test)]
    pub scroll_offset_y: f32,
}

pub(super) fn legend_content_height(legend_count: usize) -> f32 {
    if legend_count == 0 {
        0.0
    } else {
        legend_count as f32 * LEGEND_ROW_HEIGHT + (legend_count - 1) as f32 * LEGEND_ROW_GAP
    }
}

pub(super) fn legend_overlay_layout(
    plot_rect: egui::Rect,
    legend_count: usize,
) -> Option<LegendOverlayLayout> {
    if legend_count == 0 {
        return None;
    }

    let available_width = (plot_rect.width() - LEGEND_OVERLAY_MARGIN * 2.0).max(0.0);
    let available_height = (plot_rect.height() - LEGEND_OVERLAY_MARGIN * 2.0).max(0.0);
    let width = LEGEND_OVERLAY_WIDTH.min(available_width);
    let max_height = LEGEND_OVERLAY_MAX_HEIGHT.min(available_height);
    if width < LEGEND_OVERLAY_PADDING_X * 2.0 + LEGEND_MIN_INNER_WIDTH
        || max_height <= LEGEND_OVERLAY_PADDING_Y * 2.0
    {
        return None;
    }

    let content_height = legend_content_height(legend_count);
    let desired_height = content_height + LEGEND_OVERLAY_PADDING_Y * 2.0;
    let height = desired_height.min(max_height);
    let scrollable = desired_height > max_height;

    let right = plot_rect.right() - LEGEND_OVERLAY_MARGIN;
    let top = plot_rect.top() + LEGEND_OVERLAY_MARGIN;
    let outer_rect =
        egui::Rect::from_min_size(egui::pos2(right - width, top), egui::vec2(width, height));
    let inner_rect = outer_rect.shrink2(egui::vec2(
        LEGEND_OVERLAY_PADDING_X,
        LEGEND_OVERLAY_PADDING_Y,
    ));

    Some(LegendOverlayLayout {
        outer_rect,
        inner_rect,
        #[cfg(test)]
        content_height,
        scrollable,
    })
}

pub(super) fn layout_truncated_legend_name(
    painter: &egui::Painter,
    name: &str,
    max_width: f32,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        name.to_owned(),
        egui::TextFormat::simple(egui::FontId::proportional(LEGEND_FONT_SIZE), color),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

pub(super) fn legend_overlay_colors(ui: &Ui) -> (Color32, Color32, Color32) {
    let colors = theme::palette(ui);
    let bg_base = if ui.visuals().dark_mode {
        colors.panel_bg
    } else {
        colors.surface_bg
    };
    (
        bg_base.gamma_multiply(LEGEND_OVERLAY_BG_ALPHA),
        colors
            .border_strong
            .gamma_multiply(LEGEND_OVERLAY_BORDER_ALPHA),
        colors.border.gamma_multiply(LEGEND_ROW_HOVER_ALPHA),
    )
}

pub(super) fn legend_overlay(
    ui: &mut Ui,
    state: &mut ChartPluginState,
    plot_rect: egui::Rect,
) -> Option<LegendOverlayMetrics> {
    let layout = legend_overlay_layout(plot_rect, state.legends.len())?;
    let colors = theme::palette(ui);
    let (overlay_bg, overlay_border, row_hover_bg) = legend_overlay_colors(ui);

    let overlay_clip = layout.outer_rect.intersect(ui.clip_rect());
    ui.painter().with_clip_rect(overlay_clip).rect(
        layout.outer_rect,
        egui::CornerRadius::same(6),
        overlay_bg,
        egui::Stroke::new(1.0_f32, overlay_border),
        egui::StrokeKind::Inside,
    );

    // Absorb pointer interactions over the legend window so clicks/drags do not
    // leak through to the plot underneath.
    let _bg_resp = ui.interact(
        layout.outer_rect,
        ui.make_persistent_id(("chart_legend_overlay_bg", ui.ctx().viewport_id())),
        egui::Sense::click_and_drag(),
    );

    let mut toggle: Option<LegendId> = None;
    let mut edit: Option<LegendId> = None;

    let mut content_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("chart_legend_overlay_content", ui.ctx().viewport_id()))
            .max_rect(layout.inner_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    content_ui.set_clip_rect(layout.inner_rect.intersect(ui.clip_rect()));
    content_ui.spacing_mut().item_spacing = egui::vec2(0.0, LEGEND_ROW_GAP);
    {
        let scroll_style = &mut content_ui.spacing_mut().scroll;
        scroll_style.floating = false;
        scroll_style.bar_width = LEGEND_SCROLLBAR_WIDTH;
        scroll_style.bar_inner_margin = LEGEND_SCROLLBAR_INNER_MARGIN;
        scroll_style.bar_outer_margin = 0.0;
    }

    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt(("chart_legend_scroll", ui.ctx().viewport_id()))
        .max_width(layout.inner_rect.width())
        .min_scrolled_height(0.0)
        .max_height(layout.inner_rect.height())
        .auto_shrink([false, false])
        .scroll_source(if layout.scrollable {
            egui::scroll_area::ScrollSource {
                scroll_bar: true,
                drag: false,
                mouse_wheel: true,
            }
        } else {
            egui::scroll_area::ScrollSource::NONE
        })
        .scroll_bar_visibility(if layout.scrollable {
            egui::scroll_area::ScrollBarVisibility::AlwaysVisible
        } else {
            egui::scroll_area::ScrollBarVisibility::AlwaysHidden
        });
    if !layout.scrollable {
        scroll_area = scroll_area.vertical_scroll_offset(0.0);
    }

    #[cfg_attr(not(test), allow(unused_assignments, unused_variables))]
    let mut row_width = layout.inner_rect.width();
    #[cfg_attr(not(test), allow(unused_variables))]
    let scroll_output = scroll_area.show(&mut content_ui, |ui| {
        row_width = ui.available_width().max(0.0);
        for legend in &state.legends {
            let (_, row_rect) = ui.allocate_space(egui::vec2(row_width, LEGEND_ROW_HEIGHT));
            if !ui.is_rect_visible(row_rect) {
                continue;
            }

            let resp = ui
                .interact(
                    row_rect,
                    ui.make_persistent_id(("chart_legend_row", legend.id)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);

            if resp.clicked() {
                toggle = Some(legend.id);
            }
            if resp.secondary_clicked() {
                edit = Some(legend.id);
            }

            if resp.hovered() {
                ui.painter()
                    .rect_filled(row_rect, egui::CornerRadius::same(4), row_hover_bg);
            }

            let op = if legend.visible { 1.0 } else { 0.35 };
            let text_color = if legend.visible {
                colors.text
            } else {
                colors.text_muted
            };

            let swatch_rect = egui::Rect::from_min_size(
                egui::pos2(row_rect.left() + LEGEND_ROW_PADDING_X, row_rect.top() + 3.0),
                egui::vec2(LEGEND_SWATCH_WIDTH, (LEGEND_ROW_HEIGHT - 6.0).max(0.0)),
            );
            ui.painter().rect_filled(
                swatch_rect,
                egui::CornerRadius::same(2),
                legend.color.linear_multiply(op),
            );

            let text_left = swatch_rect.right() + LEGEND_SWATCH_GAP;
            let text_right = (row_rect.right() - LEGEND_ROW_PADDING_X).max(text_left);
            let text_max_width = (text_right - text_left).max(0.0);
            if text_max_width > 0.0 {
                let galley = layout_truncated_legend_name(
                    ui.painter(),
                    &legend.curve_name,
                    text_max_width,
                    text_color,
                );
                let elided = galley.elided;
                let text_pos = egui::pos2(text_left, row_rect.center().y - galley.size().y * 0.5);
                let text_clip = egui::Rect::from_min_max(
                    egui::pos2(text_left, row_rect.top()),
                    egui::pos2(text_right, row_rect.bottom()),
                )
                .intersect(ui.clip_rect());
                ui.painter()
                    .with_clip_rect(text_clip)
                    .galley(text_pos, galley, text_color);

                if elided {
                    resp.on_hover_text(&legend.curve_name);
                }
            }
        }
    });

    if let Some(id) = toggle
        && let Some(legend) = state.legend_by_id_mut(id)
    {
        legend.visible = !legend.visible;
    }
    if let Some(id) = edit
        && let Some((curve_name, color, buffer_size, visible)) =
            state.legend_by_id(id).map(|legend| {
                (
                    legend.curve_name.clone(),
                    legend.color,
                    legend.buffer_size,
                    legend.visible,
                )
            })
    {
        state.editing_legend = Some(id);
        state.show_line_dialog = true;
        state.edit_curve_name = curve_name;
        state.edit_color = color;
        state.edit_buffer_size = buffer_size;
        state.edit_visible = visible;
    }

    Some(LegendOverlayMetrics {
        outer_rect: layout.outer_rect,
        #[cfg(test)]
        inner_rect: layout.inner_rect,
        #[cfg(test)]
        row_width,
        #[cfg(test)]
        content_size: scroll_output.content_size,
        #[cfg(test)]
        scroll_offset_y: scroll_output.state.offset.y,
    })
}
