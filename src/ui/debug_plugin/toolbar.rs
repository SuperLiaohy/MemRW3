use super::*;

use super::code::current_cursor_spec;

pub(super) fn stabilize_debug_style(style: &mut egui::Style) {
    let widgets = &mut style.visuals.widgets;
    widgets.noninteractive.expansion = 0.0;
    widgets.inactive.expansion = 0.0;
    widgets.hovered.expansion = 0.0;
    widgets.active.expansion = 0.0;
    widgets.open.expansion = 0.0;
    widgets.hovered.bg_stroke.width = widgets.inactive.bg_stroke.width;
    widgets.active.bg_stroke.width = widgets.inactive.bg_stroke.width;
    widgets.open.bg_stroke.width = widgets.inactive.bg_stroke.width;
    style.spacing.scroll = egui::style::ScrollStyle::solid();
}

pub(super) fn render_toolbar(ui: &mut Ui, state: &mut DebugPluginState) {
    let active = state.snapshot.active;
    let halted = active && state.snapshot.target_state.is_halted();
    let (status, color, halt_detail) = if !active {
        (
            tr!("未启动", "Not started"),
            ui.visuals().weak_text_color(),
            None,
        )
    } else {
        match &state.snapshot.target_state {
            TargetState::Disconnected => (
                tr!("未连接", "Disconnected"),
                ui.visuals().weak_text_color(),
                None,
            ),
            TargetState::Unknown => (tr!("未知", "Unknown"), ui.visuals().warn_fg_color, None),
            TargetState::Running => (
                tr!("运行中", "Running"),
                crate::ui::theme::palette(ui).success,
                None,
            ),
            TargetState::Sleeping => (tr!("休眠", "Sleeping"), ui.visuals().warn_fg_color, None),
            TargetState::Halted { reason } => (
                tr!("已暂停", "Paused"),
                ui.visuals().warn_fg_color,
                Some(reason.label()),
            ),
            TargetState::LockedUp => (
                tr!("已锁死", "Locked up"),
                ui.visuals().error_fg_color,
                None,
            ),
        }
    };
    let row_width = ui.available_width();
    ui.allocate_ui_with_layout(
        egui::vec2(row_width, 22.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.label(RichText::new("●").color(color));
            ui.add_sized(
                [92.0, 20.0],
                egui::Label::new(RichText::new(status).strong()).truncate(),
            );
            if state.is_command_pending() {
                ui.add_sized([18.0, 18.0], egui::Spinner::new().size(14.0));
            } else {
                ui.allocate_space(egui::vec2(18.0, 18.0));
            }
            let pc = state
                .snapshot
                .pc
                .map(|pc| format!("PC 0x{pc:08X}"))
                .unwrap_or_default();
            ui.add_sized(
                [142.0, 20.0],
                egui::Label::new(RichText::new(pc).monospace()).truncate(),
            );
            let step_method = step_method_label(state.snapshot.last_step_method);
            ui.add_sized(
                [156.0, 20.0],
                egui::Label::new(RichText::new(step_method).monospace().size(11.0)).truncate(),
            )
            .on_hover_text(tr!(
                "显示最近一次实际采用的步进方式；硬件断点不可用时自动回退 SingleStep",
                "Shows the step method used last time; falls back to SingleStep when hardware breakpoints are unavailable"
            ));

            let (diagnostic, diagnostic_color) = if let Some(error) = &state.snapshot.last_error {
                (
                    tr!("错误: {}", "Error: {}", error),
                    ui.visuals().error_fg_color,
                )
            } else if !state.snapshot.warnings.is_empty() {
                (
                    tr!(
                        "警告: {}",
                        "Warning: {}",
                        state.snapshot.warnings.join(tr!("；", "; "))
                    ),
                    ui.visuals().warn_fg_color,
                )
            } else if let Some(reason) = halt_detail {
                (
                    tr!("停止原因: {}", "Halt reason: {}", reason),
                    ui.visuals().weak_text_color(),
                )
            } else if !active {
                (
                    if state.connected && !state.acquisition_requested {
                        tr!(
                            "请先点击全局“开始”，再选择 Attach/Reset 启动调试",
                            "Click the global \"Start\" button first, then choose Attach/Reset to start debugging."
                        )
                        .to_owned()
                    } else {
                        tr!(
                            "选择 Attach 或 Reset，然后点击启动",
                            "Select Attach or Reset, then click Start"
                        )
                        .to_owned()
                    },
                    ui.visuals().weak_text_color(),
                )
            } else {
                (String::new(), ui.visuals().weak_text_color())
            };
            let diagnostic_response = ui.add_sized(
                [ui.available_width(), 20.0],
                egui::Label::new(RichText::new(&diagnostic).color(diagnostic_color)).truncate(),
            );
            if !diagnostic.is_empty() {
                diagnostic_response.on_hover_text(diagnostic);
            }
        },
    );

    let command_pending = state.is_command_pending();
    ui.allocate_ui_with_layout(
        egui::vec2(row_width, 28.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            if debug_icon_button(
                ui,
                DebugIcon::Attach,
                !active && !command_pending,
                state.start_mode == DebugStartMode::Attach,
                tr!(
                    "启动模式：Attach（保持目标当前状态）",
                    "Start mode: Attach (keep the target's current state)"
                ),
            )
            .clicked()
            {
                state.start_mode = DebugStartMode::Attach;
            }
            if debug_icon_button(
                ui,
                DebugIcon::Reset,
                !active && !command_pending,
                state.start_mode == DebugStartMode::Reset,
                tr!(
                    "启动模式：Reset（复位并暂停目标）",
                    "Start mode: Reset (reset and pause the target)"
                ),
            )
            .clicked()
            {
                state.start_mode = DebugStartMode::Reset;
            }
            ui.separator();
            if debug_icon_button(
                ui,
                DebugIcon::Start,
                state.connected && state.acquisition_requested && !active && !command_pending,
                false,
                tr!("启动 DebugPlugin", "Start DebugPlugin"),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Start(state.start_mode));
            }
            if debug_icon_button(
                ui,
                DebugIcon::Stop,
                active,
                false,
                tr!(
                    "停止调试并卸载硬件断点",
                    "Stop debugging and unload hardware breakpoints"
                ),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Stop);
            }
            if debug_icon_button(
                ui,
                DebugIcon::Pause,
                active && state.connected && !halted && !command_pending,
                false,
                tr!("暂停目标 (F6)", "Pause target (F6)"),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Halt);
            }
            if debug_icon_button(
                ui,
                DebugIcon::Continue,
                halted && !command_pending,
                false,
                tr!("继续运行 (F5)", "Continue (F5)"),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Continue);
            }
            let cursor = current_cursor_spec(state);
            if debug_icon_button(
                ui,
                DebugIcon::RunToCursor,
                halted && !command_pending && cursor.is_some(),
                false,
                tr!("运行到光标", "Run to cursor"),
            )
            .clicked()
                && let Some(cursor) = cursor
            {
                state.enqueue_command(DebugCommand::RunTo(CodeLocation::from(cursor)));
            }
            ui.separator();
            let top_frame_selected = state.snapshot.selected_frame == 0;
            for (icon, kind, tooltip) in [
                (
                    DebugIcon::InstructionStep,
                    StepKind::Instruction,
                    tr!("指令步进", "Step one instruction"),
                ),
                (
                    DebugIcon::StepInto,
                    StepKind::Into,
                    tr!("源码步入 (F11)", "Step into source (F11)"),
                ),
                (
                    DebugIcon::StepOver,
                    StepKind::Over,
                    tr!(
                        "源码步过 (F10，函数调用自动加速)",
                        "Step over source (F10, calls are fast-forwarded)"
                    ),
                ),
                (
                    DebugIcon::StepOut,
                    StepKind::Out,
                    tr!(
                        "源码步出 (Shift+F11，优先运行到调用者)",
                        "Step out of source (Shift+F11, prefer the caller)"
                    ),
                ),
            ] {
                let response = debug_icon_button(
                    ui,
                    icon,
                    active && halted && !command_pending && top_frame_selected,
                    false,
                    tooltip,
                );
                let response = if top_frame_selected {
                    response
                } else {
                    response.on_disabled_hover_text(tr!(
                        "调试命令只作用于当前执行帧，请先选择 #0",
                        "Debug commands only apply to the current frame; select #0 first."
                    ))
                };
                if response.clicked() {
                    state.enqueue_command(DebugCommand::Step(kind));
                }
            }
            if debug_icon_button(
                ui,
                DebugIcon::Interrupt,
                active && command_pending,
                false,
                tr!("手动打断当前步进", "Interrupt the current step"),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Interrupt);
            }
            if debug_icon_button(
                ui,
                DebugIcon::Refresh,
                halted && !command_pending,
                false,
                tr!("重新读取暂停快照", "Reload the paused snapshot"),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Refresh);
            }
        },
    );
}

