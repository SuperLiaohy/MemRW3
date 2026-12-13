use std::collections::HashMap;

use eframe::egui;

use crate::model::{SamplingRequest, ScalarType, VariablePool, VariableSpec};
use crate::ui::plugin::{Config, Lifecycle, ToastLevel};

use super::super::legend::{ChartLegend, DEFAULT_FFT_LINE_WIDTH, DEFAULT_TD_LINE_WIDTH, LegendId};
use super::data::{
    csv_escape, sparse_visible_points, update_chart_data, visible_history_bounds, write_log_frame,
    y_axis_decimals, y_axis_fmt,
};
use super::fft_view::{confined_overlay_rect, fft_toggle_button, zoom_mode_button};
use super::td_view::{
    LEGEND_COLLAPSED_HEIGHT, LEGEND_HEADER_GAP, LEGEND_HEADER_HEIGHT, LEGEND_MAX_VISIBLE_ROWS,
    LEGEND_OVERLAY_MARGIN, LEGEND_OVERLAY_MAX_HEIGHT, LEGEND_OVERLAY_PADDING_Y,
    LEGEND_OVERLAY_WIDTH, LEGEND_ROW_GAP, LEGEND_ROW_HEIGHT, LegendOverlayMetrics,
    format_td_cursor_line, layout_truncated_legend_name, legend_overlay, legend_overlay_colors,
    legend_overlay_layout, render_chart,
};
use super::{ChartPluginState, FFT_TOGGLE_BUTTON_SIZE, FftScrollMode, ZOOM_MODE_BUTTON_SIZE};

fn stream_binding(pool: &mut VariablePool, id: usize) -> crate::model::BindingId {
    pool.bind(id, true, SamplingRequest::FULL_SPEED_STREAM)
        .unwrap()
}

fn add_u8(pool: &mut VariablePool, name: &str, address: u64) -> usize {
    pool.add(&VariableSpec {
        name: name.to_owned(),
        address,
        scalar_type: ScalarType::U8,
        size: 1,
    })
}

#[test]
fn log_writer_merges_fifo_batches_without_timestamp_scratch() {
    let mut pool = VariablePool::default();
    let first_id = add_u8(&mut pool, "first", 0x1000);
    let second_id = add_u8(&mut pool, "second", 0x1001);
    let legends = vec![
        ChartLegend::fixture(LegendId(1), first_id, "first".to_owned()),
        ChartLegend::fixture(LegendId(2), second_id, "second".to_owned()),
    ];
    let mut frame_data = HashMap::new();
    frame_data.insert(first_id, vec![(1.0, [1; 8]), (2.0, [2; 8])]);
    frame_data.insert(second_id, vec![(1.0, [10; 8]), (3.0, [30; 8])]);

    let mut output = Vec::new();
    let mut positions = Vec::new();
    let wrote_any =
        write_log_frame(&mut output, &mut positions, &legends, &pool, &frame_data).unwrap();
    assert!(wrote_any);

    assert_eq!(
        String::from_utf8(output).unwrap(),
        "1.000000,1.000000,10.000000\n\
             2.000000,2.000000,\n\
             3.000000,,30.000000\n"
    );
}

#[test]
fn hidden_curves_do_not_affect_view_bounds() {
    let mut visible = ChartLegend::fixture(LegendId(1), 0, "visible".to_owned());
    visible.push_prepared(1.0, -2.0);
    visible.push_prepared(3.0, 4.0);

    let mut hidden = ChartLegend::fixture(LegendId(2), 1, "hidden".to_owned());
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
    let mut legend = ChartLegend::fixture(LegendId(1), 0, "visible".to_owned());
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
    // Reversed or NaN bounds must return None instead of panicking on slice indexing.
    assert!(sparse_visible_points(&legend, [7.0, 2.0, 3.0, 6.0], 20).is_none());
    assert!(sparse_visible_points(&legend, [f64::NAN, 7.0, 3.0, 6.0], 20).is_none());

    legend.visible = false;
    assert!(sparse_visible_points(&legend, [0.0, 9.0, 0.0, 9.0], 20).is_none());
}

