use super::*;

pub(super) fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let mut escaped = String::with_capacity(field.len() + 2);
        escaped.push('"');
        for ch in field.chars() {
            if ch == '"' {
                escaped.push('"');
            }
            escaped.push(ch);
        }
        escaped.push('"');
        escaped
    } else {
        field.to_owned()
    }
}

fn write_csv_header(writer: &mut impl Write, legends: &[ChartLegend]) -> std::io::Result<()> {
    write!(writer, "timestamp")?;
    for legend in legends {
        write!(writer, ",{}", csv_escape(&legend.curve_name))?;
    }
    writeln!(writer)?;
    writer.flush()
}

// Each recording owns a new file, even when a plugin resumes in the same session.
fn create_log(base: &std::path::Path) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    let mut path = base.to_owned();
    for suffix in 1u64.. {
        match std::fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let mut name = base.file_stem().ok_or(error)?.to_owned();
                name.push(format!("-{suffix}.csv"));
                path = base.with_file_name(name);
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

pub(super) fn update_chart_data(
    state: &mut ChartPluginState,
    pool: &VariablePool,
    frame_data: &HashMap<usize, Vec<(f64, [u8; 8])>>,
    running: bool,
    acquisition_requested: bool,
) {
    if acquisition_requested {
        if !state.was_requested {
            state.was_requested = true;
            if let Some(log_file) = &state.log_file {
                match create_log(log_file).and_then(|(path, file)| {
                    let mut writer = BufWriter::new(file);
                    write_csv_header(&mut writer, &state.legends)?;
                    Ok((path, writer))
                }) {
                    Ok((path, writer)) => {
                        state.pending_toasts.push((
                            ToastLevel::Success,
                            tr!(
                                "开始录制 CSV，保存至 {}",
                                "Recording CSV to {}",
                                path.display()
                            ),
                        ));
                        state.log_writer = Some((path, writer));
                    }
                    Err(err) => {
                        state.pending_toasts.push((
                            ToastLevel::Error,
                            tr!("CSV 日志创建失败: {}", "Failed to create CSV log: {}", err),
                        ));
                    }
                }
            }
        }
        if running {
            if state.needs_monotonic_check {
                let mut saw_incoming = false;
                let mut timestamp_reset = false;
                for legend in &state.legends {
                    if let Some(data) = frame_data.get(&legend.variable_id)
                        && let Some(&(first_ts, _)) = data.first()
                    {
                        saw_incoming = true;
                        if let Some(last) = legend.data_history.back()
                            && first_ts < last.x
                        {
                            timestamp_reset = true;
                            break;
                        }
                    }
                }
                if timestamp_reset {
                    state.clear_history_only();
                }
                if saw_incoming {
                    state.needs_monotonic_check = false;
                }
            }

            for legend in &mut state.legends {
                if let Some(data) = frame_data.get(&legend.variable_id) {
                    if data.is_empty() {
                        continue;
                    }
                    let Some(variable) = pool.get(legend.variable_id) else {
                        continue;
                    };
                    let skip = legend.prepare_batch(data.len());
                    for (timestamp, raw) in data.iter().skip(skip) {
                        let value = decode_value_f64(raw, &variable.ext_type);
                        legend.push_prepared(*timestamp, value);
                    }
                }
            }
        }
    } else if let Some(toast) = state.stop_logging() {
        state.pending_toasts.push(toast);
    }

    if running && let Some((_, writer)) = &mut state.log_writer {
        let write_result = write_log_frame(
            writer,
            &mut state.log_positions,
            &state.legends,
            pool,
            frame_data,
        )
        .and_then(|wrote_any| {
            if wrote_any {
                writer.flush()?;
            }
            Ok(())
        });
        if let Err(err) = write_result {
            state.log_writer = None;
            state.pending_toasts.push((
                ToastLevel::Error,
                tr!(
                    "CSV 日志写入失败，已停止记录: {}",
                    "CSV log write failed; logging stopped: {}",
                    err
                ),
            ));
        }
    }
}

pub(super) fn write_log_frame(
    writer: &mut impl Write,
    positions: &mut Vec<usize>,
    legends: &[ChartLegend],
    pool: &VariablePool,
    frame_data: &HashMap<usize, Vec<(f64, [u8; 8])>>,
) -> std::io::Result<bool> {
    positions.clear();
    positions.resize(legends.len(), 0);
    let mut wrote_any = false;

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

        wrote_any = true;
        write!(writer, "{timestamp:.6}")?;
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
                        write!(writer, ",{value:.6}")?;
                        continue;
                    }
                }
            }
            write!(writer, ",")?;
        }
        writeln!(writer)?;
    }
    Ok(wrote_any)
}

