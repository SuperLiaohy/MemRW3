use super::code::{
    CODE_PANE_MIN_WIDTH, CODE_SPLITTER_SIZE, LAST_ASM_SCROLL_OFFSET, LAST_SOURCE_SCROLL_OFFSET,
    SOURCE_ROW_WIDTHS, SOURCE_ROWS_RENDERED, SourceVisualRow, can_set_source_breakpoint,
    current_cursor_spec, find_breakpoint_for_spec, find_instruction_breakpoint,
    find_source_breakpoint, render_disassembly, render_source_code, source_highlight_job,
    source_visual_row_at, source_visual_row_count, source_visual_row_for_line, split_code_rects,
};
use super::inspector::{editable_variable_value, single_line_variable_value};
use super::navigator::{compressed_directory, render_breakpoint_card, source_node_matches};
use super::source_paths::{
    breakpoint_label, build_source_tree, canonical_source_path, resolve_local_source_path,
};
use super::toolbar::{compact_expander, render_toolbar, stabilize_debug_style, step_method_label};
use super::{CodeView, InlineAsmEntry};
use crate::model::VariablePool;
use crate::model::{
    BreakpointSpec, BreakpointStatus, BreakpointView, CodeLocation, DebugCommand, DebugStartMode,
    HaltReason, InlineDisassemblyResponse, InstructionView, SourceLocationView,
    SourcePathMappingRule, TargetIsa,
};
use crate::ui::plugin::{
    FrameData, MemRWPlugin, PluginAction, PluginRenderContext, PluginUpdateContext,
};

#[test]
fn formats_source_and_instruction_breakpoints() {
    assert_eq!(
        breakpoint_label(&BreakpointSpec::Instruction { address: 0x100 }),
        "0x00000100"
    );
    assert_eq!(
        breakpoint_label(&BreakpointSpec::Source {
            path: "/tmp/src/main.rs".to_owned(),
            line: 12,
            column: None,
        }),
        "main.rs:12"
    );
}

#[test]
fn canonicalizes_windows_source_paths_lexically() {
    assert_eq!(
        canonical_source_path(r"D:\User\Code\Stm32\MDK\\\\../Core/Src/main.c"),
        "D:/User/Code/Stm32/Core/Src/main.c"
    );
    assert_eq!(
        canonical_source_path(r"d:/User/Code/Stm32/Core/./Src/main.c"),
        "D:/User/Code/Stm32/Core/Src/main.c"
    );
    assert_eq!(
        canonical_source_path("../../src/main.c"),
        "../../src/main.c"
    );
}

#[test]
fn unified_breakpoint_matchers_handle_relocation_disabled_and_isa_addresses() {
    let mut plugin = super::DebugPluginState::default();
    plugin.snapshot.instruction_set = Some(TargetIsa::Thumb2);
    plugin.snapshot.breakpoints = vec![
        BreakpointView {
            id: 1,
            spec: BreakpointSpec::Source {
                path: "/src/main.c".to_owned(),
                line: 10,
                column: None,
            },
            address: Some(0x0800_0100),
            enabled: false,
            verified: false,
            status: BreakpointStatus::Disabled,
            relocation: None,
            resolved_source: Some(SourceLocationView {
                path: "/src/main.c".to_owned(),
                line: 12.into(),
                column: None,
            }),
        },
        BreakpointView {
            id: 2,
            spec: BreakpointSpec::Instruction {
                address: 0x0800_0200,
            },
            address: Some(0x0800_0200),
            enabled: true,
            verified: true,
            status: BreakpointStatus::Installed,
            relocation: None,
            resolved_source: None,
        },
    ];

    // Source matcher recognizes BOTH requested line 10 AND relocated line 12 (even when disabled).
    assert_eq!(
        find_source_breakpoint(&plugin, "/src/main.c", 10).map(|b| b.id),
        Some(1)
    );
    assert_eq!(
        find_source_breakpoint(&plugin, "/src/main.c", 12).map(|b| b.id),
        Some(1)
    );
    // Instruction matcher clears Thumb bit 0 on Thumb2.
    assert_eq!(
        find_instruction_breakpoint(&plugin, 0x0800_0201).map(|b| b.id),
        Some(2)
    );
    assert_eq!(
        find_breakpoint_for_spec(
            &plugin,
            &BreakpointSpec::Source {
                path: "/src/main.c".to_owned(),
                line: 12,
                column: None,
            }
        )
        .map(|b| b.id),
        Some(1)
    );
}

#[test]
fn local_rejection_unlocks_only_the_matching_pending_command() {
    let mut plugin = super::DebugPluginState::default();
    let first = plugin.enqueue_command(DebugCommand::Halt);
    let last = plugin.enqueue_command(DebugCommand::Stop);
    plugin.drain_pending_actions();
    plugin.on_debug_rejected(first);
    assert!(plugin.is_command_pending());
    plugin.on_debug_rejected(last);
    assert!(!plugin.is_command_pending());
    assert!(plugin.snapshot.last_handled_request_id.is_none());
}

