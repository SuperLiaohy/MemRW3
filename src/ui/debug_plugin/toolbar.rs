use super::*;

use super::code::current_cursor_spec;
use crate::ui::theme;
use crate::ui::widgets::{
    PaneIcon, TOOLBAR_BUTTON_HEIGHT, left_truncated_label, pane_toggle_button, segmented_control,
    status_pill, toolbar_divider,
};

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

pub(super) fn render_debug_header(
    ui: &mut Ui,
    state: &mut DebugPluginState,
    viewport_id: egui::ViewportId,
    actions: &mut Vec<PluginAction>,
) {
    let colors = theme::palette(ui);
    let active = state.snapshot.is_active();
    let (status, status_color, halt_detail) = if !active {
        (tr!("未启动", "Idle"), colors.text_muted, None)
    } else {
        match &state.snapshot.target_state {
            TargetState::Disconnected => (tr!("未连接", "Disconnected"), colors.text_muted, None),
            TargetState::Unknown => (tr!("未知", "Unknown"), colors.warning, None),
            TargetState::Running => (tr!("运行中", "Running"), colors.success, None),
            TargetState::Sleeping => (tr!("休眠", "Sleeping"), colors.warning, None),
            TargetState::Halted { reason } => (
                tr!("已暂停", "Halted"),
                colors.warning,
                Some(reason.label()),
            ),
            TargetState::LockedUp => (tr!("已锁死", "Locked up"), colors.danger, None),
        }
    };

    let row_rect = ui.available_rect_before_wrap();
    let mut row_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    row_ui.spacing_mut().item_spacing.x = 4.0;

    // Right side of Debug header (adjacent to Dock controls):
    if row_ui
        .add(
            egui::Button::new(RichText::new(tr!("⚙ 设置", "⚙ Settings")).size(11.5))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!(
            "路径映射规则与步进设置",
            "Source path mapping rules & stepping settings"
        ))
        .clicked()
    {
        state.show_settings_modal = true;
    }
    if row_ui
        .add(
            egui::Button::new(RichText::new(tr!("变量树", "Vars")).size(11.5))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!("打开静态变量树", "Open static variable tree"))
        .clicked()
    {
        actions.push(PluginAction::OpenVariableTree {
            plugin_id: state.id().to_owned(),
            viewport_id,
        });
    }
    if row_ui
        .add(
            egui::Button::new(RichText::new(tr!("加载 ELF", "Load ELF")).size(11.5))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!(
            "加载带 DWARF 调试信息的固件 ELF/AXF 文件",
            "Load a firmware ELF/AXF file with DWARF debug symbols"
        ))
        .clicked()
        && let Some(path) = crate::ui::file_dialog()
            .add_filter("ELF/AXF", &["elf", "axf", "out"])
            .pick_file()
    {
        actions.push(PluginAction::LoadProgram {
            path: path.display().to_string(),
            trace: false,
        });
    }

    toolbar_divider(&mut row_ui);

    // Collapsible workspace pane toggles (vector-painted icons)
    if pane_toggle_button(
        &mut row_ui,
        PaneIcon::Right,
        state.workspace_layout.show_inspector,
        None,
    )
    .on_hover_text(tr!(
        "显示/隐藏右侧栏（调用栈与栈内存）",
        "Toggle right pane (Call stack & Stack memory)"
    ))
    .clicked()
    {
        state.workspace_layout.show_inspector = !state.workspace_layout.show_inspector;
    }
    if pane_toggle_button(
        &mut row_ui,
        PaneIcon::Bottom,
        state.workspace_layout.show_bottom,
        None,
    )
    .on_hover_text(tr!(
        "显示/隐藏底部栏（局部变量与寄存器）",
        "Toggle bottom pane (Locals & Registers)"
    ))
    .clicked()
    {
        state.workspace_layout.show_bottom = !state.workspace_layout.show_bottom;
    }
    if pane_toggle_button(
        &mut row_ui,
        PaneIcon::Left,
        state.workspace_layout.show_navigator,
        None,
    )
    .on_hover_text(tr!(
        "显示/隐藏左侧栏（工程源码与断点）",
        "Toggle left pane (Project tree & Breakpoints)"
    ))
    .clicked()
    {
        state.workspace_layout.show_navigator = !state.workspace_layout.show_navigator;
    }

    // Left side: status pill, dynamic PC/step badges, diagnostic/ELF summary
    let left_rect = row_ui.available_rect_before_wrap();
    if left_rect.width() > 16.0 {
        let mut left_ui = row_ui.new_child(
            egui::UiBuilder::new()
                .max_rect(left_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        left_ui.set_clip_rect(left_rect);
        left_ui.spacing_mut().item_spacing.x = 6.0;

        status_pill(&mut left_ui, format!("● {status}"), status_color);

        if state.is_command_pending() {
            left_ui.add(egui::Spinner::new().size(13.0));
        }

        if let Some(pc) = state.snapshot.pc {
            left_ui.label(
                RichText::new(format!("PC 0x{pc:08X}"))
                    .monospace()
                    .size(11.5)
                    .color(colors.text),
            );
        }

        if let Some(method) = state.snapshot.last_step_method {
            left_ui
                .label(
                    RichText::new(step_method_label(Some(method)))
                        .monospace()
                        .size(11.0)
                        .color(colors.accent_hover),
                )
                .on_hover_text(tr!(
                    "最近一次步进方式；硬件断点槽位不足时自动回退 SingleStep",
                    "Last step method; falls back to SingleStep when hardware breakpoints are full"
                ));
        }

        let (summary, summary_color) = if let Some(error) = &state.snapshot.last_error {
            (tr!("错误: {}", "Error: {}", error), colors.danger)
        } else if !state.snapshot.warnings.is_empty() {
            (
                tr!(
                    "警告: {}",
                    "Warning: {}",
                    state.snapshot.warnings.join(tr!("；", "; "))
                ),
                colors.warning,
            )
        } else if !active && state.connected && !state.acquisition_requested {
            (
                tr!(
                    "⚠ 请先点击顶栏「开始」开启全局采集，再启动调试",
                    "⚠ Click global \"Start\" in the top bar first, then start Debug"
                )
                .to_owned(),
                colors.warning,
            )
        } else if let Some(reason) = halt_detail {
            (tr!("停止原因: {}", "Halt: {}", reason), colors.text_muted)
        } else if state.snapshot.program_generation == 0 {
            (
                tr!("未加载 ELF 调试信息", "No ELF loaded").to_owned(),
                colors.warning,
            )
        } else {
            let name = state
                .snapshot
                .program_path
                .as_deref()
                .map(short_path)
                .unwrap_or("ELF");
            (
                tr!(
                    "{} ({} 文件)",
                    "{} ({} files)",
                    name,
                    state.snapshot.source_files.len()
                ),
                colors.text_muted,
            )
        };

        let avail_w = left_ui.available_width().max(1.0);
        let resp = left_truncated_label(
            &mut left_ui,
            egui::vec2(avail_w, 20.0),
            RichText::new(&summary).size(11.5).color(summary_color),
        );
        if !summary.is_empty() {
            resp.on_hover_text(summary);
        }
    }
    ui.advance_cursor_after_rect(row_rect);
}

pub(super) fn render_toolbar(ui: &mut Ui, state: &mut DebugPluginState) {
    let colors = theme::palette(ui);
    let active = state.snapshot.is_active();
    let halted = active && state.snapshot.target_state.is_halted();
    let command_pending = state.is_command_pending();
    let row_width = ui.available_width().max(1.0);

    ui.allocate_ui_with_layout(
        egui::vec2(row_width, 26.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            // Start mode segmented text toggle (Attach | Reset)
            ui.add_enabled_ui(!active && !command_pending, |ui| {
                segmented_control(
                    ui,
                    &mut state.start_mode,
                    &[
                        (DebugStartMode::Attach, "Attach", 48.0),
                        (DebugStartMode::Reset, "Reset", 44.0),
                    ],
                );
            })
            .response
            .on_hover_text(tr!(
                "Attach：保持目标当前运行状态附加调试\nReset：复位并暂停目标后开始调试",
                "Attach: attach keeping current target state\nReset: reset and halt target on start"
            ));

            // Start / Stop Debug button with fixed width so toggling never reflows the toolbar
            let start_stop_w = match crate::i18n::lang() {
                crate::i18n::Lang::Zh => 78.0,
                crate::i18n::Lang::En => 68.0,
            };
            if !active {
                let can_start =
                    state.connected && state.acquisition_requested && !command_pending;
                let disabled_tip = if !state.connected {
                    tr!("请先在顶栏连接目标 Probe", "Connect a Probe in the top bar first")
                } else if !state.acquisition_requested {
                    tr!(
                        "请先点击顶栏「开始」开启全局采集，再点击此处启动调试",
                        "Click global \"Start\" in the top bar first, then start debugging here"
                    )
                } else {
                    tr!("正在执行调试命令…", "Debug command in progress…")
                };
                let start_btn = if can_start {
                    egui::Button::new(
                        RichText::new(tr!("▶ 启动调试", "▶ Start"))
                            .size(11.5)
                            .color(egui::Color32::WHITE),
                    )
                    .fill(colors.accent)
                    .stroke(egui::Stroke::new(1.0_f32, colors.accent))
                } else {
                    egui::Button::new(RichText::new(tr!("▶ 启动调试", "▶ Start")).size(11.5))
                };
                let resp = ui
                    .add_enabled_ui(can_start, |ui| {
                        ui.add_sized([start_stop_w, TOOLBAR_BUTTON_HEIGHT], start_btn)
                    })
                    .inner
                    .on_hover_text(tr!(
                        "按所选模式（Attach / Reset）启动 Debug 引擎并安装断点",
                        "Start DebugEngine using the selected mode (Attach / Reset) and install breakpoints"
                    ))
                    .on_disabled_hover_text(disabled_tip);
                if resp.clicked() {
                    state.enqueue_command(DebugCommand::Start(state.start_mode));
                }
            } else {
                let stop_btn = egui::Button::new(
                    RichText::new(tr!("■ 停止调试", "■ Stop"))
                        .size(11.5)
                        .color(egui::Color32::WHITE),
                )
                .fill(colors.danger)
                .stroke(egui::Stroke::new(1.0_f32, colors.danger));
                if ui
                    .add_sized([start_stop_w, TOOLBAR_BUTTON_HEIGHT], stop_btn)
                    .on_hover_text(tr!(
                        "停止调试并卸载硬件断点（不改变目标当前运行状态）",
                        "Stop debugging and unload hardware breakpoints"
                    ))
                    .clicked()
                {
                    state.enqueue_command(DebugCommand::Stop);
                }
            }

            toolbar_divider(ui);

            // Execution controls (distinctly redrawn icons + semantic tints)
            if debug_icon_button_tinted(
                ui,
                DebugIcon::Continue,
                halted && !command_pending,
                false,
                Some(colors.success),
                tr!("继续运行 (F5)", "Continue (F5)"),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Continue);
            }
            if debug_icon_button_tinted(
                ui,
                DebugIcon::Pause,
                active && state.connected && !halted && !command_pending,
                false,
                Some(colors.warning),
                tr!("暂停目标 (F6)", "Pause target (F6)"),
            )
            .clicked()
            {
                state.enqueue_command(DebugCommand::Halt);
            }
            let cursor = current_cursor_spec(state);
            if debug_icon_button(
                ui,
                DebugIcon::RunToCursor,
                halted && !command_pending && cursor.is_some(),
                false,
                tr!("运行到当前选中行/指令", "Run to selected line / instruction"),
            )
            .clicked()
                && let Some(cursor) = cursor
            {
                state.enqueue_command(DebugCommand::RunTo(CodeLocation::from(cursor)));
            }

            toolbar_divider(ui);

            // Stepping controls (Step Over, Step Into, Step Out, Instruction Step)
            let top_frame_selected = state.snapshot.selected_frame == 0;
            for (icon, kind, tooltip) in [
                (
                    DebugIcon::StepOver,
                    StepKind::Over,
                    tr!(
                        "源码步过 (F10，函数调用自动硬件加速)",
                        "Step over source (F10, calls are fast-forwarded)"
                    ),
                ),
                (
                    DebugIcon::StepInto,
                    StepKind::Into,
                    tr!("源码步入 (F11)", "Step into source (F11)"),
                ),
                (
                    DebugIcon::StepOut,
                    StepKind::Out,
                    tr!(
                        "源码步出 (Shift+F11，优先运行到调用者)",
                        "Step out of source (Shift+F11, prefer the caller)"
                    ),
                ),
                (
                    DebugIcon::InstructionStep,
                    StepKind::Instruction,
                    tr!("单条指令步进（汇编级）", "Step one machine instruction"),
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
                        "步进命令只作用于当前执行帧，请先选择调用栈 #0",
                        "Stepping only applies to the active frame; select call stack #0 first."
                    ))
                };
                if response.clicked() {
                    state.enqueue_command(DebugCommand::Step(kind));
                }
            }

            toolbar_divider(ui);

            if debug_icon_button_tinted(
                ui,
                DebugIcon::Interrupt,
                active && command_pending,
                false,
                Some(colors.danger),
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

            // Right-aligned subtle shortcut cheat-sheet when space allows
            if ui.available_width() > 140.0 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("F5/F6 · F9 BP · F10/F11")
                            .size(10.5)
                            .monospace()
                            .color(colors.text_muted),
                    );
                });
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
    debug_icon_button_tinted(ui, icon, enabled, selected, None, tooltip)
}

