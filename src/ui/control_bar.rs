use crate::i18n::{self, Lang};
use crate::model::{
    Acquisition, ChipEntry, ProbeDescriptor, ProbeSelector, ProbeSettings, WireProtocol,
};
use crate::tr;
use crate::ui::theme;
use crate::ui::widgets::{
    TOOLBAR_BUTTON_HEIGHT, apply_window_always_on_top, left_truncated_label, modal_dismissed,
    pin_window_button, stable_list_row_truncated, stable_selectable_value, toolbar_divider,
};
use eframe::egui::{self, RichText, Ui};
use std::path::PathBuf;

const CONTROL_BAR_STROKE_WIDTH: f32 = 1.0;

#[derive(Default)]
pub struct ControlBar {
    probe_settings: ProbeSettingsModal,
    always_on_top: bool,
}

pub struct ControlBarView<'a> {
    pub probe: &'a ProbeSettings,
    pub agent: Option<&'a crate::model::AgentStatus>,
    pub all_chips: &'a [ChipEntry],
    pub connected: bool,
    pub busy: bool,
    pub recovery: bool,
    pub halted: bool,
    pub running: bool,
    pub acquisition_requested: bool,
    pub delay_us: u64,
    pub variable_count: usize,
    pub slot_count: usize,
    pub sampling_hz: f64,
}

pub enum ControlAction {
    Mcp,
    TakeOver,
    SetConnected(bool),
    RefreshProbes,
    ApplyProbeSettings(ProbeSettings),
    SetAcquisition(bool),
    SetDelay(u64),
    Reset,
    Flash(PathBuf),
    SaveConfig,
    LoadConfig,
}

#[derive(Default)]
struct ProbeSettingsModal {
    open: bool,
    edit_chip: String,
    edit_protocol: WireProtocol,
    edit_speed: u32,
    edit_selector: Option<ProbeSelector>,
    cached_probes: Option<Vec<ProbeDescriptor>>,
    probes_loading: bool,
    mcu_search: String,
    filtered_chip_indices: Vec<usize>,
    filtered_chip_query: Option<String>,
}

impl ProbeSettingsModal {
    fn open_from(&mut self, probe: &ProbeSettings) {
        self.open = true;
        self.edit_chip = probe.chip_name.clone();
        self.edit_protocol = probe.protocol;
        self.edit_speed = probe.speed_khz;
        self.edit_selector = probe.selected_probe.clone();
        self.cached_probes = None;
        self.probes_loading = false;
        self.mcu_search.clear();
        self.filtered_chip_indices.clear();
        self.filtered_chip_query = None;
    }

    fn mark_loading(&mut self) {
        self.probes_loading = true;
    }

    fn set_probes(&mut self, probes: Vec<ProbeDescriptor>) {
        self.probes_loading = false;
        if let Some(selected) = &self.edit_selector
            && !probes.iter().any(|probe| &probe.selector == selected)
        {
            self.edit_selector = None;
        }
        self.cached_probes = Some(probes);
    }

    fn close(&mut self) {
        self.open = false;
        self.cached_probes = None;
        self.probes_loading = false;
        self.mcu_search.clear();
        self.filtered_chip_indices.clear();
        self.filtered_chip_query = None;
    }

    fn ensure_filtered_chips(&mut self, all_chips: &[crate::model::ChipEntry]) {
        if self.filtered_chip_query.as_deref() == Some(self.mcu_search.as_str()) {
            return;
        }
        self.filtered_chip_indices.clear();
        let needle = self.mcu_search.trim().to_ascii_lowercase();
        if needle.is_empty() {
            self.filtered_chip_indices.extend(0..all_chips.len());
        } else {
            for (idx, chip) in all_chips.iter().enumerate() {
                if chip.lower.contains(&needle) {
                    self.filtered_chip_indices.push(idx);
                }
            }
        }
        self.filtered_chip_query = Some(self.mcu_search.clone());
    }
}

impl ControlBar {
    pub fn set_probes(&mut self, probes: Vec<ProbeDescriptor>) {
        self.probe_settings.set_probes(probes);
    }