#[test]
fn command_pending_ignores_background_polls_and_clears_on_matching_request_id() {
    let mut plugin = super::DebugPluginState::default();
    let pool = VariablePool::default();
    let frame_data = FrameData::default();
    let register_data = crate::model::RegisterData::default();
    let context = eframe::egui::Context::default();

    let req_id = plugin.enqueue_command(DebugCommand::Step(crate::model::StepKind::Over));
    assert!(plugin.is_command_pending());

    // Background 50ms status poll carries older last_handled_request_id -> must NOT clear pending.
    let poll_snapshot = crate::model::DebugSnapshot {
        revision: 1,
        last_handled_request_id: None,
        mode: crate::model::DebugMode::Acquisition,
        ..Default::default()
    };
    plugin.on_debug_snapshot(&poll_snapshot);
    plugin.update(PluginUpdateContext {
        pool: &pool,
        frame_data: &frame_data,
        register_data: &register_data,
        running: false,
        acquisition_requested: true,
        connected: true,
        hardware_busy: false,
        egui_ctx: &context,
    });
    assert!(plugin.is_command_pending());

    // Response snapshot carrying last_handled_request_id == req_id clears pending deterministically.
    let done_snapshot = crate::model::DebugSnapshot {
        revision: 2,
        last_handled_request_id: Some(req_id),
        mode: crate::model::DebugMode::Acquisition,
        ..Default::default()
    };
    plugin.on_debug_snapshot(&done_snapshot);
    plugin.update(PluginUpdateContext {
        pool: &pool,
        frame_data: &frame_data,
        register_data: &register_data,
        running: false,
        acquisition_requested: true,
        connected: true,
        hardware_busy: false,
        egui_ctx: &context,
    });
    assert!(!plugin.is_command_pending());
}

#[test]
fn source_buffers_open_once_switch_and_close_to_an_adjacent_tab() {
    let mut plugin = super::DebugPluginState::default();
    plugin.open_source("/src/main.cpp".to_owned());
    plugin.open_source("/src/driver.cpp".to_owned());
    plugin.open_source("/src/main.cpp".to_owned());
    assert_eq!(plugin.source_tabs.len(), 2);
    assert_eq!(
        plugin.selected_source_path.as_deref(),
        Some("/src/main.cpp")
    );

    plugin.close_source(0);
    assert_eq!(plugin.source_tabs, vec!["/src/driver.cpp"]);
    assert_eq!(
        plugin.selected_source_path.as_deref(),
        Some("/src/driver.cpp")
    );
    plugin.close_source(0);
    assert!(plugin.source_tabs.is_empty());
    assert_eq!(plugin.code_view, CodeView::Assembly);
}

#[test]
fn equivalent_windows_paths_share_one_source_buffer() {
    let mut plugin = super::DebugPluginState::default();
    plugin.snapshot.source_files = vec!["D:/User/Code/Stm32/Core/Src/main.c".to_owned()];
    plugin.open_source(r"D:\User\Code\Stm32\MDK\\\\../Core/Src/main.c".to_owned());
    plugin.open_source(r"d:/User/Code/Stm32/Core/./Src/main.c".to_owned());

    assert_eq!(
        plugin.source_tabs,
        vec!["D:/User/Code/Stm32/Core/Src/main.c"]
    );
    assert_eq!(
        plugin.selected_source_path.as_deref(),
        Some("D:/User/Code/Stm32/Core/Src/main.c")
    );
}

#[test]
fn local_variable_editor_removes_the_display_only_hex_suffix() {
    assert_eq!(editable_variable_value("-1 (0xFF)"), "-1");
    assert_eq!(editable_variable_value("3.5"), "3.5");
    assert_eq!(
        single_line_variable_value("uint32_t[3] = [\n  64,\n  1024,\n]"),
        "uint32_t[3] = [ 64, 1024, ]"
    );
}

#[test]
fn compact_expander_keeps_identical_geometry_for_collapsed_and_expanded_states() {
    eframe::egui::__run_test_ui(|ui| {
        let collapsed = compact_expander(ui, false, "expand", "collapse");
        let expanded = compact_expander(ui, true, "expand", "collapse");
        assert_eq!(collapsed.rect.size(), eframe::egui::vec2(16.0, 16.0));
        assert_eq!(expanded.rect.size(), collapsed.rect.size());
    });
}

#[test]
fn source_highlighter_preserves_text_and_styles_common_tokens() {
    eframe::egui::__run_test_ui(|ui| {
        let job = source_highlight_job(ui, 42, "if (value >= 10) return \"ok\"; // done", false);
        assert_eq!(job.text, "  42  if (value >= 10) return \"ok\"; // done");
        assert!(job.sections.len() > 6);
        assert!(job.sections.iter().any(|section| section.format.italics));
        let distinct_colors = job
            .sections
            .iter()
            .map(|section| section.format.color)
            .collect::<std::collections::HashSet<_>>();
        assert!(distinct_colors.len() >= 4);
    });
}

#[test]
fn source_navigation_supports_back_forward_and_split_mode() {
    let mut plugin = super::DebugPluginState::default();
    plugin.navigate_to_source("/src/a.cpp".to_owned(), Some(10), true);
    plugin.navigate_to_source("/src/b.cpp".to_owned(), Some(20), true);
    assert!(plugin.can_navigate_back());
    plugin.navigate_back();
    assert_eq!(plugin.selected_source_path.as_deref(), Some("/src/a.cpp"));
    assert_eq!(plugin.source_cursor, Some(("/src/a.cpp".to_owned(), 10)));
    assert!(plugin.can_navigate_forward());
    plugin.code_view = CodeView::Split;
    plugin.navigate_forward();
    assert_eq!(plugin.selected_source_path.as_deref(), Some("/src/b.cpp"));
    assert_eq!(plugin.code_view, CodeView::Split);
}