fn apply_scroll_zoom(
    (x_min, x_max, y_min, y_max): (f64, f64, f64, f64),
    factor: f64,
    mode: FftScrollMode,
) -> (f64, f64, f64, f64) {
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

pub(super) fn compute_scroll_zoom(
    current: Option<(f64, f64, f64, f64)>,
    factor: f64,
    mode: FftScrollMode,
    fft_series: &[FftSeries<'_>],
) -> (f64, f64, f64, f64) {
    let bounds = current.unwrap_or_else(|| {
        let x_min = fft_series
            .iter()
            .filter_map(|s| s.4.points.first().map(|point| point.x))
            .fold(f64::MAX, f64::min);
        let x_max = fft_series
            .iter()
            .filter_map(|s| s.4.points.last().map(|point| point.x))
            .fold(0.0, f64::max);
        let y_min = fft_series
            .iter()
            .flat_map(|s| s.4.points.iter().map(|point| point.y))
            .fold(f64::MAX, f64::min);
        let y_max = fft_series
            .iter()
            .flat_map(|s| s.4.points.iter().map(|point| point.y))
            .fold(f64::NEG_INFINITY, f64::max);
        let y_pad = ((y_max - y_min).max(0.001) * 0.1).max(0.001);
        (x_min, x_max, y_min - y_pad, y_max + y_pad)
    });

    apply_scroll_zoom(bounds, factor, mode)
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
        for point in &legend.data_history {
            if !point.x.is_finite() || !point.y.is_finite() {
                continue;
            }
            x_min = x_min.min(point.x);
            x_max = x_max.max(point.x);
            y_min = y_min.min(point.y);
            y_max = y_max.max(point.y);
            found = true;
        }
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
    if !legend.visible
        || threshold < MIN_POINT_MARKER_THRESHOLD
        || !x_min.is_finite()
        || !x_max.is_finite()
        || !y_min.is_finite()
        || !y_max.is_finite()
        || x_min > x_max
        || y_min > y_max
    {
        return None;
    }
    let mut points = Vec::with_capacity(threshold.min(legend.data_history.len()));
    let (first, second) = legend.data_history.as_slices();
    for slice in [first, second] {
        let start = slice.partition_point(|point| point.x < x_min);
        let end = slice.partition_point(|point| point.x <= x_max);
        if start >= end {
            continue;
        }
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
    let bounds = current.unwrap_or_else(|| {
        let (x_min, x_max, y_min, y_max) =
            visible_history_bounds(&state.legends).unwrap_or((0.0, 6.0, 0.0, 1.0));
        let y_pad = ((y_max - y_min).max(10.0) * 0.1).max(0.001);
        (x_min, x_max, y_min - y_pad, y_max + y_pad)
    });

    apply_scroll_zoom(bounds, factor, mode)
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

pub(super) fn decode_value_f64(data: &[u8], ext_type: &crate::model::ScalarType) -> f64 {
    ext_type.decode_le_f64(data)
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

const MIN_Y_AXIS_DECIMALS: usize = 3;
const MAX_Y_AXIS_DECIMALS: usize = 12;

/// Compute the decimal places needed for Y-axis labels based on the current
/// grid tick spacing and visible Y span. Uses at least 3 decimals by default,
/// and automatically expands precision whenever zoom resolution goes finer than 0.001.
pub(super) fn y_axis_decimals(step_size: f64, span: f64) -> usize {
    let step_res = (step_size.is_finite() && step_size > 0.0).then_some(step_size);
    let span_res = (span.is_finite() && span > 0.0).then_some(span / 10.0);
    let resolution = match (step_res, span_res) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return MIN_Y_AXIS_DECIMALS,
    };
    if resolution >= 1e-3 {
        MIN_Y_AXIS_DECIMALS
    } else {
        ((-resolution.log10()) - 1e-9)
            .ceil()
            .clamp(MIN_Y_AXIS_DECIMALS as f64, MAX_Y_AXIS_DECIMALS as f64) as usize
    }
}

pub(super) fn y_axis_fmt(v: f64, step_size: f64, range: &std::ops::RangeInclusive<f64>) -> String {
    let span = (*range.end() - *range.start()).abs();
    let decimals = y_axis_decimals(step_size, span);
    let normalized = if v.is_finite() && v.abs() < 0.5 * 10_f64.powi(-(decimals as i32)) {
        0.0
    } else {
        v
    };
    format!("{normalized:.decimals$}")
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
        XAxisMode::Fixed(_) => tr!("固定", "Fixed").to_string(),
    }
}
