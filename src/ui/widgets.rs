use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Stroke, Ui};

use crate::tr;
use crate::ui::theme;

pub const TOOLBAR_BUTTON_HEIGHT: f32 = 22.0;
pub const HEADER_ROW_HEIGHT: f32 = 26.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneIcon {
    Left,
    Bottom,
    Right,
}

pub fn compact_button(ui: &mut Ui, label: impl Into<String>) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label.into()).size(12.0))
            .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
    )
}

pub fn compact_toggle_button(
    ui: &mut Ui,
    selected: bool,
    label: impl Into<String>,
) -> egui::Response {
    let colors = theme::palette(ui);
    let text_color = if selected {
        colors.accent_hover
    } else {
        colors.text
    };
    let fill = if selected {
        colors.accent_weak
    } else {
        ui.visuals().widgets.inactive.weak_bg_fill
    };
    let stroke = if selected {
        Stroke::new(1.0_f32, colors.accent)
    } else {
        ui.visuals().widgets.inactive.bg_stroke
    };
    ui.add(
        egui::Button::new(RichText::new(label.into()).size(12.0).color(text_color))
            .fill(fill)
            .stroke(stroke)
            .min_size(egui::vec2(0.0, TOOLBAR_BUTTON_HEIGHT)),
    )
}

/// Vector-painted pane toggle button (icon-only or icon + text) so pane layout
/// icons never depend on font glyphs that may render as tofu boxes.
pub fn pane_toggle_button(
    ui: &mut Ui,
    icon: PaneIcon,
    selected: bool,
    label: Option<&str>,
) -> egui::Response {
    let colors = theme::palette(ui);
    let icon_w = 14.0;
    let icon_h = 11.0;
    let pad_x = 6.0;
    let gap = 5.0;

    let galley = label.map(|text| {
        let color = if selected {
            colors.accent_hover
        } else {
            colors.text
        };
        ui.painter()
            .layout_no_wrap(text.to_owned(), egui::FontId::proportional(11.5), color)
    });
    let width = match &galley {
        Some(g) => pad_x * 2.0 + icon_w + gap + g.size().x,
        None => 26.0,
    };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, TOOLBAR_BUTTON_HEIGHT),
        egui::Sense::click(),
    );
    let hovered = response.hovered();
    let fill = if selected {
        colors.accent_weak
    } else if hovered {
        colors.surface_bg
    } else {
        ui.visuals().widgets.inactive.weak_bg_fill
    };
    let stroke = if selected || hovered {
        Stroke::new(1.0_f32, colors.accent)
    } else {
        ui.visuals().widgets.inactive.bg_stroke
    };
    let fg = if selected {
        colors.accent_hover
    } else {
        colors.text
    };

    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );

    let icon_left = if galley.is_some() {
        rect.left() + pad_x
    } else {
        rect.center().x - icon_w * 0.5
    };
    let icon_rect = Rect::from_min_size(
        egui::pos2(icon_left, rect.center().y - icon_h * 0.5),
        egui::vec2(icon_w, icon_h),
    );
    paint_pane_icon(ui.painter(), icon_rect, icon, fg, selected);

    if let Some(galley) = galley {
        let text_pos = egui::pos2(
            icon_rect.right() + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, fg);
    }

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn paint_pane_icon(
    painter: &egui::Painter,
    rect: Rect,
    icon: PaneIcon,
    color: Color32,
    filled: bool,
) {
    let stroke = Stroke::new(1.2_f32, color);
    painter.rect_stroke(
        rect,
        CornerRadius::same(1),
        stroke,
        egui::StrokeKind::Inside,
    );
    let band_fill = if filled {
        color.gamma_multiply(0.45)
    } else {
        Color32::TRANSPARENT
    };
    match icon {
        PaneIcon::Left => {
            let split_x = rect.left() + rect.width() * 0.36;
            if filled {
                painter.rect_filled(
                    Rect::from_min_max(rect.min, egui::pos2(split_x, rect.bottom())),
                    CornerRadius::ZERO,
                    band_fill,
                );
            }
            painter.line_segment(
                [
                    egui::pos2(split_x, rect.top()),
                    egui::pos2(split_x, rect.bottom()),
                ],
                stroke,
            );
        }
        PaneIcon::Right => {
            let split_x = rect.right() - rect.width() * 0.36;
            if filled {
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(split_x, rect.top()), rect.max),
                    CornerRadius::ZERO,
                    band_fill,
                );
            }
            painter.line_segment(
                [
                    egui::pos2(split_x, rect.top()),
                    egui::pos2(split_x, rect.bottom()),
                ],
                stroke,
            );
        }
        PaneIcon::Bottom => {
            let split_y = rect.bottom() - rect.height() * 0.38;
            if filled {
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(rect.left(), split_y), rect.max),
                    CornerRadius::ZERO,
                    band_fill,
                );
            }
            painter.line_segment(
                [
                    egui::pos2(rect.left(), split_y),
                    egui::pos2(rect.right(), split_y),
                ],
                stroke,
            );
        }
    }
}