#[test]
fn source_and_assembly_jumps_preserve_split_mode_and_set_scroll_targets() {
    let path = "/src/main.cpp".to_owned();
    let mut plugin = super::DebugPluginState {
        code_view: CodeView::Split,
        source_cursor: Some((path.clone(), 42)),
        assembly_cursor: Some(0x100),
        snapshot: crate::model::DebugSnapshot {
            executable_lines: vec![crate::model::ExecutableLineView {
                path: path.clone(),
                line: 42,
                address: 0x100,
            }]
            .into(),
            instructions: vec![InstructionView {
                address: 0x100,
                bytes: "00 BF".to_owned(),
                instruction: "nop".to_owned(),
                source: Some(SourceLocationView {
                    path: path.clone(),
                    line: Some(42),
                    column: None,
                }),
            }],
            ..Default::default()
        },
        ..Default::default()
    };

    plugin.jump_selected_line_to_assembly();
    assert_eq!(plugin.code_view, CodeView::Split);
    assert_eq!(plugin.assembly_scroll_target, Some(0x100));
    assert!(matches!(
        plugin.pending.last(),
        Some((
            _,
            DebugCommand::Disassemble(CodeLocation::Source { line: 42, .. })
        ))
    ));

    plugin.jump_selected_instruction_to_source();
    assert_eq!(plugin.code_view, CodeView::Split);
    assert_eq!(plugin.selected_source_path.as_deref(), Some(path.as_str()));
    assert_eq!(plugin.source_scroll_target, Some(42));
}

#[test]
fn a_new_stop_centers_the_program_counter_in_assembly() {
    let mut plugin = super::DebugPluginState {
        code_view: CodeView::Assembly,
        ..Default::default()
    };
    let pool = VariablePool::default();
    let frame_data = FrameData::default();
    let register_data = crate::model::RegisterData::default();
    let snapshot = crate::model::DebugSnapshot {
        revision: 1,
        stop_id: 1,
        pc: Some(0x0800_1235),
        frames: vec![crate::model::StackFrameView {
            index: 0,
            function: "main".to_owned(),
            pc: 0x0800_1235,
            source: Some(SourceLocationView {
                path: "/src/main.cpp".to_owned(),
                line: Some(42),
                column: None,
            }),
            is_inline: false,
        }],
        ..Default::default()
    };
    let context = eframe::egui::Context::default();
    plugin.on_debug_snapshot(&snapshot);
    plugin.update(PluginUpdateContext {
        pool: &pool,
        frame_data: &frame_data,
        register_data: &register_data,
        running: false,
        acquisition_requested: true,
        connected: true,
        hardware_busy: false,
        egui_ctx: &context,
    });
    assert_eq!(plugin.assembly_cursor, Some(0x0800_1235));
    assert_eq!(plugin.assembly_scroll_target, Some(0x0800_1235));
    assert_eq!(plugin.code_view, CodeView::Assembly);
}

#[test]
fn expanded_source_line_caches_matching_disassembly() {
    let key = ("/src/main.cpp".to_owned(), 42);
    let mut plugin = super::DebugPluginState::default();
    plugin.expanded_source_assembly.insert(key.clone());
    plugin.snapshot.instructions = vec![
        InstructionView {
            address: 0x100,
            bytes: "00 BF".to_owned(),
            instruction: "nop".to_owned(),
            source: Some(SourceLocationView {
                path: key.0.clone(),
                line: Some(42),
                column: None,
            }),
        },
        InstructionView {
            address: 0x102,
            bytes: "00 BF".to_owned(),
            instruction: "nop".to_owned(),
            source: Some(SourceLocationView {
                path: key.0.clone(),
                line: Some(43),
                column: None,
            }),
        },
    ];
    plugin.capture_inline_assembly();
    match plugin.inline_assembly_cache.get(&key) {
        Some(InlineAsmEntry::Loaded(insns)) => {
            assert_eq!(insns.len(), 1);
            assert_eq!(insns[0].address, 0x100);
        }
        other => panic!("expected loaded inline asm, got {other:?}"),
    }

    // Empty and Failed responses transition cleanly out of Pending.
    let key2 = ("/src/main.cpp".to_owned(), 99);
    plugin.expanded_source_assembly.insert(key2.clone());
    plugin.snapshot.inline_disassembly = Some(InlineDisassemblyResponse {
        path: key2.0.clone(),
        line: 99,
        result: Ok(Vec::new()),
    });
    plugin.capture_inline_assembly();
    assert_eq!(
        plugin.inline_assembly_cache.get(&key2),
        Some(&InlineAsmEntry::Empty)
    );
}

#[test]
fn builds_project_tree_and_maps_the_debug_source_root() {
    let files = vec![
        "/build/fw/src/main.c".to_owned(),
        "/build/fw/src/driver/gpio.c".to_owned(),
    ];
    let (tree, root) = build_source_tree(&files);
    assert_eq!(root, "/build/fw/src");
    let common = tree.children.get("/build/fw/src").unwrap();
    assert!(common.children.contains_key("main.c"));
    assert!(common.children.contains_key("driver"));
    assert_eq!(
        resolve_local_source_path(
            "/build/fw/src/driver/gpio.c",
            &[SourcePathMappingRule {
                dwarf_prefix: "/build/fw/src".to_owned(),
                local_dir: "/workspace/src".to_owned(),
            }],
        ),
        "/workspace/src/driver/gpio.c"
    );
}

