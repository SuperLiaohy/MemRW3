//! Native panel for the lifetime of one local MCP server. The UI never handles
//! a bearer token, controller lock, or JSON result.
use super::{
    theme,
    widgets::{
        TOOLBAR_BUTTON_HEIGHT, apply_window_always_on_top, left_truncated_label, pin_window_button,
        window_level_for,
    },
};
use crate::{
    model::{AgentLog, AgentState, AgentStatus, BearerMode},
    tr,
};
use eframe::egui::{self, Align, Button, Color32, Layout, RichText, Ui, vec2};

const DEFAULT_PORT: u16 = 8765;
const WINDOW_SIZE: [f32; 2] = [400.0, 450.0];
mod activity;

fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("memrw-mcp-service")
}

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    TakeOver,
    HandBack,
    CopyToken,
}

pub struct View<'a> {
    pub status: Option<&'a AgentStatus>,
    pub chip: &'a str,
    pub connected: bool,
    pub busy: bool,
    pub acquiring: bool,
    pub closing: bool,
}

pub struct Panel {
    pub open: bool,
    pub port_text: String,
    pub bearer_mode: BearerMode,
    pub error: String,
    focus: bool,
    pinned: bool,
    copied: Option<std::time::Instant>,
    last_log: AgentLog,
    activity: activity::Activity,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            open: false,
            port_text: DEFAULT_PORT.to_string(),
            bearer_mode: BearerMode::default(),
            error: String::new(),
            focus: false,
            pinned: false,
            copied: None,
            last_log: Default::default(),
            activity: Default::default(),
        }
    }
}

fn state_label(s: &AgentStatus) -> &'static str {
    match s.state {
        AgentState::Preparing => tr!("正在交接调试", "Preparing control"),
        AgentState::Ready if !s.contacted => tr!("等待 Agent 调用", "Waiting for Agent"),
        AgentState::Ready => tr!("Agent 空闲", "Agent ready"),
        AgentState::Returning => tr!("正在交还控制", "Returning control"),
        AgentState::Manual => tr!("手动控制", "Manual control"),
        AgentState::Disconnected => tr!("目标已断开", "Disconnected"),
        AgentState::Fault => tr!("需要检查目标", "Check target"),
        AgentState::Working => activity::phase_label(s.phase.as_deref().unwrap_or_default()),
    }
}

pub(super) fn toolbar(ui: &mut Ui, status: Option<&AgentStatus>, chip: &str) -> (bool, bool) {
    let p = theme::palette(ui);
    let online = status.is_some();
    let mut button = Button::new(RichText::new("MCP").strong().size(12.0).color(if online {
        p.accent_hover
    } else {
        p.text
    }))
    .min_size(vec2(48.0, TOOLBAR_BUTTON_HEIGHT));
    if online {
        button = button
            .fill(p.accent_weak)
            .stroke(egui::Stroke::new(1.0_f32, p.accent));
    }
    let open = ui
        .add(button)
        .on_hover_text(
            status
                .map(state_label)
                .unwrap_or(tr!("共享给本机 Agent", "Share with local Agent")),
        )
        .clicked();
    let mut take = false;
    if let Some(s) = status.filter(|s| s.state.owns_target()) {
        ui.add_space(4.0);
        if s.state == AgentState::Ready {
            dot(ui, p.success);
        } else {
            ui.spinner();
        }
        ui.strong(state_label(s));
        ui.add_space(6.0);
        if s.state != AgentState::Returning {
            take = ui
                .add(
                    Button::new(tr!("接管", "Take over"))
                        .min_size(vec2(60.0, TOOLBAR_BUTTON_HEIGHT)),
                )
                .clicked();
        }
        ui.add_space(6.0);
        left_truncated_label(
            ui,
            vec2(155.0, TOOLBAR_BUTTON_HEIGHT),
            RichText::new(chip).color(p.text_muted),
        )
        .on_hover_text(chip);
    }
    (open, take)
}

fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 14.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

fn hint(ui: &mut Ui, text: impl Into<String>) {
    ui.label(
        RichText::new(text)
            .size(12.0)
            .color(theme::palette(ui).text_muted),
    );
}

