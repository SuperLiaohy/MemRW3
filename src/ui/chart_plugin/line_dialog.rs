use super::legend::{MAX_LINE_WIDTH, MIN_LINE_WIDTH, preset_colors};
use crate::dwarf::types::ExtendType;
use crate::tr;
use crate::ui::theme;
use eframe::egui::{self, Color32, RichText, Ui};

pub enum DialogAction {
    Confirm,
    Cancel,
    Delete,
}

#[allow(clippy::too_many_arguments)]
pub fn line_dialog_ui(
    ui: &mut Ui,
    curve_name: &mut String,
    color: &mut Color32,
    line_width: &mut Option<f32>,
    global_line_width: f32,
    buffer_size: &mut usize,
    visible: &mut bool,
    ext_name: &str,
    ext_address: u64,
    ext_type: &ExtendType,
    ext_size: u32,
    running: bool,
    logging_active: bool,
) -> Option<DialogAction> {
    egui::Grid::new("line_dialog_grid")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .min_col_width(68.0)
        .show(ui, |ui| {
            ui.label(tr!("曲线名称:", "Curve name:"));
            ui.add_enabled(!logging_active, egui::TextEdit::singleline(curve_name));
            ui.end_row();

            ui.label(tr!("颜色:", "Color:"));
            color_pick(ui, "dialog_color_grid", color);
            ui.end_row();

            ui.label(tr!("线宽:", "Line width:"));
            ui.vertical(|ui| {
                let mut follow_global = line_width.is_none();
                if ui
                    .checkbox(
                        &mut follow_global,
                        tr!(
                            "跟随全局 ({:.1} px)",
                            "Follow global ({:.1} px)",
                            global_line_width
                        ),
                    )
                    .changed()
                {
                    if follow_global {
                        *line_width = None;
                    } else {
                        *line_width = Some(global_line_width.clamp(MIN_LINE_WIDTH, MAX_LINE_WIDTH));
                    }
                }
                if let Some(width) = line_width.as_mut() {
                    ui.add(
                        egui::Slider::new(width, MIN_LINE_WIDTH..=MAX_LINE_WIDTH)
                            .step_by(0.1)
                            .suffix(" px"),
                    );
                }
            });
            ui.end_row();

            ui.label(tr!("缓冲区:", "Buffer:"));
            ui.add_enabled_ui(!running, |ui| {
                ui.add(
                    egui::Slider::new(buffer_size, 1000..=50000)
                        .step_by(1000.0)
                        .text("pts"),
                );
            });
            ui.end_row();

            ui.label(tr!("可见:", "Visible:"));
            ui.checkbox(visible, "");
            ui.end_row();

            ui.separator();
            ui.label(RichText::new(tr!("变量属性", "Variable properties")).strong());
            ui.end_row();

            ui.label(tr!("名称:", "Name:"));
            ui.label(RichText::new(ext_name).monospace().size(11.5));
            ui.end_row();

            ui.label(tr!("地址:", "Address:"));
            ui.label(
                RichText::new(format!("0x{:X}", ext_address))
                    .monospace()
                    .size(11.5),
            );
            ui.end_row();

            ui.label(tr!("类型:", "Type:"));
            ui.label(ext_type.label());
            ui.end_row();

            ui.label(tr!("大小:", "Size:"));
            ui.label(tr!("{} 字节", "{} bytes", ext_size));
            ui.end_row();
        });
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(4.0);
    let mut result = None;
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!logging_active, |ui| {
            if ui
                .button(RichText::new(tr!("删除", "Delete")).color(theme::danger_text(ui)))
                .clicked()
            {
                result = Some(DialogAction::Delete);
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(tr!("确定", "OK")).clicked() {
                result = Some(DialogAction::Confirm);
            }
            if ui.button(tr!("取消", "Cancel")).clicked() {
                result = Some(DialogAction::Cancel);
            }
        });
    });
    result
}

const COLOR_SWATCH_SIZE: f32 = 20.0;

pub(super) fn color_pick(ui: &mut Ui, id_salt: impl std::hash::Hash, current: &mut Color32) {
    let palette = theme::palette(ui);
    ui.vertical(|ui| {
        ui.color_edit_button_srgba(current);
        let colors = preset_colors();
        egui::Grid::new(id_salt).spacing([5.0, 5.0]).show(ui, |ui| {
            for (i, &c) in colors.iter().enumerate() {
                let selected = *current == c;
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(COLOR_SWATCH_SIZE, COLOR_SWATCH_SIZE),
                    egui::Sense::click(),
                );
                let painter = ui.painter();
                // Always paint each swatch in its true color (never washed out when unselected).
                painter.rect_filled(rect, egui::CornerRadius::same(4), c);
                if selected {
                    // Strictly inside double-ring selection indicator: zero geometry change.
                    painter.rect_stroke(
                        rect,
                        egui::CornerRadius::same(4),
                        egui::Stroke::new(2.0_f32, palette.text),
                        egui::StrokeKind::Inside,
                    );
                    painter.rect_stroke(
                        rect.shrink(2.0),
                        egui::CornerRadius::same(2),
                        egui::Stroke::new(1.5_f32, Color32::WHITE),
                        egui::StrokeKind::Inside,
                    );
                } else {
                    let border_color = if response.hovered() {
                        palette.text.gamma_multiply(0.65)
                    } else {
                        palette.border_strong.gamma_multiply(0.45)
                    };
                    painter.rect_stroke(
                        rect,
                        egui::CornerRadius::same(4),
                        egui::Stroke::new(1.0_f32, border_color),
                        egui::StrokeKind::Inside,
                    );
                }
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    *current = c;
                }
                if (i + 1) % 6 == 0 {
                    ui.end_row();
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use super::color_pick;
    use crate::ui::chart_plugin::legend::preset_colors;

    #[test]
    fn color_pick_keeps_identical_layout_rect_across_different_selections() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        let presets = preset_colors();

        let mut first_rect = egui::Rect::NOTHING;
        let mut second_rect = egui::Rect::NOTHING;
        let mut unselected_rect = egui::Rect::NOTHING;

        let mut c0 = presets[0];
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    first_rect = ui
                        .vertical(|ui| color_pick(ui, "swatch_test_0", &mut c0))
                        .response
                        .rect;
                });
            },
        );

        let mut c1 = presets[1];
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    second_rect = ui
                        .vertical(|ui| color_pick(ui, "swatch_test_1", &mut c1))
                        .response
                        .rect;
                });
            },
        );

        let mut custom = egui::Color32::from_rgb(1, 2, 3);
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    unselected_rect = ui
                        .vertical(|ui| color_pick(ui, "swatch_test_custom", &mut custom))
                        .response
                        .rect;
                });
            },
        );

        assert_eq!(first_rect.size(), second_rect.size());
        assert_eq!(first_rect.size(), unselected_rect.size());
    }
}