    pub fn show(&mut self, ui: &mut Ui, view: ControlBarView<'_>) -> Vec<ControlAction> {
        let mut actions = Vec::new();
        let colors = theme::palette(ui);
        let (bar_fill, bar_stroke) = control_bar_appearance(colors, view.connected, view.running);
        egui::Frame::NONE
            .fill(bar_fill)
            .stroke(bar_stroke)
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);
                    let agent_active = view.agent.is_some_and(|s| s.state.owns_target());
                    if !agent_active {
                        connect_button(ui, &view, &mut actions);
                        run_control(ui, &view, &mut actions);
                        settings_button(ui, &view, &mut self.probe_settings);
                        toolbar_divider(ui);
                        reset_button(ui, &view, &mut actions);
                        flash_button(ui, &view, &mut actions);
                        toolbar_divider(ui);
                        delay_control(ui, &view, &mut actions);
                        toolbar_divider(ui);
                        config_buttons(ui, &view, &mut actions);
                    }
                    let (open, take) = super::mcp::toolbar(ui, view.agent, &view.probe.chip_name);
                    if take {
                        actions.push(ControlAction::TakeOver);
                    }
                    if open {
                        actions.push(ControlAction::Mcp);
                    }
                    // 右侧固定区：置顶/语言/主题按钮始终贴住右边缘，状态文字向左伸缩，
                    // 这样切换语言导致文案宽度变化时按钮位置不会跳动。
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(5.0, 0.0);
                        main_pin_button(ui, &mut self.always_on_top);
                        language_button(ui);
                        theme_button(ui);
                        if !agent_active && ui.available_width() > 175.0 {
                            toolbar_divider(ui);
                            sampling_status(ui, &view);
                        }
                    });
                });
            });

        settings_dialog(
            ui.ctx(),
            &mut self.probe_settings,
            view.all_chips,
            &mut actions,
        );
        actions
    }
}

fn main_pin_button(ui: &mut Ui, always_on_top: &mut bool) {
    if pin_window_button(ui, *always_on_top).clicked() {
        *always_on_top = !*always_on_top;
        apply_window_always_on_top(ui.ctx(), *always_on_top);
    }
}

fn theme_button(ui: &mut Ui) {
    let preference = ui.ctx().options(|options| options.theme_preference);
    let label = match preference {
        egui::ThemePreference::Dark => tr!("🌙 深色", "🌙 Dark"),
        egui::ThemePreference::Light => tr!("☀ 浅色", "☀ Light"),
        egui::ThemePreference::System => tr!("💻 系统", "💻 Sys"),
    };
    if ui
        .add_sized(
            [68.0, TOOLBAR_BUTTON_HEIGHT],
            egui::Button::new(RichText::new(label).size(12.0)),
        )
        .on_hover_text(tr!(
            "切换深色、浅色或跟随系统主题",
            "Switch between dark, light, or system theme"
        ))
        .clicked()
    {
        theme::set_theme_preference(ui.ctx(), theme::next_theme_preference(preference));
        ui.ctx().request_repaint();
    }
}

fn language_button(ui: &mut Ui) {
    let lang = i18n::lang();
    let (label, hint) = match lang {
        Lang::Zh => ("🌐 EN", "切换到英文界面 / Switch to English"),
        Lang::En => ("🌐 中", "Switch to Chinese / 切换到中文界面"),
    };
    if ui
        .add_sized(
            [50.0, TOOLBAR_BUTTON_HEIGHT],
            egui::Button::new(RichText::new(label).size(12.0)),
        )
        .on_hover_text(hint)
        .clicked()
    {
        i18n::set_lang(lang.other());
        ui.ctx().request_repaint();
    }
}

const PROBE_MODAL_WIDTH: f32 = 460.0;
const PROBE_MODAL_MARGIN_X: f32 = 16.0;
const PROBE_MODAL_CONTENT_W: f32 = PROBE_MODAL_WIDTH - PROBE_MODAL_MARGIN_X * 2.0;
const PROBE_GRID_LABEL_W: f32 = 84.0;
const PROBE_GRID_GAP_X: f32 = 12.0;
const PROBE_REFRESH_BTN_W: f32 = 72.0;
const PROBE_RIGHT_COL_W: f32 = PROBE_MODAL_CONTENT_W - PROBE_GRID_LABEL_W - PROBE_GRID_GAP_X;
const PROBE_COMBO_W: f32 = PROBE_RIGHT_COL_W - PROBE_REFRESH_BTN_W - 6.0;

#[derive(Default)]
struct ProbeSettingsBodyOutcome {
    confirm: bool,
    close: bool,
    request_refresh: bool,
}

