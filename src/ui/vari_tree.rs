use std::collections::{HashMap, HashSet};

use eframe::egui::{self, Ui};
use egui_ltreeview::{Action, NodeBuilder, RowLayout, TreeView, TreeViewBuilder, TreeViewState};

use crate::dwarf::model::{DwarfModel, NodeId};
use crate::tr;
use crate::ui::theme;
use crate::ui::variable_tree_state::{TreeEntryId, VariableTreeState};

pub fn vari_tree_ui(ui: &mut Ui, state: &mut VariableTreeState) {
    ui.horizontal(|ui| {
        let text_response = ui.add(
            egui::TextEdit::singleline(&mut state.search_text).hint_text(tr!(
                "搜索符号或路径，如 s_abc.a / buf[0]",
                "Search symbol or path, e.g. s_abc.a / buf[0]"
            )),
        );
        if ui.button(tr!("搜索", "Search")).clicked()
            || (text_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        {
            state.perform_search();
            state.search_mode = true;
        }
    });

    let prev_mode = state.search_mode;
    ui.horizontal(|ui| {
        ui.selectable_value(&mut state.search_mode, false, tr!("全部", "All"));
        ui.selectable_value(&mut state.search_mode, true, tr!("搜索", "Search"));
    });
    if prev_mode && !state.search_mode {
        state.needs_all_reset = true;
    }

    if state.search_mode {
        if state.search_text.trim().is_empty() {
            ui.label(
                egui::RichText::new(tr!(
                    "请输入关键字或路径后点击搜索",
                    "Enter a keyword or path and click Search"
                ))
                .color(theme::muted_text(ui)),
            );
        } else if state.search_results.is_empty() {
            ui.label(
                egui::RichText::new(tr!("未找到匹配项", "No matching results"))
                    .color(theme::muted_text(ui)),
            );
        }
    }

    let scroll_target = state.scroll_target_id.take();
    let viewport_h = ui.available_height();

    let final_offset = scroll_target.map(|target_id| {
        let row_h = 24.0;
        let count_before = state.count_nodes_before(target_id);
        ((count_before as f32 * row_h) - viewport_h / 2.0 + row_h / 2.0).max(0.0)
    });

    let mut scroll_area = egui::ScrollArea::vertical().id_salt("vari_tree_scroll");
    if let Some(offset) = final_offset {
        scroll_area = scroll_area.vertical_scroll_offset(offset);
    }
    scroll_area.show(ui, |ui| {
        show_tree(ui, state);
    });
}

fn show_tree(ui: &mut Ui, state: &mut VariableTreeState) {
    if state.needs_all_reset {
        state.tree_state = TreeViewState::default();
        state.needs_all_reset = false;
    }

    let highlight: Option<&HashSet<NodeId>> = if state.search_mode {
        Some(&state.search_result_set)
    } else {
        None
    };

    let highlight_bg = theme::palette(ui).accent_weak;
    let model = &state.model;
    let search_mode = state.search_mode;
    let matched_cus = &state.search_matched_cus;
    let array_indices = &state.selected_array_indices;

    let (_response, actions) = TreeView::new(ui.make_persistent_id("dwarf_tree"))
        .row_layout(RowLayout::Compact)
        .show_state(ui, &mut state.tree_state, |builder| {
            for (cu_idx, cu) in model.cus.iter().enumerate() {
                if cu.variables.is_empty() {
                    continue;
                }
                if search_mode && !matched_cus.contains(&cu_idx) {
                    continue;
                }
                let cu_name = cu.cu_name.clone();
                builder.node(
                    NodeBuilder::dir(TreeEntryId::Cu(cu_idx))
                        .label_ui(move |ui| {
                            ui.add(egui::Label::new(cu_name.clone()).selectable(false));
                        })
                        .default_open(false),
                );
                for &var_id in &cu.variables {
                    build_node_recursive(
                        builder,
                        model,
                        var_id,
                        highlight,
                        highlight_bg,
                        array_indices,
                    );
                }
                builder.close_dir();
            }
        });

    for action in actions {
        if let Action::SetSelected(ids) = action {
            state.selected_node = ids.into_iter().find_map(|entry| match entry {
                TreeEntryId::Node(id) => Some(id),
                TreeEntryId::Cu(_) => None,
            });
        }
    }
}

fn build_node_recursive(
    builder: &mut TreeViewBuilder<TreeEntryId>,
    model: &DwarfModel,
    node_id: NodeId,
    highlight_ids: Option<&HashSet<NodeId>>,
    highlight_bg: egui::Color32,
    array_indices: &HashMap<NodeId, u64>,
) {
    let Some(node) = model.node(node_id) else {
        return;
    };
    let display_name = if node.is_array_prototype() {
        let index = array_indices.get(&node_id).copied().unwrap_or(0);
        format!("[{index}]")
    } else {
        node.name.clone()
    };

    let label: egui::WidgetText = if highlight_ids.is_some_and(|h| h.contains(&node_id)) {
        egui::RichText::new(display_name)
            .background_color(highlight_bg)
            .into()
    } else {
        egui::RichText::new(display_name).into()
    };

    if node.children.is_empty() {
        builder.leaf(TreeEntryId::Node(node_id), label);
    } else {
        builder.node(
            NodeBuilder::dir(TreeEntryId::Node(node_id))
                .label_ui(move |ui| {
                    ui.add(egui::Label::new(label.clone()).selectable(false));
                })
                .default_open(false),
        );
        for &child_id in &node.children {
            build_node_recursive(
                builder,
                model,
                child_id,
                highlight_ids,
                highlight_bg,
                array_indices,
            );
        }
        builder.close_dir();
    }
}
