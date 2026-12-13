use super::*;
use egui::{Context, Event, Pos2, RawInput, Rect, Shape};

fn render(
    ctx: &Context,
    panel: &mut Panel,
    connected: bool,
    status: Option<&AgentStatus>,
    events: Vec<Event>,
) -> (egui::FullOutput, Option<Action>) {
    let mut action = None;
    let output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 450.0))),
            events,
            ..Default::default()
        },
        |ui| {
            action = panel.contents(
                ui,
                &View {
                    status,
                    chip: if connected { "STM32H723VG" } else { "" },
                    connected,
                    busy: false,
                    acquiring: false,
                    closing: false,
                },
            );
        },
    );
    (output, action)
}

fn text_bounds(out: &egui::FullOutput, needle: &str) -> Option<Rect> {
    out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == needle => Some(t.visual_bounding_rect()),
        _ => None,
    })
}

#[test]
fn offline_window_explains_mcu_and_client_settings_without_a_connect_action() {
    let ctx = Context::default();
    let mut panel = Panel::default();
    panel.request_open();
    assert_ne!(viewport_id(), egui::ViewportId::ROOT);
    let (out, action) = render(&ctx, &mut panel, false, None, vec![]);
    assert!(action.is_none());
    for label in [
        tr!("未连接 MCU", "MCU not connected"),
        "http://127.0.0.1:8765/mcp",
        "MEMRW3_MCP_TOKEN",
        "Bearer Token",
        tr!("Agent 操作日志", "Agent activity"),
    ] {
        assert!(text_bounds(&out, label).is_some(), "{label}");
    }
    for label in [
        "连接目标板",
        "Connect target",
        "复制 Codex 配置",
        "Copy Codex config",
        tr!("开启 MCP 服务", "Start MCP server"),
    ] {
        assert!(text_bounds(&out, label).is_none());
    }
}

#[test]
fn only_explicit_start_requests_control() {
    let ctx = Context::default();
    let mut panel = Panel {
        open: true,
        ..Default::default()
    };
    let (out, action) = render(&ctx, &mut panel, true, None, vec![]);
    assert!(action.is_none());
    let center = text_bounds(&out, tr!("开启 MCP 服务", "Start MCP server"))
        .unwrap()
        .center();
    let event = |pressed| Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    render(
        &ctx,
        &mut panel,
        true,
        None,
        vec![Event::PointerMoved(center), event(true)],
    );
    assert_eq!(
        render(&ctx, &mut panel, true, None, vec![event(false)]).1,
        Some(Action::Start)
    );
}

#[test]
fn all_session_states_leave_room_for_activity_at_minimum_size() {
    let ctx = Context::default();
    let mut panel = Panel {
        open: true,
        ..Default::default()
    };
    for state in [
        AgentState::Preparing,
        AgentState::Ready,
        AgentState::Working,
        AgentState::Returning,
        AgentState::Manual,
        AgentState::Fault,
        AgentState::Disconnected,
    ] {
        let status = AgentStatus {
            state,
            contacted: true,
            phase: Some("program".into()),
            flash_count: 4,
            csv_count: 3,
            log: Default::default(),
        };
        let (out, action) = render(&ctx, &mut panel, true, Some(&status), vec![]);
        assert!(action.is_none());
        assert!(text_bounds(&out, tr!("监听端口", "Port")).is_none());
        assert!(text_bounds(&out, tr!("显示", "Show")).is_none());
        assert!(text_bounds(&out, "http://127.0.0.1:8765/mcp").is_some());
        let r = text_bounds(&out, tr!("Agent 操作日志", "Agent activity")).unwrap();
        assert!(r.bottom() < 335.0, "{state:?} {r:?}");
    }
}