#[test]
fn chart_config_v2_roundtrips_pool_indices_and_rejects_legacy_array() {
    let mut pool = VariablePool::default();
    let dropped_id = add_u8(&mut pool, "dropped", 0x1000);
    let kept_id = add_u8(&mut pool, "kept", 0x1004);
    pool.remove(dropped_id);

    let mut state = ChartPluginState {
        show_sparse_points: true,
        sparse_point_threshold: 17,
        ..Default::default()
    };
    state.add_legend(
        kept_id,
        stream_binding(&mut pool, kept_id),
        "Kept".into(),
        egui::Color32::GREEN,
    );
    let payload = state.save_config(&pool);

    let mut restored_pool = VariablePool::default();
    add_u8(&mut restored_pool, "kept", 0x1004);
    let mut restored = ChartPluginState::default();
    restored.load_config(&payload, &mut restored_pool).unwrap();
    assert!(restored.show_sparse_points);
    assert_eq!(restored.sparse_point_threshold, 17);
    assert_eq!(restored.legends.len(), 1);
    assert_eq!(restored.legends[0].curve_name, "Kept");
    assert_eq!(restored.legends[0].variable_id, 0);

    // Legacy array format and zero buffer_size are rejected cleanly.
    assert!(
        restored
            .load_config(&serde_json::json!([]), &mut restored_pool)
            .is_err()
    );
    assert!(
        restored
            .load_config(
                &serde_json::json!({
                    "legends": [{
                        "pool_index": 0,
                        "curve_name": "zero",
                        "color": [255, 255, 255, 255],
                        "visible": true,
                        "buffer_size": 0
                    }]
                }),
                &mut restored_pool
            )
            .is_err()
    );
}

#[test]
fn ingests_samples_without_rendering_the_chart() {
    let mut pool = VariablePool::default();
    let variable_id = add_u8(&mut pool, "value", 0x2000_0000);
    let mut state = ChartPluginState::default();
    state.add_legend(
        variable_id,
        stream_binding(&mut pool, variable_id),
        "value".to_owned(),
        egui::Color32::WHITE,
    );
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
    assert!(state.was_requested);

    update_chart_data(&mut state, &pool, &frame_data, false, true);
    assert!(state.was_requested);

    update_chart_data(&mut state, &pool, &frame_data, false, false);
    assert!(!state.was_requested);
}

#[test]
fn resetting_data_starts_with_an_empty_time_epoch() {
    let mut pool = VariablePool::default();
    let variable_id = add_u8(&mut pool, "value", 0x2000_0000);
    let mut state = ChartPluginState::default();
    state.add_legend(
        variable_id,
        stream_binding(&mut pool, variable_id),
        "value".to_owned(),
        egui::Color32::WHITE,
    );
    state.legends[0].push_prepared(10.0, 1.0);
    state.was_requested = true;

    state.reset_data();

    assert!(state.legends[0].data_history.is_empty());
    assert!(!state.was_requested);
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
fn legend_overlay_grows_with_lines_up_to_max_height_then_scrolls() {
    let plot = egui::Rect::from_min_max(egui::pos2(50.0, 20.0), egui::pos2(550.0, 420.0));
    assert!(legend_overlay_layout(plot, 0).is_none());

    let one = legend_overlay_layout(plot, 1).unwrap();
    assert_eq!(one.outer_rect.width(), LEGEND_OVERLAY_WIDTH);
    assert_eq!(one.outer_rect.right(), plot.right() - LEGEND_OVERLAY_MARGIN);
    assert_eq!(one.outer_rect.top(), plot.top() + LEGEND_OVERLAY_MARGIN);
    assert_eq!(
        one.outer_rect.height(),
        LEGEND_HEADER_HEIGHT
            + LEGEND_HEADER_GAP
            + LEGEND_ROW_HEIGHT
            + LEGEND_OVERLAY_PADDING_Y * 2.0
    );
    assert!(!one.scrollable);

    let two = legend_overlay_layout(plot, 2).unwrap();
    assert_eq!(two.outer_rect.width(), LEGEND_OVERLAY_WIDTH);
    assert_eq!(
        two.outer_rect.height() - one.outer_rect.height(),
        LEGEND_ROW_HEIGHT + LEGEND_ROW_GAP
    );
    assert!(!two.scrollable);

    let at_cap = legend_overlay_layout(plot, LEGEND_MAX_VISIBLE_ROWS).unwrap();
    assert_eq!(at_cap.outer_rect.width(), LEGEND_OVERLAY_WIDTH);
    assert_eq!(at_cap.outer_rect.height(), LEGEND_OVERLAY_MAX_HEIGHT);
    assert!(!at_cap.scrollable);

    let overflowing = legend_overlay_layout(plot, LEGEND_MAX_VISIBLE_ROWS + 3).unwrap();
    assert_eq!(overflowing.outer_rect.width(), LEGEND_OVERLAY_WIDTH);
    assert_eq!(overflowing.outer_rect.height(), LEGEND_OVERLAY_MAX_HEIGHT);
    assert!(overflowing.scrollable);
    assert!(overflowing.content_height > overflowing.inner_rect.height());
}

#[test]
fn legend_overlay_clamps_to_small_plot_rect() {
    let small_plot = egui::Rect::from_min_max(egui::pos2(20.0, 10.0), egui::pos2(140.0, 100.0));
    let layout = legend_overlay_layout(small_plot, 5).unwrap();

    assert!(small_plot.contains_rect(layout.outer_rect));
    assert_eq!(
        layout.outer_rect.left(),
        small_plot.left() + LEGEND_OVERLAY_MARGIN
    );
    assert_eq!(
        layout.outer_rect.right(),
        small_plot.right() - LEGEND_OVERLAY_MARGIN
    );
    assert_eq!(
        layout.outer_rect.top(),
        small_plot.top() + LEGEND_OVERLAY_MARGIN
    );
    assert_eq!(
        layout.outer_rect.bottom(),
        small_plot.bottom() - LEGEND_OVERLAY_MARGIN
    );
    assert!(layout.scrollable);

    let tiny_plot = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(12.0, 12.0));
    assert!(legend_overlay_layout(tiny_plot, 2).is_none());
}

