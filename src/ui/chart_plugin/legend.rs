use eframe::egui::Color32;
use egui_plot::PlotPoint;
use std::collections::VecDeque;

use crate::model::BindingId;

pub const DEFAULT_TD_LINE_WIDTH: f32 = 2.2;
pub const DEFAULT_FFT_LINE_WIDTH: f32 = 1.8;
pub const MIN_LINE_WIDTH: f32 = 0.5;
pub const MAX_LINE_WIDTH: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LegendId(pub u64);

pub struct ChartLegend {
    pub id: LegendId,
    pub fft_cache: super::fft::FftCache,
    pub variable_id: usize,
    pub binding_id: BindingId,
    pub curve_name: String,
    pub color: Color32,
    pub line_width: Option<f32>,
    pub visible: bool,
    pub buffer_size: usize,
    pub data_history: VecDeque<PlotPoint>,
    pub plot_bridge: Option<[PlotPoint; 2]>,
    pub mutation_seq: u64,
}

impl ChartLegend {
    pub fn new(
        id: LegendId,
        variable_id: usize,
        binding_id: BindingId,
        curve_name: String,
    ) -> Self {
        Self {
            id,
            fft_cache: super::fft::FftCache::default(),
            variable_id,
            binding_id,
            curve_name,
            color: default_color(variable_id),
            line_width: None,
            visible: true,
            buffer_size: 5000,
            data_history: VecDeque::with_capacity(5000),
            plot_bridge: None,
            mutation_seq: 0,
        }
    }

    pub fn effective_td_width(&self, global_width: f32) -> f32 {
        let raw = self.line_width.unwrap_or(global_width);
        if raw.is_finite() {
            raw.clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH)
        } else {
            DEFAULT_TD_LINE_WIDTH
        }
    }

    pub fn effective_fft_width(&self, global_width: f32) -> f32 {
        let scale = DEFAULT_FFT_LINE_WIDTH / DEFAULT_TD_LINE_WIDTH;
        (self.effective_td_width(global_width) * scale).clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH)
    }

    pub fn clear_history(&mut self) {
        self.fft_cache.clear();
        if !self.data_history.is_empty() || self.plot_bridge.is_some() {
            self.data_history.clear();
            self.plot_bridge = None;
            self.mutation_seq = self.mutation_seq.wrapping_add(1);
        }
    }

    pub fn resize_buffer(&mut self, new_size: usize) {
        let new_size = new_size.max(1);
        self.buffer_size = new_size;
        if self.data_history.len() > new_size {
            let overflow = self.data_history.len() - new_size;
            drop(self.data_history.drain(..overflow));
            self.refresh_plot_bridge();
            self.mutation_seq = self.mutation_seq.wrapping_add(1);
        }
    }

    /// Make room for an incoming batch and return how many oldest incoming
    /// samples can be skipped because they would be evicted immediately.
    pub fn prepare_batch(&mut self, incoming_len: usize) -> usize {
        if self.buffer_size == 0 {
            if !self.data_history.is_empty() {
                self.data_history.clear();
                self.mutation_seq = self.mutation_seq.wrapping_add(1);
            }
            return incoming_len;
        }

        if incoming_len >= self.buffer_size {
            if !self.data_history.is_empty() {
                self.data_history.clear();
                self.mutation_seq = self.mutation_seq.wrapping_add(1);
            }
            return incoming_len - self.buffer_size;
        }

        let overflow = self
            .data_history
            .len()
            .saturating_add(incoming_len)
            .saturating_sub(self.buffer_size);
        if overflow > 0 {
            drop(self.data_history.drain(..overflow));
            self.mutation_seq = self.mutation_seq.wrapping_add(1);
        }
        0
    }

    pub fn push_prepared(&mut self, time: f64, value: f64) {
        debug_assert!(self.data_history.len() < self.buffer_size);
        self.data_history.push_back(PlotPoint::new(time, value));
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
    }

    pub fn refresh_plot_bridge(&mut self) {
        let (first, second) = self.data_history.as_slices();
        self.plot_bridge = first
            .last()
            .copied()
            .zip(second.first().copied())
            .map(|(left, right)| [left, right]);
    }
}