#[test]
fn closing_the_native_child_never_issues_a_stop_or_a_connection_request() {
    // Isolate egui's thread-local renderer from other tests.
    std::thread::spawn(|| {
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
            assert_eq!(viewport.ids.this, viewport_id());
            assert_eq!(viewport.ids.parent, egui::ViewportId::ROOT);
            assert_eq!(viewport.builder.resizable, Some(true));
            assert_eq!(viewport.builder.inner_size, Some(vec2(400.0, 450.0)));
            assert_eq!(viewport.builder.min_inner_size, viewport.builder.inner_size);
            assert_eq!(
                viewport.builder.window_level,
                Some(egui::WindowLevel::AlwaysOnTop)
            );
            let mut input = RawInput {
                viewport_id: viewport_id(),
                ..Default::default()
            };
            input
                .viewports
                .entry(viewport_id())
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            let _ = ctx.run_ui(input, |child| (viewport.viewport_ui_cb)(child));
        });
        let mut panel = Panel::default();
        panel.request_open();
        panel.pinned = true;
        let _ = ctx.run_ui(Default::default(), |ui| {
            let action = panel.show(
                ui.ctx(),
                View {
                    status: None,
                    chip: "",
                    connected: false,
                    busy: false,
                    acquiring: false,
                    closing: false,
                },
            );
            assert!(action.is_none());
        });
        assert!(!panel.open);
        assert!(!panel.pinned);
    })
    .join()
    .unwrap();
}

#[test]
fn pin_clicks_toggle_only_the_mcp_viewport() {
    let ctx = Context::default();
    let mut panel = Panel::default();
    let render = |panel: &mut Panel, events: Vec<Event>| {
        let id = viewport_id();
        let mut input = RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 450.0))),
            events,
            ..Default::default()
        };
        input.viewports.entry(id).or_default().parent = Some(egui::ViewportId::ROOT);
        ctx.run_ui(input, |ui| {
            let action = panel.contents(
                ui,
                &View {
                    status: None,
                    chip: "",
                    connected: false,
                    busy: false,
                    acquiring: false,
                    closing: false,
                },
            );
            assert!(action.is_none());
        })
    };
    let pos = egui::pos2(369.0, 36.0);
    let click = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    render(&mut panel, vec![]);
    for expected in [true, false] {
        render(&mut panel, vec![Event::PointerMoved(pos), click(true)]);
        let out = render(&mut panel, vec![click(false)]);
        assert_eq!(panel.pinned, expected);
        assert!(out.viewport_output[&viewport_id()].commands.iter().any(|c| matches!(c, egui::ViewportCommand::WindowLevel(level) if *level==window_level_for(expected))));
        assert!(
            out.viewport_output
                .get(&egui::ViewportId::ROOT)
                .is_none_or(|root| !root
                    .commands
                    .iter()
                    .any(|c| matches!(c, egui::ViewportCommand::WindowLevel(_))))
        );
    }
}

fn pointer(pos: Pos2, button: egui::PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Default::default(),
    }
}

#[test]
fn token_is_masked_editable_and_resettable_before_start() {
    let ctx = Context::default();
    let mut panel = Panel::default();
    let (out, _) = render(&ctx, &mut panel, false, None, vec![]);
    assert!(text_bounds(&out, McpSettings::DEFAULT_TOKEN).is_none());
    let click = |panel: &mut Panel, pos: Pos2| {
        for down in [true, false] {
            render(
                &ctx,
                panel,
                false,
                None,
                vec![
                    Event::PointerMoved(pos),
                    pointer(pos, egui::PointerButton::Primary, down),
                ],
            );
        }
    };
    click(
        &mut panel,
        text_bounds(&out, tr!("显示", "Show")).unwrap().center(),
    );
    let (out, _) = render(&ctx, &mut panel, false, None, vec![]);
    click(
        &mut panel,
        text_bounds(&out, McpSettings::DEFAULT_TOKEN)
            .unwrap()
            .center(),
    );
    render(
        &ctx,
        &mut panel,
        false,
        None,
        vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            Event::Paste("custom-secret".into()),
        ],
    );
    assert_eq!(panel.settings().unwrap().bearer_token, "custom-secret");
    panel.on_started(8765);
    assert!(!panel.reveal_token);
    panel.on_stopped(Default::default());
    let (out, _) = render(&ctx, &mut panel, false, None, vec![]);
    assert!(text_bounds(&out, "custom-secret").is_none());
    click(
        &mut panel,
        text_bounds(&out, tr!("恢复默认令牌", "Reset token"))
            .unwrap()
            .center(),
    );
    assert_eq!(
        panel.settings().unwrap().bearer_token,
        McpSettings::DEFAULT_TOKEN
    );
}

