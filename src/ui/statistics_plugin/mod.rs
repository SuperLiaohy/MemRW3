//! Online statistics over this panel's own read-only subscriptions.
use crate::model::{BindingId, SamplingDemand};
use crate::tr;
use crate::ui::plugin::*;
use eframe::egui::{self, Ui};
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub struct StatisticsPlugin {
    rows: Vec<Row>,
}
struct Row {
    variable: usize,
    binding: BindingId,
    stats: Summary,
}
#[derive(Default)]
struct Summary {
    count: u64,
    min: f64,
    max: f64,
    mean: f64,
}
impl Summary {
    fn push(&mut self, x: f64) {
        if !x.is_finite() {
            return;
        }
        self.count += 1;
        if self.count == 1 {
            self.min = x;
            self.max = x;
            self.mean = x;
            return;
        }
        self.min = self.min.min(x);
        self.max = self.max.max(x);
        let n = self.count as f64;
        // Opposite signs can overflow the delta even for finite inputs.
        if self.mean.is_sign_positive() != x.is_sign_positive() {
            self.mean = self.mean * ((n - 1.) / n) + x / n;
        } else {
            self.mean += (x - self.mean) / n;
        }
    }
}

impl Plugin for StatisticsPlugin {
    fn streams(&mut self) -> Option<&mut dyn StreamSink> {
        Some(self)
    }
    fn scalar(&mut self) -> Option<&mut dyn ScalarTarget> {
        Some(self)
    }
}
impl ScalarTarget for StatisticsPlugin {
    fn quick_add_scalar(
        &mut self,
        candidate: VariableCandidate,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        if !candidate.is_readable() {
            return Err(tr!("请选择可读标量", "Select a readable scalar").into());
        }
        if self.rows.iter().any(|r| {
            pool.variables().get(r.variable).is_some_and(|v| {
                v.name == &candidate.name
                    && v.address == candidate.address
                    && v.ext_type == candidate.ext_type
                    && v.size == candidate.size
            })
        }) {
            return Err(tr!("该变量已在统计列表中", "This variable is already listed").into());
        }
        let (variable, binding) = pool.bind_candidate(&candidate, true, SamplingDemand::FullSpeed);
        self.rows.push(Row {
            variable,
            binding,
            stats: Default::default(),
        });
        Ok(true)
    }
    fn add_variable_ui(
        &mut self,
        ui: &mut Ui,
        _: usize,
        name: &str,
        candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        ui.monospace(name);
        if ui.button(tr!("添加到统计", "Add to Statistics")).clicked() {
            self.quick_add_scalar(candidate()?, pool)
        } else {
            Ok(false)
        }
    }
}
impl StreamSink for StatisticsPlugin {
    fn update(&mut self, ctx: PluginUpdateContext<'_>) -> Vec<PluginAction> {
        if ctx.running {
            for row in &mut self.rows {
                if let Some(samples) = ctx.frame_data.get(&row.variable)
                    && let Some(v) = ctx.pool.get(row.variable)
                {
                    for (_, bytes) in samples {
                        row.stats.push(v.ext_type.decode_le_f64(bytes));
                    }
                }
            }
        }
        vec![]
    }
}
impl Lifecycle for StatisticsPlugin {
    fn reset_data(&mut self) {
        for r in &mut self.rows {
            r.stats = Summary::default();
        }
    }
    fn on_enabled_changed(&mut self, enabled: bool) -> Vec<PluginAction> {
        self.rows
            .iter()
            .map(|r| PluginAction::set_enabled(r.binding, enabled))
            .collect()
    }
}
fn number(x: f64) -> String {
    if x != 0.0 && !(0.0001..1e9).contains(&x.abs()) {
        format!("{x:.6e}")
    } else {
        format!("{x:.6}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

impl Panel for StatisticsPlugin {
    fn id(&self) -> &'static str {
        "statistics"
    }
    fn title(&self) -> &'static str {
        tr!("实时统计", "Live statistics")
    }
    fn short_label(&self) -> &'static str {
        tr!("统计", "Statistics")
    }
    fn native_window_title(&self) -> &'static str {
        "Statistics"
    }
    fn icon(&self) -> &'static str {
        "Σ"
    }
    fn render_header(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        ui.strong(self.title());
        if ui.button(tr!("+ 添加变量", "+ Add variable")).clicked() {
            actions.push(PluginAction::open_tree(ctx.viewport_id));
        }
        if ui
            .add_enabled(
                !self.rows.is_empty(),
                egui::Button::new(tr!("清空统计", "Clear statistics")),
            )
            .clicked()
        {
            self.reset_data();
            actions.push(PluginAction::clear_history());
        }
        actions
    }
    fn render(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        if self.rows.is_empty() {
            ui.vertical_centered(|ui|{
                ui.add_space(32.);
                ui.strong(tr!("还没有统计变量","No variables selected"));
                ui.label(tr!("从变量树添加标量，开始采集后查看最小值、最大值和均值。","Add a scalar from the variable tree and start sampling to see its minimum, maximum and mean."));
            });
            return vec![];
        }
        ui.small(tr!(
            "只统计有效的有限数值。暂停期间保留结果。",
            "Only finite samples are counted. Pausing preserves results."
        ));
        ui.add_space(6.);
        let mut removal = None;
        egui::ScrollArea::both().show(ui, |ui| {
            egui::Grid::new("statistics_rows")
                .striped(true)
                .spacing([18., 7.])
                .show(ui, |ui| {
                    for label in [
                        tr!("变量", "Variable"),
                        tr!("样本数", "Samples"),
                        tr!("最小值", "Minimum"),
                        tr!("最大值", "Maximum"),
                        tr!("均值", "Mean"),
                    ] {
                        ui.strong(label);
                    }
                    ui.end_row();
                    for (i, row) in self.rows.iter().enumerate() {
                        if let Some(v) = ctx.pool.get(row.variable) {
                            ui.monospace(v.name)
                                .on_hover_text(format!("0x{:08X}", v.address));
                        } else {
                            ui.weak("—");
                        }
                        let s = &row.stats;
                        ui.monospace(s.count.to_string());
                        for x in [s.min, s.max, s.mean] {
                            ui.monospace(if s.count == 0 {
                                "—".to_owned()
                            } else {
                                number(x)
                            });
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text(tr!("移除变量", "Remove variable"))
                            .clicked()
                        {
                            removal = Some(i);
                        }
                        ui.end_row();
                    }
                });
        });
        if let Some(i) = removal {
            vec![PluginAction::remove(self.rows.remove(i).binding)]
        } else {
            vec![]
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    pool_indices: Vec<usize>,
}

impl Config for StatisticsPlugin {
    fn save_config(&self, pool: &dyn Samples) -> serde_json::Value {
        serde_json::json!(Saved {
            pool_indices: self
                .rows
                .iter()
                .filter_map(|r| pool.index_of(r.variable))
                .collect()
        })
    }
    fn load_config(
        &mut self,
        payload: &serde_json::Value,
        pool: &mut dyn RestoreBindings,
    ) -> Result<(), String> {
        let saved: Saved = serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
        let mut ids = Vec::new();
        for i in saved.pool_indices {
            let id = pool
                .id_at_index(i)
                .ok_or_else(|| format!("Invalid statistics pool index {i}"))?;
            if ids.contains(&id) || pool.get(id).is_none_or(|v| !v.ext_type.is_readable()) {
                return Err(format!("Invalid statistics variable {i}"));
            }
            ids.push(id);
        }
        let mut rows = Vec::new();
        for variable in ids {
            let binding = pool
                .bind(variable, true, SamplingDemand::FullSpeed)
                .ok_or("Failed to restore statistics binding")?;
            rows.push(Row {
                variable,
                binding,
                stats: Default::default(),
            });
        }
        self.rows = rows;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