pub(super) fn step_method_label(method: Option<StepExecutionMethod>) -> &'static str {
    match method {
        Some(StepExecutionMethod::HardwareBreakpoint) => {
            tr!("步进: 硬件断点加速", "Step: HW breakpoint")
        }
        Some(StepExecutionMethod::SingleStep) => tr!("步进: SingleStep", "Step: SingleStep"),
        None => tr!("步进: —", "Step: —"),
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum DebugIcon {
    Attach,
    Reset,
    Start,
    Stop,
    Pause,
    Continue,
    RunToCursor,
    InstructionStep,
    StepInto,
    StepOver,
    StepOut,
    Interrupt,
    Refresh,
    Back,
    Forward,
    Assembly,
    Source,
    Split,
}

pub(super) fn debug_icon_button(
    ui: &mut Ui,
    icon: DebugIcon,
    enabled: bool,
    selected: bool,
    tooltip: &str,
) -> egui::Response {
    let effective_enabled = enabled && ui.is_enabled();
    let response = ui
        .add_enabled_ui(effective_enabled, |ui| {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(28.0, 24.0), egui::Sense::click());
            let fill = if !effective_enabled {
                ui.visuals()
                    .widgets
                    .inactive
                    .weak_bg_fill
                    .gamma_multiply(0.55)
            } else if selected {
                ui.visuals().selection.bg_fill
            } else if response.hovered() {
                ui.visuals().selection.bg_fill.gamma_multiply(0.72)
            } else {
                egui::Color32::TRANSPARENT
            };
            ui.painter().rect_filled(rect, 3.0, fill);
            let border = if !effective_enabled {
                egui::Stroke::new(
                    1.0_f32,
                    ui.visuals()
                        .widgets
                        .inactive
                        .bg_stroke
                        .color
                        .gamma_multiply(0.45),
                )
            } else if response.hovered() || selected {
                egui::Stroke::new(1.5_f32, ui.visuals().selection.stroke.color)
            } else {
                ui.visuals().widgets.inactive.bg_stroke
            };
            ui.painter()
                .rect_stroke(rect, 3.0, border, egui::StrokeKind::Inside);
            let color = if !effective_enabled {
                ui.visuals().weak_text_color().gamma_multiply(0.45)
            } else if response.hovered() || selected {
                ui.visuals().selection.stroke.color
            } else {
                ui.visuals().text_color()
            };
            paint_debug_icon(
                ui.painter(),
                rect.shrink(if response.hovered() && effective_enabled {
                    4.0
                } else {
                    5.0
                }),
                icon,
                color,
            );
            response
        })
        .inner;
    response.on_hover_text(tooltip)
}