#[test]
fn port_can_be_edited_before_connection_and_reset_to_the_default() {
    let ctx = Context::default();
    let mut panel = Panel::default();
    assert_eq!(panel.port(), Ok(8765));
    for bad in ["0", "65536", "1.2", "-5", "+33", "1e4", "abc", ""] {
        panel.port_text = bad.into();
        assert!(panel.port().is_err());
    }
    panel.port_text = "8765".into();
    let (out, _) = render(&ctx, &mut panel, false, None, vec![]);
    let pt = text_bounds(&out, "8765").unwrap().center();
    let click = |pt, down| pointer(pt, egui::PointerButton::Primary, down);
    render(
        &ctx,
        &mut panel,
        false,
        None,
        vec![Event::PointerMoved(pt), click(pt, true)],
    );
    render(&ctx, &mut panel, false, None, vec![click(pt, false)]);
    let (out, _) = render(
        &ctx,
        &mut panel,
        false,
        None,
        vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            Event::Text("65535".into()),
        ],
    );
    assert_eq!(panel.port(), Ok(65535));
    assert!(text_bounds(&out, "http://127.0.0.1:65535/mcp").is_some());
    panel.on_started(65535);
    panel.on_stopped(Default::default());
    assert_eq!(panel.port(), Ok(65535));
    let label = tr!("恢复默认 ({})", "Reset to {}", 8765);
    let reset = text_bounds(&out, &label).unwrap().center();
    render(
        &ctx,
        &mut panel,
        false,
        None,
        vec![Event::PointerMoved(reset), click(reset, true)],
    );
    render(&ctx, &mut panel, false, None, vec![click(reset, false)]);
    assert_eq!(panel.port(), Ok(8765));
}

fn activity_panel(detail: &str) -> Panel {
    let entry = crate::model::AgentEntry {
        sequence: 1,
        elapsed: Default::default(),
        operation: Some("job".into()),
        event: crate::model::AgentEvent::Queued {
            recording: true,
            file: detail.into(),
        },
    };
    Panel {
        last_log: std::sync::Arc::new([std::sync::Arc::new(entry)].into()),
        ..Default::default()
    }
}

#[test]
fn dragging_in_activity_copies_just_the_selected_characters() {
    let ctx = Context::default();
    let mut panel = activity_panel("trace_01.csv");
    let entries = std::sync::Arc::make_mut(&mut panel.last_log);
    for sequence in 2..=24 {
        entries.push_back(std::sync::Arc::new(crate::model::AgentEntry {
            sequence,
            elapsed: Default::default(),
            operation: Some("job".into()),
            event: crate::model::AgentEvent::Queued {
                recording: true,
                file: format!("trace_{sequence}.csv"),
            },
        }));
    }
    let (out, _) = render(&ctx, &mut panel, true, None, vec![]);
    let text = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "[job] trace_24.csv" => Some(t),
            _ => None,
        })
        .unwrap();
    let at = |i| {
        text.pos
            + text
                .galley
                .pos_from_cursor(egui::text::CCursor::new(i))
                .center()
                .to_vec2()
    };
    let (start, end) = (at(6), at(11));
    let left = egui::PointerButton::Primary;
    render(
        &ctx,
        &mut panel,
        true,
        None,
        vec![Event::PointerMoved(start), pointer(start, left, true)],
    );
    std::sync::Arc::make_mut(&mut panel.last_log).push_back(std::sync::Arc::new(
        crate::model::AgentEntry {
            sequence: 25,
            elapsed: Default::default(),
            operation: None,
            event: crate::model::AgentEvent::Phase("capture"),
        },
    ));
    let (during, _) = render(&ctx, &mut panel, true, None, vec![Event::PointerMoved(end)]);
    assert_eq!(
        text_bounds(&out, "[job] trace_24.csv"),
        text_bounds(&during, "[job] trace_24.csv")
    );
    render(
        &ctx,
        &mut panel,
        true,
        None,
        vec![pointer(end, left, false)],
    );
    let (out, _) = render(&ctx, &mut panel, true, None, vec![Event::Copy]);
    assert!(
        out.platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(value) if value == "trace")),
        "{:?}",
        out.platform_output.commands
    );
}

