use super::*;

use super::code::normalize_code_address_for_isa;
use super::source_paths::{breakpoint_label, short_path};
use super::toolbar::{
    stable_left_selectable_label_sized, stable_selectable_label_sized, stable_selectable_value,
};
use crate::model::BreakpointStatus;
use crate::ui::theme;
use crate::ui::widgets::left_truncated_label;

pub(super) fn render_navigator(ui: &mut Ui, state: &mut DebugPluginState) {
    let tab_w = ((ui.available_width() - 4.0) * 0.5).max(56.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        stable_selectable_value(
            ui,
            &mut state.navigator_tab,
            NavigatorTab::Project,
            tr!("工程", "Project"),
            tab_w,
        );
        stable_selectable_value(
            ui,
            &mut state.navigator_tab,
            NavigatorTab::Breakpoints,
            &tr!(
                "断点 ({})",
                "Breakpoints ({})",
                state.snapshot.breakpoints.len()
            ),
            tab_w,
        );
    });
    ui.separator();
    match state.navigator_tab {
        NavigatorTab::Project => render_project(ui, state),
        NavigatorTab::Breakpoints => render_breakpoints(ui, state),
    }
}

pub(super) fn render_breakpoints(ui: &mut Ui, state: &mut DebugPluginState) {
    let capacity_label = if let Some(capacity) = state.snapshot.breakpoint_capacity {
        let isa = state.snapshot.instruction_set;
        let used = state
            .snapshot
            .breakpoints
            .iter()
            .filter(|breakpoint| breakpoint.verified)
            .filter_map(|breakpoint| breakpoint.address)
            .map(|addr| normalize_code_address_for_isa(addr, isa))
            .collect::<HashSet<u64>>()
            .len();
        tr!(
            "硬件断点 {}/{}",
            "Hardware breakpoints {}/{}",
            used,
            capacity
        )
    } else {
        tr!("硬件断点 --/--", "Hardware breakpoints --/--").to_owned()
    };
    let cap_w = ui.available_width().max(1.0);
    left_truncated_label(
        ui,
        egui::vec2(cap_w, 18.0),
        RichText::new(capacity_label)
            .size(11.0)
            .color(theme::muted_text(ui)),
    );
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    egui::ScrollArea::vertical()
        .id_salt("debug_breakpoints")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if state.snapshot.breakpoints.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new(tr!(
                            "暂无断点，在源码行号栏单击或按 F9 添加",
                            "No breakpoints. Click the source gutter or press F9 to add one."
                        ))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                    );
                });
                return;
            }
            ui.spacing_mut().item_spacing.y = 4.0;
            for breakpoint in state.snapshot.breakpoints.clone() {
                let _ = render_breakpoint_card(ui, state, &breakpoint);
            }
        });
}

fn breakpoint_status_line(breakpoint: &BreakpointView, ui: &Ui) -> (String, egui::Color32) {
    let colors = theme::palette(ui);
    if let Some(message) = breakpoint.display_message() {
        let color = if matches!(breakpoint.status, BreakpointStatus::Error(_)) {
            colors.danger
        } else if breakpoint.verified {
            colors.text_muted
        } else {
            colors.warning
        };
        return (message, color);
    }
    match &breakpoint.status {
        BreakpointStatus::Disabled => (tr!("已禁用", "Disabled").to_owned(), colors.text_muted),
        BreakpointStatus::Installed => (tr!("已安装", "Installed").to_owned(), colors.success),
        BreakpointStatus::Pending => (tr!("待解析", "Pending").to_owned(), colors.text_muted),
        BreakpointStatus::PendingDebugStart => (
            tr!(
                "已解析；启动调试后安装",
                "Resolved; installs when debugging starts"
            )
            .to_owned(),
            colors.warning,
        ),
        BreakpointStatus::PendingConnect => (
            tr!(
                "已解析；连接目标后安装",
                "Resolved; installs when target connects"
            )
            .to_owned(),
            colors.warning,
        ),
        BreakpointStatus::Error(err) => (err.clone(), colors.danger),
    }
}

fn breakpoint_address_line(breakpoint: &BreakpointView) -> String {
    if let Some(address) = breakpoint.address {
        let resolved = breakpoint
            .resolved_source
            .as_ref()
            .map(|source| {
                format!(
                    "{}:{}",
                    short_path(&source.path),
                    source.line.unwrap_or_default()
                )
            })
            .unwrap_or_else(|| tr!("指令地址", "Instruction address").to_owned());
        format!("→ {resolved} @ 0x{address:08X}")
    } else {
        tr!("→ 待解析地址", "→ Unresolved address").to_owned()
    }
}

