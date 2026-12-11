use crate::app::MemRW3App;
use crate::i18n::{self, Lang};
use crate::model::{ProbeDescriptor, ProbeSelector, WireProtocol};
use crate::tr;
use crate::ui::theme;
use crate::ui::widgets::{
    TOOLBAR_BUTTON_HEIGHT, apply_window_always_on_top, left_truncated_label, modal_dismissed,
    pin_window_button, stable_list_row_truncated, stable_selectable_value, toolbar_divider,
};
use eframe::egui::{self, RichText, Ui};
use std::sync::atomic::Ordering;

const CONTROL_BAR_STROKE_WIDTH: f32 = 1.0;

#[derive(Default)]
pub struct ProbeSettingsModal {
    pub open: bool,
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
    pub fn open_from(&mut self, session: &crate::model::AppSession) {
        self.open = true;
        self.edit_chip = session.config.probe_chip.clone();
        self.edit_protocol = session.config.probe_protocol;
        self.edit_speed = session.config.probe_speed_khz;
        self.edit_selector = session.probe_selector.clone();
        self.cached_probes = None;
        self.probes_loading = false;
        self.mcu_search.clear();
        self.filtered_chip_indices.clear();
        self.filtered_chip_query = None;
    }

    pub fn mark_loading(&mut self) {
        self.probes_loading = true;
    }

    pub fn set_probes(&mut self, probes: Vec<ProbeDescriptor>) {
        self.probes_loading = false;
        if let Some(selected) = &self.edit_selector
            && !probes.iter().any(|probe| &probe.selector == selected)
        {
            self.edit_selector = None;
        }
        self.cached_probes = Some(probes);
    }

    pub fn close(&mut self) {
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

pub fn control_bar(ui: &mut Ui, app: &mut MemRW3App) {
    let colors = theme::palette(ui);
    let (bar_fill, bar_stroke) =
        control_bar_appearance(colors, app.session.connected, app.session.is_running());
    egui::Frame::NONE
        .fill(bar_fill)
        .stroke(bar_stroke)
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);
                connect_button(ui, app);
                run_control(ui, app);
                settings_button(ui, app);
                toolbar_divider(ui);
                reset_button(ui, app);
                flash_button(ui, app);
                toolbar_divider(ui);
                delay_control(ui, app);
                toolbar_divider(ui);
                config_buttons(ui, app);
                // 右侧固定区：置顶/语言/主题按钮始终贴住右边缘，状态文字向左伸缩，
                // 这样切换语言导致文案宽度变化时按钮位置不会跳动。
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(5.0, 0.0);
                    main_pin_button(ui, app);
                    language_button(ui);
                    theme_button(ui);
                    toolbar_divider(ui);
                    sampling_status(ui, app);
                });
            });
        });

    if app.probe_settings.open {
        settings_dialog(ui.ctx(), app);
    }
}

