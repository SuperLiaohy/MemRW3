use super::*;

use super::super::svd::{SvdAccess, SvdField, SvdPeripheral, SvdRegister};
use crate::model::RegisterWriteRequest;
use crate::ui::plugin::ToastLevel;
use crate::ui::theme;
use eframe::egui::{self, RichText, Ui};

pub(crate) fn render_svd_panel(ui: &mut Ui, state: &mut SvdPanelState) -> Vec<PluginAction> {
    let mut actions = Vec::new();
    if state.task.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }

    ui.horizontal(|ui| {
        ui.heading(RichText::new(tr!("SVD 寄存器", "SVD Registers")).size(15.0));
        ui.label(
            RichText::new(tr!(
                "已勾选 {}",
                "{} selected",
                state.selected_register_count()
            ))
            .size(12.0)
            .color(theme::palette(ui).accent_hover),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(
                    state.task.is_none(),
                    egui::Button::new(tr!("加载 SVD", "Load SVD")),
                )
                .clicked()
                && let Some(path) = crate::ui::file_dialog()
                    .add_filter("CMSIS-SVD", &["svd", "xml"])
                    .pick_file()
            {
                state.load_path(path);
                ui.ctx().request_repaint();
            }
            if ui
                .add_enabled(
                    state.tree.is_some(),
                    egui::Button::new(tr!("全部折叠", "Collapse All")),
                )
                .clicked()
            {
                state.collapse_all();
            }
        });
    });

    if let Some(path) = state.path() {
        ui.label(
            RichText::new(path.display().to_string())
                .size(10.0)
                .color(theme::muted_text(ui)),
        );
    }
    let search_response = ui.add(
        egui::TextEdit::singleline(&mut state.search_input)
            .hint_text(tr!(
                "输入顶层外设名称，按 Enter 搜索...",
                "Enter a top-level peripheral name, then press Enter to search..."
            ))
            .desired_width(f32::INFINITY),
    );
    if search_response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
        state.commit_search();
    }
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
                ui.add_space(35.0);
                ui.label(
                    RichText::new(tr!(
                        "加载 SVD 文件以浏览外设寄存器",
                        "Load an SVD file to browse peripheral registers"
                    ))
                    .color(theme::muted_text(ui)),
                );
            });
        }
        return actions;
    };

    ui.label(
        RichText::new(tr!(
            "{} · {} 个外设",
            "{} · {} peripherals",
            tree.device_name,
            tree.peripherals.len()
        ))
        .size(11.0)
        .color(theme::muted_text(ui)),
    );
    let query = state.active_search.as_str();
    let view_generation = (state.generation, state.collapse_generation);
    let registers = &mut state.registers;
    let mut active_changed = false;
    egui::ScrollArea::vertical()
        .id_salt(("svd_scroll", state.generation))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (peripheral_index, peripheral) in tree.peripherals.iter().enumerate() {
                if !peripheral_matches(peripheral, query) {
                    continue;
                }
                let label = format!("{}  @ 0x{:08X}", peripheral.name, peripheral.base_address);
                let response = egui::CollapsingHeader::new(label)
                    .id_salt((view_generation, "peripheral", peripheral_index))
                    .default_open(false)
                    .show(ui, |ui| {
                        let Some(peripheral_runtimes) = registers.get_mut(peripheral_index) else {
                            return;
                        };
                        for (register_index, (register, runtime)) in peripheral
                            .registers
                            .iter()
                            .zip(peripheral_runtimes.iter_mut())
                            .enumerate()
                        {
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
                ui.label(
                    RichText::new(format!("{}  0x{:08X}", register.name, register.address))
                        .monospace()
                        .size(11.0),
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
                let response = ui.label(RichText::new(value).monospace().size(11.0));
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
                }
                for field in &register.fields {
                    render_field(ui, field);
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
        ui.label(tr!("写入:", "Write:"));
        let response = ui.add(
            egui::TextEdit::singleline(&mut runtime.write_text)
                .hint_text(tr!("0x... 或十进制", "0x... or decimal"))
                .desired_width(130.0),
        );
        let submit = ui.button(tr!("写入", "Write")).clicked()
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

fn render_field(ui: &mut Ui, field: &SvdField) {
    let high = field
        .bit_offset
        .saturating_add(field.bit_width.saturating_sub(1));
    let bits = if field.bit_width == 1 {
        format!("[{}]", field.bit_offset)
    } else {
        format!("[{high}:{}]", field.bit_offset)
    };
    let access = field.access.map(SvdAccess::label).unwrap_or("inherited");
    let response = ui.label(
        RichText::new(format!("  {bits:<9} {:<24} {access}", field.name))
            .monospace()
            .size(10.5),
    );
    if let Some(description) = &field.description {
        response.on_hover_text(description);
    }
}

pub(super) fn peripheral_matches(peripheral: &SvdPeripheral, query: &str) -> bool {
    query.is_empty() || peripheral.name.to_ascii_lowercase().contains(query)
}