pub(super) fn render_breakpoint_card(
    ui: &mut Ui,
    state: &mut DebugPluginState,
    breakpoint: &BreakpointView,
) -> egui::Rect {
    let colors = theme::palette(ui);
    let card_w = ui.available_width().max(1.0);
    let inner_w = (card_w - 14.0).max(1.0);
    let mut navigate = false;

    let frame_resp = egui::Frame::NONE
        .fill(colors.surface_bg.gamma_multiply(0.55))
        .stroke(egui::Stroke::new(
            1.0_f32,
            colors.border.gamma_multiply(0.7),
        ))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 2.0;

            // Row 1: full-width header with checkbox, status indicator, clickable target, and right-aligned remove button
            let (row_rect, _) =
                ui.allocate_exact_size(egui::vec2(inner_w, 20.0), egui::Sense::hover());
            let remove_rect = egui::Rect::from_min_max(
                egui::pos2(
                    (row_rect.right() - 20.0).max(row_rect.left()),
                    row_rect.top(),
                ),
                row_rect.max,
            );
            let left_rect = egui::Rect::from_min_max(
                row_rect.min,
                egui::pos2(
                    (remove_rect.left() - 2.0).max(row_rect.left()),
                    row_rect.bottom(),
                ),
            );

            let mut left_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(left_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            left_ui.set_clip_rect(left_rect.intersect(ui.clip_rect()));
            left_ui.spacing_mut().item_spacing.x = 4.0;

            let mut enabled = breakpoint.enabled;
            if left_ui
                .add(egui::Checkbox::without_text(&mut enabled))
                .changed()
            {
                state.enqueue_command(DebugCommand::SetBreakpointEnabled {
                    id: breakpoint.id,
                    enabled,
                });
            }

            // Vector status dot (constant 12x18 box, zero font dependency)
            let (dot_rect, _) =
                left_ui.allocate_exact_size(egui::vec2(12.0, 18.0), egui::Sense::hover());
            let dot_center = dot_rect.center();
            if !breakpoint.enabled {
                left_ui.painter().circle_stroke(
                    dot_center,
                    4.0,
                    egui::Stroke::new(1.2_f32, colors.text_muted),
                );
            } else if breakpoint.verified {
                left_ui
                    .painter()
                    .circle_filled(dot_center, 4.2, colors.danger);
            } else {
                left_ui.painter().circle_stroke(
                    dot_center,
                    4.0,
                    egui::Stroke::new(1.4_f32, colors.warning),
                );
            }

            let label_w = left_ui.available_width().max(16.0);
            let label = breakpoint_label(&breakpoint.spec);
            navigate = stable_left_selectable_label_sized(
                &mut left_ui,
                false,
                &label,
                egui::vec2(label_w, 20.0),
            )
            .on_hover_text(tr!(
                "{}\n单击定位到源码或汇编视图",
                "{}\nClick to locate in source or disassembly",
                label
            ))
            .clicked();

            let remove_resp = ui
                .interact(
                    remove_rect,
                    ui.make_persistent_id(("debug_bp_remove", breakpoint.id)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr!("删除断点", "Remove breakpoint"));
            if remove_resp.hovered() {
                ui.painter().rect_filled(
                    remove_rect,
                    egui::CornerRadius::same(3),
                    colors.danger.gamma_multiply(0.16),
                );
            }
            ui.painter().text(
                remove_rect.center(),
                egui::Align2::CENTER_CENTER,
                "×",
                egui::FontId::proportional(13.0),
                if remove_resp.hovered() {
                    colors.danger
                } else {
                    colors.text_muted
                },
            );
            if remove_resp.clicked() {
                state.enqueue_command(DebugCommand::RemoveBreakpoint(breakpoint.id));
            }

            // Row 2: always-present constant-height status line so toggling enabled never reflows
            let (status_text, status_color) = breakpoint_status_line(breakpoint, ui);
            left_truncated_label(
                ui,
                egui::vec2(inner_w, 15.0),
                RichText::new(&status_text).size(11.0).color(status_color),
            )
            .on_hover_text(&status_text);

            // Row 3: always-present constant-height resolved location / address line
            let addr_text = breakpoint_address_line(breakpoint);
            left_truncated_label(
                ui,
                egui::vec2(inner_w, 15.0),
                RichText::new(&addr_text)
                    .monospace()
                    .size(10.5)
                    .color(colors.text_muted),
            )
            .on_hover_text(&addr_text);
        });

    if navigate {
        state.focus_breakpoint(breakpoint);
    }
    frame_resp.response.rect
}

pub(super) fn render_call_stack(ui: &mut Ui, state: &mut DebugPluginState) {
    ui.label(
        RichText::new(tr!("{} 层栈帧", "{} frames", state.snapshot.frames.len()))
            .size(11.0)
            .color(theme::muted_text(ui)),
    );
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    egui::ScrollArea::both()
        .id_salt("debug_call_stack")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if state.snapshot.frames.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new(tr!(
                            "目标暂停后显示调用栈",
                            "Call stack appears once the target pauses."
                        ))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                    );
                });
                return;
            }
            for frame in state.snapshot.frames.clone() {
                let label = if let Some(source) = &frame.source {
                    format!(
                        "#{} {}\n{}:{}",
                        frame.index,
                        frame.function,
                        short_path(&source.path),
                        source.line.unwrap_or(0)
                    )
                } else {
                    format!("#{} {} @ 0x{:08X}", frame.index, frame.function, frame.pc)
                };
                if stable_selectable_label_sized(
                    ui,
                    state.snapshot.selected_frame == frame.index,
                    RichText::new(label),
                    egui::vec2(ui.available_width().max(120.0), 36.0),
                )
                .clicked()
                {
                    state.enqueue_command(DebugCommand::SelectFrame {
                        stop_id: state.snapshot.stop_id,
                        frame_index: frame.index,
                    });
                }
            }
        });
}

