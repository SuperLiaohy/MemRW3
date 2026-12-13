use std::collections::HashMap;

use eframe::egui::{self, ComboBox, RichText, TextEdit, Ui};

use crate::dwarf::model::{DwarfModel, NodeId, NodeLocation};
use crate::model::ScalarType;
use crate::tr;
use crate::ui::theme;
use crate::ui::variable_tree_state::{NodeEditConfig, parse_address_input};
use crate::ui::widgets::stable_selectable_value;

pub fn vari_properties_ui(
    ui: &mut Ui,
    model: &DwarfModel,
    node_id: NodeId,
    config: &mut NodeEditConfig,
    selected_array_indices: &mut HashMap<NodeId, u64>,
    targets: crate::ui::host::VariableTargets,
    add_config_ui: impl FnOnce(&mut Ui, &str, &NodeEditConfig) -> bool,
) -> bool {
    let Some(node) = model.node(node_id) else {
        return false;
    };

    ui.label(
        RichText::new(tr!("节点属性", "Node Properties"))
            .strong()
            .size(13.0),
    );
    ui.separator();

    let mut return_val = false;
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));

    egui::ScrollArea::vertical()
        .id_salt(("vari_properties_scroll", ui.ctx().viewport_id()))
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());

            // ── BASIC section (read-only, aligned 2-column Grid) ──
            ui.label(
                RichText::new(tr!("基本信息", "Basic"))
                    .strong()
                    .size(12.0)
                    .color(theme::muted_text(ui)),
            );
            ui.add_space(2.0);

            let parent_array = model.parent_array_info(node_id);
            let mut array_index_changed = false;
            egui::Grid::new(("vari_props_basic_grid", node_id))
                .num_columns(2)
                .spacing([10.0, 4.0])
                .min_col_width(68.0)
                .show(ui, |ui| {
                    if let Some((_, count, _)) = parent_array {
                        let mut current_idx = selected_array_indices
                            .get(&node_id)
                            .copied()
                            .unwrap_or(0)
                            .min(count.saturating_sub(1));
                        ui.label(tr!("名称:", "Name:"));
                        ui.monospace(format!("[{current_idx}]"));
                        ui.end_row();

                        ui.label(tr!("下标:", "Index:"));
                        if ui
                            .add(
                                egui::DragValue::new(&mut current_idx)
                                    .range(0..=(count.saturating_sub(1)))
                                    .speed(1)
                                    .prefix("[")
                                    .suffix("]"),
                            )
                            .changed()
                        {
                            selected_array_indices.insert(node_id, current_idx);
                            array_index_changed = true;
                        }
                        ui.end_row();
                    } else {
                        ui.label(tr!("名称:", "Name:"));
                        ui.monospace(&node.name);
                        ui.end_row();
                    }

                    if array_index_changed {
                        config.sync_from_model(model, node_id, selected_array_indices, true);
                    }

                    let offset_label = match node.location {
                        NodeLocation::Absolute(addr) => format!("0x{addr:X}"),
                        NodeLocation::FieldOffset(off) => format!("+0x{off:X}"),
                        NodeLocation::ArrayPrototype => {
                            let idx = selected_array_indices.get(&node_id).copied().unwrap_or(0);
                            let stride = parent_array.map(|(_, _, s)| s).unwrap_or(0);
                            format!("+0x{:X}", idx.saturating_mul(stride))
                        }
                    };
                    ui.label(tr!("地址/偏移:", "Offset:"));
                    ui.monospace(offset_label);
                    ui.end_row();

                    ui.label(tr!("大小:", "Size:"));
                    ui.label(tr!("{} 字节", "{} bytes", node.size));
                    ui.end_row();

                    ui.label(tr!("类型:", "Type:"));
                    ui.monospace(&node.type_name);
                    ui.end_row();
                });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // ── EXTEND section (editable address & scalar type, aligned Grid) ──
            ui.label(
                RichText::new(tr!("采集配置", "Acquisition Config"))
                    .strong()
                    .size(12.0)
                    .color(theme::muted_text(ui)),
            );
            ui.add_space(2.0);

            egui::Grid::new(("vari_props_extend_grid", node_id))
                .num_columns(2)
                .spacing([10.0, 5.0])
                .min_col_width(68.0)
                .show(ui, |ui| {
                    ui.label(tr!("符号路径:", "Symbol:"));
                    ui.add(egui::Label::new(RichText::new(&config.name).monospace().size(11.5)).wrap());
                    ui.end_row();

                    ui.label(tr!("地址:", "Address:"));
                    ui.horizontal(|ui| {
                        let response = ui.add(
                            TextEdit::singleline(&mut config.address_draft)
                                .desired_width(136.0)
                                .font(egui::TextStyle::Monospace)
                                .hint_text("0x20000000"),
                        );
                        if response.changed() {
                            if let Some(parsed) = parse_address_input(&config.address_draft) {
                                config.address = parsed;
                                config.address_valid = true;
                                config.address_overridden = true;
                            } else {
                                config.address_valid = false;
                            }
                        }
                        if config.address_overridden
                            && ui
                                .small_button("↺")
                                .on_hover_text(tr!("恢复 DWARF 计算地址", "Restore DWARF address"))
                                .clicked()
                        {
                            config.sync_from_model(model, node_id, selected_array_indices, true);
                        }
                    });
                    ui.end_row();

                    ui.label(tr!("标量类型:", "Scalar:"));
                    let prev_type = config.ext_type;
                    ComboBox::from_id_salt("extend_type_combo")
                        .selected_text(config.ext_type.label())
                        .width(120.0)
                        .truncate()
                        .show_ui(ui, |ui| {
                            stable_selectable_value(ui, &mut config.ext_type, ScalarType::U8, "u8");
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::U16,
                                "u16",
                            );
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::U32,
                                "u32",
                            );
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::U64,
                                "u64",
                            );
                            stable_selectable_value(ui, &mut config.ext_type, ScalarType::I8, "i8");
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::I16,
                                "i16",
                            );
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::I32,
                                "i32",
                            );
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::I64,
                                "i64",
                            );
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::Float,
                                "float",
                            );
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::Double,
                                "double",
                            );
                            stable_selectable_value(
                                ui,
                                &mut config.ext_type,
                                ScalarType::Other,
                                "other",
                            );
                        });
                    if config.ext_type != prev_type {
                        config.size = config.ext_type.byte_size().unwrap_or(node.size);
                    }
                    ui.end_row();

                    ui.label(tr!("读取字节:", "Read size:"));
                    ui.label(tr!("{} 字节", "{} bytes", config.size));
                    ui.end_row();
                });

            if !config.address_valid {
                ui.label(
                    RichText::new(tr!(
                        "请输入有效地址（十进制或 0x 开头十六进制）",
                        "Enter a valid address (decimal or 0x-prefixed hex)"
                    ))
                    .color(theme::danger_text(ui))
                    .size(11.0),
                );
            }

            if !(targets.scalar || targets.composite && model.is_expandable_composite(node_id)){
                return;
            }
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // ── ADD section ──
            ui.label(
                RichText::new(tr!("添加到当前插件", "Add to Plugin"))
                    .strong()
                    .size(12.0)
                    .color(theme::muted_text(ui)),
            );
            ui.add_space(2.0);

            let supported = if config.ext_type == ScalarType::Other {
                targets.composite && model.is_expandable_composite(node_id)
            } else {
                targets.scalar
            };
            if !config.address_valid {
                ui.label(
                    RichText::new(tr!(
                        "请先修正无效地址后再添加",
                        "Fix the invalid address before adding"
                    ))
                    .color(theme::danger_text(ui))
                    .size(11.5),
                );
            } else if !supported {
                ui.label(
                    RichText::new(tr!(
                        "当前类型不可添加到该插件",
                        "This type cannot be added to this plugin"
                    ))
                    .color(theme::danger_text(ui))
                    .size(11.5),
                );
            } else {
                let default_name = config.name.clone();
                if config.ext_type == ScalarType::Other {
                    ui.label(
                        RichText::new(tr!(
                            "点击下方按钮选择要展开的成员与数组切片（数组默认前 32 项，上限 512 叶子）",
                            "Select members and array slices below (arrays default to 32 items, limit 512 leaves)"
                        ))
                        .color(theme::muted_text(ui))
                        .size(11.0),
                    );
                } else if node.children.is_empty() {
                    ui.label(
                        RichText::new(tr!(
                            "提示：在左侧树中双击标量叶子可直接使用默认设置快速添加",
                            "Tip: double-click a scalar leaf in the tree for quick-add"
                        ))
                        .color(theme::muted_text(ui))
                        .size(10.5),
                    );
                }
                return_val = add_config_ui(ui, &default_name, config);
            }
        });

    return_val
}