fn single_line_truncated_job(ui: &Ui, text: &str, max_width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(
            egui::TextStyle::Button.resolve(ui.style()),
            theme::palette(ui).text,
        ),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(16.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

fn render_probe_settings_body(
    ui: &mut Ui,
    modal: &mut ProbeSettingsModal,
    all_chips: &[crate::model::ChipEntry],
    probe_text: &str,
) -> ProbeSettingsBodyOutcome {
    let mut outcome = ProbeSettingsBodyOutcome::default();

    ui.set_min_width(PROBE_MODAL_WIDTH);
    ui.set_max_width(PROBE_MODAL_WIDTH);

    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: PROBE_MODAL_MARGIN_X as i8,
            right: PROBE_MODAL_MARGIN_X as i8,
            top: 12,
            bottom: 12,
        })
        .show(ui, |ui| {
            ui.set_min_width(PROBE_MODAL_CONTENT_W);
            ui.set_max_width(PROBE_MODAL_CONTENT_W);

            // --- 标题部分 ---
            ui.heading(tr!("Probe 设置", "Probe settings"));
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(6.0);

            // --- 芯片搜索与列表部分 ---
            ui.horizontal(|ui| {
                ui.label(tr!("MCU 型号:", "MCU:"));
                if modal.edit_chip.is_empty() {
                    ui.weak(tr!("请选择 MCU", "Select an MCU"));
                } else {
                    ui.strong(&modal.edit_chip);
                }
            });
            ui.add_space(4.0);

            ui.add_sized(
                [PROBE_MODAL_CONTENT_W, 22.0],
                egui::TextEdit::singleline(&mut modal.mcu_search)
                    .hint_text(tr!("搜索过滤...", "Filter...")),
            );

            modal.ensure_filtered_chips(all_chips);
            let total_rows = modal.filtered_chip_indices.len();

            ui.add_space(4.0);

            egui::Frame::NONE
                .fill(theme::palette(ui).field_bg)
                .stroke(theme::panel_stroke(ui))
                .corner_radius(4.0)
                .inner_margin(4.0)
                .show(ui, |ui| {
                    let list_inner_w = (PROBE_MODAL_CONTENT_W - 8.0).max(1.0);
                    ui.set_min_width(list_inner_w);
                    ui.set_max_width(list_inner_w);
                    let row_height =
                        (ui.text_style_height(&egui::TextStyle::Button) + 6.0).max(20.0);
                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .auto_shrink([false, false])
                        .show_rows(ui, row_height, total_rows, |ui, row_range| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 1.0;
                            for row_idx in row_range {
                                let chip_idx = modal.filtered_chip_indices[row_idx];
                                let name = &all_chips[chip_idx].name;
                                if stable_list_row_truncated(
                                    ui,
                                    modal.edit_chip == *name,
                                    name.as_str(),
                                    row_height,
                                )
                                .clicked()
                                {
                                    modal.edit_chip = name.clone();
                                }
                            }
                        });
                });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            // --- 硬件设置部分（固定两列宽度，防止长设备名撑开对话框） ---
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;

                // Row 1: Protocol
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = PROBE_GRID_GAP_X;
                    left_truncated_label(
                        ui,
                        egui::vec2(PROBE_GRID_LABEL_W, TOOLBAR_BUTTON_HEIGHT),
                        tr!("协议:", "Protocol:"),
                    );
                    ui.allocate_ui_with_layout(
                        egui::vec2(PROBE_RIGHT_COL_W, TOOLBAR_BUTTON_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(PROBE_RIGHT_COL_W);
                            ui.set_max_width(PROBE_RIGHT_COL_W);
                            egui::ComboBox::from_id_salt("protocol_combo")
                                .selected_text(modal.edit_protocol.label())
                                .width(PROBE_RIGHT_COL_W)
                                .truncate()
                                .show_ui(ui, |ui| {
                                    for protocol in WireProtocol::ALL {
                                        stable_selectable_value(
                                            ui,
                                            &mut modal.edit_protocol,
                                            protocol,
                                            protocol.label(),
                                        );
                                    }
                                });
                        },
                    );
                });

                // Row 2: Speed
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = PROBE_GRID_GAP_X;
                    left_truncated_label(
                        ui,
                        egui::vec2(PROBE_GRID_LABEL_W, TOOLBAR_BUTTON_HEIGHT),
                        tr!("速度 (kHz):", "Speed (kHz):"),
                    );
                    ui.allocate_ui_with_layout(
                        egui::vec2(PROBE_RIGHT_COL_W, TOOLBAR_BUTTON_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(PROBE_RIGHT_COL_W);
                            ui.set_max_width(PROBE_RIGHT_COL_W);
                            ui.spacing_mut().slider_width = (PROBE_RIGHT_COL_W - 110.0).max(120.0);
                            ui.add(
                                egui::Slider::new(&mut modal.edit_speed, 100..=20000)
                                    .text("kHz")
                                    .trailing_fill(true),
                            );
                        },
                    );
                });

                // Row 3: Probe selector + Refresh button (strictly bounded to PROBE_RIGHT_COL_W)
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = PROBE_GRID_GAP_X;
                    left_truncated_label(
                        ui,
                        egui::vec2(PROBE_GRID_LABEL_W, TOOLBAR_BUTTON_HEIGHT),
                        tr!("Probe 设备:", "Probe:"),
                    );
                    ui.allocate_ui_with_layout(
                        egui::vec2(PROBE_RIGHT_COL_W, TOOLBAR_BUTTON_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(PROBE_RIGHT_COL_W);
                            ui.set_max_width(PROBE_RIGHT_COL_W);
                            ui.spacing_mut().item_spacing.x = 6.0;

                            ui.allocate_ui_with_layout(
                                egui::vec2(PROBE_COMBO_W, TOOLBAR_BUTTON_HEIGHT),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_width(PROBE_COMBO_W);
                                    ui.set_max_width(PROBE_COMBO_W);
                                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                                    let truncated_job = single_line_truncated_job(
                                        ui,
                                        probe_text,
                                        PROBE_COMBO_W - 34.0,
                                    );
                                    let combo_resp = egui::ComboBox::from_id_salt("probe_combo")
                                        .selected_text(truncated_job)
                                        .width(PROBE_COMBO_W)
                                        .truncate()
                                        .show_ui(ui, |ui| {
                                            stable_selectable_value(
                                                ui,
                                                &mut modal.edit_selector,
                                                None,
                                                tr!("自动 (Auto)", "Auto"),
                                            );
                                            let probes =
                                                modal.cached_probes.as_deref().unwrap_or(&[]);
                                            if modal.probes_loading {
                                                ui.label(tr!(
                                                    "正在扫描设备...",
                                                    "Scanning probes..."
                                                ));
                                            } else if probes.is_empty() {
                                                ui.label(tr!(
                                                    "(无可用设备, 请插入调试器)",
                                                    "(No device available, plug in a probe)"
                                                ));
                                            } else {
                                                for probe in probes {
                                                    let label = probe.display_label();
                                                    stable_selectable_value(
                                                        ui,
                                                        &mut modal.edit_selector,
                                                        Some(probe.selector.clone()),
                                                        &label,
                                                    );
                                                }
                                            }
                                        });
                                    combo_resp.response.on_hover_text(probe_text);
                                },
                            );

                            if modal.probes_loading {
                                ui.add_sized(
                                    [PROBE_REFRESH_BTN_W, TOOLBAR_BUTTON_HEIGHT],
                                    egui::Spinner::new().size(14.0),
                                );
                            } else if ui
                                .add_sized(
                                    [PROBE_REFRESH_BTN_W, TOOLBAR_BUTTON_HEIGHT],
                                    egui::Button::new(tr!("🔄 刷新", "🔄 Scan")),
                                )
                                .clicked()
                            {
                                outcome.request_refresh = true;
                            }
                        },
                    );
                });
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(6.0);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !modal.edit_chip.trim().is_empty(),
                        egui::Button::new(tr!("确定", "OK")),
                    )
                    .on_disabled_hover_text(tr!(
                        "请在列表中选择 MCU",
                        "Choose an MCU from the list"
                    ))
                    .clicked()
                {
                    outcome.confirm = true;
                    outcome.close = true;
                }
                if ui.button(tr!("取消", "Cancel")).clicked() {
                    outcome.close = true;
                }
            });
        });

    outcome
}