fn main_pin_button(ui: &mut Ui, app: &mut MemRW3App) {
    if pin_window_button(ui, app.always_on_top).clicked() {
        app.always_on_top = !app.always_on_top;
        apply_window_always_on_top(ui.ctx(), app.always_on_top);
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
                ui.label(egui::RichText::new(&modal.edit_chip).strong());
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
                if ui.button(tr!("确定", "OK")).clicked() {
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

fn settings_dialog(ctx: &egui::Context, app: &mut MemRW3App) {
    if !app.probe_settings.open {
        return;
    }

    if app.probe_settings.cached_probes.is_none() && !app.probe_settings.probes_loading {
        app.request_probe_list();
    }
    let probe_text = match &app.probe_settings.edit_selector {
        Some(selector) => selector.display_label(),
        None => tr!("自动 (Auto)", "Auto").to_owned(),
    };

    let modal_resp = egui::Modal::new(egui::Id::new("probe_settings_modal")).show(ctx, |ui| {
        render_probe_settings_body(
            ui,
            &mut app.probe_settings,
            &app.session.all_chips,
            &probe_text,
        )
    });

    let mut outcome = modal_resp.inner;
    if outcome.request_refresh {
        app.request_probe_list();
    }
    if modal_dismissed(ctx, &modal_resp.backdrop_response) {
        outcome.close = true;
    }

    if outcome.confirm {
        app.session.config.probe_chip = app.probe_settings.edit_chip.clone();
        app.session.config.probe_protocol = app.probe_settings.edit_protocol;
        app.session.config.probe_speed_khz = app.probe_settings.edit_speed;
        app.session.probe_selector = app.probe_settings.edit_selector.clone();
    }
    if outcome.close {
        app.probe_settings.close();
    }
}

fn connect_button(ui: &mut Ui, app: &mut MemRW3App) {
    let label = if app.session.connected {
        tr!("断开", "Disconnect")
    } else {
        tr!("连接", "Connect")
    };
    let width = match i18n::lang() {
        Lang::Zh => 46.0,
        Lang::En => 78.0,
    };
    let enabled = !app.is_connection_pending() && !app.is_flashing();
    let resp = ui
        .add_enabled_ui(enabled, |ui| {
            ui.add_sized(
                [width, TOOLBAR_BUTTON_HEIGHT],
                egui::Button::new(RichText::new(label).size(12.0)),
            )
        })
        .inner
        .on_disabled_hover_text(tr!(
            "连接操作或固件烧录进行中",
            "Connection or firmware flash in progress"
        ));
    if resp.clicked() {
        app.sync_connect();
    }
}

fn settings_button(ui: &mut Ui, app: &mut MemRW3App) {
    let enabled = !app.session.connected && !app.is_connection_pending() && !app.is_flashing();
    let chip = app.session.config.probe_chip.trim();
    let chip_short = if chip.is_empty() {
        tr!("设置", "Settings").to_owned()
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
        app.session.config.probe_protocol.label(),
        app.session.config.probe_speed_khz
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
        app.probe_settings.open_from(&app.session);
        app.request_probe_list();
    }
}

fn run_control_button(
    ui: &mut Ui,
    connected: bool,
    running: bool,
    target_halted: bool,
    flashing: bool,
) -> egui::Response {
    let enabled = connected && !target_halted && !flashing;
    let label = if target_halted {
        tr!("断点中", "Halted")
    } else if !enabled {
        tr!("▶ 开始", "▶ Start")
    } else if running {
        tr!("⏸ 暂停", "⏸ Pause")
    } else {
        tr!("▶ 开始", "▶ Start")
    };
    let disabled_hint = if !connected {
        tr!("请先连接目标设备", "Connect to a target first")
    } else if target_halted {
        tr!(
            "目标处于调试暂停态，请在 Debug 面板中继续运行",
            "Target is halted in Debug; resume it from the Debug panel"
        )
    } else {
        tr!("固件烧录期间不可操作", "Unavailable while flashing")
    };
    let width = match i18n::lang() {
        Lang::Zh => 64.0,
        Lang::En => 72.0,
    };
    if enabled {
        let colors = theme::palette(ui);
        let status_color = if running {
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

fn run_control(ui: &mut Ui, app: &mut MemRW3App) {
    let resp = run_control_button(
        ui,
        app.session.connected,
        app.session.is_running(),
        app.is_target_halted(),
        app.is_flashing(),
    );
    if resp.clicked() {
        let new_running = !app.session.is_running();
        app.set_acquisition_running(new_running);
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

fn delay_control(ui: &mut Ui, app: &mut MemRW3App) {
    let enabled = !app.session.is_running();
    ui.add_enabled_ui(enabled, |ui| {
        ui.label(
            RichText::new(tr!("延迟", "Delay"))
                .size(11.5)
                .color(theme::muted_text(ui)),
        );
        let mut val = app.session.config.delay_us.load(Ordering::Acquire);
        let resp = ui
            .add_sized(
                [68.0, TOOLBAR_BUTTON_HEIGHT],
                egui::DragValue::new(&mut val)
                    .range(0..=10000)
                    .speed(50.0)
                    .suffix(" μs"),
            )
            .on_hover_text(tr!(
                "每轮采集后的额外休眠延迟（0–10000 μs），拖拽或双击输入",
                "Extra sleep delay after each acquisition cycle (0–10000 μs); drag or double-click to edit"
            ))
            .on_disabled_hover_text(tr!(
                "请先暂停采集后再调整采样延迟",
                "Pause acquisition before changing the delay"
            ));
        if resp.changed() {
            app.session.config.delay_us.store(val, Ordering::Release);
        }
    });
}

fn reset_button(ui: &mut Ui, app: &mut MemRW3App) {
    let enabled = app.session.connected && !app.is_connection_pending() && !app.is_flashing();
    let resp = ui
        .add_enabled(
            enabled,
            egui::Button::new(RichText::new(tr!("复位", "Reset")).size(12.0))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!("复位目标 MCU", "Reset target MCU"))
        .on_disabled_hover_text(tr!("请先连接目标设备", "Connect to a target first"));
    if resp.clicked() {
        app.sync_reset();
    }
}

fn flash_button(ui: &mut Ui, app: &mut MemRW3App) {
    let acquisition_active =
        app.session.is_running() || app.session.acquisition_requested.load(Ordering::Acquire);
    let enabled = app.session.connected
        && !acquisition_active
        && !app.is_connection_pending()
        && !app.is_flashing();
    let disabled_hint = if !app.session.connected {
        tr!("请先连接目标设备", "Connect to a target first")
    } else if acquisition_active {
        tr!(
            "烧录固件前请先暂停采集",
            "Pause acquisition before flashing firmware"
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
            app.session.config.probe_chip
        ))
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes;
    if !confirmed {
        return;
    }

    if let Err(error) = app.start_flash_firmware(path) {
        app.toasts
            .error(error)
            .duration(Some(std::time::Duration::from_secs(5)))
            .closable(true);
    }
}

fn config_buttons(ui: &mut Ui, app: &mut MemRW3App) {
    if ui
        .add(
            egui::Button::new(RichText::new(tr!("保存", "Save")).size(12.0))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!(
            "保存当前配置到 JSON 文件",
            "Save current configuration to JSON"
        ))
        .clicked()
    {
        app.save_config();
    }
    let can_load = !app.session.is_running()
        && !app.session.connected
        && !app.is_connection_pending()
        && !app.is_flashing();
    if ui
        .add_enabled(
            can_load,
            egui::Button::new(RichText::new(tr!("加载", "Load")).size(12.0))
                .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
        )
        .on_hover_text(tr!("从 JSON 文件加载配置", "Load configuration from JSON"))
        .on_disabled_hover_text(tr!(
            "加载配置前请先停止采集并断开连接",
            "Stop acquisition and disconnect before loading a configuration"
        ))
        .clicked()
    {
        app.load_config();
    }
}

fn sampling_status(ui: &mut Ui, app: &MemRW3App) {
    let colors = theme::palette(ui);
    let pool_n = app.session.config.pool.iter().count();
    let slot_n = app.session.slot_count.load(Ordering::Relaxed);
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
        RichText::new(format!("{:.1} Hz", app.session.sampling_hz))
            .size(12.0)
            .monospace()
            .color(colors.accent_hover),
    );
    acquisition_status(ui, app.session.is_running(), colors);
}

fn acquisition_status(ui: &mut Ui, running: bool, colors: theme::Palette) -> egui::Response {
    let (text, color) = if running {
        (tr!("采集中", "Acquiring"), colors.success)
    } else {
        (tr!("已暂停", "Paused"), colors.warning)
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
        let mut modal = ProbeSettingsModal::default();
        modal.open = true;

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
            let running = acquisition_status(ui, true, colors);
            let paused = acquisition_status(ui, false, colors);

            assert_eq!(running.rect.height(), paused.rect.height());
        });
    }
}