#[test]
fn collapses_single_child_directory_chains() {
    let files = vec![
        "/home/liaohy/User/project/src/main.c".to_owned(),
        "/home/liaohy/User/project/src/lib/util.c".to_owned(),
    ];
    let (tree, _) = build_source_tree(&files);
    let node = tree.children.values().next().unwrap();
    let (label, compressed) = compressed_directory(node);
    assert_eq!(label, "/home/liaohy/User/project/src");
    assert!(compressed.children.contains_key("main.c"));
    assert!(compressed.children.contains_key("lib"));
}

#[test]
fn empty_debug_plugin_renders_without_hardware() {
    eframe::egui::__run_test_ui(|ui| {
        let widgets = ui.visuals().widgets.clone();
        let scroll = ui.spacing().scroll;
        let mut plugin = super::DebugPluginState::default();
        let pool = VariablePool::default();
        let actions = plugin.render(
            ui,
            PluginRenderContext {
                access: super::HardwareAccess::Gui,
                pool: &pool,
                running: false,
                timer_started: false,
                viewport_id: ui.ctx().viewport_id(),
            },
        );
        assert!(actions.is_empty());
        assert_eq!(ui.visuals().widgets, widgets);
        assert_eq!(ui.spacing().scroll, scroll);
    });
}

#[test]
fn debug_style_has_no_hover_growth_or_floating_scrollbar_growth() {
    let mut style = eframe::egui::Style::default();
    style.visuals.widgets.hovered.expansion = 4.0;
    style.visuals.widgets.active.expansion = 3.0;
    style.visuals.widgets.open.expansion = 2.0;
    stabilize_debug_style(&mut style);

    assert_eq!(style.visuals.widgets.noninteractive.expansion, 0.0);
    assert_eq!(style.visuals.widgets.inactive.expansion, 0.0);
    assert_eq!(style.visuals.widgets.hovered.expansion, 0.0);
    assert_eq!(style.visuals.widgets.active.expansion, 0.0);
    assert_eq!(style.visuals.widgets.open.expansion, 0.0);
    assert!(!style.spacing.scroll.floating);
}

#[test]
fn disabling_debug_plugin_requests_debug_stop_without_auto_restart() {
    let mut plugin = super::DebugPluginState {
        start_mode: DebugStartMode::Reset,
        ..Default::default()
    };
    let actions = plugin.on_enabled_changed(false);
    assert!(matches!(
        actions.as_slice(),
        [PluginAction::Debug {
            command: DebugCommand::Stop,
            ..
        }]
    ));
    assert!(plugin.on_enabled_changed(true).is_empty());
    assert_eq!(plugin.start_mode, DebugStartMode::Reset);
}

#[test]
fn a_stale_active_snapshot_never_queues_a_deferred_stop() {
    let mut plugin = super::DebugPluginState::default();
    let pool = VariablePool::default();
    let frame_data = FrameData::default();
    let register_data = crate::model::RegisterData::default();
    let snapshot = crate::model::DebugSnapshot {
        revision: 1,
        mode: crate::model::DebugMode::Acquisition,
        ..Default::default()
    };
    let context = eframe::egui::Context::default();
    plugin.enqueue_command(DebugCommand::Halt);
    assert!(plugin.on_acquisition_stopped().is_empty());
    assert!(!plugin.is_command_pending());
    plugin.on_debug_snapshot(&snapshot);
    let actions = plugin.update(PluginUpdateContext {
        pool: &pool,
        frame_data: &frame_data,
        register_data: &register_data,
        running: false,
        acquisition_requested: false,
        connected: true,
        hardware_busy: true,
        egui_ctx: &context,
    });
    assert!(actions.is_empty());

    plugin.on_debug_snapshot(&snapshot);
    let repeated = plugin.update(PluginUpdateContext {
        pool: &pool,
        frame_data: &frame_data,
        register_data: &register_data,
        running: false,
        acquisition_requested: false,
        connected: true,
        hardware_busy: false,
        egui_ctx: &context,
    });
    assert!(repeated.is_empty());
}

#[test]
fn omitted_debug_start_mode_defaults_to_attach() {
    let mut plugin = super::DebugPluginState {
        start_mode: DebugStartMode::Reset,
        ..Default::default()
    };
    let mut pool = VariablePool::default();
    plugin
        .load_config(&serde_json::json!({ "breakpoints": [] }), &mut pool)
        .unwrap();
    assert_eq!(plugin.start_mode, DebugStartMode::Attach);
}

#[test]
fn toolbar_height_is_stable_across_status_pending_and_error_changes() {
    eframe::egui::__run_test_ui(|ui| {
        ui.set_width(760.0);
        let mut plugin = super::DebugPluginState::default();
        let idle_height = ui
            .scope(|ui| render_toolbar(ui, &mut plugin))
            .response
            .rect
            .height();

        plugin.connected = true;
        plugin.pending_request_id = Some(1);
        plugin.snapshot.mode = crate::model::DebugMode::Acquisition;
        plugin.snapshot.target_state = crate::model::TargetState::Halted {
            reason: HaltReason::HardwareBreakpoint,
        };
        plugin.snapshot.pc = Some(0x0800_1234);
        plugin.snapshot.last_error =
            Some("一条很长的错误消息不应改变工具栏高度或把按钮挤到下一行".to_owned());
        let busy_height = ui
            .scope(|ui| render_toolbar(ui, &mut plugin))
            .response
            .rect
            .height();

        assert_eq!(idle_height, busy_height);
    });
}

