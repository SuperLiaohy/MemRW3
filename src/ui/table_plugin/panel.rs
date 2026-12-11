use std::path::PathBuf;

use eframe::egui::{self, RichText, Ui};
use serde::{Deserialize, Serialize};

use super::svd_panel::{SavedSvdRegister, SvdPanelState, render_svd_panel};
use super::tree::{CheckState, SavedTableLeaf, SavedTableNode, TableNode};
use crate::dwarf::types::ExtendType;
use crate::model::{BindingId, VariablePool};
use crate::tr;
use crate::ui::plugin::{
    MemRWPlugin, PluginAction, PluginRenderContext, PluginUpdateContext, ToastLevel,
    VariableCandidate, temp_text_value,
};
use crate::ui::theme;

const REFRESH_COL_WIDTH: f32 = 92.0;

pub struct TablePluginState {
    roots: Vec<TableNode>,
    next_node_id: u64,
    pending_removals: Vec<BindingId>,
    pending_enabled: Vec<(BindingId, bool)>,
    pending_writes: Vec<(usize, u64)>,
    pending_svd_actions: Vec<PluginAction>,
    errors: Vec<String>,
    svd: SvdPanelState,
}

impl Default for TablePluginState {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            next_node_id: 1,
            pending_removals: Vec::new(),
            pending_enabled: Vec::new(),
            pending_writes: Vec::new(),
            pending_svd_actions: Vec::new(),
            errors: Vec::new(),
            svd: SvdPanelState::default(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedTableConfig {
    roots: Vec<SavedTableNode>,
    #[serde(default)]
    svd_path: Option<String>,
    #[serde(default)]
    svd_registers: Vec<SavedSvdRegister>,
}

#[derive(Deserialize)]
struct LegacyTableEntry {
    variable_name: String,
    variable_address: u64,
    display_name: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedTablePayload {
    Current(SavedTableConfig),
    Legacy(Vec<LegacyTableEntry>),
}

impl MemRWPlugin for TablePluginState {
    fn id(&self) -> &'static str {
        "table"
    }

    fn title(&self) -> &'static str {
        tr!("Table 变量与寄存器", "Table Variables and Registers")
    }

    fn icon(&self) -> &'static str {
        "📋"
    }

