use super::*;

use super::source_paths::short_path;
use super::toolbar::{
    DebugIcon, compact_expander, debug_icon_button, stable_selectable_label,
    stable_selectable_label_sized, stable_selectable_value,
};
use crate::ui::theme;
use crate::ui::widgets::{left_truncated_label, relative_drag_value, toolbar_divider};

pub(super) fn normalize_code_address_for_isa(address: u64, isa: Option<TargetIsa>) -> u64 {
    match isa {
        Some(isa) => isa.normalize_code_address(address),
        None => address,
    }
}

/// Single authoritative source-breakpoint matcher used by source gutter rendering,
/// click/double-click toggling, and `F9` shortcuts.
///
/// Matches either `resolved_source` OR the original `spec` so a breakpoint relocated onto
/// another line is recognized at both locations without creating duplicates.
pub(super) fn find_source_breakpoint<'a>(
    state: &'a DebugPluginState,
    path: &str,
    line: u64,
) -> Option<&'a BreakpointView> {
    state.snapshot.breakpoints.iter().find(|breakpoint| {
        if let Some(resolved) = &breakpoint.resolved_source
            && resolved.path == path
            && resolved.line == Some(line)
        {
            return true;
        }
        matches!(
            &breakpoint.spec,
            BreakpointSpec::Source {
                path: bp_path,
                line: bp_line,
                ..
            } if bp_path == path && *bp_line == line
        )
    })
}

/// Single authoritative instruction-breakpoint matcher using ISA-aware address normalization.
pub(super) fn find_instruction_breakpoint(
    state: &DebugPluginState,
    address: u64,
) -> Option<&BreakpointView> {
    let isa = state.snapshot.instruction_set;
    let target = normalize_code_address_for_isa(address, isa);
    state.snapshot.breakpoints.iter().find(|breakpoint| {
        if let Some(bp_addr) = breakpoint.address
            && normalize_code_address_for_isa(bp_addr, isa) == target
        {
            return true;
        }
        matches!(
            breakpoint.spec,
            BreakpointSpec::Instruction { address: spec_addr }
                if normalize_code_address_for_isa(spec_addr, isa) == target
        )
    })
}

/// Unified breakpoint matcher for any cursor `BreakpointSpec` (used by `F9` and gutter).
pub(super) fn find_breakpoint_for_spec<'a>(
    state: &'a DebugPluginState,
    spec: &BreakpointSpec,
) -> Option<&'a BreakpointView> {
    match spec {
        BreakpointSpec::Source { path, line, .. } => find_source_breakpoint(state, path, *line),
        BreakpointSpec::Instruction { address } => find_instruction_breakpoint(state, *address),
    }
}