pub(super) fn paint_debug_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: DebugIcon,
    color: egui::Color32,
) {
    let stroke = egui::Stroke::new(1.5_f32, color);
    let center = rect.center();
    let left = rect.left();
    let right = rect.right();
    let top = rect.top();
    let bottom = rect.bottom();
    let triangle = |x: f32, direction: f32| {
        let tip = egui::pos2(x + 5.0 * direction, center.y);
        let base = egui::pos2(x - 3.0 * direction, center.y);
        painter.add(egui::Shape::convex_polygon(
            vec![
                tip,
                base + egui::vec2(0.0, -5.0),
                base + egui::vec2(0.0, 5.0),
            ],
            color,
            egui::Stroke::NONE,
        ));
    };
    match icon {
        DebugIcon::Attach => {
            painter.circle_stroke(egui::pos2(center.x - 4.0, center.y), 3.0, stroke);
            painter.circle_stroke(egui::pos2(center.x + 4.0, center.y), 3.0, stroke);
            painter.line_segment(
                [
                    egui::pos2(center.x - 1.0, center.y),
                    egui::pos2(center.x + 1.0, center.y),
                ],
                stroke,
            );
        }
        DebugIcon::Reset | DebugIcon::Refresh => {
            painter.circle_stroke(center, 5.0, stroke);
            triangle(center.x + 3.0, 1.0);
        }
        DebugIcon::Start | DebugIcon::Continue => triangle(center.x - 2.0, 1.0),
        DebugIcon::Stop => {
            painter.rect_filled(
                egui::Rect::from_center_size(center, egui::vec2(9.0, 9.0)),
                1.0,
                color,
            );
        }
        DebugIcon::Pause => {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(center.x - 5.0, top),
                    egui::pos2(center.x - 1.5, bottom),
                ),
                0.0,
                color,
            );
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(center.x + 1.5, top),
                    egui::pos2(center.x + 5.0, bottom),
                ),
                0.0,
                color,
            );
        }
        DebugIcon::RunToCursor => {
            triangle(left + 3.0, 1.0);
            painter.line_segment(
                [
                    egui::pos2(right - 2.0, top),
                    egui::pos2(right - 2.0, bottom),
                ],
                stroke,
            );
        }
        DebugIcon::InstructionStep => {
            triangle(center.x - 3.0, 1.0);
            painter.line_segment(
                [
                    egui::pos2(right - 1.0, top),
                    egui::pos2(right - 1.0, bottom),
                ],
                stroke,
            );
        }
        DebugIcon::StepInto | DebugIcon::StepOut => {
            let direction = if matches!(icon, DebugIcon::StepInto) {
                1.0
            } else {
                -1.0
            };
            painter.line_segment(
                [egui::pos2(center.x, top), egui::pos2(center.x, bottom)],
                stroke,
            );
            let y = if direction > 0.0 { bottom } else { top };
            painter.line_segment(
                [
                    egui::pos2(center.x, y),
                    egui::pos2(center.x - 4.0, y - 4.0 * direction),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, y),
                    egui::pos2(center.x + 4.0, y - 4.0 * direction),
                ],
                stroke,
            );
        }
        DebugIcon::StepOver => {
            painter.line_segment(
                [egui::pos2(left, bottom), egui::pos2(left, center.y)],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(left, center.y),
                    egui::pos2(right - 3.0, center.y),
                ],
                stroke,
            );
            triangle(right - 7.0, 1.0);
        }
        DebugIcon::Interrupt => {
            painter.circle_stroke(center, 6.0, stroke);
            painter.line_segment(
                [
                    egui::pos2(center.x - 3.0, center.y - 3.0),
                    egui::pos2(center.x + 3.0, center.y + 3.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x + 3.0, center.y - 3.0),
                    egui::pos2(center.x - 3.0, center.y + 3.0),
                ],
                stroke,
            );
        }
        DebugIcon::Back => triangle(center.x + 2.0, -1.0),
        DebugIcon::Forward => triangle(center.x - 2.0, 1.0),
        DebugIcon::Assembly => {
            for offset in [-4.0, 0.0, 4.0] {
                painter.line_segment(
                    [
                        egui::pos2(left, center.y + offset),
                        egui::pos2(right, center.y + offset),
                    ],
                    stroke,
                );
            }
        }
        DebugIcon::Source => {
            painter.rect_stroke(rect, 1.0, stroke, egui::StrokeKind::Inside);
            for offset in [-3.5, 0.0, 3.5] {
                painter.line_segment(
                    [
                        egui::pos2(left + 3.0, center.y + offset),
                        egui::pos2(right - 3.0, center.y + offset),
                    ],
                    stroke,
                );
            }
        }
        DebugIcon::Split => {
            painter.rect_stroke(rect, 1.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [egui::pos2(center.x, top), egui::pos2(center.x, bottom)],
                stroke,
            );
        }
    }
}