#[test]
fn status_labels_the_actual_step_execution_method() {
    crate::i18n::with_lang(crate::i18n::Lang::Zh, || {
        assert_eq!(step_method_label(None), "步进: —");
        assert_eq!(
            step_method_label(Some(crate::model::StepExecutionMethod::SingleStep)),
            "步进: SingleStep"
        );
        assert_eq!(
            step_method_label(Some(crate::model::StepExecutionMethod::HardwareBreakpoint)),
            "步进: 硬件断点加速"
        );
    });
}

#[test]
fn virtual_source_rows_keep_inline_assembly_at_the_correct_lines() {
    let expanded = vec![(1, 2), (4, 1)];
    assert_eq!(source_visual_row_count(6, &expanded), 9);
    assert_eq!(source_visual_row_for_line(0, &expanded), 0);
    assert_eq!(source_visual_row_for_line(1, &expanded), 1);
    assert_eq!(source_visual_row_for_line(2, &expanded), 4);
    assert_eq!(source_visual_row_for_line(5, &expanded), 8);
    assert_eq!(
        source_visual_row_at(0, 6, &expanded),
        Some(SourceVisualRow::Source(0))
    );
    assert_eq!(
        source_visual_row_at(1, 6, &expanded),
        Some(SourceVisualRow::Source(1))
    );
    assert_eq!(
        source_visual_row_at(2, 6, &expanded),
        Some(SourceVisualRow::Inline {
            line_index: 1,
            instruction_index: 0
        })
    );
    assert_eq!(
        source_visual_row_at(3, 6, &expanded),
        Some(SourceVisualRow::Inline {
            line_index: 1,
            instruction_index: 1
        })
    );
    assert_eq!(
        source_visual_row_at(8, 6, &expanded),
        Some(SourceVisualRow::Source(5))
    );
    assert_eq!(source_visual_row_at(9, 6, &expanded), None);
}

#[test]
fn split_code_panes_follow_and_clamp_the_saved_drag_ratio() {
    let available = eframe::egui::Rect::from_min_max(
        eframe::egui::pos2(10.0, 20.0),
        eframe::egui::pos2(810.0, 520.0),
    );
    let (source, splitter, assembly, ratio) = split_code_rects(available, 0.7);
    assert!((ratio - 0.7).abs() < f32::EPSILON);
    assert!((splitter.width() - CODE_SPLITTER_SIZE).abs() < f32::EPSILON);
    assert_eq!(source.right(), splitter.left());
    assert_eq!(splitter.right(), assembly.left());
    assert_eq!(source.left(), available.left());
    assert_eq!(assembly.right(), available.right());

    let (source, _, assembly, ratio) = split_code_rects(available, 1.0);
    assert!(ratio < 1.0);
    assert!(source.width() >= CODE_PANE_MIN_WIDTH);
    assert!(assembly.width() >= CODE_PANE_MIN_WIDTH);
}

#[test]
fn large_source_view_only_renders_visible_rows() {
    eframe::egui::__run_test_ui(|ui| {
        ui.set_width(900.0);
        ui.set_height(520.0);
        let mut plugin = super::DebugPluginState {
            selected_source_path: Some("/virtual/large.c".to_owned()),
            ..Default::default()
        };
        let lines = (0..100_000)
            .map(|line| format!("int value_{line} = {line};"))
            .collect::<Vec<_>>()
            .into();
        plugin
            .source_cache
            .insert("/virtual/large.c".to_owned(), Ok(lines));

        SOURCE_ROWS_RENDERED.with(|count| count.set(0));
        SOURCE_ROW_WIDTHS.with(|widths| widths.borrow_mut().clear());
        render_source_code(ui, &mut plugin, super::HardwareAccess::Gui);
        let rendered = SOURCE_ROWS_RENDERED.with(std::cell::Cell::get);
        assert!(rendered > 0);
        assert!(
            rendered < 100,
            "rendered {rendered} rows for a 100k-line file"
        );
        let widths = SOURCE_ROW_WIDTHS.with(|widths| widths.borrow().clone());
        assert!(!widths.is_empty());
        assert!(
            widths
                .iter()
                .all(|width| (*width - widths[0]).abs() <= f32::EPSILON),
            "source rows changed width while scrolling: {widths:?}"
        );
    });
}

#[test]
fn run_to_cursor_uses_the_active_code_view() {
    let mut plugin = super::DebugPluginState {
        source_cursor: Some(("/src/main.c".to_owned(), 42)),
        assembly_cursor: Some(0x0800_0100),
        code_view: CodeView::Source,
        ..Default::default()
    };
    assert_eq!(
        current_cursor_spec(&plugin),
        Some(BreakpointSpec::Source {
            path: "/src/main.c".to_owned(),
            line: 42,
            column: None,
        })
    );

    plugin.code_view = CodeView::Assembly;
    assert_eq!(
        current_cursor_spec(&plugin),
        Some(BreakpointSpec::Instruction {
            address: 0x0800_0100,
        })
    );

    plugin.code_view = CodeView::Split;
    assert_eq!(
        current_cursor_spec(&plugin),
        Some(BreakpointSpec::Source {
            path: "/src/main.c".to_owned(),
            line: 42,
            column: None,
        })
    );
}

