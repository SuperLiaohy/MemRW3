use super::*;

use super::navigator::render_call_stack;
use super::toolbar::{compact_expander, stable_selectable_value};
use crate::ui::theme;

const MAX_LOCAL_VARIABLE_DEPTH: usize = 32;

pub(super) fn render_inspector(ui: &mut Ui, state: &mut DebugPluginState) {
    let tab_w = ((ui.available_width() - 4.0) * 0.5).max(64.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        stable_selectable_value(
            ui,
            &mut state.inspector_tab,
            InspectorTab::CallStack,
            tr!("调用栈", "Call stack"),
            tab_w,
        );
        stable_selectable_value(
            ui,
            &mut state.inspector_tab,
            InspectorTab::StackMemory,
            tr!("栈内存", "Stack memory"),
            tab_w,
        );
    });
    ui.separator();
    match state.inspector_tab {
        InspectorTab::CallStack => render_call_stack(ui, state),
        InspectorTab::StackMemory => render_stack_memory(ui, state),
    }
}

pub(super) fn render_registers_panel(ui: &mut Ui, state: &DebugPluginState) {
    ui.horizontal(|ui| {
        ui.strong(tr!("寄存器", "Registers"));
        ui.label(
            RichText::new(tr!("{} 个", "{}", state.snapshot.registers.len()))
                .size(11.0)
                .color(theme::muted_text(ui)),
        );
    });
    ui.separator();
    render_registers(ui, state);
}

pub(super) fn render_registers(ui: &mut Ui, state: &DebugPluginState) {
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    egui::ScrollArea::vertical()
        .id_salt("debug_registers")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            let width = ui.available_width().max(1.0);
            if state.snapshot.registers.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(tr!(
                            "目标暂停后显示 CPU 核心寄存器",
                            "CPU registers appear once the target pauses."
                        ))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                    );
                });
                return;
            }
            let name_width = (width * 0.34).clamp(72.0, 116.0).min(width);
            for (index, register) in state.snapshot.registers.iter().enumerate() {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 21.0), egui::Sense::hover());
                if index % 2 == 0 {
                    ui.painter()
                        .rect_filled(rect, 0.0, ui.visuals().faint_bg_color);
                }
                let name_rect = egui::Rect::from_min_max(
                    rect.min,
                    egui::pos2(rect.left() + name_width, rect.bottom()),
                )
                .shrink2(egui::vec2(4.0, 0.0));
                let value_rect = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + name_width, rect.top()),
                    rect.max,
                )
                .shrink2(egui::vec2(4.0, 0.0));
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let painter = ui.painter().with_clip_rect(rect);
                painter.text(
                    name_rect.left_center(),
                    egui::Align2::LEFT_CENTER,
                    &register.name,
                    font.clone(),
                    ui.visuals().text_color(),
                );
                painter.text(
                    value_rect.left_center(),
                    egui::Align2::LEFT_CENTER,
                    register.value.as_deref().unwrap_or(tr!("不可用", "N/A")),
                    font,
                    ui.visuals().text_color(),
                );
            }
        });
}

pub(super) fn render_stack_memory(ui: &mut Ui, state: &DebugPluginState) {
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    egui::ScrollArea::both()
        .id_salt("debug_stack_memory")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            for word in &state.snapshot.stack_memory {
                ui.monospace(format!("0x{:08X}  0x{:08X}", word.address, word.value));
            }
            if state.snapshot.stack_memory.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new(tr!(
                            "目标暂停后显示 SP 附近的原始栈内存",
                            "Raw stack memory around SP appears once the target pauses."
                        ))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                    );
                });
            }
        });
}

pub(super) fn render_locals(ui: &mut Ui, state: &mut DebugPluginState) {
    ui.horizontal(|ui| {
        ui.strong(tr!("局部变量", "Local variables"));
        ui.label(
            RichText::new(tr!("栈帧 #{}", "frame #{}", state.snapshot.selected_frame))
                .size(11.0)
                .color(theme::muted_text(ui)),
        );
    });
    ui.separator();
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    egui::ScrollArea::both()
        .id_salt("debug_bottom_locals")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let mut visited = HashSet::new();
            render_variable_children(ui, state, 0, 0, &mut visited);
            if state.snapshot.variables.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(tr!(
                            "当前栈帧没有可用的局部变量",
                            "No local variables available in the current stack frame."
                        ))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                    );
                });
            }
        });
}