pub(super) fn stable_selectable_value<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    value: T,
    text: &str,
    width: f32,
) -> egui::Response {
    let selected = *current == value;
    let response =
        stable_selectable_label_sized(ui, selected, RichText::new(text), egui::vec2(width, 24.0));
    if response.clicked() && !selected {
        *current = value;
    }
    response
}

pub(super) fn stable_selectable_label(
    ui: &mut Ui,
    selected: bool,
    text: RichText,
) -> egui::Response {
    let fill = if selected {
        ui.visuals().selection.bg_fill
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.add(
        egui::Button::new(text)
            .selected(selected)
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .frame(true)
            .truncate(),
    )
}

pub(super) fn stable_selectable_job(
    ui: &mut Ui,
    selected: bool,
    job: egui::text::LayoutJob,
) -> egui::Response {
    let fill = if selected {
        ui.visuals().selection.bg_fill
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.add(
        egui::Button::new(job)
            .selected(selected)
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .frame(true)
            .truncate(),
    )
}

pub(super) fn compact_expander(
    ui: &mut Ui,
    expanded: bool,
    expand_tip: &str,
    collapse_tip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
    let fill = if response.hovered() {
        ui.visuals().selection.bg_fill.gamma_multiply(0.65)
    } else {
        ui.visuals()
            .widgets
            .inactive
            .weak_bg_fill
            .gamma_multiply(0.45)
    };
    let stroke = if response.hovered() {
        egui::Stroke::new(1.25_f32, ui.visuals().selection.stroke.color)
    } else {
        egui::Stroke::new(1.0_f32, ui.visuals().widgets.inactive.bg_stroke.color)
    };
    ui.painter().rect_filled(rect, 3.0, fill);
    ui.painter()
        .rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
    let center = rect.center();
    let mark = egui::Stroke::new(1.4_f32, ui.visuals().text_color());
    ui.painter().line_segment(
        [
            egui::pos2(center.x - 3.5, center.y),
            egui::pos2(center.x + 3.5, center.y),
        ],
        mark,
    );
    if !expanded {
        ui.painter().line_segment(
            [
                egui::pos2(center.x, center.y - 3.5),
                egui::pos2(center.x, center.y + 3.5),
            ],
            mark,
        );
    }
    response.on_hover_text(if expanded { collapse_tip } else { expand_tip })
}

pub(super) fn stable_selectable_label_sized(
    ui: &mut Ui,
    selected: bool,
    text: RichText,
    size: egui::Vec2,
) -> egui::Response {
    let fill = if selected {
        ui.visuals().selection.bg_fill
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.add_sized(
        size,
        egui::Button::new(text)
            .selected(selected)
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .frame(true)
            .truncate(),
    )
}

pub(super) fn stable_left_selectable_label_sized(
    ui: &mut Ui,
    selected: bool,
    text: &str,
    size: egui::Vec2,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if selected {
        ui.painter()
            .rect_filled(rect, 2.0, ui.visuals().selection.bg_fill);
    }
    let text_rect = rect.shrink2(egui::vec2(4.0, 0.0));
    ui.painter().with_clip_rect(text_rect).text(
        text_rect.left_center(),
        egui::Align2::LEFT_CENTER,
        text,
        egui::TextStyle::Button.resolve(ui.style()),
        ui.visuals().text_color(),
    );
    response
}