pub(super) fn render_code(ui: &mut Ui, state: &mut DebugPluginState, access: HardwareAccess) {
    let mut activate_source = None;
    let mut close_source = None;
    let mut assembly_clicked = false;
    let tab_bar_width = ui.available_width().max(1.0);
    let (tab_bar_rect, _) =
        ui.allocate_exact_size(egui::vec2(tab_bar_width, 24.0), egui::Sense::hover());

    let mut bar_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(tab_bar_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    bar_ui.set_clip_rect(tab_bar_rect);
    bar_ui.spacing_mut().item_spacing.x = 3.0;

    // Right side of code tab bar: view switching & back/forward navigation
    if debug_icon_button(
        &mut bar_ui,
        DebugIcon::Split,
        state.selected_source_path.is_some(),
        state.code_view == CodeView::Split,
        tr!(
            "源码与汇编并排显示",
            "Show source and disassembly side by side"
        ),
    )
    .clicked()
    {
        if state.code_view == CodeView::Split {
            state.code_view = CodeView::Source;
        } else {
            state.code_view = CodeView::Split;
            state.jump_selected_line_to_assembly();
        }
    }
    if debug_icon_button(
        &mut bar_ui,
        DebugIcon::Assembly,
        state.source_cursor.is_some(),
        state.code_view == CodeView::Assembly,
        tr!(
            "将选中源码行跳转到汇编视图",
            "Jump the selected line to disassembly"
        ),
    )
    .clicked()
    {
        state.jump_selected_line_to_assembly();
    }
    if debug_icon_button(
        &mut bar_ui,
        DebugIcon::Source,
        state.selected_assembly_source().is_some(),
        false,
        tr!(
            "将选中汇编指令跳转到对应源码",
            "Jump the selected instruction to source"
        ),
    )
    .clicked()
    {
        state.jump_selected_instruction_to_source();
    }
    toolbar_divider(&mut bar_ui);
    if debug_icon_button(
        &mut bar_ui,
        DebugIcon::Forward,
        state.can_navigate_forward(),
        false,
        tr!("前进", "Forward"),
    )
    .clicked()
    {
        state.navigate_forward();
    }
    if debug_icon_button(
        &mut bar_ui,
        DebugIcon::Back,
        state.can_navigate_back(),
        false,
        tr!("后退", "Back"),
    )
    .clicked()
    {
        state.navigate_back();
    }
    toolbar_divider(&mut bar_ui);

    // Left side of code tab bar: Disassembly tab + open source tabs
    let tabs_rect = bar_ui.available_rect_before_wrap();
    if tabs_rect.width() > 24.0 {
        let mut tabs_ui = bar_ui.new_child(
            egui::UiBuilder::new()
                .max_rect(tabs_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        tabs_ui.set_clip_rect(tabs_rect);
        tabs_ui.spacing_mut().item_spacing.x = 3.0;
        assembly_clicked = stable_selectable_value(
            &mut tabs_ui,
            &mut state.code_view,
            CodeView::Assembly,
            tr!("汇编", "Disasm"),
            64.0,
        )
        .clicked();
        toolbar_divider(&mut tabs_ui);
        egui::ScrollArea::horizontal()
            .id_salt("debug_source_tabs")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut tabs_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (index, path) in state.source_tabs.iter().enumerate() {
                        let selected =
                            matches!(state.code_view, CodeView::Source | CodeView::Split)
                                && state.selected_source_path.as_deref() == Some(path.as_str());
                        let label_width = (short_path(path).chars().count() as f32 * 7.5 + 16.0)
                            .clamp(68.0, 168.0);
                        if stable_selectable_label_sized(
                            ui,
                            selected,
                            RichText::new(short_path(path)).size(12.0),
                            egui::vec2(label_width, 22.0),
                        )
                        .on_hover_text(path)
                        .clicked()
                        {
                            activate_source = Some(path.clone());
                        }
                        if ui
                            .add_sized(
                                [18.0, 20.0],
                                egui::Button::new(RichText::new("×").size(11.0)).frame(false),
                            )
                            .on_hover_text(tr!("关闭源码标签", "Close source tab"))
                            .clicked()
                        {
                            close_source = Some(index);
                        }
                    }
                });
            });
    }

    if assembly_clicked
        && let Some(location) =
            state
                .source_cursor
                .as_ref()
                .map(|(path, line)| CodeLocation::Source {
                    path: path.clone(),
                    line: *line,
                    column: None,
                })
    {
        state.enqueue_command(DebugCommand::Disassemble(location));
    }
    if let Some(path) = activate_source {
        state.open_source(path);
    }
    if let Some(index) = close_source {
        state.close_source(index);
    }
    ui.separator();
    if state.code_view == CodeView::Assembly {
        ui.label(
            RichText::new(tr!(
                "{} 条指令（双击行切换指令断点）",
                "{} instructions (double-click to toggle breakpoint)",
                state.snapshot.instructions.len()
            ))
            .size(11.0)
            .color(theme::muted_text(ui)),
        );
    } else if state.source_tabs.is_empty() {
        ui.label(
            RichText::new(tr!(
                "从工程树、调用栈或汇编视图打开源码文件",
                "Open a source file from the project tree, call stack, or disassembly view."
            ))
            .size(11.0)
            .color(theme::muted_text(ui)),
        );
    }
    match state.code_view {
        CodeView::Assembly => render_disassembly(ui, state, "debug_disassembly"),
        CodeView::Source => render_source_code(ui, state, access),
        CodeView::Split => {
            let available = ui.available_rect_before_wrap();
            let (source_rect, splitter_rect, assembly_rect, effective_ratio) =
                split_code_rects(available, state.workspace_layout.code_split_ratio);
            let mut source_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("debug_split_source")
                    .max_rect(source_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            source_ui.set_clip_rect(source_rect);
            render_source_code(&mut source_ui, state, access);
            let mut assembly_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("debug_split_assembly")
                    .max_rect(assembly_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            assembly_ui.set_clip_rect(assembly_rect);
            render_disassembly(&mut assembly_ui, state, "debug_split_disassembly");
            let splitter_id = ui.id().with("debug_code_splitter");
            let splitter = ui
                .interact(
                    splitter_rect.expand2(egui::vec2(2.0, 0.0)),
                    splitter_id,
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            let content_w = available.width() - CODE_SPLITTER_SIZE;
            if content_w > 1.0 {
                let min_ratio = if content_w >= CODE_PANE_MIN_WIDTH * 2.0 {
                    (CODE_PANE_MIN_WIDTH / content_w).max(0.1)
                } else {
                    0.5
                };
                let max_ratio = (1.0 - min_ratio).max(min_ratio);
                if let Some(target_ratio) = relative_drag_value(
                    ui,
                    splitter_id,
                    &splitter,
                    |pos| pos.x,
                    effective_ratio,
                    1.0 / content_w,
                ) {
                    state.workspace_layout.code_split_ratio =
                        target_ratio.clamp(min_ratio, max_ratio);
                }
            }
            let splitter_color = if splitter.hovered() || splitter.dragged() {
                ui.visuals().selection.stroke.color
            } else {
                ui.visuals().widgets.noninteractive.bg_stroke.color
            };
            ui.painter().rect_filled(splitter_rect, 0.0, splitter_color);
            ui.advance_cursor_after_rect(available);
        }
    }
}

fn breakpoint_marker(bp: Option<&BreakpointView>) -> Option<(&'static str, bool, bool)> {
    bp.map(|b| {
        if !b.enabled {
            ("◌", false, false)
        } else if b.verified {
            ("●", true, true)
        } else {
            ("○", true, false)
        }
    })
}

pub(super) fn render_disassembly(ui: &mut Ui, state: &mut DebugPluginState, id: &'static str) {
    let isa = state.snapshot.instruction_set;
    let normalized_pc = state
        .snapshot
        .pc
        .map(|pc| normalize_code_address_for_isa(pc, isa));
    let scroll_target = state
        .assembly_scroll_target
        .map(|addr| normalize_code_address_for_isa(addr, isa));
    let mut target_found = false;
    let has_instructions = !state.snapshot.instructions.is_empty();

    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    let mut scroll = egui::ScrollArea::both()
        .id_salt(id)
        .auto_shrink([false, false])
        .scroll_source(egui::scroll_area::ScrollSource {
            scroll_bar: true,
            drag: false,
            mouse_wheel: true,
        })
        .max_width(avail.x)
        .max_height(avail.y);
    if scroll_target.is_some() {
        scroll = scroll.horizontal_scroll_offset(0.0);
    }
    let scroll_output = scroll.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for instruction in state.snapshot.instructions.clone() {
                if let Some(source) = &instruction.source
                    && ui
                        .add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{}:{}",
                                    short_path(&source.path),
                                    source.line.unwrap_or(0)
                                ))
                                .color(ui.visuals().weak_text_color()),
                            )
                            .selectable(false)
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(tr!("打开对应源码", "Open the matching source"))
                        .clicked()
                {
                    state.navigate_to_source(source.path.clone(), source.line, true);
                }
                let norm_addr = normalize_code_address_for_isa(instruction.address, isa);
                let current = normalized_pc == Some(norm_addr);
                let bp = find_instruction_breakpoint(state, instruction.address);
                let bp_id = bp.map(|b| b.id);
                let bp_glyph = breakpoint_marker(bp).map(|(glyph, _, _)| glyph);
                let prefix = match (current, bp_glyph) {
                    (true, Some(glyph)) => format!("▶{glyph}"),
                    (true, None) => "▶ ".to_owned(),
                    (false, Some(glyph)) => format!(" {glyph}"),
                    (false, None) => "  ".to_owned(),
                };
                let text = format!(
                    "{prefix} 0x{:08X}  {:<14} {}",
                    instruction.address, instruction.bytes, instruction.instruction
                );
                let rich = if current {
                    RichText::new(text).monospace().strong()
                } else {
                    RichText::new(text).monospace()
                };
                let selected = state
                    .assembly_cursor
                    .map(|cursor| normalize_code_address_for_isa(cursor, isa))
                    == Some(norm_addr);
                let response = stable_selectable_label(ui, selected, rich);
                if scroll_target == Some(norm_addr) {
                    let left_anchor = egui::Rect::from_min_size(
                        response.rect.min,
                        egui::vec2(0.0, response.rect.height()),
                    );
                    ui.scroll_to_rect(left_anchor, Some(egui::Align::Center));
                    target_found = true;
                }
                if response.clicked() {
                    state.assembly_cursor = Some(norm_addr);
                }
                if response.double_clicked() {
                    if let Some(existing_id) = bp_id {
                        state.enqueue_command(DebugCommand::RemoveBreakpoint(existing_id));
                    } else {
                        state.add_breakpoint(BreakpointSpec::Instruction {
                            address: norm_addr,
                        });
                    }
                }
            }
            if !has_instructions {
                ui.vertical_centered(|ui| {
                    ui.add_space(32.0);
                    ui.label(
                        RichText::new(tr!(
                            "没有可显示的汇编。请加载带代码段的 ELF，或暂停目标后刷新。",
                            "No disassembly to show. Load an ELF with a code section, or pause the target and refresh."
                        ))
                        .color(theme::muted_text(ui)),
                    );
                });
            }
        });
    #[cfg(test)]
    LAST_ASM_SCROLL_OFFSET.with(|offset| offset.set(scroll_output.state.offset));
    #[cfg(not(test))]
    let _ = scroll_output;

    // Expire the scroll target once rendered against a non-empty instruction list so it
    // never locks user scrolling if the target address is outside the disassembled window.
    if target_found || (has_instructions && state.pending_assembly_source.is_none()) {
        state.assembly_scroll_target = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SourceToken {
    Plain,
    Keyword,
    Type,
    Number,
    String,
    Comment,
    Preprocessor,
}

pub(super) fn source_highlight_job(
    ui: &Ui,
    line_number: usize,
    line: &str,
    current: bool,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let font_id = egui::TextStyle::Monospace.resolve(ui.style());
    let line_color = if current {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().weak_text_color()
    };
    job.append(
        &format!("{line_number:>4}  "),
        0.0,
        egui::TextFormat {
            font_id: font_id.clone(),
            color: line_color,
            ..Default::default()
        },
    );
    if line.trim_start().starts_with('#') {
        append_source_token(ui, &mut job, line, SourceToken::Preprocessor, &font_id);
        return job;
    }

    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"//") {
            append_source_token(ui, &mut job, &line[index..], SourceToken::Comment, &font_id);
            break;
        }
        let byte = bytes[index];
        if byte == b'"' || byte == b'\'' {
            let quote = byte;
            let start = index;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                } else if bytes[index] == quote {
                    index += 1;
                    break;
                } else {
                    index += 1;
                }
            }
            append_source_token(
                ui,
                &mut job,
                &line[start..index],
                SourceToken::String,
                &font_id,
            );
        } else if byte.is_ascii_digit() {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'.'))
            {
                index += 1;
            }
            append_source_token(
                ui,
                &mut job,
                &line[start..index],
                SourceToken::Number,
                &font_id,
            );
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            let word = &line[start..index];
            let token = if is_source_keyword(word) {
                SourceToken::Keyword
            } else if is_source_type(word) {
                SourceToken::Type
            } else {
                SourceToken::Plain
            };
            append_source_token(ui, &mut job, word, token, &font_id);
        } else {
            let char_len = line[index..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
            append_source_token(
                ui,
                &mut job,
                &line[index..index + char_len],
                SourceToken::Plain,
                &font_id,
            );
            index += char_len;
        }
    }
    job
}

