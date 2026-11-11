use super::*;

pub(super) fn update_chart_data(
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

pub(super) fn write_log_frame(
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

pub(super) fn compute_scroll_zoom(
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

pub(super) fn visible_history_bounds(legends: &[ChartLegend]) -> Option<(f64, f64, f64, f64)> {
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
pub(super) fn sparse_visible_points(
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

pub(super) fn compute_td_scroll_zoom(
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

pub(super) fn nearest_mag(points: &[egui_plot::PlotPoint], target: f64) -> f64 {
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

pub(super) fn decode_value_f64(data: &[u8], ext_type: &crate::dwarf::types::ExtendType) -> f64 {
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

pub(super) fn find_point_at(
    data: &std::collections::VecDeque<egui_plot::PlotPoint>,
    t: f64,
) -> (f64, f64) {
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

pub(super) fn y_axis_fmt(v: f64) -> String {
    if v.abs() < 0.01 && v != 0.0 {
        format!("{v:.5}")
    } else {
        format!("{v:.3}")
    }
}

pub(super) fn fmt_time(t: f64) -> String {
    let s = format!("{:.6}", t);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0s".to_string()
    } else {
        format!("{}s", trimmed)
    }
}

pub(super) fn y_mode_label(mode: &YAxisMode) -> String {
    match mode {
        YAxisMode::Auto => tr!("自动", "Auto").to_string(),
        YAxisMode::Fixed { .. } => tr!("固定", "Fixed").to_string(),
        YAxisMode::None => tr!("无", "None").to_string(),
    }
}

pub(super) fn x_mode_label(mode: &XAxisMode) -> String {
    match mode {
        XAxisMode::Auto => tr!("自动", "Auto").to_string(),
        XAxisMode::Fixed(w) => format!("{:.3}s", w),
    }
}
