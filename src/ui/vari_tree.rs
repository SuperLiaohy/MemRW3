use std::collections::{HashMap, HashSet};

use eframe::egui::{self, RichText, Ui};
use egui_ltreeview::{Action, NodeBuilder, RowLayout, TreeView, TreeViewBuilder, TreeViewState};

use crate::dwarf::model::{DwarfModel, NodeId};
use crate::tr;
use crate::ui::theme;
use crate::ui::variable_tree_state::{TreeEntryId, VariableTreeState};
use crate::ui::widgets::{TOOLBAR_BUTTON_HEIGHT, segmented_control};

/// Render the pinned search bar and single scrollable DWARF tree.
/// Returns `Some(node_id)` when the user activates (double-clicks / presses Enter on) a node.
pub fn vari_tree_ui(ui: &mut Ui, state: &mut VariableTreeState) -> Option<NodeId> {
    let prev_mode = state.search_mode;

    // Pinned search & filter bar (never scrolls away)
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let has_query = !state.search_text.is_empty();
        let right_controls_w = 54.0 + if has_query { 24.0 } else { 0.0 } + 114.0;
        let input_w = (ui.available_width() - right_controls_w).max(110.0);
        let text_response = ui.add_sized(
            [input_w, TOOLBAR_BUTTON_HEIGHT],
            egui::TextEdit::singleline(&mut state.search_text).hint_text(tr!(
                "搜索符号或路径，如 s_abc.a / buf[0]",
                "Search symbol or path, e.g. s_abc.a / buf[0]"
            )),
        );
        if has_query
            && ui
                .add_sized([20.0, TOOLBAR_BUTTON_HEIGHT], egui::Button::new("×"))
                .on_hover_text(tr!("清除搜索", "Clear search"))
                .clicked()
        {
            state.search_text.clear();
            state.search_mode = false;
        }
        if ui
            .add_sized(
                [50.0, TOOLBAR_BUTTON_HEIGHT],
                egui::Button::new(RichText::new(tr!("搜索", "Find")).size(12.0)),
            )
            .clicked()
            || (text_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        {
            state.perform_search();
            state.search_mode = true;
        }
        let search_tab_label = if state.search_mode && !state.search_results.is_empty() {
            format!("{} ({})", tr!("结果", "Hit"), state.search_results.len())
        } else {
            tr!("结果", "Hit").to_owned()
        };
        segmented_control(
            ui,
            &mut state.search_mode,
            &[
                (false, tr!("全部", "All"), 46.0),
                (true, search_tab_label.as_str(), 62.0),
            ],
        );
    });

    if prev_mode && !state.search_mode {
        state.needs_all_reset = true;
    }

    if state.search_mode {
        if state.search_text.trim().is_empty() {
            ui.label(
                RichText::new(tr!(
                    "请输入关键字或路径后按 Enter 或点击搜索",
                    "Enter a keyword or path, then press Enter or click Find"
                ))
                .size(11.0)
                .color(theme::muted_text(ui)),
            );
        } else if state.search_results.is_empty() {
            ui.label(
                RichText::new(tr!("未找到匹配项", "No matching results"))
                    .size(11.0)
                    .color(theme::muted_text(ui)),
            );
        }
    }

    ui.add_space(2.0);
    let scroll_target = state.scroll_target_id.take();
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));

    let final_offset = scroll_target.map(|target_id| {
        let row_h = 22.0;
        let count_before = state.count_nodes_before(target_id);
        ((count_before as f32 * row_h) - avail.y / 2.0 + row_h / 2.0).max(0.0)
    });

    let mut scroll_area = egui::ScrollArea::both()
        .id_salt(("vari_tree_scroll", ui.ctx().viewport_id()))
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y);
    if let Some(offset) = final_offset {
        scroll_area = scroll_area.vertical_scroll_offset(offset);
    }
    let mut activated_node = None;
    scroll_area.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        if state.model.cus.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(32.0);
                ui.label(
                    RichText::new(tr!(
                        "请先在上方选择并加载固件 ELF 文件",
                        "Select and load a firmware ELF file above first."
                    ))
                    .size(12.0)
                    .color(theme::muted_text(ui)),
                );
            });
        } else {
            activated_node = show_tree(ui, state);
        }
    });
    activated_node
}

fn show_tree(ui: &mut Ui, state: &mut VariableTreeState) -> Option<NodeId> {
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

    let mut activated = None;
    for action in actions {
        match action {
            Action::SetSelected(ids) => {
                state.selected_node = ids.into_iter().find_map(|entry| match entry {
                    TreeEntryId::Node(id) => Some(id),
                    TreeEntryId::Cu(_) => None,
                });
            }
            Action::Activate(activate) => {
                if let Some(node_id) = activate.selected.into_iter().find_map(|entry| match entry {
                    TreeEntryId::Node(id) => Some(id),
                    TreeEntryId::Cu(_) => None,
                }) {
                    state.selected_node = Some(node_id);
                    activated = Some(node_id);
                }
            }
            _ => {}
        }
    }
    activated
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
        RichText::new(display_name)
            .background_color(highlight_bg)
            .into()
    } else {
        RichText::new(display_name).into()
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