#[test]
fn project_filter_matches_names_and_full_paths() {
    let files = vec![
        "/build/fw/src/main.c".to_owned(),
        "/build/fw/drivers/gpio.c".to_owned(),
    ];
    let (tree, _) = build_source_tree(&files);
    assert!(source_node_matches(&tree, "Sources", "gpio"));
    assert!(source_node_matches(&tree, "Sources", "drivers"));
    assert!(!source_node_matches(&tree, "Sources", "uart"));
}

#[test]
fn focusing_a_breakpoint_opens_its_resolved_source() {
    let mut plugin = super::DebugPluginState::default();
    plugin.focus_breakpoint(&BreakpointView {
        id: 7,
        spec: BreakpointSpec::Source {
            path: "/build/fw/src/main.c".to_owned(),
            line: 19,
            column: None,
        },
        address: Some(0x0800_0120),
        enabled: true,
        verified: true,
        status: BreakpointStatus::Installed,
        relocation: None,
        resolved_source: Some(SourceLocationView {
            path: "/build/fw/src/main.c".to_owned(),
            line: Some(21),
            column: None,
        }),
    });

    assert_eq!(plugin.code_view, CodeView::Source);
    assert_eq!(
        plugin.source_cursor,
        Some(("/build/fw/src/main.c".to_owned(), 21))
    );
    assert_eq!(plugin.source_scroll_target, Some(21));
    assert_eq!(plugin.assembly_cursor, Some(0x0800_0120));
    assert!(
        !plugin
            .pending
            .iter()
            .any(|(_, command)| matches!(command, DebugCommand::Disassemble(_)))
    );
}

#[test]
fn long_source_line_expands_uniform_row_width_for_horizontal_scrolling() {
    eframe::egui::__run_test_ui(|ui| {
        ui.set_width(400.0);
        ui.set_height(300.0);
        let mut plugin = super::DebugPluginState {
            selected_source_path: Some("/virtual/wide.c".to_owned()),
            ..Default::default()
        };
        let long_line = format!("int {} = 42;", "very_long_identifier_".repeat(12));
        let lines = vec!["int a = 1;".to_owned(), long_line].into();
        plugin
            .source_cache
            .insert("/virtual/wide.c".to_owned(), Ok(lines));

        SOURCE_ROW_WIDTHS.with(|widths| widths.borrow_mut().clear());
        render_source_code(ui, &mut plugin, super::HardwareAccess::Gui);
        let widths = SOURCE_ROW_WIDTHS.with(|widths| widths.borrow().clone());
        assert_eq!(widths.len(), 2);
        assert!(
            widths[0] > 400.0,
            "expected row width to exceed viewport for horizontal scroll, got {}",
            widths[0]
        );
        assert!((widths[0] - widths[1]).abs() <= f32::EPSILON);
    });
}

#[test]
fn breakpoint_card_fills_full_width_and_keeps_constant_height_across_states() {
    let ctx = eframe::egui::Context::default();
    let screen = eframe::egui::Rect::from_min_size(
        eframe::egui::Pos2::ZERO,
        eframe::egui::vec2(260.0, 400.0),
    );
    let mut plugin = super::DebugPluginState::default();
    let make_bp =
        |id: u64, enabled: bool, verified: bool, status: BreakpointStatus, address: Option<u64>| {
            BreakpointView {
                id,
                spec: BreakpointSpec::Source {
                    path: "/src/main.c".to_owned(),
                    line: 110,
                    column: None,
                },
                address,
                enabled,
                verified,
                status,
                relocation: None,
                resolved_source: address.map(|_| SourceLocationView {
                    path: "/src/main.c".to_owned(),
                    line: Some(110),
                    column: None,
                }),
            }
        };
    let bps = [
        make_bp(
            1,
            true,
            false,
            BreakpointStatus::PendingDebugStart,
            Some(0x0800_0F88),
        ),
        make_bp(
            2,
            false,
            false,
            BreakpointStatus::Disabled,
            Some(0x0800_0F88),
        ),
        make_bp(
            3,
            true,
            true,
            BreakpointStatus::Installed,
            Some(0x0800_0F88),
        ),
        make_bp(4, true, false, BreakpointStatus::Pending, None),
    ];
    let mut rects = Vec::new();
    let _ = ctx.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            eframe::egui::CentralPanel::default()
                .frame(eframe::egui::Frame::NONE)
                .show_inside(ui, |ui| {
                    for bp in &bps {
                        rects.push(render_breakpoint_card(ui, &mut plugin, bp));
                    }
                });
        },
    );
    assert_eq!(rects.len(), 4);
    for rect in &rects {
        assert!(
            (rect.width() - 260.0).abs() <= 2.0,
            "breakpoint card did not span full width: got {}",
            rect.width()
        );
        assert!(
            (rect.height() - rects[0].height()).abs() <= 0.1,
            "breakpoint card height changed across states: {rects:?}"
        );
    }
}