#[test]
fn long_legend_names_truncate_on_the_right_with_ellipsis() {
    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        let max_width = 96.0;
        let short = layout_truncated_legend_name(
            ui.painter(),
            "speed_rpm",
            max_width,
            egui::Color32::WHITE,
        );
        assert!(!short.elided);
        assert_eq!(short.rows.len(), 1);
        assert_eq!(short.rows[0].text(), "speed_rpm");

        let long_ident = layout_truncated_legend_name(
            ui.painter(),
            "motor_controller_field_oriented_control_iq_reference",
            max_width,
            egui::Color32::WHITE,
        );
        assert!(long_ident.elided);
        assert_eq!(long_ident.rows.len(), 1);
        assert!(long_ident.rows[0].text().starts_with("motor"));
        assert!(long_ident.rows[0].text().ends_with('…'));
        assert!(long_ident.rect.width() <= max_width + 0.5);

        let long_spaced = layout_truncated_legend_name(
            ui.painter(),
            "motor speed controller reference output value",
            max_width,
            egui::Color32::WHITE,
        );
        assert!(long_spaced.elided);
        assert_eq!(long_spaced.rows.len(), 1);
        assert!(long_spaced.rows[0].text().starts_with("motor"));
        assert!(long_spaced.rows[0].text().ends_with('…'));
        assert!(long_spaced.rect.width() <= max_width + 0.5);
    });
}

