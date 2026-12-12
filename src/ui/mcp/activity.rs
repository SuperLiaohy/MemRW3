use super::{hint, theme};
use crate::{
    model::{AgentEntry, AgentEvent, AgentLog},
    tr,
};
use eframe::egui::{self, Color32, RichText, Ui, vec2};

pub(super) fn phase_label(phase: &str) -> &'static str {
    match phase {
        "preflight" => tr!("检查请求", "Preflight"),
        "quiesce" => tr!("准备烧录", "Preparing flash"),
        "program" => tr!("烧录并校验", "Programming"),
        "verified" => tr!("烧录校验通过", "Flash verified"),
        "reset_halt" => tr!("复位并停机", "Resetting"),
        "arm" => tr!("设置断点", "Arming breakpoint"),
        "run" => tr!("等待断点", "Running to breakpoint"),
        "evaluate" => tr!("验证变量", "Checking variable"),
        "capture" => tr!("录制 CSV", "Recording CSV"),
        "cleanup" => tr!("清理断点", "Clearing breakpoints"),
        _ => tr!("正在调试", "Debugging"),
    }
}

fn describe(event: &AgentEvent, p: theme::Palette) -> (&'static str, String, Color32) {
    use AgentEvent::*;
    let info = |text: &'static str| (tr!("服务", "Service"), text.into(), p.text_muted);
    match event {
        Started => info(tr!("MCP 服务已开启", "MCP server started")),
        Stopped => info(tr!("MCP 服务已关闭", "MCP server stopped")),
        TakeOver => info(tr!("已请求手动接管", "Manual takeover requested")),
        ControlReady => info(tr!("Agent 已获得控制", "Agent control ready")),
        ControlFailed => (
            tr!("错误", "Error"),
            tr!(
                "调试清理失败，请检查目标",
                "Debug cleanup failed. Check the target."
            )
            .into(),
            p.danger,
        ),
        Disconnected => (
            tr!("断开", "Offline"),
            tr!("MCU 已断开", "MCU disconnected").into(),
            p.danger,
        ),
        Queued { recording, file } => (
            if *recording {
                tr!("采集", "Record")
            } else {
                tr!("固件", "Image")
            },
            file.clone(),
            p.accent_hover,
        ),
        Phase(phase) => (
            tr!("执行", "Step"),
            phase_label(phase).into(),
            p.accent_hover,
        ),
        Tool {
            name,
            outcome,
            failed,
        } => {
            let label = if *failed {
                tr!("错误", "Error")
            } else {
                tr!("调用", "Call")
            };
            let text = match outcome.as_str() {
                "ok" => name.to_string(),
                "duplicate" => tr!("{} · 复用原作业", "{} · Reused job", name),
                _ => format!("{name} · {outcome}"),
            };
            (label, text, if *failed { p.danger } else { p.text_muted })
        }
        Finished {
            status,
            error,
            observation,
            rows,
        } => {
            let (label, color) = match status.as_str() {
                "passed" => (tr!("通过", "Passed"), p.success),
                "failed" => (tr!("失败", "Failed"), p.danger),
                "recorded" => (tr!("已录制", "Saved"), p.success),
                "cancelled" => (tr!("取消", "Cancelled"), p.warning),
                "inconclusive" => (tr!("未确认", "Uncertain"), p.warning),
                _ => (tr!("错误", "Error"), p.danger),
            };
            let detail = if let Some((symbol, value, expected)) = observation {
                tr!(
                    "{} = {}，期望 {}",
                    "{} = {}, expected {}",
                    symbol,
                    value,
                    expected
                )
            } else if let Some(n) = rows {
                tr!("CSV · {} 行", "CSV · {} rows", n)
            } else {
                error.clone().unwrap_or_else(|| status.clone())
            };
            (label, detail, color)
        }
    }
}

fn log_cell(ui: &mut Ui, text: RichText, width: f32, height: f32) -> egui::Response {
    let size = vec2(width, height);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(size);
            ui.set_max_size(size);
            ui.add(egui::Label::new(text).selectable(true).truncate())
        },
    )
    .inner
}

struct LogLine {
    time: String,
    label: &'static str,
    text: String,
    color: Color32,
}

