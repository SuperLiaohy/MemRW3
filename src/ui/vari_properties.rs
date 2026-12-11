use std::collections::HashMap;

use eframe::egui::{self, ComboBox, RichText, TextEdit, Ui};

use crate::dwarf::model::{DwarfModel, NodeId, NodeLocation};
use crate::model::ScalarType;
use crate::tr;
use crate::ui::theme;
use crate::ui::variable_tree_state::{NodeEditConfig, parse_address_input};

pub fn vari_properties_ui(
    ui: &mut Ui,
    model: &DwarfModel,
    node_id: NodeId,
    config: &mut NodeEditConfig,
    selected_array_indices: &mut HashMap<NodeId, u64>,
    allow_composite: bool,
    add_config_ui: impl FnOnce(&mut Ui, &str, &NodeEditConfig) -> bool,
) -> bool {
    let Some(node) = model.node(node_id) else {
        return false;
    };

    ui.heading(tr!("属性", "Properties"));
    ui.separator();

    let mut return_val = false;

    egui::ScrollArea::vertical()
        .id_salt("vari_properties_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            // ── BASIC section (read-only, shows immutable DWARF info) ──
            ui.label(RichText::new(tr!("基本信息", "Basic")).strong().size(13.0));
            ui.separator();

            let parent_array = model.parent_array_info(node_id);
            let mut array_index_changed = false;
            if let Some((_, count, _)) = parent_array {
                let mut current_idx = selected_array_indices
                    .get(&node_id)
                    .copied()
                    .unwrap_or(0)
                    .min(count.saturating_sub(1));
                ui.horizontal(|ui| {
                    ui.label(tr!("名称:", "Name:"));
                    ui.label(format!("[{current_idx}]"));
                });
                ui.horizontal(|ui| {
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
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label(tr!("名称:", "Name:"));
                    ui.label(&node.name);
                });
            }

            // Immediately sync computed path/address in the same frame so there is zero 1-frame lag.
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
            ui.horizontal(|ui| {
                ui.label(tr!("地址(偏移):", "Address (offset):"));
                ui.label(offset_label);
            });
            ui.horizontal(|ui| {
                ui.label(tr!("大小:", "Size:"));
                ui.label(node.size.to_string());
            });
            ui.horizontal(|ui| {
                ui.label(tr!("类型:", "Type:"));
                ui.label(&node.type_name);
            });

            ui.add_space(8.0);

            // ── EXTEND section (editable address & scalar type) ──
            ui.label(RichText::new(tr!("扩展设置", "Extend")).strong().size(13.0));
            ui.separator();

            ui.horizontal(|ui| {
                ui.label(tr!("符号路径:", "Symbol:"));
                ui.label(&config.name);
            });

            ui.horizontal(|ui| {
                ui.label(tr!("地址:", "Address:"));
                let response = ui.add(
                    TextEdit::singleline(&mut config.address_draft)
                        .desired_width(150.0)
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

            ui.horizontal(|ui| {
                ui.label(tr!("大小:", "Size:"));
                ui.label(config.size.to_string());
            });

            ui.horizontal(|ui| {
                ui.label(tr!("类型:", "Type:"));
                let prev_type = config.ext_type;
                ComboBox::from_id_salt("extend_type_combo")
                    .selected_text(config.ext_type.label())
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut config.ext_type, ScalarType::U8, "u8");
                        ui.selectable_value(&mut config.ext_type, ScalarType::U16, "u16");
                        ui.selectable_value(&mut config.ext_type, ScalarType::U32, "u32");
                        ui.selectable_value(&mut config.ext_type, ScalarType::U64, "u64");
                        ui.selectable_value(&mut config.ext_type, ScalarType::I8, "i8");
                        ui.selectable_value(&mut config.ext_type, ScalarType::I16, "i16");
                        ui.selectable_value(&mut config.ext_type, ScalarType::I32, "i32");
                        ui.selectable_value(&mut config.ext_type, ScalarType::I64, "i64");
                        ui.selectable_value(&mut config.ext_type, ScalarType::Float, "float");
                        ui.selectable_value(&mut config.ext_type, ScalarType::Double, "double");
                        ui.selectable_value(&mut config.ext_type, ScalarType::Other, "other");
                    });
                if config.ext_type != prev_type {
                    // Switching back to `Other` restores the DWARF node's true byte size.
                    config.size = config.ext_type.byte_size().unwrap_or(node.size);
                }
            });

            ui.add_space(8.0);

            // ── ADD section ──
            ui.label(RichText::new(tr!("添加", "Add")).strong().size(13.0));
            ui.separator();

            let composite = model.is_expandable_composite(node_id);
            if !config.address_valid {
                ui.label(
                    RichText::new(tr!(
                        "请先修正无效地址后再添加",
                        "Fix the invalid address before adding"
                    ))
                    .color(theme::danger_text(ui))
                    .size(12.0),
                );
            } else if config.ext_type == ScalarType::Other && !(allow_composite && composite) {
                ui.label(
                    RichText::new(tr!(
                        "当前类型不可添加到该插件",
                        "This type cannot be added to this plugin"
                    ))
                    .color(theme::danger_text(ui))
                    .size(12.0),
                );
            } else {
                // Default label uses the clean symbol path rather than baking a mutable address.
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
                }
                return_val = add_config_ui(ui, &default_name, config);
            }
        });

    return_val
}