#[test]
fn legend_overlay_scrolls_without_zooming_plot_and_supports_row_clicks() {
    let ctx = egui::Context::default();
    let mut state = ChartPluginState::default();
    for i in 0..(LEGEND_MAX_VISIBLE_ROWS + 5) {
        let mut legend = ChartLegend::fixture(
            LegendId((i + 1) as u64),
            i,
            format!("channel_{i}_very_long_signal_name"),
        );
        legend.push_prepared(0.0, i as f64);
        legend.push_prepared(1.0, (i + 1) as f64);
        state.legends.push(legend);
    }

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 400.0));
    let mut metrics = None;

    // Frame 1: initial layout registers the legend overlay rect.
    let _ = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                render_chart(ui, &mut state);
                let metrics_id =
                    ui.make_persistent_id(("chart_legend_overlay_metrics", ui.ctx().viewport_id()));
                metrics = ui
                    .data(|d| d.get_temp::<Option<LegendOverlayMetrics>>(metrics_id))
                    .flatten();
            });
        },
    );

    let first_metrics = metrics.expect("legend overlay should render");
    assert_eq!(first_metrics.outer_rect.width(), LEGEND_OVERLAY_WIDTH);
    assert_eq!(first_metrics.outer_rect.height(), LEGEND_OVERLAY_MAX_HEIGHT);
    assert!(first_metrics.content_size.y > first_metrics.inner_rect.height());
    assert!(
        first_metrics.row_width < first_metrics.inner_rect.width(),
        "scrollable legend should reserve scrollbar width inside the fixed window"
    );
    assert!(state.auto_scroll);

    // Frame 2: hover over the legend overlay so egui hit-tests the scroll area, then scroll down.
    let hover_pos = first_metrics.outer_rect.center();
    let _ = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(hover_pos)],
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                render_chart(ui, &mut state);
            });
        },
    );

    let mut scrolled_metrics = None;
    let _ = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::PointerMoved(hover_pos),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -40.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                render_chart(ui, &mut state);
                let metrics_id =
                    ui.make_persistent_id(("chart_legend_overlay_metrics", ui.ctx().viewport_id()));
                scrolled_metrics = ui
                    .data(|d| d.get_temp::<Option<LegendOverlayMetrics>>(metrics_id))
                    .flatten();
            });
        },
    );
    let scrolled_metrics = scrolled_metrics.expect("legend overlay should remain rendered");
    assert!(
        state.auto_scroll,
        "scrolling over the legend overlay should not trigger chart scroll zoom"
    );
    assert!(
        scrolled_metrics.scroll_offset_y > 0.0,
        "mouse wheel over an overflowing legend overlay should scroll the legend list"
    );

    // Verify non-scrolling overlay uses full inner width and left/right clicks work.
    let mut click_state = ChartPluginState::default();
    click_state
        .legends
        .push(ChartLegend::fixture(LegendId(1), 0, "alpha".to_owned()));
    let plot_rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(400.0, 300.0));
    let expected_layout = legend_overlay_layout(plot_rect, 1).unwrap();
    let first_row_center = egui::pos2(
        expected_layout.inner_rect.center().x,
        expected_layout.inner_rect.top() + LEGEND_ROW_HEIGHT * 0.5,
    );

    let click_ctx = egui::Context::default();
    let mut single_metrics = None;
    for events in [
        vec![egui::Event::PointerMoved(first_row_center)],
        vec![
            egui::Event::PointerMoved(first_row_center),
            egui::Event::PointerButton {
                pos: first_row_center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![
            egui::Event::PointerMoved(first_row_center),
            egui::Event::PointerButton {
                pos: first_row_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    ] {
        let _ = click_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    single_metrics = legend_overlay(ui, &mut click_state, plot_rect);
                });
            },
        );
    }
    let single_metrics = single_metrics.expect("single-row legend should render");
    assert_eq!(single_metrics.row_width, single_metrics.inner_rect.width());
    assert_eq!(single_metrics.scroll_offset_y, 0.0);
    assert!(!click_state.legends[0].visible);

    for events in [
        vec![
            egui::Event::PointerMoved(first_row_center),
            egui::Event::PointerButton {
                pos: first_row_center,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![
            egui::Event::PointerMoved(first_row_center),
            egui::Event::PointerButton {
                pos: first_row_center,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    ] {
        let _ = click_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    legend_overlay(ui, &mut click_state, plot_rect);
                });
            },
        );
    }
    assert!(click_state.show_line_dialog);
    assert_eq!(click_state.editing_legend, Some(LegendId(1)));
}

#[test]
fn legend_id_survives_deleting_earlier_legends() {
    let mut pool = VariablePool::default();
    let a = add_u8(&mut pool, "a", 0x1000);
    let b = add_u8(&mut pool, "b", 0x1001);
    let mut state = ChartPluginState::default();
    let id_a = state.add_legend(
        a,
        stream_binding(&mut pool, a),
        "a".into(),
        egui::Color32::RED,
    );
    let id_b = state.add_legend(
        b,
        stream_binding(&mut pool, b),
        "b".into(),
        egui::Color32::BLUE,
    );
    state.editing_legend = Some(id_b);
    state.show_line_dialog = true;

    assert!(state.remove_legend_by_id(id_a));
    assert_eq!(state.editing_legend, Some(id_b));
    assert!(state.show_line_dialog);
    assert_eq!(state.legend_by_id(id_b).unwrap().curve_name, "b");

    assert!(state.remove_legend_by_id(id_b));
    assert_eq!(state.editing_legend, None);
    assert!(!state.show_line_dialog);
}