fn primary(ui: &mut Ui, text: &str, width: f32, enabled: bool) -> bool {
    let p = theme::palette(ui);
    let fg = if ui.visuals().dark_mode {
        p.app_bg
    } else {
        Color32::WHITE
    };
    let fill = if ui.visuals().dark_mode {
        p.accent
    } else {
        p.accent_hover
    };
    let button = Button::new(RichText::new(text).strong().color(fg))
        .fill(fill)
        .stroke(egui::Stroke::NONE)
        .corner_radius(5.0);
    ui.allocate_ui_with_layout(
        vec2(width, 32.0),
        Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| ui.add_enabled(enabled, button).clicked(),
    )
    .inner
}

impl Panel {
    pub fn request_open(&mut self) {
        self.focus = true;
        self.open = true;
    }

    pub fn on_started(&mut self, port: u16) {
        self.port_text = port.to_string();
        self.last_log = Default::default();
        self.activity.reset();
    }

    pub fn on_stopped(&mut self, log: AgentLog) {
        self.last_log = log;
        self.copied = None;
    }

    pub fn port(&self) -> Result<u16, &'static str> {
        let text = self.port_text.trim();
        if text.bytes().all(|b| b.is_ascii_digit())
            && let Ok(port @ 1..=u16::MAX) = text.parse::<u16>()
        {
            Ok(port)
        } else {
            Err(tr!(
                "端口须为 1–65535 的整数",
                "Enter a port from 1 to 65535"
            ))
        }
    }

    fn port_editor(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui);
        ui.horizontal(|ui| {
            left_truncated_label(
                ui,
                vec2(98.0, 21.0),
                RichText::new(tr!("监听端口", "Port")).color(p.text_muted),
            );
            let edit = egui::TextEdit::singleline(&mut self.port_text)
                .id_salt("mcp-port")
                .font(egui::TextStyle::Monospace)
                .desired_width(70.0);
            if ui.add(edit).changed() {
                self.error.clear();
            }
            let reset = tr!("恢复默认 ({})", "Reset to {}", DEFAULT_PORT);
            if ui
                .add_enabled(
                    self.port_text != DEFAULT_PORT.to_string(),
                    egui::Button::new(reset).small(),
                )
                .clicked()
            {
                self.port_text = DEFAULT_PORT.to_string();
                self.error.clear();
            }
        });
    }

    fn header(&mut self, ui: &mut Ui, view: &View<'_>) {
        let p = theme::palette(ui);
        let status = view.status;
        let connected =
            view.connected && !status.is_some_and(|s| s.state == AgentState::Disconnected);
        let state = if view.closing {
            tr!("正在关闭", "Stopping")
        } else if let Some(s) = status {
            state_label(s)
        } else if view.busy {
            tr!("设备正忙", "Device busy")
        } else {
            tr!("服务未开启", "Server off")
        };
        let color = match status.map(|s| s.state) {
            Some(AgentState::Fault | AgentState::Disconnected) => p.danger,
            Some(AgentState::Manual | AgentState::Returning) => p.warning,
            None => p.text_muted,
            _ => p.success,
        };
        let title = if !connected {
            tr!("未连接 MCU", "MCU not connected")
        } else {
            view.chip
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 9.0;
            let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, 7.0, p.accent_weak);
            let stroke = egui::Stroke::new(1.45_f32, p.accent_hover);
            let center = rect.center();
            painter.rect_stroke(rect.shrink(11.0), 2.0, stroke, egui::StrokeKind::Inside);
            painter.rect_filled(rect.shrink(15.0), 1.0, p.accent_hover);
            for i in [-4.0, 0.0, 4.0] {
                for sign in [-1.0, 1.0] {
                    let a = 6.0 * sign;
                    let b = 10.0 * sign;
                    painter.line_segment([center + vec2(a, i), center + vec2(b, i)], stroke);
                    painter.line_segment([center + vec2(i, a), center + vec2(i, b)], stroke);
                }
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                left_truncated_label(
                    ui,
                    vec2((ui.available_width() - 190.0).clamp(150.0, 270.0), 20.0),
                    RichText::new(title).size(15.0).strong(),
                )
                .on_hover_text(title);
                if let Some(s) = status {
                    hint(
                        ui,
                        tr!(
                            "烧录 {} 次    ·    CSV {} 份",
                            "{} flashes    ·    {} CSVs",
                            s.flash_count,
                            s.csv_count
                        ),
                    );
                } else {
                    hint(
                        ui,
                        if connected {
                            tr!("已连接    ·    Core 0", "Connected    ·    Core 0")
                        } else {
                            tr!(
                                "请在主窗口选择并连接目标",
                                "Select a target in the main window"
                            )
                        },
                    );
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if pin_window_button(ui, self.pinned).clicked() {
                    self.pinned = !self.pinned;
                    apply_window_always_on_top(ui.ctx(), self.pinned);
                }
                ui.add_space(5.0);
                ui.label(RichText::new(state).size(12.5).color(color).strong());
                dot(ui, color);
            });
        });
    }

    fn bearer_options(&mut self, ui: &mut Ui, running: bool) {
        let options = [
            (
                BearerMode::Fixed,
                tr!("固定通用", "Fixed"),
                tr!(
                    "客户端只需配置一次，重启程序也能沿用。\n所有安装共用同一个公开令牌，本机其他程序也能控制 MCU。仅适合可信的单用户环境。",
                    "Configure the client once, even across app restarts.\nAll installations share a public token. Other local programs can control the MCU. Use only on a trusted single-user machine."
                ),
            ),
            (
                BearerMode::PerApp,
                tr!("每次启动程序", "Per app launch"),
                tr!(
                    "本次运行中可反复开关 MCP，无需重新配置。\n令牌泄露后，重开服务仍能使用旧值。重启 MemRW3 后需重新选择此模式并更新客户端。",
                    "Restart MCP without updating the client during this app run.\nA leaked token still works after a server restart. Relaunch MemRW3, reselect this mode and update the client to rotate it."
                ),
            ),
            (
                BearerMode::PerServer,
                tr!("每次开启服务", "Per server start"),
                tr!(
                    "每次开启 MCP 都生成新令牌，关闭服务即可让旧值失效。\n泄露的令牌在当前服务运行期间仍可使用，每次开启都要更新客户端。",
                    "Each server start creates a fresh token. Stopping MCP invalidates it.\nA leaked token works while this server runs. Update the client on every start."
                ),
            ),
        ];
        ui.horizontal(|ui| {
            if running {
                ui.disable();
            }
            for (mode, label, tip) in options {
                ui.radio_value(&mut self.bearer_mode, mode, label)
                    .on_hover_text(tip)
                    .on_disabled_hover_text(tip);
            }
        });
    }

    fn connection_info(&mut self, ui: &mut Ui, running: bool) -> Option<Action> {
        let mut action = None;
        let p = theme::palette(ui);
        egui::Frame::NONE
            .fill(p.surface_bg)
            .stroke(theme::panel_stroke(ui))
            .inner_margin(egui::Margin::symmetric(12, 9))
            .corner_radius(7.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !running {
                    self.port_editor(ui);
                }
                let field = |ui: &mut Ui, label: &str, value: RichText| {
                    left_truncated_label(
                        ui,
                        vec2(98.0, 21.0),
                        RichText::new(label).color(p.text_muted),
                    );
                    ui.add(egui::Label::new(value).selectable(true));
                };
                ui.horizontal(|ui| {
                    let address = match self.port() {
                        Ok(port) => {
                            RichText::new(format!("http://127.0.0.1:{port}/mcp")).monospace()
                        }
                        Err(message) => RichText::new(message).color(p.danger),
                    };
                    field(ui, tr!("服务地址", "Server URL"), address);
                });
                ui.horizontal(|ui| {
                    field(
                        ui,
                        tr!("环境变量", "Environment"),
                        RichText::new("MEMRW3_MCP_TOKEN").monospace(),
                    );
                });
                ui.horizontal(|ui| {
                    field(
                        ui,
                        tr!("认证方式", "Authentication"),
                        RichText::new("Bearer Token").monospace(),
                    );
                    if running {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let copied = self.copied.is_some_and(|t| t.elapsed().as_secs() < 2);
                            let label = if copied {
                                tr!("已复制", "Copied")
                            } else {
                                tr!("复制令牌", "Copy token")
                            };
                            if ui
                                .add_sized([96.0, 24.0], Button::new(label))
                                .on_hover_text(tr!(
                                    "将令牌值放入客户端的 MEMRW3_MCP_TOKEN 环境变量。",
                                    "Set MEMRW3_MCP_TOKEN in the client environment to this value."
                                ))
                                .clicked()
                            {
                                self.copied = Some(std::time::Instant::now());
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_secs(2));
                                action = Some(Action::CopyToken);
                            }
                        });
                    } else if self.bearer_mode == BearerMode::Fixed {
                        ui.label(
                            RichText::new(tr!("所有安装共用", "Public token"))
                                .size(12.0)
                                .color(p.warning),
                        );
                    }
                });
                self.bearer_options(ui, running);
            });
        action
    }

    fn controls(&mut self, ui: &mut Ui, view: &View<'_>) -> Option<Action> {
        let mut action = None;
        let Some(s) = view.status else {
            if !view.connected {
                return None;
            }
            hint(
                ui,
                tr!(
                    "Agent 可读固件和 CSV、新建 CSV 并控制 MCU。烧录会覆盖完整 Flash 扇区。",
                    "The Agent can read firmware and CSVs, create recordings and control the MCU. Flashing overwrites affected sectors."
                ),
            );
            let label = if view.acquiring {
                tr!("停止采集并开启 MCP", "Stop sampling and start MCP")
            } else {
                tr!("开启 MCP 服务", "Start MCP server")
            };
            return primary(
                ui,
                label,
                ui.available_width(),
                !view.busy && self.port().is_ok(),
            )
            .then_some(Action::Start);
        };
        match s.state {
            AgentState::Disconnected | AgentState::Fault => {
                ui.colored_label(
                    theme::palette(ui).danger,
                    tr!(
                        "请在主窗口检查目标板，再重新开启服务。",
                        "Check the target in the main window, then restart MCP."
                    ),
                );
            }
            AgentState::Returning => hint(
                ui,
                tr!(
                    "正在等待安全接管，已开始的烧录会先完成校验。",
                    "Waiting for a safe stop. Flash verification must finish first."
                ),
            ),
            _ => {}
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !view.closing,
                    Button::new(
                        RichText::new(tr!("关闭服务", "Stop server"))
                            .color(theme::palette(ui).danger),
                    )
                    .min_size(vec2(114.0, 32.0)),
                )
                .clicked()
            {
                action = Some(Action::Stop);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if s.state.owns_target() {
                    if primary(
                        ui,
                        tr!("接管调试", "Take over"),
                        162.0,
                        !view.closing && s.state != AgentState::Returning,
                    ) {
                        action = Some(Action::TakeOver);
                    }
                } else if s.state == AgentState::Manual {
                    let label = if view.acquiring {
                        tr!("停采并交还 Agent", "Stop sampling & return")
                    } else {
                        tr!("交还 Agent 控制", "Return to Agent")
                    };
                    if primary(
                        ui,
                        label,
                        188.0,
                        view.connected && !view.busy && !view.closing,
                    ) {
                        action = Some(Action::HandBack);
                    }
                }
            });
        });
        action
    }

    fn body(&mut self, ui: &mut Ui, view: &View<'_>) -> Option<Action> {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        self.header(ui, view);
        ui.add_space(3.0);
        let mut action = self.connection_info(ui, view.status.is_some());
        action = self.controls(ui, view).or(action);
        if !self.error.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(&self.error).color(theme::palette(ui).danger))
                    .truncate(),
            )
            .on_hover_text(&self.error);
        }
        ui.add_space(3.0);
        let log = view.status.map_or(&self.last_log, |s| &s.log);
        ui.horizontal(|ui| {
            ui.strong(tr!("Agent 操作日志", "Agent activity"));
            if !log.is_empty() && ui.available_width() >= 340.0 {
                hint(ui, tr!("拖选后 Ctrl+C 复制", "Drag to select · Ctrl+C"));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.activity.controls(ui, log);
            });
        });
        self.activity.show(ui, log);
        action
    }

    fn contents(&mut self, ui: &mut Ui, view: &View<'_>) -> Option<Action> {
        let p = theme::palette(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.panel_bg).inner_margin(18.0))
            .show_inside(ui, |ui| self.body(ui, view))
            .inner
    }

    pub fn show(&mut self, ui: &mut Ui, view: View<'_>) -> Option<Action> {
        let ctx = ui.ctx();
        let viewport = viewport_id();
        ctx.show_viewport_immediate(
            viewport,
            egui::ViewportBuilder::default()
                .with_title(tr!("MCP 服务 · MemRW3", "MCP server · MemRW3"))
                .with_inner_size(WINDOW_SIZE)
                .with_min_inner_size(WINDOW_SIZE)
                .with_resizable(true)
                .with_window_level(window_level_for(self.pinned)),
            |child, _| {
                if child.ctx().input(|input| {
                    input.viewport().close_requested() || input.key_pressed(egui::Key::Escape)
                }) {
                    self.open = false;
                    self.pinned = false;
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                    return None;
                }
                if std::mem::take(&mut self.focus) {
                    child
                        .ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    child.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                self.contents(child, &view)
            },
        )
    }
}