#[test]
fn context_menu_copies_the_complete_entry_including_truncated_detail() {
    let ctx = Context::default();
    let name = format!("{}.csv", "very_long_trace_".repeat(10));
    let mut panel = activity_panel(&name);
    let (out, _) = render(&ctx, &mut panel, true, None, vec![]);
    let pt = text_bounds(&out, "00:00.000").unwrap().center();
    for down in [true, false] {
        render(
            &ctx,
            &mut panel,
            true,
            None,
            vec![
                Event::PointerMoved(pt),
                pointer(pt, egui::PointerButton::Secondary, down),
            ],
        );
    }
    let (out, _) = render(&ctx, &mut panel, true, None, vec![]);
    let copy = text_bounds(&out, tr!("复制整条日志", "Copy full entry"))
        .unwrap()
        .center();
    render(
        &ctx,
        &mut panel,
        true,
        None,
        vec![
            Event::PointerMoved(copy),
            pointer(copy, egui::PointerButton::Primary, true),
        ],
    );
    let (out, _) = render(
        &ctx,
        &mut panel,
        true,
        None,
        vec![pointer(copy, egui::PointerButton::Primary, false)],
    );
    let expected = format!("00:00.000  {}  [job] {name}", tr!("采集", "Record"));
    assert!(
        out.platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd,egui::OutputCommand::CopyText(value) if value == &expected))
    );
}

#[test]
fn copy_all_includes_offscreen_entries_in_order_and_is_disabled_when_empty() {
    let ctx = Context::default();
    let mut panel = Panel::default();
    let click_copy = |panel: &mut Panel| {
        let (out, _) = render(&ctx, panel, true, None, vec![]);
        let pos = text_bounds(&out, tr!("复制全部日志", "Copy all logs"))
            .unwrap()
            .center();
        assert!(pos.x > 290.0 && pos.x < 400.0);
        let button = egui::PointerButton::Primary;
        render(
            &ctx,
            panel,
            true,
            None,
            vec![Event::PointerMoved(pos), pointer(pos, button, true)],
        );
        let (out, action) = render(&ctx, panel, true, None, vec![pointer(pos, button, false)]);
        assert!(action.is_none());
        out.platform_output
            .commands
            .into_iter()
            .find_map(|cmd| match cmd {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
    };
    assert_eq!(click_copy(&mut panel), None);

    let first = format!("{}.csv", "long_detail_".repeat(10));
    panel = activity_panel(&first);
    let log = std::sync::Arc::make_mut(&mut panel.last_log);
    for sequence in 2..=32 {
        log.push_back(std::sync::Arc::new(crate::model::AgentEntry {
            sequence,
            elapsed: std::time::Duration::from_millis(sequence),
            operation: None,
            event: crate::model::AgentEvent::Phase("capture"),
        }));
    }
    let text = click_copy(&mut panel).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 32);
    assert_eq!(
        lines[0],
        format!("00:00.000  {}  [job] {first}", tr!("采集", "Record"))
    );
    for (i, line) in lines.iter().enumerate().skip(1) {
        assert!(line.starts_with(&format!("00:00.{:03}  ", i + 1)));
    }
    let (out, _) = render(&ctx, &mut panel, true, None, vec![]);
    assert!(text_bounds(&out, tr!("日志已复制", "Logs copied")).is_some());
}