fn await_log(state: &mut ChartPluginState, opening: bool) -> crate::ui::plugin::Cleanup {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let mut result = crate::ui::plugin::Cleanup::default();
        state.poll_cleanup(&mut result);
        if result.failed || (!result.pending && (!opening || state.logs.path().is_some())) {
            return result;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "CSV worker did not respond"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn failing_csv_creation_reports_once_and_clears_pending() {
    let mut state = ChartPluginState::default();
    let path = std::env::temp_dir()
        .join(format!(
            "missing-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ))
        .join("data.csv");
    state.logs.start(path, vec![]);
    state.stop_logging();
    let report = await_log(&mut state, false);
    assert!(report.failed && !report.pending && !report.actions.is_empty());
    assert!(await_log(&mut state, false).actions.is_empty());
}

#[test]
fn pause_flushes_csv_and_resets_history_if_timer_restarts() {
    let mut pool = VariablePool::default();
    let (var_id, binding_id) = pool.intern_and_bind(
        &VariableSpec {
            name: "v".into(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U8,
            size: 1,
        },
        true,
        SamplingRequest::FULL_SPEED_STREAM,
    );
    let mut state = ChartPluginState::default();
    state.add_legend(
        var_id,
        binding_id,
        "sig, \"1\"".into(),
        egui::Color32::WHITE,
    );

    let csv_path = std::env::temp_dir().join(format!(
        "memrw3_chart_pause_{}_{}.csv",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    state.log_file = Some(csv_path.clone());

    let mut frame_data = HashMap::new();
    frame_data.insert(var_id, vec![(10.0, [5; 8]), (11.0, [6; 8])]);
    update_chart_data(&mut state, &pool, &frame_data, true, true);
    assert!(state.is_logging());
    assert_eq!(state.legends[0].data_history.len(), 2);

    // Pausing seals this recording even if no more frames are delivered.
    assert!(state.on_enabled_changed(false).is_empty());
    assert!(!state.is_logging());
    let report = await_log(&mut state, false);
    assert!(!report.failed);
    assert!(report.actions.iter().any(|action| {
        action
            .request::<crate::ui::plugin::Toast>()
            .is_some_and(|a| matches!(a.level, ToastLevel::Success))
    }));

    let csv_contents = std::fs::read_to_string(&csv_path).unwrap();
    assert!(csv_contents.starts_with("timestamp,\"sig, \"\"1\"\"\"\n"));
    assert!(csv_contents.contains("10.000000,5.000000\n"));

    // A restarted timer must not leave an old timeline in the plot.
    assert!(state.on_enabled_changed(true).is_empty());

    let mut restarted_frame = HashMap::new();
    restarted_frame.insert(var_id, vec![(0.0, [1; 8]), (0.5, [2; 8])]);
    update_chart_data(&mut state, &pool, &restarted_frame, true, true);
    assert!(!await_log(&mut state, true).failed);
    let second_path = state.displayed_log_path().unwrap().clone();
    assert_ne!(second_path, csv_path);
    assert!(state.on_acquisition_stopped().is_empty());
    assert!(!await_log(&mut state, false).failed);
    assert!(state.on_acquisition_stopped().is_empty());
    assert!(!state.is_logging() && !state.was_requested);
    assert_eq!(std::fs::read_to_string(&csv_path).unwrap(), csv_contents);
    assert!(
        std::fs::read_to_string(&second_path)
            .unwrap()
            .contains("0.500000,2.000000")
    );
    std::fs::remove_file(csv_path).unwrap();
    std::fs::remove_file(second_path).unwrap();
    assert_eq!(state.legends[0].data_history.len(), 2);
    assert_eq!(state.legends[0].data_history.front().unwrap().x, 0.0);
    assert_eq!(state.legends[0].data_history.back().unwrap().x, 0.5);
}

#[test]
fn visible_history_bounds_ignores_non_finite_points() {
    let mut legend = ChartLegend::fixture(LegendId(1), 0, "sig".into());
    legend.push_prepared(0.0, f64::NAN);
    legend.push_prepared(1.0, 2.0);
    legend.push_prepared(3.0, f64::INFINITY);
    legend.push_prepared(4.0, -5.0);
    assert_eq!(
        visible_history_bounds(&[legend]),
        Some((1.0, 4.0, -5.0, 2.0))
    );
}

#[test]
fn csv_escape_and_td_cursor_format_are_consistent() {
    assert_eq!(csv_escape("plain"), "plain");
    assert_eq!(csv_escape("a,b"), "\"a,b\"");
    assert_eq!(csv_escape("say \"hi\""), "\"say \"\"hi\"\"\"");
    assert_eq!(
        format_td_cursor_line("sig", 1.25, 3.5),
        "sig: 3.500 @ 1.25s"
    );
}

#[test]
fn legend_overlay_uses_lightly_transparent_colors_in_both_themes() {
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);

    for preference in [egui::ThemePreference::Light, egui::ThemePreference::Dark] {
        crate::ui::theme::set_theme_preference(&ctx, preference);
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let (bg, border, hover) = legend_overlay_colors(ui);
            assert!(
                bg.a() > 0 && bg.a() < 140,
                "expected sheer background alpha, got {}",
                bg.a()
            );
            assert!(border.a() > bg.a() && border.a() < 220);
            assert!(hover.a() > 0 && hover.a() < 160);
        });
    }
}

#[test]
fn line_width_defaults_per_curve_override_and_config_v2_roundtrip() {
    let mut pool = VariablePool::default();
    let var_a = add_u8(&mut pool, "a", 0x1000);
    let var_b = add_u8(&mut pool, "b", 0x1001);

    let mut state = ChartPluginState::default();
    assert!((state.line_width - DEFAULT_TD_LINE_WIDTH).abs() < 1e-5);
    let id_a = state.add_legend(
        var_a,
        stream_binding(&mut pool, var_a),
        "A".into(),
        egui::Color32::RED,
    );
    let id_b = state.add_legend(
        var_b,
        stream_binding(&mut pool, var_b),
        "B".into(),
        egui::Color32::BLUE,
    );
    assert!(
        (state
            .legend_by_id(id_a)
            .unwrap()
            .effective_td_width(state.line_width)
            - DEFAULT_TD_LINE_WIDTH)
            .abs()
            < 1e-5
    );
    assert!(
        (state
            .legend_by_id(id_a)
            .unwrap()
            .effective_fft_width(state.line_width)
            - DEFAULT_FFT_LINE_WIDTH)
            .abs()
            < 1e-5
    );

    state.line_width = 3.0;
    state.td_split_ratio = 0.65;
    state.legend_by_id_mut(id_b).unwrap().line_width = Some(4.5);
    assert!(
        (state
            .legend_by_id(id_a)
            .unwrap()
            .effective_td_width(state.line_width)
            - 3.0)
            .abs()
            < 1e-5
    );
    assert!(
        (state
            .legend_by_id(id_b)
            .unwrap()
            .effective_td_width(state.line_width)
            - 4.5)
            .abs()
            < 1e-5
    );

    let payload = state.save_config(&pool);
    let mut restored_pool = VariablePool::default();
    add_u8(&mut restored_pool, "a", 0x1000);
    add_u8(&mut restored_pool, "b", 0x1001);
    let mut restored = ChartPluginState::default();
    restored.load_config(&payload, &mut restored_pool).unwrap();
    assert!((restored.line_width - 3.0).abs() < 1e-5);
    assert!((restored.td_split_ratio - 0.65).abs() < 1e-5);
    assert_eq!(restored.legends[0].line_width, None);
    assert_eq!(restored.legends[1].line_width, Some(4.5));

    // Optional plot settings use the panel defaults.
    let v2_without_width = serde_json::json!({
        "legends": [{
            "pool_index": 0,
            "curve_name": "A",
            "color": [255, 0, 0, 255],
            "visible": true,
            "buffer_size": 5000
        }]
    });
    let mut default_width = ChartPluginState::default();
    default_width
        .load_config(&v2_without_width, &mut restored_pool)
        .unwrap();
    assert!((default_width.line_width - DEFAULT_TD_LINE_WIDTH).abs() < 1e-5);
    assert_eq!(default_width.legends[0].line_width, None);
}

#[test]
fn collapsed_legend_keeps_full_width_and_collapses_height_in_place() {
    let ctx = egui::Context::default();
    let mut state = ChartPluginState {
        legend_collapsed: false,
        ..Default::default()
    };
    state
        .legends
        .push(ChartLegend::fixture(LegendId(1), 0, "sig".to_owned()));
    let plot_rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(400.0, 300.0));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 400.0));

    let mut expanded_metrics = None;
    let _ = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                expanded_metrics = legend_overlay(ui, &mut state, plot_rect);
            });
        },
    );
    let expanded = expanded_metrics.expect("expanded legend should render");

    state.legend_collapsed = true;
    let mut collapsed_metrics = None;
    let _ = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                collapsed_metrics = legend_overlay(ui, &mut state, plot_rect);
            });
        },
    );
    let collapsed = collapsed_metrics.expect("collapsed legend should render");
    assert!(plot_rect.contains_rect(collapsed.outer_rect));
    assert_eq!(collapsed.outer_rect.width(), LEGEND_OVERLAY_WIDTH);
    assert_eq!(collapsed.outer_rect.width(), expanded.outer_rect.width());
    assert_eq!(collapsed.outer_rect.left(), expanded.outer_rect.left());
    assert_eq!(collapsed.outer_rect.right(), expanded.outer_rect.right());
    assert_eq!(collapsed.outer_rect.top(), expanded.outer_rect.top());
    assert_eq!(collapsed.outer_rect.height(), LEGEND_COLLAPSED_HEIGHT);
    assert!(collapsed.outer_rect.height() < expanded.outer_rect.height());
}