    fn native_window_title(&self) -> &'static str {
        "Table"
    }

    fn viewport_size(&self) -> egui::Vec2 {
        egui::vec2(1080.0, 620.0)
    }

    fn min_viewport_size(&self) -> egui::Vec2 {
        egui::vec2(720.0, 420.0)
    }

    fn supports_composite_variables(&self) -> bool {
        true
    }

    fn update(&mut self, ctx: PluginUpdateContext<'_>) -> Vec<PluginAction> {
        for root in &mut self.roots {
            root.update_values(ctx.pool, ctx.frame_data, format_value_into);
        }
        self.svd.update(
            ctx.register_data,
            ctx.connected,
            ctx.hardware_busy,
            ctx.egui_ctx,
        )
    }

    fn on_enabled_changed(&mut self, enabled: bool) -> Vec<PluginAction> {
        if !enabled {
            self.svd.clear_in_flight();
        }
        let mut bindings = Vec::new();
        for root in &self.roots {
            root.collect_enabled_bindings(&mut bindings);
        }
        bindings
            .into_iter()
            .map(|binding_id| PluginAction::SetVariableEnabled {
                binding_id,
                enabled,
            })
            .collect()
    }

    fn reset_data(&mut self) {
        for root in &mut self.roots {
            root.reset_values();
        }
        self.svd.reset_values();
    }

    fn render(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        if table_panel(ui, self, ctx.pool) {
            actions.push(PluginAction::OpenVariableTree {
                plugin_id: self.id().to_owned(),
                viewport_id: ctx.viewport_id,
            });
        }
        actions.extend(self.pending_enabled.drain(..).map(|(binding_id, enabled)| {
            PluginAction::SetVariableEnabled {
                binding_id,
                enabled,
            }
        }));
        actions.extend(
            self.pending_removals
                .drain(..)
                .map(|binding_id| PluginAction::RemoveVariable { binding_id }),
        );
        actions.extend(
            self.pending_writes
                .drain(..)
                .map(|(var_id, value)| PluginAction::WriteVariable { var_id, value }),
        );
        actions.extend(self.errors.drain(..).map(|message| PluginAction::Toast {
            level: ToastLevel::Error,
            message,
        }));
        actions.append(&mut self.pending_svd_actions);
        actions
    }

    fn add_variable_ui(
        &mut self,
        ui: &mut Ui,
        node_id: usize,
        default_name: &str,
        candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        pool: &mut VariablePool,
    ) -> Result<bool, String> {
        let name_id = ui.make_persistent_id(format!("table_add_name_{node_id}"));
        let name_default_id = ui.make_persistent_id(format!("table_add_name_default_{node_id}"));
        let mut display_name = temp_text_value(ui, name_id, name_default_id, default_name);

        ui.horizontal(|ui| {
            ui.label(tr!("显示名:", "Display name:"));
            ui.text_edit_singleline(&mut display_name);
        });
        let added = ui.button(tr!("添加到 Table", "Add to Table")).clicked();

        ui.data_mut(|data| data.insert_temp(name_id, display_name.clone()));
        if !added {
            return Ok(false);
        }
        let candidate = candidate()?;
        if self
            .roots
            .iter()
            .any(|root| root.matches_root(&candidate, pool))
        {
            return Err(tr!(
                "{} 已添加到 Table",
                "{} is already added to Table.",
                candidate.name
            ));
        }

        match TableNode::from_candidate(&candidate, display_name, pool, &mut self.next_node_id) {
            Ok(root) => {
                self.roots.push(root);
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }

    fn add_composite_candidate(
        &mut self,
        display_name: String,
        candidate: VariableCandidate,
        pool: &mut VariablePool,
    ) -> Result<bool, String> {
        if self
            .roots
            .iter()
            .any(|root| root.matches_root(&candidate, pool))
        {
            return Err(tr!(
                "{} 已添加到 Table",
                "{} is already added to Table.",
                candidate.name
            ));
        }
        match TableNode::from_candidate(&candidate, display_name, pool, &mut self.next_node_id) {
            Ok(root) => {
                self.roots.push(root);
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }

    fn save_config(&self, pool: &VariablePool) -> serde_json::Value {
        let config = SavedTableConfig {
            roots: self.roots.iter().map(|root| root.to_saved(pool)).collect(),
            svd_path: self.svd.path().map(|path| path.display().to_string()),
            svd_registers: self.svd.saved_registers(),
        };
        serde_json::to_value(config).unwrap_or(serde_json::Value::Null)
    }

    fn load_config(
        &mut self,
        payload: &serde_json::Value,
        pool: &mut VariablePool,
    ) -> Result<(), String> {
        let payload: SavedTablePayload =
            serde_json::from_value(payload.clone()).map_err(|error| error.to_string())?;
        let (saved_roots, svd_path, svd_registers) = match payload {
            SavedTablePayload::Current(config) => {
                (config.roots, config.svd_path, config.svd_registers)
            }
            SavedTablePayload::Legacy(entries) => (
                entries
                    .into_iter()
                    .map(|entry| SavedTableNode {
                        label: entry.display_name,
                        source_name: entry.variable_name.clone(),
                        source_address: entry.variable_address,
                        expanded: true,
                        variable: Some(SavedTableLeaf {
                            variable_name: entry.variable_name,
                            variable_address: entry.variable_address,
                            variable_type: None,
                            variable_size: None,
                            enabled: true,
                            refresh_hz: 10,
                        }),
                        children: Vec::new(),
                    })
                    .collect(),
                None,
                Vec::new(),
            ),
        };

        self.roots.clear();
        self.next_node_id = 1;
        for saved in saved_roots {
            self.roots
                .push(TableNode::from_saved(saved, pool, &mut self.next_node_id)?);
        }
        self.svd.set_saved_registers(svd_registers);
        if let Some(path) = svd_path.filter(|path| !path.is_empty()) {
            self.svd.queue_load_path(PathBuf::from(path));
        }
        Ok(())
    }
}

fn table_panel(ui: &mut Ui, state: &mut TablePluginState, pool: &VariablePool) -> bool {
    let mut open_tree = false;
    egui::Panel::left("table_variable_panel")
        .resizable(true)
        .default_size((ui.available_width() * 0.56).max(380.0))
        .size_range(340.0..=760.0)
        .show_inside(ui, |ui| {
            open_tree = render_variable_panel(ui, state, pool);
        });
    egui::CentralPanel::default().show_inside(ui, |ui| {
        state
            .pending_svd_actions
            .extend(render_svd_panel(ui, &mut state.svd));
    });
    open_tree
}

fn render_variable_panel(ui: &mut Ui, state: &mut TablePluginState, pool: &VariablePool) -> bool {
    let mut open_tree = false;
    ui.horizontal(|ui| {
        ui.heading(RichText::new(tr!("变量监控", "Variables")).size(15.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(tr!("打开变量树", "Open Variable Tree")).clicked() {
                open_tree = true;
            }
            let leaf_count = state.roots.iter().map(TableNode::leaf_count).sum::<usize>();
            ui.label(
                RichText::new(tr!(
                    "{} 组 / {} 个变量",
                    "{} groups / {} variables",
                    state.roots.len(),
                    leaf_count
                ))
                .size(10.5)
                .color(theme::muted_text(ui)),
            );
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(38.0);
        ui.add_sized(
            [180.0, 18.0],
            egui::Label::new(RichText::new(tr!("名称", "Name")).strong()),
        );
        ui.add_sized(
            [135.0, 18.0],
            egui::Label::new(RichText::new(tr!("当前值", "Current Value")).strong()),
        );
        ui.add_sized(
            [REFRESH_COL_WIDTH, 18.0],
            egui::Label::new(RichText::new(tr!("刷新频率", "Refresh Rate")).strong()),
        );
        ui.label(RichText::new(tr!("写入", "Write")).strong());
    });
    ui.separator();

    if state.roots.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(45.0);
            ui.label(
                RichText::new(tr!(
                    "暂无变量、结构体或数组",
                    "No variables, structs, or arrays"
                ))
                .color(theme::muted_text(ui)),
            );
            if ui.button(tr!("打开变量树", "Open Variable Tree")).clicked() {
                open_tree = true;
            }
        });
        return open_tree;
    }

    let mut remove_root = None;
    egui::ScrollArea::both()
        .id_salt("table_variable_tree_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (index, root) in state.roots.iter_mut().enumerate() {
                if render_node(
                    ui,
                    root,
                    0,
                    true,
                    pool,
                    &mut state.pending_enabled,
                    &mut state.pending_writes,
                    &mut state.errors,
                ) {
                    remove_root = Some(index);
                }
            }
        });
    if let Some(index) = remove_root {
        let root = state.roots.remove(index);
        root.collect_removals(&mut state.pending_removals);
    }
    open_tree
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    ui: &mut Ui,
    node: &mut TableNode,
    depth: usize,
    is_root: bool,
    pool: &VariablePool,
    enabled_changes: &mut Vec<(BindingId, bool)>,
    pending_writes: &mut Vec<(usize, u64)>,
    errors: &mut Vec<String>,
) -> bool {
    let mut remove = false;
    ui.push_id(node.id, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 16.0);
            if node.children.is_empty() {
                ui.add_space(20.0);
            } else if ui
                .small_button(if node.expanded { "▼" } else { "▶" })
                .clicked()
            {
                node.expanded = !node.expanded;
            }

            if let Some(leaf) = &mut node.leaf {
                let response = ui.checkbox(&mut leaf.enabled, "");
                if response.changed() {
                    enabled_changes.push((leaf.binding_id, leaf.enabled));
                }
            } else {
                let (symbol, enabled) = match node.check_state() {
                    CheckState::All => ("☑", true),
                    CheckState::Partial => ("▣", true),
                    CheckState::None => ("☐", true),
                    CheckState::Unavailable => ("—", false),
                };
                if ui
                    .add_enabled(enabled, egui::Button::new(symbol).frame(false))
                    .clicked()
                {
                    let target = node.check_state() != CheckState::All;
                    node.set_enabled_recursive(target, enabled_changes);
                }
            }

            let hover_text = if let Some(leaf) = &node.leaf
                && let Some(variable) = pool.get(leaf.variable_id)
            {
                format!(
                    "{} ({}) @ 0x{:X}",
                    variable.name,
                    variable.ext_type.label(),
                    variable.address
                )
            } else {
                format!("{} @ 0x{:X}", node.live_name(pool), node.live_address(pool))
            };
            let name_response = ui.add_sized(
                [180.0 - (depth as f32 * 8.0).min(80.0), 20.0],
                egui::Label::new(&node.label).truncate(),
            );
            name_response.on_hover_text(hover_text);

            if let Some(leaf) = &mut node.leaf {
                ui.add_sized(
                    [135.0, 20.0],
                    egui::Label::new(RichText::new(&leaf.current_value).monospace().size(11.0))
                        .truncate(),
                );
                ui.add_sized(
                    [REFRESH_COL_WIDTH, 20.0],
                    egui::DragValue::new(&mut leaf.refresh_hz)
                        .range(1..=60)
                        .speed(1)
                        .suffix(" Hz"),
                )
                .on_hover_text(tr!(
                    "仅控制 Table 当前值文本的刷新频率，不改变底层采集率",
                    "Only controls how often the Table current-value text refreshes; it does not change the underlying acquisition rate."
                ));
                let edit_response = ui.add(
                    egui::TextEdit::singleline(&mut leaf.edit_buffer)
                        .id(egui::Id::new(("table_write", node.id)))
                        .desired_width(72.0)
                        .font(egui::TextStyle::Monospace),
                );
                let submit = ui.small_button(tr!("写", "Write")).clicked()
                    || (edit_response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter)));
                if submit {
                    if let Some(variable) = pool.get(leaf.variable_id) {
                        match validate_write(&leaf.edit_buffer, &variable.ext_type) {
                            Ok(value) => pending_writes.push((leaf.variable_id, value)),
                            Err(error) => errors.push(error),
                        }
                    }
                }
            } else {
                ui.add_sized(
                    [135.0, 20.0],
                    egui::Label::new(
                        RichText::new(tr!("{} 个变量", "{} variables", node.leaf_count()))
                            .size(10.5)
                            .color(theme::muted_text(ui)),
                    ),
                );
                ui.add_space(REFRESH_COL_WIDTH);
            }

            if is_root
                && ui
                    .small_button(RichText::new(tr!("删除", "Delete")).color(theme::danger_text(ui)))
                    .clicked()
            {
                remove = true;
            }
        });
    });

    if node.expanded {
        for child in &mut node.children {
            render_node(
                ui,
                child,
                depth + 1,
                false,
                pool,
                enabled_changes,
                pending_writes,
                errors,
            );
        }
    }
    remove
}

