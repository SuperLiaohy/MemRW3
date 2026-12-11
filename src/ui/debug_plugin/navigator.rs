use super::*;

use super::code::normalize_code_address_for_isa;
use super::source_paths::{breakpoint_label, short_path};
use super::toolbar::{
    stable_left_selectable_label_sized, stable_selectable_label, stable_selectable_label_sized,
    stable_selectable_value,
};

pub(super) fn render_navigator(ui: &mut Ui, state: &mut DebugPluginState) {
    ui.horizontal(|ui| {
        stable_selectable_value(
            ui,
            &mut state.navigator_tab,
            NavigatorTab::Project,
            tr!("工程", "Project"),
            72.0,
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
            118.0,
        );
    });
    ui.separator();
    match state.navigator_tab {
        NavigatorTab::Project => render_project(ui, state),
        NavigatorTab::Breakpoints => render_breakpoints(ui, state),
    }
}

pub(super) fn render_breakpoints(ui: &mut Ui, state: &mut DebugPluginState) {
    ui.heading(tr!("断点", "Breakpoints"));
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
    ui.add_sized(
        [ui.available_width(), 18.0],
        egui::Label::new(RichText::new(capacity_label).small()).truncate(),
    );
    egui::ScrollArea::both()
        .id_salt("debug_breakpoints")
        .max_height(ui.available_height())
        .show(ui, |ui| {
            for breakpoint in state.snapshot.breakpoints.clone() {
                let mut navigate = false;
                ui.horizontal(|ui| {
                    let mut enabled = breakpoint.enabled;
                    if ui.checkbox(&mut enabled, "").changed() {
                        state.enqueue_command(DebugCommand::SetBreakpointEnabled {
                            id: breakpoint.id,
                            enabled,
                        });
                    }
                    ui.colored_label(
                        if breakpoint.verified {
                            egui::Color32::from_rgb(220, 65, 65)
                        } else {
                            ui.visuals().weak_text_color()
                        },
                        if breakpoint.verified { "●" } else { "○" },
                    );
                    navigate = stable_selectable_label(
                        ui,
                        false,
                        RichText::new(breakpoint_label(&breakpoint.spec)),
                    )
                    .on_hover_text(tr!(
                        "在源码或汇编视图中定位",
                        "Locate in the source or disassembly view"
                    ))
                    .clicked();
                    if ui.small_button("×").clicked() {
                        state.enqueue_command(DebugCommand::RemoveBreakpoint(breakpoint.id));
                    }
                });
                if navigate {
                    state.focus_breakpoint(&breakpoint);
                }
                if let Some(message) = breakpoint.display_message() {
                    let color = if breakpoint.verified {
                        ui.visuals().weak_text_color()
                    } else {
                        ui.visuals().warn_fg_color
                    };
                    ui.small(RichText::new(message).color(color));
                }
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
                    ui.small(format!("→ {resolved} @ 0x{address:08X}"));
                }
            }
        });
}

pub(super) fn render_call_stack(ui: &mut Ui, state: &mut DebugPluginState) {
    ui.horizontal(|ui| {
        ui.strong(tr!("调用栈", "Call stack"));
        ui.small(tr!("{} 层栈帧", "{} frames", state.snapshot.frames.len()));
    });
    egui::ScrollArea::both()
        .id_salt("debug_call_stack")
        .show(ui, |ui| {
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
                    egui::vec2(ui.available_width(), 38.0),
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
        if ui
            .button(tr!("路径映射与调试设置", "Path rules & settings"))
            .clicked()
        {
            state.show_settings_modal = true;
        }
    });
    if let Some(program) = &state.snapshot.program_path {
        ui.small(format!("ELF: {}", short_path(program)));
    }
    if !state.path_mapping_rules.is_empty() {
        ui.horizontal(|ui| {
            ui.small(tr!(
                "路径映射: {} 条",
                "Path rules: {}",
                state.path_mapping_rules.len()
            ));
            if ui.small_button(tr!("清除", "Clear")).clicked() {
                state.path_mapping_rules.clear();
                state.invalidate_source_caches();
            }
        });
    }
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.source_filter)
                .hint_text(tr!("筛选源码文件", "Filter source files"))
                .desired_width(f32::INFINITY),
        );
        if !state.source_filter.is_empty() && ui.small_button(tr!("清除", "Clear")).clicked() {
            state.source_filter.clear();
        }
    });
    let source_filter = state.source_filter.trim().to_lowercase();
    let mut path_segments = Vec::new();
    let selected = egui::ScrollArea::both()
        .id_salt("debug_project_tree")
        .max_height(ui.available_height())
        .show(ui, |ui| {
            render_source_tree(
                ui,
                &state.project_tree,
                0,
                state.selected_source_path.as_deref(),
                &mut path_segments,
                &source_filter,
            )
        })
        .inner;
    if let Some(path) = selected {
        state.open_source(path);
        state.source_scroll_target = None;
        state.source_cursor = None;
        state.code_view = CodeView::Source;
    }
    if state.snapshot.source_files.is_empty() {
        ui.small(tr!(
            "ELF 中没有可用源码文件记录",
            "No source files recorded in the ELF."
        ));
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
            if stable_left_selectable_label_sized(
                ui,
                selected_path == Some(path.as_str()),
                &format!("▧ {display_name}"),
                egui::vec2(ui.available_width(), 22.0),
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
            let response = egui::CollapsingHeader::new(format!("▸ {display_name}"))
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