fn settings_dialog(
    ctx: &egui::Context,
    modal: &mut ProbeSettingsModal,
    all_chips: &[ChipEntry],
    actions: &mut Vec<ControlAction>,
) {
    if !modal.open {
        return;
    }

    if modal.cached_probes.is_none() && !modal.probes_loading {
        modal.mark_loading();
        actions.push(ControlAction::RefreshProbes);
    }
    let probe_text = match &modal.edit_selector {
        Some(selector) => selector.display_label(),
        None => tr!("自动 (Auto)", "Auto").to_owned(),
    };

    let modal_resp = egui::Modal::new(egui::Id::new("probe_settings_modal")).show(ctx, |ui| {
        render_probe_settings_body(ui, modal, all_chips, &probe_text)
    });

    let mut outcome = modal_resp.inner;
    if outcome.request_refresh {
        modal.mark_loading();
        actions.push(ControlAction::RefreshProbes);
    }
    if modal_dismissed(ctx, &modal_resp.backdrop_response) {
        outcome.close = true;
    }

    if outcome.confirm {
        actions.push(ControlAction::ApplyProbeSettings(ProbeSettings {
            chip_name: modal.edit_chip.clone(),
            protocol: modal.edit_protocol,
            speed_khz: modal.edit_speed,
            selected_probe: modal.edit_selector.clone(),
        }));
    }
    if outcome.close {
        modal.close();
    }
}