impl LogLine {
    fn new(entry: &AgentEntry, p: theme::Palette) -> Self {
        let seconds = entry.elapsed.as_secs();
        let time = format!(
            "{:02}:{:02}.{:03}",
            seconds / 60,
            seconds % 60,
            entry.elapsed.subsec_millis()
        );
        let (label, text, color) = describe(&entry.event, p);
        let text = if let Some(id) = &entry.operation {
            format!("[{id}] {text}")
        } else {
            text
        }
        .replace(['\n', '\r', '\t'], " ");
        Self {
            time,
            label,
            text,
            color,
        }
    }

    fn plain_text(&self) -> String {
        format!("{}  {}  {}", self.time, self.label, self.text)
    }
}

fn row(ui: &mut Ui, entry: &AgentEntry, height: f32) {
    let p = theme::palette(ui);
    let line = LogLine::new(entry, p);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let timestamp = log_cell(
            ui,
            RichText::new(&line.time)
                .monospace()
                .size(11.5)
                .color(p.text_muted),
            82.0,
            height,
        );
        let kind = log_cell(
            ui,
            RichText::new(line.label)
                .size(12.0)
                .strong()
                .color(line.color),
            64.0,
            height,
        );
        let detail = log_cell(
            ui,
            RichText::new(&line.text).size(12.5),
            (ui.available_width() - 9.0).max(10.0),
            height,
        );
        for response in [timestamp, kind, detail] {
            response.context_menu(|ui| {
                if ui.button(tr!("复制整条日志", "Copy full entry")).clicked() {
                    ui.copy_text(line.plain_text());
                    ui.close();
                }
            });
        }
    });
}

#[derive(Default)]
pub(super) struct Activity {
    session: u64,
    copied_at: Option<std::time::Instant>,
    paused: bool,
    jump: bool,
    first: u64,
    offset: f32,
}