/// Convert a boolean pin state to the corresponding `egui::WindowLevel`.
pub fn window_level_for(pinned: bool) -> egui::WindowLevel {
    if pinned {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::Normal
    }
}

// All native viewports share one backend. Read the actual display handle at
// startup instead of inferring support from the desktop session name.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn set_pin_supported(ctx: &egui::Context, enabled: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("window-level-supported"), enabled));
}

fn pin_supported(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new("window-level-supported")))
        .unwrap_or(true)
}

/// Immediately update the current viewport's always-on-top window level.
pub fn apply_window_always_on_top(ctx: &egui::Context, pinned: bool) {
    if pin_supported(ctx) {
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(window_level_for(pinned)));
    }
}

/// Vector-painted always-on-top pushpin toggle button (zero font dependency,
/// fixed 26x22 geometry, tilted when unpinned and upright when pinned).
pub fn pin_window_button(ui: &mut Ui, pinned: bool) -> egui::Response {
    let colors = theme::palette(ui);
    if !pin_supported(ui.ctx()) {
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(26.0, TOOLBAR_BUTTON_HEIGHT),
            egui::Sense::hover(),
        );
        paint_pin_icon(
            ui.painter(),
            rect.center(),
            colors.text_muted.gamma_multiply(0.52),
            false,
        );
        return response.on_hover_text(tr!(
            "原生 Wayland 不支持应用内置顶。请使用系统窗口菜单，或启用 XWayland 后重启。",
            "Pinning is unavailable on native Wayland. Use the desktop window menu or enable XWayland and restart."
        ));
    }
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(26.0, TOOLBAR_BUTTON_HEIGHT),
        egui::Sense::click(),
    );
    let hovered = response.hovered();
    let fill = if pinned {
        colors.accent_weak
    } else if hovered {
        colors.surface_bg
    } else {
        ui.visuals().widgets.inactive.weak_bg_fill
    };
    let stroke = if pinned || hovered {
        Stroke::new(1.0_f32, colors.accent)
    } else {
        ui.visuals().widgets.inactive.bg_stroke
    };
    let fg = if pinned {
        colors.accent_hover
    } else if hovered {
        colors.text
    } else {
        colors.text_muted
    };

    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(4),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    paint_pin_icon(painter, rect.center(), fg, pinned);

    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if pinned {
            tr!(
                "取消窗口置顶（当前已置顶）",
                "Unpin window (currently always on top)"
            )
        } else {
            tr!("将此窗口置顶显示", "Keep this window always on top")
        })
}

fn paint_pin_icon(painter: &egui::Painter, center: Pos2, color: Color32, pinned: bool) {
    let line = Stroke::new(1.4_f32, color);
    if pinned {
        // Upright pushpin: top cap, filled waist, collar bar, vertical needle pointing down.
        let top_bar = [
            egui::pos2(center.x - 3.5, center.y - 5.5),
            egui::pos2(center.x + 3.5, center.y - 5.5),
        ];
        painter.line_segment(top_bar, Stroke::new(1.6_f32, color));
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(center.x - 2.6, center.y - 5.0),
                egui::pos2(center.x + 2.6, center.y - 5.0),
                egui::pos2(center.x + 4.0, center.y + 0.8),
                egui::pos2(center.x - 4.0, center.y + 0.8),
            ],
            color,
            Stroke::NONE,
        ));
        painter.line_segment(
            [
                egui::pos2(center.x - 4.8, center.y + 1.0),
                egui::pos2(center.x + 4.8, center.y + 1.0),
            ],
            Stroke::new(1.5_f32, color),
        );
        painter.line_segment(
            [
                egui::pos2(center.x, center.y + 1.2),
                egui::pos2(center.x, center.y + 6.0),
            ],
            line,
        );
    } else {
        // 45-degree angled pushpin (unpinned state): head at top-right, needle toward bottom-left.
        let rot = |dx: f32, dy: f32| -> Pos2 {
            // Rotate clockwise by 45 deg: (x', y') = ((dx - dy)*s, (dx + dy)*s)
            const S: f32 = std::f32::consts::FRAC_1_SQRT_2;
            egui::pos2(center.x + (dx - dy) * S, center.y + (dx + dy) * S)
        };
        painter.line_segment(
            [rot(-3.2, -5.2), rot(3.2, -5.2)],
            Stroke::new(1.5_f32, color),
        );
        painter.line_segment([rot(-2.2, -4.8), rot(-3.2, 0.8)], line);
        painter.line_segment([rot(2.2, -4.8), rot(3.2, 0.8)], line);
        painter.line_segment([rot(-4.6, 1.0), rot(4.6, 1.0)], Stroke::new(1.5_f32, color));
        painter.line_segment([rot(0.0, 1.2), rot(0.0, 6.0)], line);
    }
}

