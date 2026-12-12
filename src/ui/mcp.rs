//! Native MCP panel. Only the application starts the server and copies credentials.
use super::{
    theme,
    widgets::{
        TOOLBAR_BUTTON_HEIGHT, apply_window_always_on_top, left_truncated_label, pin_window_button,
        window_level_for,
    },
};
use crate::{
    model::{AgentLog, AgentState, AgentStatus, McpSettings},
    tr,
};
use eframe::egui::{self, Align, Button, Color32, Layout, RichText, Ui, vec2};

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
    pub bearer_token: String,
    reveal_token: bool,
    edit_generation: u64,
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
            port_text: McpSettings::DEFAULT_PORT.to_string(),
            bearer_token: McpSettings::DEFAULT_TOKEN.into(),
            reveal_token: false,
            edit_generation: 0,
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

    fn settings_valid(&self) -> bool {
        self.port().is_ok() && McpSettings::validate_token(&self.bearer_token).is_ok()
    }

    pub fn settings(&self) -> Result<McpSettings, &'static str> {
        let port = self.port()?;
        McpSettings::validate_token(&self.bearer_token)?;
        Ok(McpSettings {
            port,
            bearer_token: self.bearer_token.clone(),
        })
    }

    pub fn apply_settings(&mut self, settings: McpSettings) {
        self.port_text = settings.port.to_string();
        self.bearer_token = settings.bearer_token;
        self.reveal_token = false;
        self.copied = None;
        self.error.clear();
        // Keep undo history from carrying credentials across configurations.
        self.edit_generation = self.edit_generation.wrapping_add(1);
    }

    pub fn on_started(&mut self, port: u16) {
        self.reveal_token = false;
        self.copied = None;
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
                .id_salt(("mcp-port", self.edit_generation))
                .font(egui::TextStyle::Monospace)
                .desired_width(70.0);
            if ui.add(edit).changed() {
                self.error.clear();
            }
            let reset = tr!("恢复默认 ({})", "Reset to {}", McpSettings::DEFAULT_PORT);
            if ui
                .add_enabled(
                    self.port_text != McpSettings::DEFAULT_PORT.to_string(),
                    egui::Button::new(reset).small(),
                )
                .clicked()
            {
                self.port_text = McpSettings::DEFAULT_PORT.to_string();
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

    fn token_editor(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui);
        ui.horizontal(|ui| {
            left_truncated_label(ui, vec2(98.0, 21.0), RichText::new("Bearer Token").color(p.text_muted));
            let width = (ui.available_width() - 62.0).max(80.0);
            let edit = ui.add_sized([width, 23.0], egui::TextEdit::singleline(&mut self.bearer_token)
                .id_salt(("mcp-token", self.edit_generation))
                .password(!self.reveal_token)
                .font(egui::TextStyle::Monospace));
            if edit.changed() {
                self.error.clear();
                self.copied = None;
            }
            edit.on_hover_text(tr!(
                "只填令牌值，不加 Bearer 前缀。可用英文字母、数字和 -._~+/，末尾可加 =。保存配置时令牌会以明文写入 JSON。",
                "Enter only the token, without the Bearer prefix. Use letters, digits and -._~+/ with optional trailing =. Saving writes the token to JSON in plain text."
            ));
            let label = if self.reveal_token { tr!("隐藏", "Hide") } else { tr!("显示", "Show") };
            if ui.add_sized([54.0, 23.0], Button::new(label)).clicked() {
                self.reveal_token = !self.reveal_token;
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
                if !running {
                    self.token_editor(ui);
                }
                ui.horizontal(|ui| {
                    if running {
                        field(
                            ui,
                            tr!("认证方式", "Authentication"),
                            RichText::new("Bearer Token").monospace(),
                        );
                    } else {
                        let is_default = self.bearer_token == McpSettings::DEFAULT_TOKEN;
                        let (message, color) =
                            if McpSettings::validate_token(&self.bearer_token).is_err() {
                                (tr!("令牌格式无效", "Invalid token"), p.danger)
                            } else if is_default {
                                (tr!("默认令牌公开", "Public default"), p.warning)
                            } else {
                                (tr!("配置明文保存", "Saved as plain text"), p.text_muted)
                            };
                        ui.label(RichText::new(message).size(12.0).color(color));
                        if ui
                            .add_enabled(
                                !is_default,
                                Button::new(tr!("恢复默认令牌", "Reset token")),
                            )
                            .clicked()
                        {
                            self.bearer_token = McpSettings::DEFAULT_TOKEN.into();
                            self.reveal_token = false;
                            self.copied = None;
                            self.error.clear();
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let copied = self.copied.is_some_and(|t| t.elapsed().as_secs() < 2);
                        let label = if copied {
                            tr!("已复制", "Copied")
                        } else {
                            tr!("复制令牌", "Copy token")
                        };
                        if ui
                            .add_enabled(
                                running || self.settings_valid(),
                                Button::new(label).min_size(vec2(96.0, 24.0)),
                            )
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
                });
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
                !view.busy && self.settings_valid(),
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
                    self.reveal_token = false;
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