fn connect_button(ui: &mut Ui, view: &ControlBarView<'_>, actions: &mut Vec<ControlAction>) {
    let label = if view.connected {
        tr!("断开", "Disconnect")
    } else {
        tr!("连接", "Connect")
    };
    let width = match i18n::lang() {
        Lang::Zh => 46.0,
        Lang::En => 78.0,
    };
    let missing_chip = !view.connected && view.probe.chip_name.trim().is_empty();
    let resp = ui
        .add_enabled_ui((!view.busy || view.recovery) && !missing_chip, |ui| {
            ui.add_sized(
                [width, TOOLBAR_BUTTON_HEIGHT],
                egui::Button::new(RichText::new(label).size(12.0)),
            )
        })
        .inner
        .on_disabled_hover_text(if missing_chip {
            tr!("请先选择 MCU", "Select an MCU first")
        } else {
            tr!(
                "连接操作或固件烧录进行中",
                "Connection or firmware flash in progress"
            )
        });
    if resp.clicked() {
        actions.push(ControlAction::SetConnected(!view.connected));
    }
}

fn settings_button(ui: &mut Ui, view: &ControlBarView<'_>, modal: &mut ProbeSettingsModal) {
    let enabled = !view.connected && !view.busy;
    let chip = view.probe.chip_name.trim();
    let chip_short = if chip.is_empty() {
        tr!("选择 MCU", "Select MCU").to_owned()
    } else if chip.chars().count() > 16 {
        let prefix: String = chip.chars().take(15).collect();
        format!("⚙ {prefix}…")
    } else {
        format!("⚙ {chip}")
    };
    let hover_info = tr!(
        "目标芯片: {}\n协议: {} @ {} kHz\n点击修改 Probe 与芯片设置",
        "Target MCU: {}\nProtocol: {} @ {} kHz\nClick to edit Probe and MCU settings",
        if chip.is_empty() { "—" } else { chip },
        view.probe.protocol.label(),
        view.probe.speed_khz
    );
    let resp = ui
        .add_enabled(
            enabled,
            egui::Button::new(RichText::new(chip_short).size(12.0))
                .truncate()
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(&hover_info)
        .on_disabled_hover_text(tr!(
            "{}\n（请先断开连接后再修改设置）",
            "{}\n(Disconnect first to edit settings)",
            hover_info
        ));
    if resp.clicked() {
        modal.open_from(view.probe);
    }
}

fn run_control_button(
    ui: &mut Ui,
    connected: bool,
    requested: bool,
    target_halted: bool,
    busy: bool,
) -> egui::Response {
    let enabled = connected && !busy;
    let label = if requested {
        tr!("⏹ 停止", "⏹ Stop")
    } else {
        tr!("▶ 开始", "▶ Start")
    };
    let disabled_hint = if !connected {
        tr!("请先连接目标设备", "Connect to a target first")
    } else {
        tr!("设备正忙", "Device busy")
    };
    let width = match i18n::lang() {
        Lang::Zh => 64.0,
        Lang::En => 72.0,
    };
    if enabled {
        let colors = theme::palette(ui);
        let status_color = if requested {
            colors.success
        } else {
            colors.warning
        };
        ui.add_sized(
            [width, TOOLBAR_BUTTON_HEIGHT],
            egui::Button::new(RichText::new(label).size(12.0).color(egui::Color32::WHITE))
                .fill(status_color)
                .stroke(egui::Stroke::new(1.0_f32, status_color)),
        )
        .on_hover_text(if requested {
            tr!(
                "结束采集并停止调试，保持 MCU 当前运行或停机状态",
                "End sampling and debugging without changing the MCU state"
            )
        } else if target_halted {
            tr!(
                "MCU 已停机。开启采集后可在 Debug 面板附加并继续运行。",
                "MCU halted. Enable sampling, then attach and resume from Debug."
            )
        } else {
            tr!("开始采集", "Start sampling")
        })
    } else {
        ui.add_enabled_ui(false, |ui| {
            ui.add_sized(
                [width, TOOLBAR_BUTTON_HEIGHT],
                egui::Button::new(RichText::new(label).size(12.0)),
            )
        })
        .inner
        .on_disabled_hover_text(disabled_hint)
    }
}

fn run_control(ui: &mut Ui, view: &ControlBarView<'_>, actions: &mut Vec<ControlAction>) {
    if view.recovery {
        if ui.button(tr!("重试清理", "Retry cleanup")).clicked() {
            actions.push(ControlAction::SetAcquisition(false));
        }
        return;
    }
    let resp = run_control_button(
        ui,
        view.connected,
        view.acquisition_requested,
        view.halted,
        view.busy,
    );
    if resp.clicked() {
        actions.push(ControlAction::SetAcquisition(!view.acquisition_requested));
    }
}

fn control_bar_appearance(
    colors: theme::Palette,
    connected: bool,
    running: bool,
) -> (egui::Color32, egui::Stroke) {
    if running {
        (
            colors.surface_bg.lerp_to_gamma(colors.success, 0.16),
            egui::Stroke::new(CONTROL_BAR_STROKE_WIDTH, colors.success),
        )
    } else if connected {
        (
            colors.surface_bg.lerp_to_gamma(colors.warning, 0.09),
            egui::Stroke::new(CONTROL_BAR_STROKE_WIDTH, colors.warning),
        )
    } else {
        (
            colors.surface_bg,
            egui::Stroke::new(CONTROL_BAR_STROKE_WIDTH, colors.border),
        )
    }
}

fn delay_control(ui: &mut Ui, view: &ControlBarView<'_>, actions: &mut Vec<ControlAction>) {
    let enabled = !view.acquisition_requested && !view.busy;
    ui.add_enabled_ui(enabled, |ui| {
        ui.label(
            RichText::new(tr!("延迟", "Delay"))
                .size(11.5)
                .color(theme::muted_text(ui)),
        );
        let mut val = view.delay_us;
        let resp = ui
            .add_sized(
                [68.0, TOOLBAR_BUTTON_HEIGHT],
                egui::DragValue::new(&mut val)
                    .range(0..=Acquisition::MAX_DELAY_US)
                    .speed(50.0)
                    .suffix(" μs"),
            )
            .on_hover_text(tr!(
                "每轮全速采集后的额外等待（0–10000 μs），仅周期采集时不生效",
                "Extra delay after each full-speed round (0–10000 μs). Periodic-only sampling ignores this delay."
            ))
            .on_disabled_hover_text(tr!(
                "请先停止采集后再调整采样延迟",
                "Stop acquisition before changing the delay"
            ));
        if resp.changed() {
            actions.push(ControlAction::SetDelay(val));
        }
    });
}

fn reset_button(ui: &mut Ui, view: &ControlBarView<'_>, actions: &mut Vec<ControlAction>) {
    let enabled = view.connected && !view.busy;
    let resp = ui
        .add_enabled(
            enabled,
            egui::Button::new(RichText::new(tr!("复位", "Reset")).size(12.0))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!("复位目标 MCU", "Reset target MCU"))
        .on_disabled_hover_text(tr!("请先连接目标设备", "Connect to a target first"));
    if resp.clicked() {
        actions.push(ControlAction::Reset);
    }
}

fn flash_button(ui: &mut Ui, view: &ControlBarView<'_>, actions: &mut Vec<ControlAction>) {
    let acquisition_active = view.acquisition_requested;
    let enabled = view.connected && !acquisition_active && !view.busy;
    let disabled_hint = if !view.connected {
        tr!("请先连接目标设备", "Connect to a target first")
    } else if acquisition_active {
        tr!(
            "烧录固件前请先停止采集",
            "Stop acquisition before flashing firmware"
        )
    } else {
        tr!(
            "连接操作或固件烧录进行中",
            "Connection or firmware flash in progress"
        )
    };
    let response = ui
        .add_enabled(
            enabled,
            egui::Button::new(RichText::new(tr!("烧录", "Flash")).size(12.0))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!(
            "烧录固件：支持 ELF/AXF、HEX、BIN 和 UF2；BIN 自动使用目标启动 Flash 基址",
            "Flash firmware: supports ELF/AXF, HEX, BIN, and UF2; BIN uses the target boot Flash base address"
        ))
        .on_disabled_hover_text(disabled_hint);

    if !response.clicked() {
        return;
    }
    let Some(path) = crate::ui::file_dialog()
        .add_filter(
            tr!("固件", "Firmware"),
            &["elf", "axf", "out", "hex", "ihex", "bin", "uf2"],
        )
        .add_filter("ELF/AXF", &["elf", "axf", "out"])
        .add_filter("Intel HEX", &["hex", "ihex"])
        .add_filter("Binary", &["bin"])
        .add_filter("UF2", &["uf2"])
        .pick_file()
    else {
        return;
    };

    let confirmed = crate::ui::message_dialog()
        .set_level(rfd::MessageLevel::Warning)
        .set_title(tr!("确认烧录固件", "Confirm firmware flash"))
        .set_description(tr!(
            "将 {} 烧录到 {}。此操作会修改目标芯片的 Flash，是否继续？",
            "Flash {} to {}? This modifies the target's Flash. Continue?",
            path.display(),
            view.probe.chip_name
        ))
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes;
    if !confirmed {
        return;
    }

    actions.push(ControlAction::Flash(path));
}

fn config_buttons(ui: &mut Ui, view: &ControlBarView<'_>, actions: &mut Vec<ControlAction>) {
    if ui
        .add(
            egui::Button::new(RichText::new(tr!("保存", "Save")).size(12.0))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!(
            "保存配置到 JSON，包含明文 MCP 令牌",
            "Save configuration to JSON, including the MCP token in plain text"
        ))
        .clicked()
    {
        actions.push(ControlAction::SaveConfig);
    }
    let can_load =
        view.agent.is_none() && !view.acquisition_requested && !view.connected && !view.busy;
    if ui
        .add_enabled(
            can_load,
            egui::Button::new(RichText::new(tr!("加载", "Load")).size(12.0))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!("从 JSON 文件加载配置", "Load configuration from JSON"))
        .on_disabled_hover_text(tr!(
            "加载配置前请关闭 MCP 服务、停止采集并断开连接",
            "Stop MCP and acquisition, then disconnect before loading a configuration"
        ))
        .clicked()
    {
        actions.push(ControlAction::LoadConfig);
    }
}

fn sampling_status(ui: &mut Ui, view: &ControlBarView<'_>) {
    let colors = theme::palette(ui);
    let pool_n = view.variable_count;
    let slot_n = view.slot_count;
    ui.label(
        RichText::new(format!("V:{pool_n} S:{slot_n}"))
            .size(11.5)
            .monospace()
            .color(colors.text_muted),
    )
    .on_hover_text(tr!(
        "变量池: {} 个变量，合并为 {} 个采集槽位",
        "Pool: {} variables merged into {} acquisition slots",
        pool_n,
        slot_n
    ));
    ui.label(
        RichText::new(format!("{:.1} Hz", view.sampling_hz))
            .size(12.0)
            .monospace()
            .color(colors.accent_hover),
    ).on_hover_text(tr!(
        "每秒完成的采集轮次。单个变量的实测供样率请查看 Table 的采集率提示。",
        "Completed acquisition rounds per second. Hover over a Table rate for that variable's measured delivery rate."
    ));
    acquisition_status(ui, view.running, view.acquisition_requested, colors);
}

fn acquisition_status(
    ui: &mut Ui,
    running: bool,
    requested: bool,
    colors: theme::Palette,
) -> egui::Response {
    let (text, color) = if running {
        (tr!("采集中", "Acquiring"), colors.success)
    } else if requested {
        (tr!("已暂挂", "Suspended"), colors.warning)
    } else {
        (tr!("已停止", "Stopped"), colors.warning)
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (indicator_rect, _) =
            ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(indicator_rect.center(), 3.8, color);
        ui.label(RichText::new(text).size(12.0).color(color));
    })
    .response
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use crate::model::ChipEntry;
    use crate::ui::theme;

    use super::{
        PROBE_MODAL_WIDTH, ProbeSettingsModal, acquisition_status, control_bar_appearance,
        render_probe_settings_body, run_control_button,
    };

    #[test]
    fn probe_settings_modal_keeps_fixed_width_with_long_probe_name() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0));
        let chips = vec![ChipEntry::new("STM32H723VG".into())];
        let mut modal = ProbeSettingsModal {
            open: true,
            ..Default::default()
        };

        let mut auto_width = 0.0;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let resp = egui::Modal::new(egui::Id::new("probe_test_auto"))
                    .show(ui.ctx(), |ui| {
                        render_probe_settings_body(ui, &mut modal, &chips, "Auto")
                    });
                auto_width = resp.response.rect.width();
            },
        );

        let long_probe = "Horco CMSIS-DAP High-Speed Embedded Debug Adapter (FAED:4870 #0, SN:58367003022099887766554433221100)";
        let mut long_width = 0.0;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let resp = egui::Modal::new(egui::Id::new("probe_test_long"))
                    .show(ui.ctx(), |ui| {
                        render_probe_settings_body(ui, &mut modal, &chips, long_probe)
                    });
                long_width = resp.response.rect.width();
            },
        );

        assert!(
            (auto_width - long_width).abs() < 0.5,
            "long probe name expanded modal width: auto={auto_width}, long={long_width}"
        );
        assert!(
            long_width <= PROBE_MODAL_WIDTH + 20.0,
            "modal width unexpectedly exceeded target: {long_width}"
        );
    }

    #[test]
    fn run_control_button_keeps_identical_size_across_all_states() {
        egui::__run_test_ui(|ui| {
            let disconnected = run_control_button(ui, false, false, false, false)
                .rect
                .size();
            let paused = run_control_button(ui, true, false, false, false)
                .rect
                .size();
            let running = run_control_button(ui, true, true, false, false).rect.size();
            let halted = run_control_button(ui, true, false, true, false).rect.size();

            assert_eq!(disconnected, paused);
            assert_eq!(paused, running);
            assert_eq!(running, halted);
            assert!(run_control_button(ui, true, true, true, false).enabled());
            assert!(!run_control_button(ui, true, true, true, true).enabled());
        });
    }

    #[test]
    fn chip_filter_matches_case_insensitively_and_caches_query() {
        let chips = vec![
            ChipEntry::new("STM32F407VG".into()),
            ChipEntry::new("STM32H723VG".into()),
            ChipEntry::new("nRF52840_xxAA".into()),
        ];
        let mut modal = ProbeSettingsModal::default();
        modal.ensure_filtered_chips(&chips);
        assert_eq!(modal.filtered_chip_indices, vec![0, 1, 2]);

        modal.mcu_search = "  h723 ".into();
        modal.ensure_filtered_chips(&chips);
        assert_eq!(modal.filtered_chip_indices, vec![1]);

        modal.mcu_search = "NRF52".into();
        modal.ensure_filtered_chips(&chips);
        assert_eq!(modal.filtered_chip_indices, vec![2]);
    }

    #[test]
    fn control_bar_uses_distinct_disconnected_paused_and_running_styles() {
        egui::__run_test_ui(|ui| {
            let colors = theme::palette(ui);
            let disconnected = control_bar_appearance(colors, false, false);
            let paused = control_bar_appearance(colors, true, false);
            let running = control_bar_appearance(colors, true, true);

            assert_ne!(disconnected, paused);
            assert_ne!(paused, running);
            assert_eq!(running.1.color, colors.success);
            assert_eq!(paused.1.color, colors.warning);
            assert_eq!(disconnected.1.width, paused.1.width);
            assert_eq!(paused.1.width, running.1.width);
        });
    }

    #[test]
    fn acquisition_status_keeps_the_same_height_when_state_changes() {
        egui::__run_test_ui(|ui| {
            let colors = theme::palette(ui);
            let running = acquisition_status(ui, true, true, colors);
            let paused = acquisition_status(ui, false, false, colors);

            assert_eq!(running.rect.height(), paused.rect.height());
        });
    }
}