/// Vector-painted tree expander triangle (zero font dependency).
pub fn chevron_button(ui: &mut Ui, expanded: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
    let colors = theme::palette(ui);
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(3), colors.field_bg);
    }
    let color = if response.hovered() {
        colors.text
    } else {
        colors.text_muted
    };
    let c = rect.center();
    let pts = if expanded {
        vec![
            egui::pos2(c.x - 4.0, c.y - 2.0),
            egui::pos2(c.x + 4.0, c.y - 2.0),
            egui::pos2(c.x, c.y + 3.0),
        ]
    } else {
        vec![
            egui::pos2(c.x - 2.0, c.y - 4.0),
            egui::pos2(c.x + 3.0, c.y),
            egui::pos2(c.x - 2.0, c.y + 4.0),
        ]
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Left-aligned, single-line truncated label inside an exact fixed-size box
/// (unlike `ui.add_sized(size, Label)`, which centers its child horizontally).
pub fn left_truncated_label(
    ui: &mut Ui,
    size: egui::Vec2,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    let inner = ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(size);
            ui.set_max_size(size);
            ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
            ui.add(egui::Label::new(text).truncate().selectable(false))
        },
    );
    inner.response.union(inner.inner)
}

/// Zero-reflow selectable list row: allocated geometry is 100% invariant across
/// idle, hovered, and selected states (preventing egui `selectable_label` hover
/// frame padding jumps).
pub fn stable_list_item(
    ui: &mut Ui,
    selected: bool,
    text: &str,
    row_height: f32,
) -> egui::Response {
    let colors = theme::palette(ui);
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let pad_x = 6.0;
    let min_w = ui.available_width();
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        font_id,
        if selected {
            colors.accent_hover
        } else {
            colors.text
        },
    );
    let width = min_w.max(galley.size().x + pad_x * 2.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, row_height), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            colors.accent_weak
        } else if response.hovered() {
            colors.border.gamma_multiply(0.35)
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(3), fill);
        }
        let text_rect = rect.shrink2(egui::vec2(pad_x, 0.0));
        let text_pos = egui::pos2(text_rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter()
            .with_clip_rect(text_rect.intersect(ui.clip_rect()))
            .galley(text_pos, galley, colors.text);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Fixed-width zero-reflow selectable row (for virtualized `ScrollArea::show_rows`
/// lists where every row must strictly occupy `available_width` with truncation).
pub fn stable_list_row_truncated(
    ui: &mut Ui,
    selected: bool,
    text: &str,
    row_height: f32,
) -> egui::Response {
    let colors = theme::palette(ui);
    let width = ui.available_width().max(1.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, row_height), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            colors.accent_weak
        } else if response.hovered() {
            colors.border.gamma_multiply(0.35)
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(3), fill);
        }
        let pad_x = 6.0;
        let text_rect = rect.shrink2(egui::vec2(pad_x, 0.0));
        let text_color = if selected {
            colors.accent_hover
        } else {
            colors.text
        };
        let mut job = egui::text::LayoutJob::single_section(
            text.to_owned(),
            egui::TextFormat::simple(egui::TextStyle::Button.resolve(ui.style()), text_color),
        );
        job.wrap = egui::text::TextWrapping {
            max_width: text_rect.width().max(0.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = ui.painter().layout_job(job);
        let text_pos = egui::pos2(text_rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter()
            .with_clip_rect(text_rect.intersect(ui.clip_rect()))
            .galley(text_pos, galley, text_color);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Zero-reflow replacement for `ui.selectable_value` inside ComboBoxes & lists.
pub fn stable_selectable_value<T: PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    selected_value: T,
    text: &str,
) -> egui::Response {
    let selected = *current == selected_value;
    let row_height = (ui.text_style_height(&egui::TextStyle::Button) + 6.0).max(20.0);
    let response = stable_list_item(ui, selected, text, row_height);
    if response.clicked() {
        *current = selected_value;
    }
    response
}

/// Zero-reflow replacement for `ui.selectable_label` inside ComboBoxes & lists.
pub fn stable_selectable_label(ui: &mut Ui, selected: bool, text: &str) -> egui::Response {
    let row_height = (ui.text_style_height(&egui::TextStyle::Button) + 6.0).max(20.0);
    stable_list_item(ui, selected, text, row_height)
}

/// Track relative pointer drag from the initial grab position so splitters
/// remain 1:1 locked to the cursor even after hitting min/max clamp limits.
pub fn relative_drag_value(
    ui: &Ui,
    id: egui::Id,
    response: &egui::Response,
    axis_pos: impl Fn(Pos2) -> f32,
    current_value: f32,
    scale: f32,
) -> Option<f32> {
    let state_id = id.with("rel_drag_origin");
    if response.dragged() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let pos = axis_pos(pointer);
            let (origin, initial) =
                ui.data_mut(|data| *data.get_temp_mut_or(state_id, (pos, current_value)));
            return Some(initial + (pos - origin) * scale);
        }
    } else {
        ui.data_mut(|data| {
            data.remove_temp::<(f32, f32)>(state_id);
        });
    }
    None
}

/// Pure helper for testing & applying relative drag math.
#[cfg(test)]
pub fn compute_relative_drag(
    origin: f32,
    initial: f32,
    pointer: f32,
    scale: f32,
    min: f32,
    max: f32,
) -> f32 {
    (initial + (pointer - origin) * scale).clamp(min, max)
}

/// Draw a compact joined segmented control with fixed per-segment widths so
/// adjacent options stay flush without jitter when selection changes.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    items: &[(T, &str, f32)],
) -> bool {
    let mut changed = false;
    let colors = theme::palette(ui);
    let count = items.len();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (idx, &(value, label, width)) in items.iter().enumerate() {
            let selected = *current == value;
            let corner_radius = match (idx == 0, idx + 1 == count) {
                (true, true) => CornerRadius::same(4),
                (true, false) => CornerRadius {
                    nw: 4,
                    sw: 4,
                    ne: 0,
                    se: 0,
                },
                (false, true) => CornerRadius {
                    nw: 0,
                    sw: 0,
                    ne: 4,
                    se: 4,
                },
                (false, false) => CornerRadius::ZERO,
            };
            let fill = if selected {
                colors.accent_weak
            } else {
                ui.visuals().widgets.inactive.weak_bg_fill
            };
            let text_color = if selected {
                colors.accent_hover
            } else {
                colors.text
            };
            let stroke = if selected {
                Stroke::new(1.0_f32, colors.accent)
            } else {
                ui.visuals().widgets.inactive.bg_stroke
            };
            let response = ui.add_sized(
                [width, TOOLBAR_BUTTON_HEIGHT],
                egui::Button::new(RichText::new(label).size(11.5).color(text_color))
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(corner_radius),
            );
            if response.clicked() && !selected {
                *current = value;
                changed = true;
            }
        }
    });
    changed
}