pub(super) fn render_variable_children(
    ui: &mut Ui,
    state: &mut DebugPluginState,
    parent_reference: i64,
    depth: usize,
    visited: &mut HashSet<i64>,
) {
    if depth >= MAX_LOCAL_VARIABLE_DEPTH || !visited.insert(parent_reference) {
        return;
    }

    let frame_index = state.snapshot.selected_frame;
    let children: Vec<VariableView> = state
        .snapshot
        .variables
        .iter()
        .filter(|variable| variable.parent_reference == parent_reference)
        .cloned()
        .collect();
    for variable in children {
        let expand_key = (frame_index, variable.reference);
        let mut commit_value = None;
        let command_pending = state.is_command_pending();
        ui.push_id((frame_index, variable.reference), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(depth as f32 * 12.0);
                if variable.has_children {
                    let expanded = state.expanded_variables.contains(&expand_key);
                    if compact_expander(
                        ui,
                        expanded,
                        tr!("展开变量", "Expand variable"),
                        tr!("收起变量", "Collapse variable"),
                    )
                    .clicked()
                    {
                        if expanded {
                            state.expanded_variables.remove(&expand_key);
                        } else {
                            state.expanded_variables.insert(expand_key);
                            state.enqueue_command(DebugCommand::ExpandVariable {
                                stop_id: state.snapshot.stop_id,
                                frame_index,
                                variable_ref: variable.reference,
                            });
                        }
                    }
                } else {
                    ui.allocate_space(egui::vec2(16.0, 16.0));
                }
                ui.monospace(&variable.name);
                ui.label(
                    RichText::new(&variable.type_name)
                        .size(11.5)
                        .color(ui.visuals().weak_text_color()),
                );
                if variable.writable {
                    let edit = state
                        .variable_edits
                        .entry(variable.reference)
                        .or_insert_with(|| {
                            variable
                                .editable_value
                                .clone()
                                .unwrap_or_else(|| editable_variable_value(&variable.value))
                        });
                    let edit_width = (ui.available_width() - 42.0).clamp(92.0, 220.0);
                    let response = ui.add(
                        egui::TextEdit::singleline(edit)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(edit_width),
                    );
                    let enter = response.has_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let submit = ui
                        .add_enabled(
                            !command_pending,
                            egui::Button::new(tr!("写", "Write")).min_size(egui::vec2(30.0, 20.0)),
                        )
                        .on_hover_text(tr!(
                            "写入局部变量；也可按 Enter",
                            "Write the local variable; you can also press Enter"
                        ))
                        .clicked();
                    if (enter || submit) && !command_pending {
                        commit_value = Some(edit.clone());
                    }
                } else {
                    use crate::model::VariableAvailability;
                    let value = match variable.availability {
                        VariableAvailability::Available => {
                            single_line_variable_value(&variable.value)
                        }
                        VariableAvailability::OptimizedOut => {
                            tr!("<已被优化>", "<optimized out>").to_owned()
                        }
                        VariableAvailability::Unavailable => {
                            tr!("<当前值不可用>", "<unavailable>").to_owned()
                        }
                        VariableAvailability::Unsupported => {
                            tr!("<暂不支持>", "<unsupported>").to_owned()
                        }
                        VariableAvailability::ReadError => {
                            tr!("<读取失败>", "<read error>").to_owned()
                        }
                    };
                    ui.monospace(value);
                }
            });
        });
        if let Some(value) = commit_value {
            state.variable_edits.remove(&variable.reference);
            state.enqueue_command(DebugCommand::WriteVariable {
                stop_id: state.snapshot.stop_id,
                frame_index,
                variable_ref: variable.reference,
                value,
            });
        }
        if state.expanded_variables.contains(&expand_key) {
            render_variable_children(ui, state, variable.reference, depth + 1, visited);
        }
    }
    visited.remove(&parent_reference);
}

pub(super) fn editable_variable_value(value: &str) -> String {
    let single = single_line_variable_value(value);
    single
        .split_once(" (")
        .map(|(plain, _)| plain)
        .unwrap_or(&single)
        .trim()
        .to_owned()
}

pub(super) fn single_line_variable_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