#[test]
fn clear_history_resets_fft_cache_and_deduplicates_variable_ids() {
    let mut pool = VariablePool::default();
    let var_a = add_u8(&mut pool, "a", 0x2000_0000);
    let var_b = add_u8(&mut pool, "b", 0x2000_0004);
    let mut state = ChartPluginState::default();
    state.add_legend(
        var_b,
        stream_binding(&mut pool, var_b),
        "B".into(),
        egui::Color32::BLUE,
    );
    state.add_legend(
        var_a,
        stream_binding(&mut pool, var_a),
        "A1".into(),
        egui::Color32::RED,
    );
    state.add_legend(
        var_a,
        stream_binding(&mut pool, var_a),
        "A2".into(),
        egui::Color32::GREEN,
    );
    for i in 0..16 {
        state.legends[0].push_prepared(i as f64 * 0.01, (i as f64).sin());
    }
    state.cursor_txt = "t:0.1s v:0.5".to_owned();
    let window_type = state.fft_window_type;
    {
        let legend = &mut state.legends[0];
        let _ = legend
            .fft_cache
            .get(&legend.data_history, legend.mutation_seq, 16, window_type);
    }

    state.clear_history_only();
    assert!(state.legends[0].data_history.is_empty());
    assert!(state.cursor_txt.is_empty());
    {
        let legend = &mut state.legends[0];
        assert!(
            legend
                .fft_cache
                .get(&legend.data_history, legend.mutation_seq, 16, window_type)
                .is_none()
        );
    }
    assert_eq!(state.legend_variable_ids(), vec![var_a, var_b]);
}