fn debug_icon_button_tinted(
    ui: &mut Ui,
    icon: DebugIcon,
    enabled: bool,
    selected: bool,
    tint: Option<egui::Color32>,
    tooltip: &str,
) -> egui::Response {
    let effective_enabled = enabled && ui.is_enabled();
    let colors = theme::palette(ui);
    let response = ui
        .add_enabled_ui(effective_enabled, |ui| {
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(26.0, TOOLBAR_BUTTON_HEIGHT),
                egui::Sense::click(),
            );
            let fill = if !effective_enabled {
                ui.visuals()
                    .widgets
                    .inactive
                    .weak_bg_fill
                    .gamma_multiply(0.55)
            } else if selected {
                colors.accent_weak
            } else if response.hovered() {
                colors.accent_weak.gamma_multiply(0.75)
            } else {
                ui.visuals().widgets.inactive.weak_bg_fill
            };
            ui.painter().rect_filled(rect, 3.0, fill);
            let border = if !effective_enabled {
                egui::Stroke::new(1.0_f32, colors.border.gamma_multiply(0.5))
            } else if selected || response.hovered() {
                egui::Stroke::new(1.0_f32, tint.unwrap_or(colors.accent))
            } else {
                egui::Stroke::new(1.0_f32, colors.border)
            };
            ui.painter()
                .rect_stroke(rect, 3.0, border, egui::StrokeKind::Inside);
            let color = if !effective_enabled {
                colors.text_muted.gamma_multiply(0.45)
            } else if let Some(t) = tint {
                t
            } else if selected || response.hovered() {
                colors.accent_hover
            } else {
                colors.text
            };
            paint_debug_icon(ui.painter(), rect.shrink(4.5), icon, color);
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
    let triangle = |x: f32, direction: f32, half_h: f32| {
        let tip = egui::pos2(x + 4.5 * direction, center.y);
        let base = egui::pos2(x - 2.5 * direction, center.y);
        painter.add(egui::Shape::convex_polygon(
            vec![
                tip,
                base + egui::vec2(0.0, -half_h),
                base + egui::vec2(0.0, half_h),
            ],
            color,
            egui::Stroke::NONE,
        ));
    };
    match icon {
        // Continue: vertical resume bar + filled play triangle (`|▶`)
        DebugIcon::Continue => {
            painter.line_segment(
                [
                    egui::pos2(left + 1.5, top + 1.0),
                    egui::pos2(left + 1.5, bottom - 1.0),
                ],
                egui::Stroke::new(1.8_f32, color),
            );
            triangle(center.x + 1.5, 1.0, 4.8);
        }
        // Pause: crisp double bars (`||`)
        DebugIcon::Pause => {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(center.x - 4.5, top + 1.0),
                    egui::pos2(center.x - 1.5, bottom - 1.0),
                ),
                1.0,
                color,
            );
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(center.x + 1.5, top + 1.0),
                    egui::pos2(center.x + 4.5, bottom - 1.0),
                ),
                1.0,
                color,
            );
        }
        // RunToCursor: small play arrow pointing to a dotted I-beam cursor
        DebugIcon::RunToCursor => {
            triangle(left + 4.0, 1.0, 3.8);
            let cx = right - 2.5;
            painter.line_segment(
                [egui::pos2(cx - 2.0, top), egui::pos2(cx + 2.0, top)],
                stroke,
            );
            painter.line_segment([egui::pos2(cx, top), egui::pos2(cx, bottom)], stroke);
            painter.line_segment(
                [egui::pos2(cx - 2.0, bottom), egui::pos2(cx + 2.0, bottom)],
                stroke,
            );
        }
        // InstructionStep: horizontal arrow stepping onto a CPU/instruction block (`→▪`)
        DebugIcon::InstructionStep => {
            painter.line_segment(
                [
                    egui::pos2(left, center.y),
                    egui::pos2(center.x + 1.5, center.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x - 1.5, center.y - 3.0),
                    egui::pos2(center.x + 1.5, center.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x - 1.5, center.y + 3.0),
                    egui::pos2(center.x + 1.5, center.y),
                ],
                stroke,
            );
            painter.rect_filled(
                egui::Rect::from_center_size(
                    egui::pos2(right - 2.2, center.y),
                    egui::vec2(3.6, 8.0),
                ),
                1.0,
                color,
            );
        }
        // StepOver: arched bridge jumping over a bottom dot
        DebugIcon::StepOver => {
            let dot_center = egui::pos2(center.x, bottom - 2.0);
            painter.circle_filled(dot_center, 2.0, color);
            let pts = [
                egui::pos2(left + 1.0, center.y + 1.5),
                egui::pos2(left + 2.5, top + 1.5),
                egui::pos2(right - 3.5, top + 1.5),
                egui::pos2(right - 1.5, center.y + 1.0),
            ];
            for w in pts.windows(2) {
                painter.line_segment([w[0], w[1]], stroke);
            }
            let tip = pts[3];
            painter.line_segment([tip, tip + egui::vec2(-3.5, -0.5)], stroke);
            painter.line_segment([tip, tip + egui::vec2(0.0, -3.5)], stroke);
        }
        // StepInto: downward arrow pointing into a bottom dot
        DebugIcon::StepInto => {
            let dot_center = egui::pos2(center.x, bottom - 2.0);
            painter.circle_filled(dot_center, 2.0, color);
            let tip_y = bottom - 5.5;
            painter.line_segment(
                [egui::pos2(center.x, top), egui::pos2(center.x, tip_y)],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, tip_y),
                    egui::pos2(center.x - 3.5, tip_y - 3.5),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, tip_y),
                    egui::pos2(center.x + 3.5, tip_y - 3.5),
                ],
                stroke,
            );
        }
        // StepOut: upward arrow leaping away from a bottom dot
        DebugIcon::StepOut => {
            let dot_center = egui::pos2(center.x, bottom - 2.0);
            painter.circle_filled(dot_center, 2.0, color);
            let start_y = bottom - 5.0;
            painter.line_segment(
                [
                    egui::pos2(center.x, start_y),
                    egui::pos2(center.x, top + 0.5),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, top + 0.5),
                    egui::pos2(center.x - 3.5, top + 4.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, top + 0.5),
                    egui::pos2(center.x + 3.5, top + 4.0),
                ],
                stroke,
            );
        }
        // Interrupt: circle with X
        DebugIcon::Interrupt => {
            painter.circle_stroke(center, 5.8, stroke);
            painter.line_segment(
                [
                    egui::pos2(center.x - 2.8, center.y - 2.8),
                    egui::pos2(center.x + 2.8, center.y + 2.8),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x + 2.8, center.y - 2.8),
                    egui::pos2(center.x - 2.8, center.y + 2.8),
                ],
                stroke,
            );
        }
        // Refresh: circular open loop + arrowhead
        DebugIcon::Refresh => {
            let r = 5.0;
            let segments = 10;
            let mut prev = None;
            for i in 0..=segments {
                let angle = -0.35 + (i as f32 / segments as f32) * 4.9;
                let p = egui::pos2(center.x + r * angle.cos(), center.y + r * angle.sin());
                if let Some(q) = prev {
                    painter.line_segment([q, p], stroke);
                }
                prev = Some(p);
            }
            // Arrowhead at top-right of loop
            let head = egui::pos2(
                center.x + r * (-0.35_f32).cos(),
                center.y + r * (-0.35_f32).sin(),
            );
            painter.line_segment([head, head + egui::vec2(-3.5, -0.5)], stroke);
            painter.line_segment([head, head + egui::vec2(0.0, -3.5)], stroke);
        }
        // Back: left chevron arrow `←`
        DebugIcon::Back => {
            painter.line_segment(
                [
                    egui::pos2(left + 1.0, center.y),
                    egui::pos2(right - 1.0, center.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(left + 1.0, center.y),
                    egui::pos2(left + 5.0, center.y - 3.8),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(left + 1.0, center.y),
                    egui::pos2(left + 5.0, center.y + 3.8),
                ],
                stroke,
            );
        }
        // Forward: right chevron arrow `→`
        DebugIcon::Forward => {
            painter.line_segment(
                [
                    egui::pos2(left + 1.0, center.y),
                    egui::pos2(right - 1.0, center.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(right - 1.0, center.y),
                    egui::pos2(right - 5.0, center.y - 3.8),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(right - 1.0, center.y),
                    egui::pos2(right - 5.0, center.y + 3.8),
                ],
                stroke,
            );
        }
        // Assembly: stacked register/instruction bars
        DebugIcon::Assembly => {
            for offset in [-3.8, 0.0, 3.8] {
                painter.line_segment(
                    [
                        egui::pos2(left + 0.5, center.y + offset),
                        egui::pos2(right - 0.5, center.y + offset),
                    ],
                    stroke,
                );
            }
        }
        // Source: framed code lines
        DebugIcon::Source => {
            painter.rect_stroke(rect, 1.5, stroke, egui::StrokeKind::Inside);
            for offset in [-3.0, 0.0, 3.0] {
                painter.line_segment(
                    [
                        egui::pos2(left + 2.8, center.y + offset),
                        egui::pos2(right - 2.8, center.y + offset),
                    ],
                    stroke,
                );
            }
        }
        // Split: two side-by-side panes
        DebugIcon::Split => {
            painter.rect_stroke(rect, 1.5, stroke, egui::StrokeKind::Inside);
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
    let response = stable_selectable_label_sized(
        ui,
        selected,
        RichText::new(text).size(12.0),
        egui::vec2(width, 22.0),
    );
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
    let colors = theme::palette(ui);
    if selected {
        ui.painter().rect_filled(rect, 3.0, colors.accent_weak);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 3.0, colors.field_bg);
    }
    let text_rect = rect.shrink2(egui::vec2(5.0, 0.0));
    ui.painter().with_clip_rect(text_rect).text(
        text_rect.left_center(),
        egui::Align2::LEFT_CENTER,
        text,
        egui::TextStyle::Body.resolve(ui.style()),
        if selected {
            colors.accent_hover
        } else {
            colors.text
        },
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