/// Compact rounded badge/pill for inline status indicators.
pub fn status_pill(ui: &mut Ui, text: impl Into<String>, color: Color32) -> egui::Response {
    let bg = color.gamma_multiply(if ui.visuals().dark_mode { 0.22 } else { 0.14 });
    let border = color.gamma_multiply(0.55);
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text.into()).size(11.0).color(color))
        })
        .response
}

/// Subtle thin vertical divider for compact toolbars.
pub fn toolbar_divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(7.0, 16.0), egui::Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
        Stroke::new(1.0_f32, theme::palette(ui).border),
    );
}

/// Toggle pill button that opens a click-outside-to-close popup panel underneath.
pub fn popup_pill_button(
    ui: &mut Ui,
    popup_id: egui::Id,
    label: impl Into<String>,
    highlighted: bool,
    tooltip: &str,
    add_contents: impl FnOnce(&mut Ui),
) -> egui::Response {
    let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let response = compact_toggle_button(ui, highlighted || is_open, label).on_hover_text(tooltip);
    egui::Popup::from_toggle_button_response(&response)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(add_contents);
    response
}

/// Unified modal dismissal check: Escape key or clicking the modal backdrop.
pub fn modal_dismissed(ctx: &egui::Context, backdrop_response: &egui::Response) -> bool {
    backdrop_response.clicked() || ctx.input(|input| input.key_pressed(egui::Key::Escape))
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use super::{
        TOOLBAR_BUTTON_HEIGHT, compute_relative_drag, left_truncated_label, pin_window_button,
        stable_list_item, stable_list_row_truncated, window_level_for,
    };

    #[test]
    fn left_truncated_label_enforces_exact_cell_size_for_short_and_long_text() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 200.0));
        let mut short_rect = egui::Rect::NOTHING;
        let mut long_rect = egui::Rect::NOTHING;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        short_rect = left_truncated_label(ui, egui::vec2(120.0, 22.0), "a").rect;
                        long_rect = left_truncated_label(
                            ui,
                            egui::vec2(120.0, 22.0),
                            "a_very_long_variable_name_that_must_truncate_cleanly_inside_120px",
                        )
                        .rect;
                    });
                });
            },
        );
        assert_eq!(short_rect.size(), egui::vec2(120.0, 22.0));
        assert_eq!(long_rect.size(), egui::vec2(120.0, 22.0));
    }

    #[test]
    fn stable_list_row_keeps_exact_geometry_across_idle_hover_and_selected() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        let mut idle_row = egui::Rect::NOTHING;
        let mut idle_item = egui::Rect::NOTHING;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    idle_row = stable_list_row_truncated(ui, false, "STM32H723VG", 22.0).rect;
                    idle_item = stable_list_item(ui, false, "SWD", 22.0).rect;
                });
            },
        );

        let mut hovered_row = egui::Rect::NOTHING;
        let mut hovered_item = egui::Rect::NOTHING;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(idle_row.center())],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    hovered_row = stable_list_row_truncated(ui, false, "STM32H723VG", 22.0).rect;
                    hovered_item = stable_list_item(ui, false, "SWD", 22.0).rect;
                });
            },
        );

        let mut hovered_item_direct = egui::Rect::NOTHING;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(idle_item.center())],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let _ = stable_list_row_truncated(ui, false, "STM32H723VG", 22.0);
                    hovered_item_direct = stable_list_item(ui, false, "SWD", 22.0).rect;
                });
            },
        );

        let mut selected_row = egui::Rect::NOTHING;
        let mut selected_item = egui::Rect::NOTHING;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    selected_row = stable_list_row_truncated(ui, true, "STM32H723VG", 22.0).rect;
                    selected_item = stable_list_item(ui, true, "SWD", 22.0).rect;
                });
            },
        );

        assert_eq!(idle_row, hovered_row);
        assert_eq!(idle_row, selected_row);
        assert_eq!(idle_item, hovered_item);
        assert_eq!(idle_item, hovered_item_direct);
        assert_eq!(idle_item, selected_item);
    }

    #[test]
    fn relative_drag_stays_clamped_until_pointer_returns_to_limit() {
        // Initial width 200 grabbed at pointer x = 200, clamped to [160, 360].
        // Overshooting to x = 460 clamps at 360.
        assert_eq!(
            compute_relative_drag(200.0, 200.0, 460.0, 1.0, 160.0, 360.0),
            360.0
        );
        // Moving back slightly to x = 400 stays clamped at 360 (does NOT prematurely shrink).
        assert_eq!(
            compute_relative_drag(200.0, 200.0, 400.0, 1.0, 160.0, 360.0),
            360.0
        );
        // Moving back past the limit x = 350 resumes moving 1:1 with the cursor.
        assert_eq!(
            compute_relative_drag(200.0, 200.0, 350.0, 1.0, 160.0, 360.0),
            350.0
        );
    }

    #[test]
    fn unsupported_backends_do_not_offer_an_inert_toggle() {
        egui::__run_test_ui(|ui| {
            super::set_pin_supported(ui.ctx(), false);
            let disabled = pin_window_button(ui, false);
            assert!(!disabled.sense.senses_click());
            super::set_pin_supported(ui.ctx(), true);
            let active = pin_window_button(ui, false);
            assert!(active.sense.senses_click());
            assert_eq!(active.rect.size(), disabled.rect.size());
        });
    }

    #[test]
    fn pin_window_button_keeps_fixed_size_and_maps_window_level() {
        assert_eq!(window_level_for(false), egui::WindowLevel::Normal);
        assert_eq!(window_level_for(true), egui::WindowLevel::AlwaysOnTop);
        egui::__run_test_ui(|ui| {
            let unpinned = pin_window_button(ui, false).rect.size();
            let pinned = pin_window_button(ui, true).rect.size();
            assert_eq!(unpinned, egui::vec2(26.0, TOOLBAR_BUTTON_HEIGHT));
            assert_eq!(pinned, unpinned);
        });
    }
}
