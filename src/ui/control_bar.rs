use crate::app::MemRW3App;
use crate::i18n::{self, Lang};
use crate::model::{ProbeDescriptor, ProbeSelector, WireProtocol};
use crate::tr;
use crate::ui::theme;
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
        .inner_margin(egui::Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                connect_button(ui, app);
                ui.separator();
                run_control(ui, app);
                ui.separator();
                settings_button(ui, app);
                ui.separator();
                delay_slider(ui, app);
                ui.separator();
                reset_button(ui, app);
                ui.separator();
                flash_button(ui, app);
                ui.separator();
                if ui
                    .button(RichText::new(tr!("保存", "Save")).size(12.0))
                    .clicked()
                {
                    app.save_config();
                }
                ui.add_enabled_ui(
                    !app.session.is_running()
                        && !app.session.connected
                        && !app.is_connection_pending()
                        && !app.is_flashing(),
                    |ui| {
                        if ui
                            .button(RichText::new(tr!("加载", "Load")).size(12.0))
                            .clicked()
                        {
                            app.load_config();
                        }
                    },
                );
                // 右侧固定区：语言/主题按钮始终贴住右边缘，状态文字向左伸缩，
                // 这样切换语言导致文案宽度变化时按钮位置不会跳动。
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    language_button(ui);
                    theme_button(ui);
                    ui.separator();
                    sampling_status(ui, app);
                });
            });
        });

    if app.probe_settings.open {
        settings_dialog(ui.ctx(), app);
    }
}

fn theme_button(ui: &mut Ui) {
    let preference = ui.ctx().options(|options| options.theme_preference);
    let label = match preference {
        egui::ThemePreference::Dark => tr!("🌙 深色", "🌙 Dark"),
        egui::ThemePreference::Light => tr!("☀ 浅色", "☀ Light"),
        egui::ThemePreference::System => tr!("💻 系统", "💻 System"),
    };
    if ui
        .add_sized(
            [76.0, 22.0],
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
            [52.0, 22.0],
            egui::Button::new(RichText::new(label).size(12.0)),
        )
        .on_hover_text(hint)
        .clicked()
    {
        i18n::set_lang(lang.other());
        ui.ctx().request_repaint();
    }
}