const PRESET_COLORS: [Color32; 12] = [
    Color32::from_rgb(66, 133, 244),
    Color32::from_rgb(219, 68, 55),
    Color32::from_rgb(244, 180, 0),
    Color32::from_rgb(15, 157, 88),
    Color32::from_rgb(171, 71, 188),
    Color32::from_rgb(0, 172, 193),
    Color32::from_rgb(255, 112, 67),
    Color32::from_rgb(63, 81, 181),
    Color32::from_rgb(139, 195, 74),
    Color32::from_rgb(255, 87, 34),
    Color32::from_rgb(158, 158, 158),
    Color32::from_rgb(121, 85, 72),
];
fn default_color(index: usize) -> Color32 {
    PRESET_COLORS[index % PRESET_COLORS.len()]
}
pub const fn preset_colors() -> &'static [Color32; 12] {
    &PRESET_COLORS
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use egui_plot::PlotPoint;

    use super::{ChartLegend, LegendId};

    impl ChartLegend {
        pub fn fixture(id: LegendId, variable_id: usize, curve_name: String) -> Self {
            use crate::model::{SamplingRequest, ScalarType, VariablePool, VariableSpec};
            let (_, binding) = VariablePool::default().intern_and_bind(
                &VariableSpec {
                    name: curve_name.clone(),
                    address: 0,
                    scalar_type: ScalarType::U8,
                    size: 1,
                },
                false,
                SamplingRequest::FULL_SPEED_STREAM,
            );
            Self::new(id, variable_id, binding, curve_name)
        }
    }

    #[test]
    fn prepares_space_for_a_batch_once() {
        let mut legend = ChartLegend::fixture(LegendId(1), 0, "test".to_owned());
        legend.buffer_size = 4;
        legend.data_history.extend(
            [(1.0, 1.0), (2.0, 2.0), (3.0, 3.0)].map(|(x, y)| egui_plot::PlotPoint::new(x, y)),
        );

        assert_eq!(legend.prepare_batch(2), 0);
        legend.push_prepared(4.0, 4.0);
        legend.push_prepared(5.0, 5.0);

        assert_eq!(
            legend
                .data_history
                .iter()
                .map(|point| (point.x, point.y))
                .collect::<Vec<_>>(),
            vec![(2.0, 2.0), (3.0, 3.0), (4.0, 4.0), (5.0, 5.0)]
        );
    }

    #[test]
    fn skips_samples_that_cannot_fit() {
        let mut legend = ChartLegend::fixture(LegendId(1), 0, "test".to_owned());
        legend.buffer_size = 2;
        legend
            .data_history
            .push_back(egui_plot::PlotPoint::new(1.0, 1.0));

        assert_eq!(legend.prepare_batch(4), 2);
        legend.push_prepared(4.0, 4.0);
        legend.push_prepared(5.0, 5.0);

        assert_eq!(
            legend
                .data_history
                .iter()
                .map(|point| (point.x, point.y))
                .collect::<Vec<_>>(),
            vec![(4.0, 4.0), (5.0, 5.0)]
        );
    }

    #[test]
    fn bridges_wrapped_plot_slices() {
        let mut legend = ChartLegend::fixture(LegendId(1), 0, "test".to_owned());
        legend.buffer_size = 4;
        legend.data_history = VecDeque::with_capacity(4);
        for value in 0..4 {
            legend.data_history.push_back(PlotPoint::new(value, value));
        }
        legend.prepare_batch(1);
        legend.push_prepared(4.0, 4.0);

        let (_, wrapped) = legend.data_history.as_slices();
        assert!(!wrapped.is_empty());
        legend.refresh_plot_bridge();

        assert_eq!(
            legend.plot_bridge,
            Some([PlotPoint::new(3.0, 3.0), PlotPoint::new(4.0, 4.0)])
        );
    }

    #[test]
    fn resize_buffer_preserves_existing_history_and_trims_only_when_shrinking() {
        let mut legend = ChartLegend::fixture(LegendId(1), 0, "test".to_owned());
        legend.buffer_size = 5;
        for i in 0..5 {
            legend.push_prepared(i as f64, i as f64 * 2.0);
        }
        let seq_before_grow = legend.mutation_seq;
        legend.resize_buffer(10);
        assert_eq!(legend.buffer_size, 10);
        assert_eq!(legend.data_history.len(), 5);
        assert_eq!(legend.mutation_seq, seq_before_grow);

        legend.resize_buffer(3);
        assert_eq!(legend.buffer_size, 3);
        assert_eq!(
            legend
                .data_history
                .iter()
                .map(|p| (p.x, p.y))
                .collect::<Vec<_>>(),
            vec![(2.0, 4.0), (3.0, 6.0), (4.0, 8.0)]
        );
        assert_ne!(legend.mutation_seq, seq_before_grow);
    }
}