pub(super) fn render_project(ui: &mut Ui, state: &mut DebugPluginState) {
    ui.horizontal(|ui| {
        let extra_w = if !state.source_filter.is_empty() {
            24.0
        } else {
            0.0
        } + if !state.path_mapping_rules.is_empty() {
            54.0
        } else {
            0.0
        };
        let input_w = (ui.available_width() - extra_w).max(60.0);
        ui.add_sized(
            [input_w, 22.0],
            egui::TextEdit::singleline(&mut state.source_filter)
                .hint_text(tr!("筛选源码文件…", "Filter sources…")),
        );
        if !state.source_filter.is_empty()
            && ui
                .add_sized([20.0, 22.0], egui::Button::new("×"))
                .on_hover_text(tr!("清除筛选", "Clear filter"))
                .clicked()
        {
            state.source_filter.clear();
        }
        if !state.path_mapping_rules.is_empty()
            && ui
                .add_sized(
                    [50.0, 22.0],
                    egui::Button::new(
                        RichText::new(tr!("映射:{}", "Map:{}", state.path_mapping_rules.len()))
                            .size(10.5),
                    ),
                )
                .on_hover_text(tr!(
                    "点击编辑本机源码路径映射规则",
                    "Click to edit local source path mapping rules"
                ))
                .clicked()
        {
            state.show_settings_modal = true;
        }
    });

    let source_filter = state.source_filter.trim().to_lowercase();
    let mut path_segments = Vec::new();
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    let selected = egui::ScrollArea::both()
        .id_salt("debug_project_tree")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if state.snapshot.source_files.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    ui.label(
                        RichText::new(tr!(
                            "ELF 中没有可用源码文件记录",
                            "No source files recorded in the ELF."
                        ))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                    );
                });
                None
            } else {
                render_source_tree(
                    ui,
                    &state.project_tree,
                    0,
                    state.selected_source_path.as_deref(),
                    &mut path_segments,
                    &source_filter,
                )
            }
        })
        .inner;
    if let Some(path) = selected {
        state.open_source(path);
        state.source_scroll_target = None;
        state.source_cursor = None;
        state.code_view = CodeView::Source;
    }
}

pub(super) fn render_source_tree(
    ui: &mut Ui,
    node: &SourceTreeNode,
    depth: usize,
    selected_path: Option<&str>,
    path_segments: &mut Vec<String>,
    filter: &str,
) -> Option<String> {
    let mut selected = None;
    for (child_key, child) in &node.children {
        let (display_name, display_node) = compressed_directory(child);
        if !source_node_matches(display_node, &display_name, filter) {
            continue;
        }
        path_segments.push(child_key.clone());
        if let Some(path) = &display_node.debug_path {
            let row_w = ui.available_width().max(120.0);
            if stable_left_selectable_label_sized(
                ui,
                selected_path == Some(path.as_str()),
                &format!("📄 {display_name}"),
                egui::vec2(row_w, 22.0),
            )
            .on_hover_text(path)
            .clicked()
            {
                selected = Some(path.clone());
            }
        } else {
            // Hash unambiguous component slice instead of concatenated string to prevent collisions.
            let header_salt = (
                "debug_source_dir",
                path_segments.clone(),
                display_name.clone(),
            );
            let response = egui::CollapsingHeader::new(&display_name)
                .id_salt(header_salt)
                .default_open(depth < 1 || !filter.is_empty())
                .show(ui, |ui| {
                    render_source_tree(
                        ui,
                        display_node,
                        depth + 1,
                        selected_path,
                        path_segments,
                        filter,
                    )
                });
            if let Some(path) = response.body_returned.flatten() {
                selected = Some(path);
            }
        }
        path_segments.pop();
    }
    selected
}

pub(super) fn source_node_matches(node: &SourceTreeNode, display_name: &str, filter: &str) -> bool {
    filter.is_empty()
        || display_name.to_lowercase().contains(filter)
        || node
            .debug_path
            .as_deref()
            .is_some_and(|path| path.to_lowercase().contains(filter))
        || node
            .children
            .values()
            .any(|child| source_node_matches(child, &child.name, filter))
}

pub(super) fn compressed_directory(node: &SourceTreeNode) -> (String, &SourceTreeNode) {
    let mut label = node.name.clone();
    let mut current = node;
    while current.debug_path.is_none() && current.children.len() == 1 {
        let Some(only_child) = current.children.values().next() else {
            break;
        };
        if only_child.debug_path.is_some() {
            break;
        }
        if !label.ends_with('/') {
            label.push('/');
        }
        label.push_str(only_child.name.trim_start_matches('/'));
        current = only_child;
    }
    (label, current)
}