pub(super) fn append_source_token(
    ui: &Ui,
    job: &mut egui::text::LayoutJob,
    text: &str,
    token: SourceToken,
    font_id: &egui::FontId,
) {
    let colors = crate::ui::theme::palette(ui);
    let color = match token {
        SourceToken::Plain => ui.visuals().text_color(),
        SourceToken::Keyword => colors.syntax_keyword,
        SourceToken::Type => colors.syntax_type,
        SourceToken::Number => colors.syntax_number,
        SourceToken::String => colors.syntax_string,
        SourceToken::Comment => colors.syntax_comment,
        SourceToken::Preprocessor => colors.syntax_preprocessor,
    };
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font_id.clone(),
            color,
            italics: token == SourceToken::Comment,
            ..Default::default()
        },
    );
}

pub(super) fn is_source_keyword(word: &str) -> bool {
    matches!(
        word,
        "alignas"
            | "alignof"
            | "asm"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "constexpr"
            | "continue"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "enum"
            | "extern"
            | "for"
            | "if"
            | "inline"
            | "let"
            | "loop"
            | "match"
            | "mut"
            | "namespace"
            | "new"
            | "operator"
            | "override"
            | "pub"
            | "return"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "template"
            | "this"
            | "throw"
            | "trait"
            | "try"
            | "typedef"
            | "typename"
            | "union"
            | "unsafe"
            | "using"
            | "virtual"
            | "volatile"
            | "where"
            | "while"
    )
}

