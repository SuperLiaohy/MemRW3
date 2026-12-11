use super::*;

use super::super::svd::{SvdAccess, SvdField, SvdPeripheral, SvdRegister};
use crate::model::RegisterWriteRequest;
use crate::ui::plugin::ToastLevel;
use crate::ui::theme;
use crate::ui::widgets::{TOOLBAR_BUTTON_HEIGHT, left_truncated_label};
use eframe::egui::{self, RichText, Ui};

pub(crate) fn render_svd_panel(ui: &mut Ui, state: &mut SvdPanelState) -> Vec<PluginAction> {
    let mut actions = Vec::new();
    if state.task.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }

    let colors = theme::palette(ui);

    // Compact header bar for SVD sub-panel
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr!("SVD 寄存器", "SVD Registers"))
                .strong()
                .size(12.5)
                .color(colors.text),
        );
        if state.tree.is_some() {
            ui.label(
                RichText::new(tr!(
                    "已勾选 {}",
                    "{} selected",
                    state.selected_register_count()
                ))
                .size(11.0)
                .color(colors.accent_hover),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(
                    state.task.is_none(),
                    egui::Button::new(RichText::new(tr!("加载 SVD", "Load SVD")).size(11.5))
                        .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                )
                .clicked()
                && let Some(path) = crate::ui::file_dialog()
                    .add_filter("CMSIS-SVD", &["svd", "xml"])
                    .pick_file()
            {
                state.load_path(path);
                ui.ctx().request_repaint();
            }
            if state.tree.is_some()
                && ui
                    .add(
                        egui::Button::new(RichText::new(tr!("全部折叠", "Collapse")).size(11.5))
                            .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
                    )
                    .clicked()
            {
                state.collapse_all();
            }
        });
    });

    if let Some(path) = state.path() {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let resp = ui.add(
            egui::Label::new(
                RichText::new(name)
                    .size(10.5)
                    .monospace()
                    .color(colors.text_muted),
            )
            .truncate(),
        );
        resp.on_hover_text(path.display().to_string());
    }

    // Live search bar (matches both peripheral names and register names) + clear button
    ui.horizontal(|ui| {
        let clear_w = if state.search_input.is_empty() {
            0.0
        } else {
            24.0
        };
        let input_w = (ui.available_width() - clear_w).max(60.0);
        let search_response = ui.add_sized(
            [input_w, TOOLBAR_BUTTON_HEIGHT],
            egui::TextEdit::singleline(&mut state.search_input).hint_text(tr!(
                "实时筛选外设或寄存器名…",
                "Filter peripherals or registers…"
            )),
        );
        if search_response.changed() {
            state.commit_search();
        }
        if !state.search_input.is_empty()
            && ui
                .add_sized([20.0, TOOLBAR_BUTTON_HEIGHT], egui::Button::new("×"))
                .on_hover_text(tr!("清除筛选", "Clear filter"))
                .clicked()
        {
            state.search_input.clear();
            state.commit_search();
        }
    });

    if state.task.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tr!("正在解析 SVD...", "Parsing SVD..."));
        });
    }
    if let Some(error) = &state.error {
        ui.label(RichText::new(error).color(theme::danger_text(ui)));
    }
    ui.separator();

    let Some(tree) = &state.tree else {
        if state.task.is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.label(
                    RichText::new(tr!(
                        "加载 CMSIS-SVD 文件以浏览和读写外设寄存器",
                        "Load a CMSIS-SVD file to browse and edit peripheral registers"
                    ))
                    .size(12.0)
                    .color(theme::muted_text(ui)),
                );
                ui.add_space(6.0);
                if ui.button(tr!("加载 SVD 文件…", "Load SVD file…")).clicked()
                    && let Some(path) = crate::ui::file_dialog()
                        .add_filter("CMSIS-SVD", &["svd", "xml"])
                        .pick_file()
                {
                    state.load_path(path);
                    ui.ctx().request_repaint();
                }
            });
        }
        return actions;
    };

    let query = state.active_search.as_str();
    let matched_peripherals = tree
        .peripherals
        .iter()
        .filter(|peripheral| peripheral_matches(peripheral, query))
        .count();

    ui.label(
        RichText::new(if query.is_empty() {
            tr!(
                "{} · {} 个外设",
                "{} · {} peripherals",
                tree.device_name,
                tree.peripherals.len()
            )
        } else {
            tr!(
                "{} · 命中 {}/{} 个外设",
                "{} · matched {}/{} peripherals",
                tree.device_name,
                matched_peripherals,
                tree.peripherals.len()
            )
        })
        .size(10.5)
        .color(theme::muted_text(ui)),
    );

    let view_generation = (state.generation, state.collapse_generation);
    let registers = &mut state.registers;
    let mut active_changed = false;
    let avail = ui.available_size().max(egui::vec2(1.0, 1.0));
    egui::ScrollArea::vertical()
        .id_salt(("svd_scroll", state.generation))
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if matched_peripherals == 0 {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    ui.label(
                        RichText::new(tr!(
                            "没有匹配的外设或寄存器",
                            "No matching peripherals or registers"
                        ))
                        .size(11.5)
                        .color(theme::muted_text(ui)),
                    );
                });
                return;
            }
            for (peripheral_index, peripheral) in tree.peripherals.iter().enumerate() {
                if !peripheral_matches(peripheral, query) {
                    continue;
                }
                let name_matches =
                    query.is_empty() || peripheral.name.to_ascii_lowercase().contains(query);
                let auto_open = !query.is_empty() && !name_matches;
                let label = format!("{}  @ 0x{:08X}", peripheral.name, peripheral.base_address);
                let mut header =
                    egui::CollapsingHeader::new(RichText::new(label).monospace().size(11.5))
                        .id_salt((view_generation, "peripheral", peripheral_index))
                        .default_open(false);
                if auto_open {
                    header = header.open(Some(true));
                }
                let response = header.show(ui, |ui| {
                    let Some(peripheral_runtimes) = registers.get_mut(peripheral_index) else {
                        return;
                    };
                    for (register_index, (register, runtime)) in peripheral
                        .registers
                        .iter()
                        .zip(peripheral_runtimes.iter_mut())
                        .enumerate()
                    {
                        if !name_matches && !register_matches(register, query) {
                            continue;
                        }
                        if render_register(
                            ui,
                            view_generation,
                            peripheral_index,
                            register_index,
                            register,
                            runtime,
                            &mut actions,
                        ) {
                            active_changed = true;
                        }
                    }
                });
                if let Some(description) = &peripheral.description {
                    response.header_response.on_hover_text(description);
                }
            }
        });
    if active_changed {
        state.rebuild_active_registers();
    }
    actions
}