fn parse_unsigned_radix(input: &str) -> Result<u64, std::num::ParseIntError> {
    if let Some(hex) = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
    } else {
        input.parse::<u64>()
    }
}

fn parse_signed_radix(input: &str) -> Result<i64, std::num::ParseIntError> {
    if let Some(hex) = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16)
    } else if let Some(hex) = input
        .strip_prefix("-0x")
        .or_else(|| input.strip_prefix("-0X"))
    {
        i64::from_str_radix(&format!("-{hex}"), 16)
    } else {
        input.parse::<i64>()
    }
}

fn validate_write(input: &str, ext_type: &ExtendType) -> Result<u64, String> {
    let value = input.trim();
    if value.is_empty() {
        return Err(tr!("请输入值", "Please enter a value.").to_owned());
    }
    match ext_type {
        ExtendType::U8 => parse_unsigned_radix(value)
            .ok()
            .and_then(|v| u8::try_from(v).ok())
            .map(u64::from)
            .ok_or_else(|| tr!("超出 u8 范围 (0-255)", "Out of u8 range (0-255)").to_owned()),
        ExtendType::I8 => parse_signed_radix(value)
            .ok()
            .and_then(|v| i8::try_from(v).ok())
            .map(|v| v as u64)
            .ok_or_else(|| {
                tr!("超出 i8 范围 (-128~127)", "Out of i8 range (-128..127)").to_owned()
            }),
        ExtendType::U16 => parse_unsigned_radix(value)
            .ok()
            .and_then(|v| u16::try_from(v).ok())
            .map(u64::from)
            .ok_or_else(|| tr!("超出 u16 范围", "Out of u16 range").to_owned()),
        ExtendType::I16 => parse_signed_radix(value)
            .ok()
            .and_then(|v| i16::try_from(v).ok())
            .map(|v| v as u64)
            .ok_or_else(|| tr!("超出 i16 范围", "Out of i16 range").to_owned()),
        ExtendType::U32 => parse_unsigned_radix(value)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
            .map(u64::from)
            .ok_or_else(|| tr!("超出 u32 范围", "Out of u32 range").to_owned()),
        ExtendType::I32 => parse_signed_radix(value)
            .ok()
            .and_then(|v| i32::try_from(v).ok())
            .map(|v| v as u64)
            .ok_or_else(|| tr!("超出 i32 范围", "Out of i32 range").to_owned()),
        ExtendType::U64 => parse_unsigned_radix(value)
            .map_err(|_| tr!("超出 u64 范围", "Out of u64 range").to_owned()),
        ExtendType::I64 => parse_signed_radix(value)
            .map(|v| v as u64)
            .map_err(|_| tr!("超出 i64 范围", "Out of i64 range").to_owned()),
        ExtendType::Float => value
            .parse::<f32>()
            .map(|v| u64::from(v.to_bits()))
            .map_err(|_| tr!("无效的 float", "Invalid float").to_owned()),
        ExtendType::Double => value
            .parse::<f64>()
            .map(f64::to_bits)
            .map_err(|_| tr!("无效的 double", "Invalid double").to_owned()),
        ExtendType::Other => Err(tr!(
            "Other 类型不支持写入",
            "Writing is not supported for the Other type."
        )
        .to_owned()),
    }
}