#[test]
fn y_axis_fmt_adapts_decimal_precision_when_zoomed_finer_than_0_001() {
    // Coarse and 0.001-level zooms keep 3 decimal places.
    assert_eq!(y_axis_fmt(0.2, 0.1, &(0.0..=1.0)), "0.200");
    assert_eq!(y_axis_fmt(-1e-16, 0.1, &(-1.0..=1.0)), "0.000");
    assert_eq!(y_axis_fmt(0.003, 0.001, &(0.0..=0.01)), "0.003");

    // Zooming past 0.001 resolution expands precision automatically, even far from 0.
    assert_eq!(y_axis_fmt(1.2342, 0.0002, &(1.2340..=1.2350)), "1.2342");
    // Major tick inside the same zoomed range uses matching precision so labels align.
    assert_eq!(y_axis_fmt(1.234, 0.001, &(1.2340..=1.2350)), "1.2340");

    // Finer zooms expand further without truncation.
    assert_eq!(y_axis_fmt(10.00001, 1e-5, &(10.0..=10.00005)), "10.000010");
    assert_eq!(y_axis_fmt(2e-7, 1e-7, &(0.0..=1e-6)), "0.0000002");

    // Extreme zooms clamp cleanly without panicking.
    assert_eq!(y_axis_decimals(1e-16, 1e-15), 12);
    assert_eq!(y_axis_fmt(0.0, 1e-16, &(0.0..=1e-15)), "0.000000000000");
}