fn render_register(
    ui: &mut Ui,
    generation: (u64, u64),
    peripheral_index: usize,
    register_index: usize,
    register: &SvdRegister,
    runtime: &mut RegisterRuntime,
    actions: &mut Vec<PluginAction>,
) -> bool {
    let metadata = [
        register.size_bits.map(|size| format!("{size}-bit")),
        register.access.map(|access| access.label().to_owned()),
        register
            .reset_value
            .map(|value| format!("reset=0x{value:X}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let readable = register_is_readable(register);
    let writable = register_is_writable(register);
    let mut toggled = false;
    if !readable && runtime.enabled {
        runtime.enabled = false;
        toggled = true;
    }
    let live_value = match &runtime.value {
        Some(Ok(v)) => Some(*v),
        _ => None,
    };
    let id = ui.make_persistent_id((generation, "register", peripheral_index, register_index));
    let (_, header_response, _) =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
            .show_header(ui, |ui| {
                let checkbox = ui
                    .add_enabled(readable, egui::Checkbox::without_text(&mut runtime.enabled))
                    .on_hover_text(if readable {
                        tr!(
                            "勾选后按设定频率读取",
                            "Check to read at the configured rate"
                        )
                    } else {
                        tr!("该寄存器不可读", "This register is not readable")
                    });
                if checkbox.changed() {
                    toggled = true;
                }
                left_truncated_label(
                    ui,
                    egui::vec2(110.0, 18.0),
                    RichText::new(&register.name)
                        .monospace()
                        .size(11.0)
                        .strong(),
                )
                .on_hover_text(format!("{} @ 0x{:08X}", register.name, register.address));
                ui.label(
                    RichText::new(format!("0x{:08X}", register.address))
                        .monospace()
                        .size(10.5)
                        .color(theme::muted_text(ui)),
                );
                if readable {
                    ui.add(
                        egui::DragValue::new(&mut runtime.read_hz)
                            .range(MIN_REGISTER_HZ..=MAX_REGISTER_HZ)
                            .suffix(" Hz")
                            .speed(0.25),
                    )
                    .on_hover_text(tr!(
                        "独立寄存器读取频率（1–30 Hz）",
                        "Per-register read rate (1–30 Hz)"
                    ));
                }
                let value = register_value_text(runtime);
                let value_color = match &runtime.value {
                    Some(Ok(_)) => theme::palette(ui).accent_hover,
                    Some(Err(_)) => theme::danger_text(ui),
                    None => theme::muted_text(ui),
                };
                let response = ui.label(
                    RichText::new(value)
                        .monospace()
                        .size(11.0)
                        .color(value_color),
                );
                if let Some(Err(error)) = &runtime.value {
                    response.on_hover_text(error);
                }
            })
            .body(|ui| {
                if !metadata.is_empty() {
                    ui.label(
                        RichText::new(&metadata)
                            .size(10.5)
                            .color(theme::muted_text(ui)),
                    );
                }
                if writable {
                    render_register_write(ui, register, runtime, actions);
                }
                if register.fields.is_empty() {
                    ui.label(
                        RichText::new(tr!("无字段定义", "No fields defined"))
                            .size(10.5)
                            .color(theme::muted_text(ui)),
                    );
                } else {
                    egui::Grid::new((generation, "fields_grid", peripheral_index, register_index))
                        .num_columns(4)
                        .spacing([8.0, 2.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for field in &register.fields {
                                render_field_row(ui, field, live_value);
                            }
                        });
                }
            });
    if let Some(description) = &register.description {
        header_response.response.on_hover_text(description);
    }
    toggled
}

fn render_register_write(
    ui: &mut Ui,
    register: &SvdRegister,
    runtime: &mut RegisterRuntime,
    actions: &mut Vec<PluginAction>,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr!("写入:", "Write:")).size(11.0));
        let response = ui.add(
            egui::TextEdit::singleline(&mut runtime.write_text)
                .hint_text(tr!("0x... 或十进制", "0x... or decimal"))
                .font(egui::TextStyle::Monospace)
                .desired_width(124.0),
        );
        let submit = ui.small_button(tr!("写入", "Write")).clicked()
            || (response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)));
        if !submit {
            return;
        }
        let width = match register_width(register.size_bits) {
            Ok(width) => width,
            Err(error) => {
                actions.push(PluginAction::Toast {
                    level: ToastLevel::Error,
                    message: error,
                });
                return;
            }
        };
        match parse_register_value(&runtime.write_text, width) {
            Ok(value) => actions.push(PluginAction::WriteRegister {
                request: RegisterWriteRequest {
                    address: register.address,
                    width,
                    value,
                },
            }),
            Err(error) => actions.push(PluginAction::Toast {
                level: ToastLevel::Error,
                message: error,
            }),
        }
    });
}