fn format_value_into(data: &[u8], ext_type: &ExtendType, output: &mut String) {
    if data.is_empty() {
        output.clear();
        output.push_str("--");
        return;
    }
    ext_type.format_le_into(data, output);
}

#[cfg(test)]
mod tests {
    use super::{SavedTablePayload, TablePluginState, validate_write};
    use crate::dwarf::types::ExtendType;
    use crate::model::VariablePool;
    use crate::ui::plugin::{MemRWPlugin, PluginAction, VariableCandidate};

    #[test]
    fn validates_integer_write_ranges_and_hex_inputs() {
        assert_eq!(validate_write("255", &ExtendType::U8), Ok(255));
        assert_eq!(validate_write("0xFF", &ExtendType::U8), Ok(255));
        assert!(validate_write("256", &ExtendType::U8).is_err());
        assert!(validate_write("0x100", &ExtendType::U8).is_err());
        assert_eq!(validate_write("-1", &ExtendType::I8), Ok(u64::MAX));
        assert_eq!(
            validate_write("-0x80", &ExtendType::I8),
            Ok((-128_i8) as u64)
        );
        assert_eq!(
            validate_write("0x1234ABCD", &ExtendType::U32),
            Ok(0x1234_ABCD)
        );
    }

    #[test]
    fn pause_disables_only_checked_leaf_bindings_and_resume_restores_them() {
        let mut pool = VariablePool::default();
        let mut state = TablePluginState::default();
        let candidate = VariableCandidate {
            label: "root".into(),
            name: "root".into(),
            address: 0x2000_0000,
            ext_type: ExtendType::Other,
            size: 8,
            children: vec![
                VariableCandidate {
                    label: "a".into(),
                    name: "root.a".into(),
                    address: 0x2000_0000,
                    ext_type: ExtendType::U32,
                    size: 4,
                    children: Vec::new(),
                },
                VariableCandidate {
                    label: "b".into(),
                    name: "root.b".into(),
                    address: 0x2000_0004,
                    ext_type: ExtendType::U32,
                    size: 4,
                    children: Vec::new(),
                },
            ],
        };
        state
            .add_composite_candidate("root".into(), candidate, &mut pool)
            .unwrap();
        let binding_a = state.roots[0].children[0].leaf.as_ref().unwrap().binding_id;
        state.roots[0].children[1].leaf.as_mut().unwrap().enabled = false;

        let pause_actions = state.on_enabled_changed(false);
        assert_eq!(pause_actions.len(), 1);
        assert!(matches!(
            pause_actions[0],
            PluginAction::SetVariableEnabled {
                binding_id,
                enabled: false
            } if binding_id == binding_a
        ));

        let resume_actions = state.on_enabled_changed(true);
        assert_eq!(resume_actions.len(), 1);
        assert!(matches!(
            resume_actions[0],
            PluginAction::SetVariableEnabled {
                binding_id,
                enabled: true
            } if binding_id == binding_a
        ));
    }

    #[test]
    fn accepts_legacy_flat_table_configuration() {
        let payload = serde_json::json!([{
            "variable_name": "counter",
            "variable_address": 536870912,
            "display_name": "Counter"
        }]);

        assert!(matches!(
            serde_json::from_value::<SavedTablePayload>(payload).unwrap(),
            SavedTablePayload::Legacy(entries) if entries.len() == 1
        ));
    }
}