#[test]
fn locating_source_and_disassembly_targets_resets_horizontal_scroll_to_left_edge() {
    let ctx = eframe::egui::Context::default();
    let screen = eframe::egui::Rect::from_min_size(
        eframe::egui::Pos2::ZERO,
        eframe::egui::vec2(360.0, 260.0),
    );
    let path = "/virtual/wide_locate.c".to_owned();
    let mut lines: Vec<String> = (1..=60)
        .map(|line| format!("    s_abc.a = s_abc.a + {line};"))
        .collect();
    // Make row_width significantly wider than the 360px viewport.
    lines[0] = format!("int {} = 0;", "very_wide_identifier_".repeat(14));

    let mut plugin = super::DebugPluginState {
        selected_source_path: Some(path.clone()),
        source_scroll_target: Some(35),
        ..Default::default()
    };
    plugin.source_cache.insert(path.clone(), Ok(lines.into()));

    LAST_SOURCE_SCROLL_OFFSET.with(|offset| offset.set(eframe::egui::Vec2::ZERO));
    for _ in 0..2 {
        let _ = ctx.run_ui(
            eframe::egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                eframe::egui::CentralPanel::default().show_inside(ui, |ui| {
                    render_source_code(ui, &mut plugin, super::HardwareAccess::Gui);
                });
            },
        );
    }
    let source_offset = LAST_SOURCE_SCROLL_OFFSET.with(std::cell::Cell::get);
    assert_eq!(
        source_offset.x, 0.0,
        "locating a source line should keep horizontal scroll at the left edge, got {}",
        source_offset.x
    );
    assert!(
        source_offset.y > 0.0,
        "locating line 35 should scroll vertically, got {}",
        source_offset.y
    );

    // Verify disassembly locate also keeps horizontal scroll at 0.0 even with wide instructions.
    let mut asm_plugin = super::DebugPluginState::default();
    asm_plugin.snapshot.instructions = (0..40)
        .map(|i| InstructionView {
            address: 0x0800_0000 + i * 4,
            bytes: "00 00 00 00".to_owned(),
            instruction: if i == 0 {
                format!("ldr r0, ={}", "super_long_symbol_name_".repeat(12))
            } else {
                format!("adds r0, r0, #{i}")
            },
            source: None,
        })
        .collect();
    asm_plugin.assembly_scroll_target = Some(0x0800_0000 + 25 * 4);
    LAST_ASM_SCROLL_OFFSET.with(|offset| offset.set(eframe::egui::Vec2::ZERO));
    for _ in 0..2 {
        let _ = ctx.run_ui(
            eframe::egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                eframe::egui::CentralPanel::default().show_inside(ui, |ui| {
                    render_disassembly(ui, &mut asm_plugin, "debug_disassembly");
                });
            },
        );
    }
    let asm_offset = LAST_ASM_SCROLL_OFFSET.with(std::cell::Cell::get);
    assert_eq!(
        asm_offset.x, 0.0,
        "locating a disassembly instruction should keep horizontal scroll at the left edge, got {}",
        asm_offset.x
    );
    assert!(
        asm_offset.y > 0.0,
        "locating instruction #25 should scroll vertically, got {}",
        asm_offset.y
    );
}

#[test]
fn non_executable_source_lines_cannot_set_breakpoints_via_guard_or_f9() {
    let path = "/src/main.c".to_owned();
    let mut plugin = super::DebugPluginState {
        code_view: CodeView::Source,
        selected_source_path: Some(path.clone()),
        source_cursor: Some((path.clone(), 106)),
        ..Default::default()
    };
    plugin
        .executable_line_index
        .entry(path.clone())
        .or_default()
        .insert(110, 0x0800_0FC8);

    assert!(!can_set_source_breakpoint(&plugin, &path, 106));
    assert!(can_set_source_breakpoint(&plugin, &path, 110));

    let press_f9 = |plugin: &mut super::DebugPluginState| {
        let ctx = eframe::egui::Context::default();
        let _ = ctx.run_ui(
            eframe::egui::RawInput {
                events: vec![eframe::egui::Event::Key {
                    key: eframe::egui::Key::F9,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: eframe::egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                super::navigation::handle_debug_shortcuts(ui, plugin);
            },
        );
    };

    // F9 on non-executable line 106 must NOT enqueue SetBreakpoint.
    press_f9(&mut plugin);
    assert!(
        plugin.pending.is_empty(),
        "expected no breakpoint command on non-executable line, got {:?}",
        plugin.pending
    );

    // F9 on executable line 110 DOES enqueue SetBreakpoint for line 110.
    plugin.source_cursor = Some((path.clone(), 110));
    press_f9(&mut plugin);
    assert!(matches!(
        plugin.pending.as_slice(),
        [(
            _,
            DebugCommand::SetBreakpoint(crate::model::LogicalBreakpoint {
                spec: BreakpointSpec::Source { line: 110, .. },
                ..
            })
        )]
    ));

    // Existing breakpoint on a non-executable line can still be removed via F9.
    plugin.pending.clear();
    plugin.pending_request_id = None;
    plugin.source_cursor = Some((path.clone(), 106));
    plugin.snapshot.breakpoints.push(BreakpointView {
        id: 99,
        spec: BreakpointSpec::Source {
            path: path.clone(),
            line: 106,
            column: None,
        },
        address: Some(0x0800_0FC8),
        enabled: true,
        verified: true,
        status: BreakpointStatus::Installed,
        relocation: None,
        resolved_source: None,
    });
    press_f9(&mut plugin);
    assert!(matches!(
        plugin.pending.as_slice(),
        [(_, DebugCommand::RemoveBreakpoint(99))]
    ));
}

#[test]
fn hovering_source_gutter_never_switches_to_text_or_hidden_cursor() {
    let ctx = eframe::egui::Context::default();
    let screen = eframe::egui::Rect::from_min_size(
        eframe::egui::Pos2::ZERO,
        eframe::egui::vec2(400.0, 200.0),
    );
    let path = "/virtual/gutter_cursor.c".to_owned();
    let mut plugin = super::DebugPluginState {
        selected_source_path: Some(path.clone()),
        ..Default::default()
    };
    plugin.source_cache.insert(
        path.clone(),
        Ok(vec!["/* comment */".to_owned(), "int x = 1;".to_owned()].into()),
    );
    plugin
        .executable_line_index
        .entry(path)
        .or_default()
        .insert(2, 0x0800_0100);

    // Frame 1: render to warm layout.
    let _ = ctx.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            eframe::egui::CentralPanel::default().show_inside(ui, |ui| {
                render_source_code(ui, &mut plugin, super::HardwareAccess::Gui);
            });
        },
    );

    // Frame 2: hover over non-executable line 1 gutter (header ~20px + panel margin ~8px => y ~38).
    let non_exec_pos = eframe::egui::pos2(18.0, 38.0);
    let out1 = ctx.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(screen),
            events: vec![eframe::egui::Event::PointerMoved(non_exec_pos)],
            ..Default::default()
        },
        |ui| {
            eframe::egui::CentralPanel::default().show_inside(ui, |ui| {
                render_source_code(ui, &mut plugin, super::HardwareAccess::Gui);
            });
        },
    );
    assert_eq!(
        out1.platform_output.cursor_icon,
        eframe::egui::CursorIcon::Default
    );

    // Frame 3: hover over executable line 2 gutter (one row lower => y ~62).
    let exec_pos = eframe::egui::pos2(18.0, 62.0);
    let out2 = ctx.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(screen),
            events: vec![eframe::egui::Event::PointerMoved(exec_pos)],
            ..Default::default()
        },
        |ui| {
            eframe::egui::CentralPanel::default().show_inside(ui, |ui| {
                render_source_code(ui, &mut plugin, super::HardwareAccess::Gui);
            });
        },
    );
    assert_eq!(
        out2.platform_output.cursor_icon,
        eframe::egui::CursorIcon::PointingHand
    );
}