fn render_field_row(ui: &mut Ui, field: &SvdField, reg_value: Option<u64>) {
    let high = field
        .bit_offset
        .saturating_add(field.bit_width.saturating_sub(1));
    let bits = if field.bit_width == 1 {
        format!("[{}]", field.bit_offset)
    } else {
        format!("[{high}:{}]", field.bit_offset)
    };
    let access = field.access.map(SvdAccess::label).unwrap_or("—");

    ui.label(
        RichText::new(bits)
            .monospace()
            .size(10.5)
            .color(theme::muted_text(ui)),
    );
    let name_resp = ui.label(RichText::new(&field.name).monospace().size(10.5));
    if let Some(description) = &field.description {
        name_resp.on_hover_text(description);
    }
    if let Some(val) =
        reg_value.and_then(|v| extract_field_value(v, field.bit_offset, field.bit_width))
    {
        let display = if field.bit_width == 1 {
            format!("{val}")
        } else {
            format!("0x{val:X}")
        };
        let resp = ui.label(
            RichText::new(display)
                .monospace()
                .size(10.5)
                .color(theme::palette(ui).accent_hover),
        );
        if field.bit_width > 1 {
            resp.on_hover_text(format!("dec: {val}\nbin: 0b{val:b}"));
        }
    } else {
        ui.label(
            RichText::new("—")
                .monospace()
                .size(10.5)
                .color(theme::muted_text(ui)),
        );
    }
    ui.label(
        RichText::new(access)
            .monospace()
            .size(10.0)
            .color(theme::muted_text(ui)),
    );
    ui.end_row();
}

pub(super) fn register_matches(register: &SvdRegister, query: &str) -> bool {
    query.is_empty() || register.name.to_ascii_lowercase().contains(query)
}

pub(super) fn peripheral_matches(peripheral: &SvdPeripheral, query: &str) -> bool {
    query.is_empty()
        || peripheral.name.to_ascii_lowercase().contains(query)
        || peripheral
            .registers
            .iter()
            .any(|register| register_matches(register, query))
}
