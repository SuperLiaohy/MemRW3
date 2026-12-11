use super::*;

use super::source_paths::{resolve_local_source_path, short_path};
use super::toolbar::{
    compact_expander, stable_selectable_job, stable_selectable_label,
    stable_selectable_label_sized, stable_selectable_value,
};

pub(super) fn render_code(ui: &mut Ui, state: &mut DebugPluginState) {
    let mut activate_source = None;
    let mut close_source = None;
    ui.horizontal(|ui| {
        let assembly_clicked = stable_selectable_value(
            ui,
            &mut state.code_view,
            CodeView::Assembly,
            tr!("汇编", "Disassembly"),
            96.0,
        )
        .clicked();
        ui.separator();
        egui::ScrollArea::horizontal()
            .id_salt("debug_source_tabs")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (index, path) in state.source_tabs.iter().enumerate() {
                        let selected =
                            matches!(state.code_view, CodeView::Source | CodeView::Split)
                                && state.selected_source_path.as_deref() == Some(path.as_str());
                        let label_width = (short_path(path).chars().count() as f32 * 8.0 + 18.0)
                            .clamp(76.0, 180.0);
                        if stable_selectable_label_sized(
                            ui,
                            selected,
                            RichText::new(short_path(path)),
                            egui::vec2(label_width, 24.0),
                        )
                        .on_hover_text(path)
                        .clicked()
                        {
                            activate_source = Some(path.clone());
                        }
                        if ui
                            .add_sized([22.0, 22.0], egui::Button::new("×"))
                            .on_hover_text(tr!("关闭源码缓冲区", "Close source buffer"))
                            .clicked()
                        {
                            close_source = Some(index);
                        }
                    }
                });
            });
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
            state.pending.push(DebugCommand::Disassemble(location));
        }
    });
    if let Some(path) = activate_source {
        state.open_source(path);
    }
    if let Some(index) = close_source {
        state.close_source(index);
    }
    if state.code_view == CodeView::Assembly {
        ui.small(format!(
            "{} instructions",
            state.snapshot.instructions.len()
        ));
    } else if state.source_tabs.is_empty() {
        ui.small(tr!(
            "从工程树、调用栈或汇编视图打开源码文件",
            "Open a source file from the project tree, call stack, or disassembly view."
        ));
    }
    match state.code_view {
        CodeView::Assembly => render_disassembly(ui, state, "debug_disassembly"),
        CodeView::Source => render_source_code(ui, state),
        CodeView::Split => {
            let available = ui.available_rect_before_wrap();
            let (source_rect, splitter_rect, assembly_rect, ratio) =
                split_code_rects(available, state.workspace_layout.code_split_ratio);
            state.workspace_layout.code_split_ratio = ratio;
            let mut source_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("debug_split_source")
                    .max_rect(source_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            source_ui.set_clip_rect(source_rect);
            render_source_code(&mut source_ui, state);
            let mut assembly_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("debug_split_assembly")
                    .max_rect(assembly_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            assembly_ui.set_clip_rect(assembly_rect);
            render_disassembly(&mut assembly_ui, state, "debug_split_disassembly");
            let splitter = ui
                .interact(
                    splitter_rect.expand2(egui::vec2(2.0, 0.0)),
                    ui.id().with("debug_code_splitter"),
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            if splitter.dragged() && available.width() > CODE_SPLITTER_SIZE {
                state.workspace_layout.code_split_ratio +=
                    splitter.drag_delta().x / (available.width() - CODE_SPLITTER_SIZE);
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

pub(super) fn render_disassembly(ui: &mut Ui, state: &mut DebugPluginState, id: &'static str) {
    let scroll_target = state.assembly_scroll_target;
    let mut target_found = false;
    egui::ScrollArea::both().id_salt(id).show(ui, |ui| {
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
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_text(tr!("打开对应源码", "Open the matching source"))
                    .clicked()
            {
                state.navigate_to_source(source.path.clone(), source.line, true);
            }
            let current = state.snapshot.pc.map(|pc| pc & !1) == Some(instruction.address & !1);
            let breakpoint = state.snapshot.breakpoints.iter().any(|breakpoint| {
                breakpoint.enabled
                    && breakpoint.address.map(|address| address & !1)
                        == Some(instruction.address & !1)
            });
            let prefix = match (current, breakpoint) {
                (true, true) => "▶●",
                (true, false) => "▶ ",
                (false, true) => " ●",
                _ => "  ",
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
            let response = stable_selectable_label(
                ui,
                state.assembly_cursor == Some(instruction.address),
                rich,
            );
            if scroll_target.map(normalize_code_address)
                == Some(normalize_code_address(instruction.address))
            {
                response.scroll_to_me(Some(egui::Align::Center));
                target_found = true;
            }
            if response.clicked() {
                state.assembly_cursor = Some(instruction.address);
            }
            if response.double_clicked() {
                if let Some(existing) = state.snapshot.breakpoints.iter().find(|breakpoint| {
                    breakpoint.address.map(|address| address & !1) == Some(instruction.address & !1)
                }) {
                    state
                        .pending
                        .push(DebugCommand::RemoveBreakpoint(existing.id));
                } else {
                    state.add_breakpoint(BreakpointSpec::Instruction {
                        address: instruction.address,
                    });
                }
            }
        }
        if state.snapshot.instructions.is_empty() {
            ui.label(tr!(
                "没有可显示的汇编。请加载带代码段的 ELF，或暂停目标后刷新。",
                "No disassembly to show. Load an ELF with a code section, or pause the target and refresh."
            ));
        }
    });
    if target_found {
        state.assembly_scroll_target = None;
    }
}

pub(super) fn normalize_code_address(address: u64) -> u64 {
    address & !1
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
    let dark = ui.visuals().dark_mode;
    let color = match (token, dark) {
        (SourceToken::Plain, _) => ui.visuals().text_color(),
        (SourceToken::Keyword, true) => egui::Color32::from_rgb(198, 120, 221),
        (SourceToken::Keyword, false) => egui::Color32::from_rgb(125, 52, 145),
        (SourceToken::Type, true) => egui::Color32::from_rgb(86, 182, 194),
        (SourceToken::Type, false) => egui::Color32::from_rgb(20, 116, 125),
        (SourceToken::Number, true) => egui::Color32::from_rgb(209, 154, 102),
        (SourceToken::Number, false) => egui::Color32::from_rgb(156, 88, 34),
        (SourceToken::String, true) => egui::Color32::from_rgb(152, 195, 121),
        (SourceToken::String, false) => egui::Color32::from_rgb(54, 124, 46),
        (SourceToken::Comment, true) => egui::Color32::from_rgb(106, 153, 85),
        (SourceToken::Comment, false) => egui::Color32::from_rgb(70, 128, 55),
        (SourceToken::Preprocessor, true) => egui::Color32::from_rgb(229, 192, 123),
        (SourceToken::Preprocessor, false) => egui::Color32::from_rgb(150, 91, 22),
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
    let content_width = (available.width() - CODE_SPLITTER_SIZE).max(0.0);
    let ratio = if content_width >= CODE_PANE_MIN_WIDTH * 2.0 {
        let minimum = CODE_PANE_MIN_WIDTH / content_width;
        requested_ratio.clamp(minimum, 1.0 - minimum)
    } else {
        0.5
    };
    let split_x = available.left() + content_width * ratio;
    let source = egui::Rect::from_min_max(available.min, egui::pos2(split_x, available.bottom()));
    let splitter = egui::Rect::from_min_max(
        egui::pos2(split_x, available.top()),
        egui::pos2(split_x + CODE_SPLITTER_SIZE, available.bottom()),
    );
    let assembly = egui::Rect::from_min_max(
        egui::pos2(split_x + CODE_SPLITTER_SIZE, available.top()),
        available.max,
    );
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
            let instruction_count = state
                .inline_assembly_cache
                .get(&(expanded_path.clone(), *line))
                .map_or(1, |instructions| instructions.len().max(1));
            Some((line_index, instruction_count))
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
) {
    let SourceVisualRow::Inline {
        line_index,
        instruction_index,
    } = row
    else {
        return;
    };
    let key = (path.to_owned(), line_index as u64 + 1);
    let text = state
        .inline_assembly_cache
        .get(&key)
        .and_then(|instructions| instructions.get(instruction_index))
        .map(|instruction| {
            format!(
                "    0x{:08X}  {:<14} {}",
                instruction.address, instruction.bytes, instruction.instruction
            )
        })
        .unwrap_or_else(|| {
            tr!(
                "    正在加载该行对应汇编…",
                "    Loading the disassembly for this line…"
            )
            .to_owned()
        });
    let width = ui.available_width();
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, SOURCE_ROW_HEIGHT), egui::Sense::hover());
    ui.painter().text(
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        text,
        egui::TextStyle::Monospace.resolve(ui.style()),
        ui.visuals().text_color(),
    );
}

pub(super) fn render_source_code(ui: &mut Ui, state: &mut DebugPluginState) {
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
            ui.label(tr!(
                "请从工程树选择源码文件",
                "Select a source file from the project tree."
            ))
        });
        return;
    };
    let current_line = frame_location
        .as_ref()
        .filter(|source| source.path == debug_path)
        .and_then(|source| source.line)
        .map(|line| line.max(1) as usize);
    let local_path = resolve_local_source_path(
        &debug_path,
        &state.debug_source_root,
        state.source_root_override.as_deref(),
    );
    ui.horizontal(|ui| {
        ui.monospace(short_path(&debug_path));
        ui.small(tr!(
            "· 可执行行  ● 断点  ▶ PC",
            "· Executable line  ● Breakpoint  ▶ PC"
        ));
        if local_path != debug_path {
            ui.small(format!("→ {local_path}"));
        }
    });
    let source = state
        .source_cache
        .entry(local_path.clone())
        .or_insert_with(|| {
            std::fs::read_to_string(&local_path)
                .map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>().into())
                .map_err(|error| {
                    tr!(
                        "无法读取源码文件 {}: {}",
                        "Unable to read source file {}: {}",
                        local_path,
                        error
                    )
                })
        });
    let Ok(lines) = source else {
        ui.colored_label(
            ui.visuals().error_fg_color,
            source.as_ref().unwrap_err().as_str(),
        );
        return;
    };

    // Keep the immutable file shared while navigation mutates the UI state;
    // cloning the handle avoids copying every source line on every repaint.
    let lines = std::sync::Arc::clone(lines);
    let expanded_rows = source_expanded_rows(state, &debug_path, lines.len());
    let visual_row_count = source_visual_row_count(lines.len(), &expanded_rows);
    let target = state
        .source_scroll_target
        .filter(|line| (1..=lines.len()).contains(line));
    // Source rows fill the editor viewport. Long text is already clipped by
    // the fixed row control, so horizontal content sizing only made the layout
    // change while scrolling between short and long lines.
    let mut scroll = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt(("debug_source", &debug_path));
    if let Some(line) = target {
        let target_row = source_visual_row_for_line(line - 1, &expanded_rows);
        let row_stride = SOURCE_ROW_HEIGHT + ui.spacing().item_spacing.y;
        let offset = (target_row as f32 * row_stride - ui.available_height() * 0.5).max(0.0);
        scroll = scroll.vertical_scroll_offset(offset);
    }
    scroll.show_rows(
        ui,
        SOURCE_ROW_HEIGHT,
        visual_row_count,
        |ui, visible_rows| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for visual_row in visible_rows {
                #[cfg(test)]
                SOURCE_ROWS_RENDERED.with(|count| count.set(count.get() + 1));
                let Some(row) = source_visual_row_at(visual_row, lines.len(), &expanded_rows)
                else {
                    continue;
                };
                let SourceVisualRow::Source(index) = row else {
                    render_inline_source_row(ui, state, &debug_path, row);
                    continue;
                };
                let line = &lines[index];
                let line_number = index + 1;
                let has_breakpoint =
                    source_breakpoint_at(state, &debug_path, line_number as u64).is_some();
                let executable_address =
                    executable_line_address(state, &debug_path, line_number as u64);
                let current = current_line == Some(line_number);
                let marker = match (current, has_breakpoint, executable_address.is_some()) {
                    (true, true, _) => "▶●",
                    (true, false, true) => "▶·",
                    (true, false, false) => "▶ ",
                    (false, true, _) => " ●",
                    (false, false, true) => " ·",
                    _ => "  ",
                };
                let mut toggle_breakpoint = false;
                let mut toggle_inline_assembly = false;
                let mut select_line = false;
                let response = ui
                    .allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), SOURCE_ROW_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            toggle_breakpoint = ui
                                .add_sized(
                                    [22.0, 18.0],
                                    egui::Label::new(RichText::new(marker).monospace())
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text(tr!(
                                    "单击设置或移除源码断点 (F9)",
                                    "Click to set or remove a source breakpoint (F9)"
                                ))
                                .clicked();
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
                            let job = source_highlight_job(ui, line_number, line, current);
                            let code = stable_selectable_job(
                                ui,
                                state.source_cursor.as_ref().is_some_and(|(path, line)| {
                                    path == &debug_path && *line == line_number as u64
                                }),
                                job,
                            );
                            select_line = code.clicked();
                            toggle_breakpoint |= code.double_clicked();
                        },
                    )
                    .response;
                #[cfg(test)]
                SOURCE_ROW_WIDTHS.with(|widths| widths.borrow_mut().push(response.rect.width()));
                if target == Some(line_number) {
                    response.scroll_to_me(Some(egui::Align::Center));
                    state.source_scroll_target = None;
                }
                if select_line {
                    state.source_cursor = Some((debug_path.clone(), line_number as u64));
                    state.push_navigation(debug_path.clone(), Some(line_number as u64));
                    if let Some(address) = executable_address {
                        state.assembly_cursor = Some(address);
                    }
                }
                if toggle_breakpoint {
                    if let Some(id) = source_breakpoint_at(state, &debug_path, line_number as u64) {
                        state.pending.push(DebugCommand::RemoveBreakpoint(id));
                    } else {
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
                        state.cache_inline_assembly(&inline_key);
                        state
                            .pending
                            .push(DebugCommand::Disassemble(CodeLocation::Source {
                                path: debug_path.clone(),
                                line: line_number as u64,
                                column: None,
                            }));
                    }
                }
            }
        },
    );
}

pub(super) fn source_breakpoint_at(state: &DebugPluginState, path: &str, line: u64) -> Option<u64> {
    state.snapshot.breakpoints.iter().find_map(|breakpoint| {
        if let Some(resolved) = &breakpoint.resolved_source {
            return (resolved.path == path && resolved.line == Some(line)).then_some(breakpoint.id);
        }
        match &breakpoint.spec {
            BreakpointSpec::Source {
                path: breakpoint_path,
                line: breakpoint_line,
                ..
            } if breakpoint_path == path && *breakpoint_line == line => Some(breakpoint.id),
            _ => None,
        }
    })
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

pub(super) fn current_cursor_spec(state: &DebugPluginState) -> Option<BreakpointSpec> {
    match state.code_view {
        CodeView::Assembly => state
            .assembly_cursor
            .map(|address| BreakpointSpec::Instruction { address }),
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
