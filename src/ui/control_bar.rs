use crate::app::MemRW3App;
use crate::i18n::{self, Lang};
use crate::tr;
use crate::ui::theme;
use eframe::egui::{self, RichText, Ui};
use std::sync::atomic::Ordering;

const CONTROL_BAR_STROKE_WIDTH: f32 = 1.0;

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
                    !app.session.is_running() && !app.session.connected && !app.is_flashing(),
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

    if app.session.show_probe_settings {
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
    if !app.session.show_probe_settings {
        return;
    }
    let mut confirm = false;

    if app.session.edit_chip.is_empty() {
        app.session.edit_chip = app.session.config.probe_chip.clone();
        app.session.edit_protocol = app.session.config.probe_protocol.clone();
        app.session.edit_speed = app.session.config.probe_speed_khz;
    }
    if app.session.cached_probe_list.is_none() {
        app.session.cached_probe_list = Some(
            probe_rs::probe::list::Lister::new()
                .list_all()
                .iter()
                .map(|p| {
                    format!(
                        "{},SN:{}",
                        p.identifier,
                        p.serial_number.as_deref().unwrap_or("N/A")
                    )
                })
                .collect(),
        );
    }
    if app.session.edit_id.is_none() {
        app.session.edit_id = app.session.probe_id.clone();
    }
    let probe_text = match &app.session.edit_id {
        Some(id) => id.clone(),
        None => {
            if app
                .session
                .cached_probe_list
                .as_ref()
                .unwrap_or(&Vec::new())
                .is_empty()
            {
                tr!("未检测到 Probe", "No probe detected").to_string()
            } else {
                app.session
                    .cached_probe_list
                    .as_ref()
                    .and_then(|list| list.first().cloned())
                    .unwrap_or_default()
            }
        }
    };
    let search_id = egui::Id::new("mcu_search");
    let mut search = ctx.data_mut(|d| d.get_temp::<String>(search_id).unwrap_or_default());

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
                    ui.label(egui::RichText::new(&app.session.edit_chip).strong());
                });
                ui.add_space(4.0);

                // 搜索框填满可用宽度
                ui.add_sized(
                    [ui.available_width(), 20.0],
                    egui::TextEdit::singleline(&mut search)
                        .hint_text(tr!("搜索过滤...", "Filter..."))
                        .id(search_id),
                );
                ctx.data_mut(|d| d.insert_temp(search_id, search.clone()));

                let filtered: Vec<&String> = if search.is_empty() {
                    app.session.all_chips.iter().collect()
                } else {
                    let s = search.to_lowercase();
                    app.session
                        .all_chips
                        .iter()
                        .filter(|n| n.to_lowercase().contains(&s))
                        .collect()
                };

                ui.add_space(4.0);

                // 2. 简化 ScrollArea 布局，不需要手动 allocate rect
                egui::Frame::NONE
                    .fill(theme::palette(ui).field_bg)
                    .stroke(theme::panel_stroke(ui))
                    .corner_radius(4.0)
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(200.0)
                            .auto_shrink([false, false]) // 固定高度，不随内容减少而塌陷
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width()); // 让可选项填满整行
                                for name in filtered {
                                    if ui
                                        .selectable_label(
                                            app.session.edit_chip == *name,
                                            name.as_str(),
                                        )
                                        .clicked()
                                    {
                                        app.session.edit_chip = name.clone();
                                    }
                                }
                            });
                    });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                // --- 硬件设置部分 ---
                // 3. 优化 Grid 的列宽和间距
                egui::Grid::new("probe_settings_grid")
                    .num_columns(2)
                    .spacing([16.0, 10.0]) // 增加一点行列间距
                    .min_col_width(70.0) // 保证左侧 Label 宽度一致
                    .show(ui, |ui| {
                        ui.label(tr!("协议:", "Protocol:"));
                        egui::ComboBox::from_id_salt("protocol_combo")
                            .selected_text(&app.session.edit_protocol)
                            .width(ui.available_width()) // 下拉框占满右侧剩余宽度
                            .show_ui(ui, |ui| {
                                for p in &["SWD".to_string(), "JTAG".to_string()] {
                                    ui.selectable_value(
                                        &mut app.session.edit_protocol,
                                        p.clone(),
                                        p.as_str(),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(tr!("速度 (kHz):", "Speed (kHz):"));
                        ui.add(
                            egui::Slider::new(&mut app.session.edit_speed, 100..=20000)
                                .text("kHz")
                                .trailing_fill(true), // 进度条填充效果
                        );
                        ui.end_row();

                        ui.label(tr!("Probe 设备:", "Probe:"));
                        egui::Frame::NONE.inner_margin(2.0).show(ui, |ui| {
                            if ui.button(tr!("🔄 刷新", "🔄 Refresh")).clicked() {
                                app.session.cached_probe_list = Some(
                                    probe_rs::probe::list::Lister::new()
                                        .list_all()
                                        .into_iter()
                                        .map(|p| {
                                            format!(
                                                "{},SN:{}",
                                                p.identifier,
                                                p.serial_number.as_deref().unwrap_or("N/A")
                                            )
                                        })
                                        .collect(),
                                );
                            }
                            egui::ComboBox::from_id_salt("probe_combo")
                                .selected_text(&probe_text)
                                // .width(ui.available_width())
                                .show_ui(ui, |ui| {
                                    if app
                                        .session
                                        .cached_probe_list
                                        .as_ref()
                                        .unwrap_or(&Vec::new())
                                        .is_empty()
                                    {
                                        ui.label(tr!(
                                            "(无可用设备, 请插入调试器)",
                                            "(No device available, plug in a probe)"
                                        ));
                                    } else {
                                        for name in app
                                            .session
                                            .cached_probe_list
                                            .as_ref()
                                            .unwrap_or(&Vec::new())
                                        {
                                            ui.selectable_value(
                                                &mut app.session.edit_id,
                                                Some(name.clone()),
                                                name.as_str(),
                                            );
                                        }
                                    }
                                });
                        });
                        ui.end_row();
                    });

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(8.0);

                // --- 底部按钮部分 ---
                // 4. 使用从右向左的布局，让“确定/取消”按钮靠右对齐
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(tr!("确定", "OK")).clicked() {
                        confirm = true;
                        app.session.show_probe_settings = false;
                    }
                    ui.add_space(8.0); // 两个按钮之间的间距
                    if ui.button(tr!("取消", "Cancel")).clicked() {
                        app.session.show_probe_settings = false;
                    }
                });
            });
    });

    if confirm {
        app.session.config.probe_chip = std::mem::take(&mut app.session.edit_chip);
        app.session.config.probe_protocol = std::mem::take(&mut app.session.edit_protocol);
        app.session.config.probe_speed_khz = app.session.edit_speed;
        app.session.probe_id = app.session.edit_id.clone();
        app.session.cached_probe_list = None;
    }
    if !app.session.show_probe_settings {
        app.session.edit_chip.clear();
        app.session.edit_protocol.clear();
        app.session.edit_id = None;
        app.session.cached_probe_list = None;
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
    ui.add_enabled_ui(!app.session.connected, |ui| {
        if ui
            .add(egui::Button::new(
                RichText::new(tr!("⚙ 设置", "⚙ Settings")).size(13.0),
            ))
            .clicked()
        {
            app.session.show_probe_settings = true;
        }
    });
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
                .stroke(egui::Stroke::new(1.0, status_color)),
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
        let mut val = app.session.config.delay_us.load(Ordering::Acquire) as f64;
        if ui
            .add(
                egui::Slider::new(&mut val, 0.0..=10000.0)
                    .step_by(50.0)
                    .text("μs"),
            )
            .changed()
        {
            app.session
                .config
                .delay_us
                .store(val as u64, Ordering::Release);
        }
    });
}

fn reset_button(ui: &mut Ui, app: &mut MemRW3App) {
    ui.add_enabled_ui(app.session.connected, |ui| {
        if ui
            .add(egui::Button::new(RichText::new("Reset").size(13.0)))
            .clicked()
        {
            app.sync_reset();
        }
    });
}

fn flash_button(ui: &mut Ui, app: &mut MemRW3App) {
    let response = ui
        .add_enabled(
            app.session.connected && !app.is_flashing(),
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

    use crate::ui::theme;

    use super::{acquisition_status, control_bar_appearance};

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