#[test]
fn paused_debugger_applies_detach_without_an_update_or_render() {
    let mut plugin = super::DebugPluginState::default();
    plugin.on_debug_snapshot(&crate::model::DebugSnapshot {
        revision: 1,
        mode: crate::model::DebugMode::Acquisition,
        pc: Some(8),
        ..Default::default()
    });
    let _ = plugin.on_enabled_changed(false);
    plugin.on_debug_snapshot(&crate::model::DebugSnapshot {
        revision: 2,
        last_handled_request_id: plugin.pending_request_id,
        ..Default::default()
    });
    assert!(!plugin.snapshot.is_active());
    assert!(plugin.snapshot.pc.is_none());
    assert!(!plugin.is_command_pending());
}

#[test]
fn source_and_split_views_reopen_local_files_on_the_same_image_after_handoff() {
    use super::HardwareAccess;
    use crate::model::{DebugMode, DebugSnapshot};
    let path = canonical_source_path(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
    for view in [CodeView::Source, CodeView::Split] {
        let mut plugin = super::DebugPluginState::default();
        let mut snapshot = DebugSnapshot {
            revision: 7,
            program_generation: 3,
            mode: DebugMode::Agent,
            source_files: vec![path.clone()],
            ..Default::default()
        };
        plugin.on_debug_snapshot(&snapshot);
        plugin.open_source(path.clone());
        plugin.code_view = view;
        let draw = |plugin: &mut super::DebugPluginState, access| {
            eframe::egui::__run_test_ui(|ui| {
                ui.set_width(1200.0);
                ui.set_height(620.0);
                super::code::render_code(ui, plugin, access);
            });
        };
        draw(&mut plugin, HardwareAccess::Agent);
        assert!(plugin.source_cache.is_empty());
        snapshot.revision += 1;
        snapshot.mode = DebugMode::Off;
        plugin.on_debug_snapshot(&snapshot);
        // The last worker snapshot can arrive before the UI barrier clears.
        draw(&mut plugin, HardwareAccess::Agent);
        assert!(plugin.source_cache.is_empty());
        draw(&mut plugin, HardwareAccess::Gui);
        let lines = plugin.source_cache[&path].as_ref().unwrap();
        assert!(lines.iter().any(|line| line.starts_with("fn main()")));
        assert_eq!(plugin.code_view, view);
        plugin.invalidate_source_caches();
        draw(&mut plugin, HardwareAccess::Agent);
        assert!(plugin.source_cache.is_empty());
        draw(&mut plugin, HardwareAccess::Gui);
        assert!(plugin.source_cache[&path].is_ok());
    }
}

#[test]
fn automatic_source_read_rejects_raw_network_paths_and_directories() {
    use super::source_paths::read_local_source;
    let share = "//example.invalid/share/main.c";
    assert_eq!(
        read_local_source(share, share).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let local = concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs");
    assert!(read_local_source(share, local).is_ok());
    assert!(read_local_source("dir", env!("CARGO_MANIFEST_DIR")).is_err());
}
