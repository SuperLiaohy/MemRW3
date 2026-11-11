use std::collections::HashMap;

use eframe::egui;

use crate::dwarf::types::{ExtendConfig, ExtendType};
use crate::model::VariablePool;
use crate::ui::plugin::MemRWPlugin;

use super::data::{
    sparse_visible_points, update_chart_data, visible_history_bounds, write_log_frame,
};
use super::fft_view::{confined_overlay_rect, fft_toggle_button, zoom_mode_button};
use super::td_view::right_aligned_legend_rect;
use super::{ChartPluginState, FFT_TOGGLE_BUTTON_SIZE, FftScrollMode, ZOOM_MODE_BUTTON_SIZE};
use crate::ui::chart_plugin::legend::ChartLegend;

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