fn settings_dialog(ctx: &egui::Context, app: &mut MemRW3App) {
    if !app.probe_settings.open {
        return;
    }
    let mut confirm = false;
    let mut close = false;

    if app.probe_settings.cached_probes.is_none() && !app.probe_settings.probes_loading {
        app.request_probe_list();
    }
    let probe_text = match &app.probe_settings.edit_selector {
        Some(selector) => selector.display_label(),
        None => tr!("自动 (Auto)", "Auto").to_owned(),
    };

    egui::Modal::new(egui::Id::new("probe_settings_modal")).show(ctx, |ui| {
        ui.set_width(450.0);

        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 20,
                right: 20,
                top: 16,
                bottom: 16,
            })
            .show(ui, |ui| {
                // --- 标题部分 ---
                ui.heading(tr!("Probe 设置", "Probe settings"));
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(8.0);

                // --- 芯片搜索与列表部分 ---
                ui.horizontal(|ui| {
                    ui.label(tr!("MCU 型号:", "MCU:"));
                    ui.label(egui::RichText::new(&app.probe_settings.edit_chip).strong());
                });
                ui.add_space(4.0);

                // 搜索框填满可用宽度
                ui.add_sized(
                    [ui.available_width(), 20.0],
                    egui::TextEdit::singleline(&mut app.probe_settings.mcu_search)
                        .hint_text(tr!("搜索过滤...", "Filter...")),
                );

                app.probe_settings
                    .ensure_filtered_chips(&app.session.all_chips);
                let total_rows = app.probe_settings.filtered_chip_indices.len();

                ui.add_space(4.0);

                egui::Frame::NONE
                    .fill(theme::palette(ui).field_bg)
                    .stroke(theme::panel_stroke(ui))
                    .corner_radius(4.0)
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        let row_height = ui.text_style_height(&egui::TextStyle::Button)
                            + ui.spacing().button_padding.y * 2.0;
                        egui::ScrollArea::vertical()
                            .max_height(200.0)
                            .auto_shrink([false, false])
                            .show_rows(ui, row_height, total_rows, |ui, row_range| {
                                ui.set_min_width(ui.available_width());
                                for row_idx in row_range {
                                    let chip_idx =
                                        app.probe_settings.filtered_chip_indices[row_idx];
                                    let name = &app.session.all_chips[chip_idx].name;
                                    if ui
                                        .selectable_label(
                                            app.probe_settings.edit_chip == *name,
                                            name.as_str(),
                                        )
                                        .clicked()
                                    {
                                        app.probe_settings.edit_chip = name.clone();
                                    }
                                }
                            });
                    });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                // --- 硬件设置部分 ---
                egui::Grid::new("probe_settings_grid")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .min_col_width(70.0)
                    .show(ui, |ui| {
                        ui.label(tr!("协议:", "Protocol:"));
                        egui::ComboBox::from_id_salt("protocol_combo")
                            .selected_text(app.probe_settings.edit_protocol.label())
                            .width(ui.available_width())
                            .show_ui(ui, |ui| {
                                for protocol in WireProtocol::ALL {
                                    ui.selectable_value(
                                        &mut app.probe_settings.edit_protocol,
                                        protocol,
                                        protocol.label(),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(tr!("速度 (kHz):", "Speed (kHz):"));
                        ui.add(
                            egui::Slider::new(&mut app.probe_settings.edit_speed, 100..=20000)
                                .text("kHz")
                                .trailing_fill(true),
                        );
                        ui.end_row();

                        ui.label(tr!("Probe 设备:", "Probe:"));
                        let mut request_refresh = false;
                        egui::Frame::NONE.inner_margin(2.0).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(
                                        !app.probe_settings.probes_loading,
                                        egui::Button::new(tr!("🔄 刷新", "🔄 Refresh")),
                                    )
                                    .clicked()
                                {
                                    request_refresh = true;
                                }
                                if app.probe_settings.probes_loading {
                                    ui.add(egui::Spinner::new().size(14.0));
                                }
                            });
                            egui::ComboBox::from_id_salt("probe_combo")
                                .selected_text(&probe_text)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut app.probe_settings.edit_selector,
                                        None,
                                        tr!("自动 (Auto)", "Auto"),
                                    );
                                    let probes =
                                        app.probe_settings.cached_probes.as_deref().unwrap_or(&[]);
                                    if app.probe_settings.probes_loading {
                                        ui.label(tr!("正在扫描设备...", "Scanning probes..."));
                                    } else if probes.is_empty() {
                                        ui.label(tr!(
                                            "(无可用设备, 请插入调试器)",
                                            "(No device available, plug in a probe)"
                                        ));
                                    } else {
                                        for probe in probes {
                                            ui.selectable_value(
                                                &mut app.probe_settings.edit_selector,
                                                Some(probe.selector.clone()),
                                                probe.display_label(),
                                            );
                                        }
                                    }
                                });
                        });
                        if request_refresh {
                            app.request_probe_list();
                        }
                        ui.end_row();
                    });

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(8.0);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(tr!("确定", "OK")).clicked() {
                        confirm = true;
                        close = true;
                    }
                    ui.add_space(8.0);
                    if ui.button(tr!("取消", "Cancel")).clicked() {
                        close = true;
                    }
                });
            });
    });

    if confirm {
        app.session.config.probe_chip = app.probe_settings.edit_chip.clone();
        app.session.config.probe_protocol = app.probe_settings.edit_protocol;
        app.session.config.probe_speed_khz = app.probe_settings.edit_speed;
        app.session.probe_selector = app.probe_settings.edit_selector.clone();
    }
    if close {
        app.probe_settings.close();
    }
}

fn connect_button(ui: &mut Ui, app: &mut MemRW3App) {
    let label = if app.session.connected {
        tr!("断开", "Disconnect")
    } else {
        tr!("连接", "Connect")
    };
    if ui
        .add_enabled(
            !app.is_connection_pending() && !app.is_flashing(),
            egui::Button::new(RichText::new(label).size(13.0)),
        )
        .clicked()
    {
        app.sync_connect();
    }
}