impl Activity {
    pub(super) fn reset(&mut self) {
        *self = Self {
            session: self.session.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, log: &AgentLog) {
        let feedback = std::time::Duration::from_secs(2);
        let label = if self.copied_at.is_some_and(|at| at.elapsed() < feedback) {
            tr!("日志已复制", "Logs copied")
        } else {
            tr!("复制全部日志", "Copy all logs")
        };
        let copy = egui::Button::new(label).min_size(vec2(96.0, 23.0));
        if ui
            .add_enabled(!log.is_empty(), copy)
            .on_hover_text(tr!(
                "按时间顺序复制保留的全部 {} 条日志",
                "Copy all {} retained entries in order",
                log.len()
            ))
            .clicked()
        {
            let p = theme::palette(ui);
            let text = log
                .iter()
                .map(|entry| LogLine::new(entry, p).plain_text())
                .collect::<Vec<_>>()
                .join("\n");
            ui.copy_text(text);
            self.copied_at = Some(std::time::Instant::now());
            ui.ctx().request_repaint_after(feedback);
        }

        if self.paused {
            if ui.link(tr!("回到最新", "Jump to latest")).clicked() {
                self.jump = true;
            }
        } else {
            hint(ui, tr!("自动跟随", "Following"));
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, log: &AgentLog) {
        let p = theme::palette(ui);
        let size = ui.available_size();
        egui::Frame::NONE
            .fill(p.field_bg)
            .corner_radius(6.0)
            .inner_margin(9.0)
            .stroke(theme::panel_stroke(ui))
            .show(ui, |ui| {
                ui.set_width((size.x - 20.0).max(10.0));
                ui.set_height((size.y - 20.0).max(52.0));
                let Some(first) = log.front() else {
                    ui.centered_and_justified(|ui| {
                        hint(ui, tr!("暂无操作记录", "No activity yet"))
                    });
                    return;
                };
                let height = 22.0;
                ui.spacing_mut().item_spacing.y = 2.0;
                let stride = height + ui.spacing().item_spacing.y;
                // Fit a whole number of rows when following the tail.
                let extra = (ui.available_height() + ui.spacing().item_spacing.y) % stride;
                let visible_height = ui.available_height() - extra;
                ui.add_space(extra * 0.5);
                // A drag selects text. Keep the row under the pointer even if
                // more events arrive before the user releases the mouse.
                let log_rect = ui.available_rect_before_wrap();
                let selecting = ui.input(|i| {
                    i.pointer.primary_down()
                        && i.pointer
                            .press_origin()
                            .is_some_and(|p| log_rect.contains(p))
                });
                let mut scroll = egui::ScrollArea::vertical()
                    // egui's 64 pt minimum otherwise shifts a two-row viewport during selection.
                    .min_scrolled_height(height)
                    .max_height(visible_height)
                    .scroll_source(egui::scroll_area::ScrollSource {
                        drag: false,
                        ..Default::default()
                    })
                    .id_salt(("mcp-activity", self.session))
                    .auto_shrink([false, false])
                    .stick_to_bottom(!selecting);
                if std::mem::take(&mut self.jump) || (!self.paused && !selecting) {
                    // Start the viewport on the new tail before egui consumes wheel
                    // motion. Residual downward scrolling must not detach follow mode
                    // when new rows arrive immediately after the reader reaches the end.
                    let end = log.len() as f32 * stride - ui.spacing().item_spacing.y;
                    scroll = scroll.vertical_scroll_offset((end - visible_height).max(0.0));
                } else if first.sequence > self.first {
                    // A full ring may evict rows above the visible page.
                    let removed = (first.sequence - self.first) as f32 * stride;
                    scroll = scroll.vertical_scroll_offset((self.offset - removed).max(0.0));
                }
                self.first = first.sequence;
                let result = scroll.show_rows(ui, height, log.len(), |ui, range| {
                    for i in range {
                        let entry = &log[i];
                        let id = egui::Id::new(("mcp-log-entry", self.session, entry.sequence));
                        ui.scope_builder(egui::UiBuilder::new().id(id), |ui| {
                            row(ui, entry, height)
                        });
                    }
                });
                self.offset = result.state.offset.y;
                self.paused =
                    self.offset + result.inner_rect.height() + 0.5 < result.content_size.y;
            });
    }
}

#[test]
fn log_follows_the_tail_only_when_the_reader_is_at_the_bottom() {
    use std::sync::Arc;
    let ctx = egui::Context::default();
    let mut activity = Activity::default();
    let draw = |activity: &mut Activity, count: u64, wheel: f32| {
        let log: AgentLog = Arc::new(
            (1..=count)
                .map(|sequence| {
                    Arc::new(AgentEntry {
                        sequence,
                        elapsed: Default::default(),
                        operation: None,
                        event: AgentEvent::Phase("program"),
                    })
                })
                .collect(),
        );
        let mut events = vec![egui::Event::PointerMoved(egui::pos2(80.0, 80.0))];
        if wheel != 0.0 {
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, wheel),
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(400.0, 200.0),
                )),
                events,
                ..Default::default()
            },
            |ui| activity.show(ui, &log),
        );
    };
    draw(&mut activity, 40, 0.0);
    let first = activity.offset;
    assert!(first > 0.0 && !activity.paused);
    draw(&mut activity, 50, 0.0);
    assert!(activity.offset > first && !activity.paused);
    for _ in 0..8 {
        draw(&mut activity, 50, 8.0);
    }
    // egui smooths mouse-wheel input across frames. Compare offsets after
    // scrolling has come to rest so the only change is the new log data.
    for _ in 0..60 {
        draw(&mut activity, 50, 0.0);
    }
    assert!(activity.paused);
    let held = activity.offset;
    draw(&mut activity, 60, 0.0);
    assert!(
        (activity.offset - held).abs() < 0.5,
        "{held} {}",
        activity.offset
    );
    for _ in 0..50 {
        draw(&mut activity, 60, -8.0);
    }
    assert!(!activity.paused);
    let bottom = activity.offset;
    draw(&mut activity, 63, 0.0);
    assert!(activity.offset > bottom && !activity.paused);
    for _ in 0..15 {
        draw(&mut activity, 63, 8.0);
    }
    assert!(activity.paused);
    for _ in 0..60 {
        draw(&mut activity, 63, 0.0);
    }
    activity.jump = true;
    draw(&mut activity, 63, 0.0);
    assert!(!activity.paused);
}