pub(super) fn is_source_type(word: &str) -> bool {
    matches!(
        word,
        "bool"
            | "char"
            | "double"
            | "f32"
            | "f64"
            | "float"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "int"
            | "isize"
            | "long"
            | "short"
            | "signed"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "unsigned"
            | "usize"
            | "void"
    )
}

pub(super) const SOURCE_ROW_HEIGHT: f32 = 20.0;

#[cfg(test)]
std::thread_local! {
    pub(super) static SOURCE_ROWS_RENDERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SOURCE_ROW_WIDTHS: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
    pub(super) static LAST_SOURCE_SCROLL_OFFSET: std::cell::Cell<egui::Vec2> = const { std::cell::Cell::new(egui::Vec2::ZERO) };
    pub(super) static LAST_ASM_SCROLL_OFFSET: std::cell::Cell<egui::Vec2> = const { std::cell::Cell::new(egui::Vec2::ZERO) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SourceVisualRow {
    Source(usize),
    Inline {
        line_index: usize,
        instruction_index: usize,
    },
}

pub(super) const CODE_SPLITTER_SIZE: f32 = 5.0;
pub(super) const CODE_PANE_MIN_WIDTH: f32 = 120.0;

pub(super) fn split_code_rects(
    available: egui::Rect,
    requested_ratio: f32,
) -> (egui::Rect, egui::Rect, egui::Rect, f32) {
    let splitter_w = CODE_SPLITTER_SIZE.min(available.width().max(0.0));
    let content_width = (available.width() - splitter_w).max(0.0);
    let ratio = if content_width >= CODE_PANE_MIN_WIDTH * 2.0 {
        let minimum = CODE_PANE_MIN_WIDTH / content_width;
        requested_ratio.clamp(minimum, 1.0 - minimum)
    } else {
        0.5
    };
    let split_x =
        (available.left() + content_width * ratio).clamp(available.left(), available.right());
    let splitter_right = (split_x + splitter_w).min(available.right());
    let source = egui::Rect::from_min_max(available.min, egui::pos2(split_x, available.bottom()));
    let splitter = egui::Rect::from_min_max(
        egui::pos2(split_x, available.top()),
        egui::pos2(splitter_right, available.bottom()),
    );
    let assembly =
        egui::Rect::from_min_max(egui::pos2(splitter_right, available.top()), available.max);
    (source, splitter, assembly, ratio)
}

/// Store only expanded lines. Mapping a visible visual row is proportional to
/// the number of expanded lines, rather than the source file length.
pub(super) fn source_expanded_rows(
    state: &DebugPluginState,
    path: &str,
    line_count: usize,
) -> Vec<(usize, usize)> {
    let mut rows = state
        .expanded_source_assembly
        .iter()
        .filter_map(|(expanded_path, line)| {
            let line_index = usize::try_from(line.saturating_sub(1)).ok()?;
            if expanded_path != path || line_index >= line_count {
                return None;
            }
            let row_count = match state
                .inline_assembly_cache
                .get(&(expanded_path.clone(), *line))
            {
                Some(InlineAsmEntry::Loaded(instructions)) => instructions.len().max(1),
                Some(
                    InlineAsmEntry::Pending | InlineAsmEntry::Empty | InlineAsmEntry::Failed(_),
                )
                | None => 1,
            };
            Some((line_index, row_count))
        })
        .collect::<Vec<_>>();
    rows.sort_unstable_by_key(|row| row.0);
    rows
}

pub(super) fn source_visual_row_count(line_count: usize, expanded: &[(usize, usize)]) -> usize {
    expanded
        .iter()
        .fold(line_count, |count, (_, extra)| count.saturating_add(*extra))
}

pub(super) fn source_visual_row_for_line(line_index: usize, expanded: &[(usize, usize)]) -> usize {
    expanded
        .iter()
        .filter(|(expanded_line, _)| *expanded_line < line_index)
        .fold(line_index, |row, (_, extra)| row.saturating_add(*extra))
}

pub(super) fn source_visual_row_at(
    visual_row: usize,
    line_count: usize,
    expanded: &[(usize, usize)],
) -> Option<SourceVisualRow> {
    let mut source_index = 0usize;
    let mut display_index = 0usize;
    for &(expanded_line, extra_rows) in expanded {
        let source_rows_before = expanded_line.saturating_sub(source_index);
        if visual_row < display_index.saturating_add(source_rows_before) {
            return Some(SourceVisualRow::Source(
                source_index + visual_row.saturating_sub(display_index),
            ));
        }
        display_index = display_index.saturating_add(source_rows_before);
        if visual_row == display_index {
            return Some(SourceVisualRow::Source(expanded_line));
        }
        display_index = display_index.saturating_add(1);
        if visual_row < display_index.saturating_add(extra_rows) {
            return Some(SourceVisualRow::Inline {
                line_index: expanded_line,
                instruction_index: visual_row.saturating_sub(display_index),
            });
        }
        display_index = display_index.saturating_add(extra_rows);
        source_index = expanded_line.saturating_add(1);
    }
    let remaining_index = source_index.saturating_add(visual_row.saturating_sub(display_index));
    (remaining_index < line_count).then_some(SourceVisualRow::Source(remaining_index))
}

pub(super) fn render_inline_source_row(
    ui: &mut Ui,
    state: &DebugPluginState,
    path: &str,
    row: SourceVisualRow,
    row_width: f32,
) {
    let SourceVisualRow::Inline {
        line_index,
        instruction_index,
    } = row
    else {
        return;
    };
    let key = (path.to_owned(), line_index as u64 + 1);
    let (text, color) = match state.inline_assembly_cache.get(&key) {
        Some(InlineAsmEntry::Loaded(instructions)) => {
            if let Some(instruction) = instructions.get(instruction_index) {
                (
                    format!(
                        "    0x{:08X}  {:<14} {}",
                        instruction.address, instruction.bytes, instruction.instruction
                    ),
                    ui.visuals().text_color(),
                )
            } else {
                (
                    tr!("    （无更多汇编指令）", "    (no additional instructions)").to_owned(),
                    ui.visuals().weak_text_color(),
                )
            }
        }
        Some(InlineAsmEntry::Empty) => (
            tr!(
                "    该源码行未找到对应的机器指令",
                "    No machine instructions mapped to this source line"
            )
            .to_owned(),
            ui.visuals().weak_text_color(),
        ),
        Some(InlineAsmEntry::Failed(error)) => (
            tr!("    加载汇编失败: {}", "    Disassembly failed: {}", error),
            ui.visuals().error_fg_color,
        ),
        Some(InlineAsmEntry::Pending) | None => (
            tr!(
                "    正在加载该行对应汇编…",
                "    Loading the disassembly for this line…"
            )
            .to_owned(),
            ui.visuals().weak_text_color(),
        ),
    };
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(row_width, SOURCE_ROW_HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, 0.0, ui.visuals().faint_bg_color);
    ui.painter().text(
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        text,
        egui::TextStyle::Monospace.resolve(ui.style()),
        color,
    );
}

pub(super) fn render_source_code(
    ui: &mut Ui,
    state: &mut DebugPluginState,
    access: HardwareAccess,
) {
    if access == HardwareAccess::Agent {
        ui.label(tr!(
            "Agent 控制期间暂停读取本机源码，交还后自动恢复。",
            "Local source access resumes when the Agent returns control."
        ));
        return;
    }
    let frame_location = state
        .snapshot
        .frames
        .get(state.snapshot.selected_frame)
        .and_then(|frame| frame.source.clone());
    let debug_path = state
        .selected_source_path
        .clone()
        .or_else(|| frame_location.as_ref().map(|source| source.path.clone()));
    let Some(debug_path) = debug_path else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new(tr!(
                    "请从工程树选择源码文件",
                    "Select a source file from the project tree."
                ))
                .color(theme::muted_text(ui)),
            )
        });
        return;
    };
    let current_line = frame_location
        .as_ref()
        .filter(|source| source.path == debug_path)
        .and_then(|source| source.line)
        .map(|line| line.max(1) as usize);
    let local_path = state.resolve_local_path_cached(&debug_path);
    let mut reload_file = false;
    let header_w = ui.available_width().max(1.0);
    let (header_rect, _) = ui.allocate_exact_size(egui::vec2(header_w, 20.0), egui::Sense::hover());
    let mut hdr_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(header_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    hdr_ui.set_clip_rect(header_rect);
    hdr_ui.spacing_mut().item_spacing.x = 4.0;
    hdr_ui
        .add_sized(
            [18.0, 18.0],
            egui::Button::new(RichText::new("?").size(10.5).color(theme::muted_text(&hdr_ui))),
        )
        .on_hover_text(tr!(
            "行号标记说明：\n· 可执行行（可打断点）\n● 已安装硬件断点\n○ 待安装断点\n◌ 已禁用断点\n▶ 当前 PC 位置\n仅可在可执行行单击标记栏或双击代码行切换断点（F9）",
            "Gutter legend:\n· Executable line (breakpoint allowed)\n● Verified HW breakpoint\n○ Pending breakpoint\n◌ Disabled breakpoint\n▶ Current PC\nClick gutter or double-click an executable line to toggle breakpoint (F9)"
        ));
    if hdr_ui
        .add_sized(
            [44.0, 18.0],
            egui::Button::new(RichText::new(tr!("刷新", "Reload")).size(10.5)),
        )
        .on_hover_text(tr!(
            "从磁盘重新加载当前源码文件",
            "Reload this source file from disk"
        ))
        .clicked()
    {
        reload_file = true;
    }
    let path_rect = hdr_ui.available_rect_before_wrap();
    if path_rect.width() > 20.0 {
        let mut path_ui = hdr_ui.new_child(
            egui::UiBuilder::new()
                .max_rect(path_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        path_ui.set_clip_rect(path_rect);
        let path_display = if local_path != debug_path {
            format!("{}  →  {}", short_path(&debug_path), local_path)
        } else {
            short_path(&debug_path).to_owned()
        };
        let path_w = path_ui.available_width().max(1.0);
        let path_color = theme::muted_text(&path_ui);
        left_truncated_label(
            &mut path_ui,
            egui::vec2(path_w, 18.0),
            RichText::new(path_display)
                .monospace()
                .size(11.0)
                .color(path_color),
        )
        .on_hover_text(&local_path);
    }

    if reload_file {
        state.source_cache.remove(&local_path);
        state.source_max_chars_cache.remove(&local_path);
    }

    let source = state
        .source_cache
        .entry(local_path.clone())
        .or_insert_with(|| {
            super::source_paths::read_local_source(&debug_path, &local_path)
                .map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>().into())
                .map_err(|error| SourceLoadError {
                    path: local_path.clone(),
                    detail: error.to_string(),
                })
        });
    let Ok(lines) = source else {
        let error_message = source.as_ref().unwrap_err().message();
        ui.colored_label(ui.visuals().error_fg_color, error_message);
        state.source_scroll_target = None;
        return;
    };

    // Keep the immutable file shared while navigation mutates the UI state;
    // cloning the handle avoids copying every source line on every repaint.
    let lines = Arc::clone(lines);
    let max_chars = *state
        .source_max_chars_cache
        .entry(local_path)
        .or_insert_with(|| {
            lines
                .iter()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(0)
        });
    let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
    let approx_char_w = ui
        .fonts_mut(|fonts| fonts.glyph_width(&mono_font, '0'))
        .max(6.5);
    let viewport_w = ui.available_width().max(1.0);
    // Uniform row width guarantees smooth horizontal scrolling AND invariant row width across virtualization.
    let row_width = viewport_w.max(96.0 + max_chars as f32 * approx_char_w + 28.0);

    let expanded_rows = source_expanded_rows(state, &debug_path, lines.len());
    let visual_row_count = source_visual_row_count(lines.len(), &expanded_rows);
    let target = state
        .source_scroll_target
        .filter(|line| (1..=lines.len()).contains(line));
    if state.source_scroll_target.is_some() && target.is_none() {
        // Expire out-of-range scroll targets instead of sticking forever.
        state.source_scroll_target = None;
    }

    let mut scroll = egui::ScrollArea::both()
        .auto_shrink([false, false])
        .scroll_source(egui::scroll_area::ScrollSource {
            scroll_bar: true,
            drag: false,
            mouse_wheel: true,
        })
        .id_salt(("debug_source", &debug_path));
    if let Some(line) = target {
        let target_row = source_visual_row_for_line(line - 1, &expanded_rows);
        let row_stride = SOURCE_ROW_HEIGHT + ui.spacing().item_spacing.y;
        let offset = (target_row as f32 * row_stride - ui.available_height() * 0.5).max(0.0);
        scroll = scroll
            .vertical_scroll_offset(offset)
            .horizontal_scroll_offset(0.0);
    }
    let mut consumed_scroll_target = false;
    let scroll_output = scroll.show_rows(
        ui,
        SOURCE_ROW_HEIGHT,
        visual_row_count,
        |ui, visible_rows| {
            ui.set_min_width(row_width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for visual_row in visible_rows {
                #[cfg(test)]
                SOURCE_ROWS_RENDERED.with(|count| count.set(count.get() + 1));
                let Some(row) = source_visual_row_at(visual_row, lines.len(), &expanded_rows)
                else {
                    continue;
                };
                let SourceVisualRow::Source(index) = row else {
                    render_inline_source_row(ui, state, &debug_path, row, row_width);
                    continue;
                };
                let line = &lines[index];
                let line_number = index + 1;
                let bp = find_source_breakpoint(state, &debug_path, line_number as u64);
                let bp_id = bp.map(|b| b.id);
                let bp_visual = breakpoint_marker(bp);
                let executable_address =
                    executable_line_address(state, &debug_path, line_number as u64);
                let can_set_bp = executable_address.is_some();
                let gutter_interactive = can_set_bp || bp_id.is_some();
                let current = current_line == Some(line_number);
                let marker = match (current, bp_visual, executable_address.is_some()) {
                    (true, Some((glyph, _, _)), _) => format!("▶{glyph}"),
                    (true, None, true) => "▶·".to_owned(),
                    (true, None, false) => "▶ ".to_owned(),
                    (false, Some((glyph, _, _)), _) => format!(" {glyph}"),
                    (false, None, true) => " ·".to_owned(),
                    (false, None, false) => "  ".to_owned(),
                };
                let marker_color = match bp_visual {
                    Some((_, true, true)) => theme::palette(ui).danger,
                    Some((_, true, false)) => ui.visuals().warn_fg_color,
                    Some((_, false, _)) => ui.visuals().weak_text_color(),
                    None => ui.visuals().text_color(),
                };
                let mut toggle_breakpoint = false;
                let mut toggle_inline_assembly = false;
                let mut select_line = false;
                let response = ui
                    .allocate_ui_with_layout(
                        egui::vec2(row_width, SOURCE_ROW_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_size(egui::vec2(row_width, SOURCE_ROW_HEIGHT));
                            let gutter_sense = if gutter_interactive {
                                egui::Sense::click()
                            } else {
                                egui::Sense::hover()
                            };
                            let (gutter_rect, gutter_resp) =
                                ui.allocate_exact_size(egui::vec2(22.0, 18.0), gutter_sense);
                            ui.painter().text(
                                gutter_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                &marker,
                                egui::TextStyle::Monospace.resolve(ui.style()),
                                marker_color,
                            );
                            if gutter_interactive {
                                let gutter_tip = if bp_id.is_some() {
                                    tr!("单击移除断点 (F9)", "Click to remove breakpoint (F9)")
                                } else {
                                    tr!(
                                        "单击设置源码断点 (F9)",
                                        "Click to set a source breakpoint (F9)"
                                    )
                                };
                                toggle_breakpoint = gutter_resp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(gutter_tip)
                                    .clicked();
                            }
                            if executable_address.is_some() {
                                let expanded = state
                                    .expanded_source_assembly
                                    .contains(&(debug_path.clone(), line_number as u64));
                                toggle_inline_assembly = compact_expander(
                                    ui,
                                    expanded,
                                    tr!("展开该行对应汇编", "Expand this line's disassembly"),
                                    tr!("收起该行汇编", "Collapse this line's disassembly"),
                                )
                                .clicked();
                            } else {
                                ui.allocate_space(egui::vec2(16.0, 16.0));
                            }
                            let selected =
                                state.source_cursor.as_ref().is_some_and(|(path, line)| {
                                    path == &debug_path && *line == line_number as u64
                                });
                            let job = source_highlight_job(ui, line_number, line, current);
                            let fill = if selected {
                                ui.visuals().selection.bg_fill
                            } else if current {
                                theme::palette(ui).warning.gamma_multiply(0.15)
                            } else {
                                egui::Color32::TRANSPARENT
                            };
                            let code = ui.add(
                                egui::Button::new(job)
                                    .selected(selected)
                                    .fill(fill)
                                    .stroke(egui::Stroke::NONE)
                                    .frame(true),
                            );
                            select_line = code.clicked();
                            if gutter_interactive {
                                toggle_breakpoint |= code.double_clicked();
                            }
                        },
                    )
                    .response;
                #[cfg(test)]
                SOURCE_ROW_WIDTHS.with(|widths| widths.borrow_mut().push(response.rect.width()));
                if target == Some(line_number) {
                    let left_anchor = egui::Rect::from_min_size(
                        response.rect.min,
                        egui::vec2(0.0, response.rect.height()),
                    );
                    ui.scroll_to_rect(left_anchor, Some(egui::Align::Center));
                    consumed_scroll_target = true;
                }
                if select_line {
                    state.source_cursor = Some((debug_path.clone(), line_number as u64));
                    state.push_navigation(debug_path.clone(), Some(line_number as u64));
                    if let Some(address) = executable_address {
                        state.assembly_cursor = Some(normalize_code_address_for_isa(
                            address,
                            state.snapshot.instruction_set,
                        ));
                    }
                }
                if toggle_breakpoint {
                    if let Some(id) = bp_id {
                        state.enqueue_command(DebugCommand::RemoveBreakpoint(id));
                    } else if can_set_bp {
                        state.add_breakpoint(BreakpointSpec::Source {
                            path: debug_path.clone(),
                            line: line_number as u64,
                            column: None,
                        });
                    }
                }
                let inline_key = (debug_path.clone(), line_number as u64);
                if toggle_inline_assembly {
                    if state.expanded_source_assembly.remove(&inline_key) {
                        state.inline_assembly_cache.remove(&inline_key);
                    } else {
                        state.expanded_source_assembly.insert(inline_key.clone());
                        state.request_inline_assembly(inline_key);
                    }
                }
            }
        },
    );
    #[cfg(test)]
    LAST_SOURCE_SCROLL_OFFSET.with(|offset| offset.set(scroll_output.state.offset));
    #[cfg(not(test))]
    let _ = scroll_output;
    if consumed_scroll_target || target.is_some() {
        state.source_scroll_target = None;
    }
}

pub(super) fn executable_line_address(
    state: &DebugPluginState,
    path: &str,
    line: u64,
) -> Option<u64> {
    state
        .executable_line_index
        .get(path)
        .and_then(|lines| lines.get(&line))
        .copied()
}

pub(super) fn can_set_source_breakpoint(state: &DebugPluginState, path: &str, line: u64) -> bool {
    executable_line_address(state, path, line).is_some()
}

pub(super) fn current_cursor_spec(state: &DebugPluginState) -> Option<BreakpointSpec> {
    match state.code_view {
        CodeView::Assembly => state
            .assembly_cursor
            .map(|address| BreakpointSpec::Instruction {
                address: normalize_code_address_for_isa(address, state.snapshot.instruction_set),
            }),
        CodeView::Source | CodeView::Split => {
            state
                .source_cursor
                .as_ref()
                .map(|(path, line)| BreakpointSpec::Source {
                    path: path.clone(),
                    line: *line,
                    column: None,
                })
        }
    }
}
