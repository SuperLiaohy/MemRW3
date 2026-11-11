use super::*;

use super::data::{compute_scroll_zoom, nearest_mag};

pub(super) fn render_fft_chart(ui: &mut Ui, state: &mut ChartPluginState) {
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

pub(super) fn confined_overlay_rect(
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

pub(super) fn zoom_mode_button(ui: &mut Ui, selected: bool, mode: FftScrollMode) -> egui::Response {
    ui.add_sized(
        ZOOM_MODE_BUTTON_SIZE,
        egui::Button::new(RichText::new(mode.label()).size(12.0))
            .selected(selected)
            .frame(true)
            .frame_when_inactive(true),
    )
}

pub(super) fn fft_toggle_button(ui: &mut Ui, enabled: bool) -> egui::Response {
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