fn settings_button(ui: &mut Ui, app: &mut MemRW3App) {
    ui.add_enabled_ui(
        !app.session.connected && !app.is_connection_pending() && !app.is_flashing(),
        |ui| {
            if ui
                .add(egui::Button::new(
                    RichText::new(tr!("⚙ 设置", "⚙ Settings")).size(13.0),
                ))
                .clicked()
            {
                app.probe_settings.open_from(&app.session);
                app.request_probe_list();
            }
        },
    );
}

fn run_control(ui: &mut Ui, app: &mut MemRW3App) {
    let target_halted = app.is_target_halted();
    let enabled = app.session.connected && !target_halted && !app.is_flashing();
    let running = app.session.is_running();
    let label = if target_halted {
        tr!("断点中", "Halted")
    } else if !enabled {
        tr!("开始", "Start")
    } else if running {
        tr!("暂停", "Pause")
    } else {
        tr!("开始", "Start")
    };
    let resp = if enabled {
        let colors = theme::palette(ui);
        let status_color = if running {
            colors.success
        } else {
            colors.warning
        };
        ui.add(
            egui::Button::new(RichText::new(label).size(13.0).color(egui::Color32::WHITE))
                .fill(status_color)
                .stroke(egui::Stroke::new(1.0_f32, status_color)),
        )
    } else {
        ui.add_enabled(false, egui::Button::new(RichText::new(label).size(13.0)))
    };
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
            colors.surface_bg.lerp_to_gamma(colors.success, 0.18),
            egui::Stroke::new(CONTROL_BAR_STROKE_WIDTH, colors.success),
        )
    } else if connected {
        (
            colors.surface_bg.lerp_to_gamma(colors.warning, 0.10),
            egui::Stroke::new(CONTROL_BAR_STROKE_WIDTH, colors.warning),
        )
    } else {
        (
            colors.surface_bg,
            egui::Stroke::new(CONTROL_BAR_STROKE_WIDTH, colors.border),
        )
    }
}

fn delay_slider(ui: &mut Ui, app: &mut MemRW3App) {
    ui.add_enabled_ui(!app.session.is_running(), |ui| {
        ui.label(RichText::new(tr!("延迟:", "Delay:")).size(12.0));
        let mut val = app.session.config.delay_us.load(Ordering::Acquire);
        if ui
            .add(
                egui::Slider::new(&mut val, 0..=10000)
                    .step_by(50.0)
                    .text("μs"),
            )
            .changed()
        {
            app.session.config.delay_us.store(val, Ordering::Release);
        }
    });
}

fn reset_button(ui: &mut Ui, app: &mut MemRW3App) {
    ui.add_enabled_ui(
        app.session.connected && !app.is_connection_pending() && !app.is_flashing(),
        |ui| {
            if ui
                .add(egui::Button::new(RichText::new("Reset").size(13.0)))
                .clicked()
            {
                app.sync_reset();
            }
        },
    );
}

fn flash_button(ui: &mut Ui, app: &mut MemRW3App) {
    let response = ui
        .add_enabled(
            app.session.connected && !app.is_connection_pending() && !app.is_flashing(),
            egui::Button::new(RichText::new(tr!("烧录固件", "Flash firmware")).size(12.0)),
        )
        .on_hover_text(tr!(
            "支持 ELF/AXF、HEX、BIN 和 UF2；BIN 自动使用目标启动 Flash 基址",
            "Supports ELF/AXF, HEX, BIN and UF2; BIN uses the target's boot Flash base address"
        ));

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

fn sampling_status(ui: &mut Ui, app: &MemRW3App) {
    let colors = theme::palette(ui);
    ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
    let pool_n = app.session.config.pool.iter().count();
    let slot_n = app.session.slot_count.load(Ordering::Relaxed);
    ui.label(
        RichText::new(format!("Vari:{} Slot:{}", pool_n, slot_n))
            .size(12.0)
            .color(colors.text_muted),
    );
    ui.separator();
    ui.label(
        RichText::new(format!("Hz: {:.1}", app.session.sampling_hz))
            .size(13.0)
            .color(colors.accent_hover),
    );
    ui.separator();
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
            ui.allocate_exact_size(egui::vec2(12.0, 16.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(indicator_rect.center(), 4.0, color);
        ui.label(RichText::new(text).size(13.0).color(color));
    })
    .response
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use crate::model::ChipEntry;
    use crate::ui::theme;

    use super::{ProbeSettingsModal, acquisition_status, control_bar_appearance};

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
