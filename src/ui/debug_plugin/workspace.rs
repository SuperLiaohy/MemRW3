use eframe::egui::{self, Rect, Ui};
use serde::{Deserialize, Serialize};

use crate::ui::theme;
use crate::ui::widgets::relative_drag_value;

const SPLITTER_SIZE: f32 = 5.0;
const NAVIGATOR_MIN_WIDTH: f32 = 160.0;
const INSPECTOR_MIN_WIDTH: f32 = 190.0;
const EDITOR_MIN_WIDTH: f32 = 260.0;
const EDITOR_MIN_HEIGHT: f32 = 150.0;
const CALL_STACK_MIN_HEIGHT: f32 = 72.0;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct WorkspaceLayoutState {
    pub navigator_width: f32,
    pub inspector_width: f32,
    pub call_stack_height: f32,
    pub bottom_split_ratio: f32,
    pub code_split_ratio: f32,
    #[serde(default = "default_true")]
    pub show_navigator: bool,
    #[serde(default = "default_true")]
    pub show_inspector: bool,
    #[serde(default = "default_true")]
    pub show_bottom: bool,
}

impl Default for WorkspaceLayoutState {
    fn default() -> Self {
        Self {
            navigator_width: 230.0,
            inspector_width: 280.0,
            call_stack_height: 140.0,
            bottom_split_ratio: 0.55,
            code_split_ratio: 0.5,
            show_navigator: true,
            show_inspector: true,
            show_bottom: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct WorkspaceRects {
    pub navigator: Rect,
    pub editor: Rect,
    pub inspector: Rect,
    pub bottom_left: Rect,
    pub bottom_right: Rect,
    navigator_splitter: Rect,
    inspector_splitter: Rect,
    call_stack_splitter: Rect,
    bottom_splitter: Rect,
}

fn empty_rect_at(pos: egui::Pos2) -> Rect {
    Rect::from_min_size(pos, egui::Vec2::ZERO)
}

impl WorkspaceLayoutState {
    /// Compute clamped render rectangles without mutating the user's persisted pane preferences.
    /// Guarantees every returned `Rect` stays inside `bounds` with non-negative width & height.
    pub fn layout(&self, bounds: Rect) -> WorkspaceRects {
        let total_w = bounds.width().max(0.0);
        let total_h = bounds.height().max(0.0);

        let nav_split_w = if self.show_navigator {
            SPLITTER_SIZE.min(total_w * 0.5)
        } else {
            0.0
        };
        let insp_split_w = if self.show_inspector {
            SPLITTER_SIZE.min(total_w * 0.5)
        } else {
            0.0
        };
        let splitter_h = if self.show_bottom {
            SPLITTER_SIZE.min(total_h)
        } else {
            0.0
        };

        let column_width = (total_w - nav_split_w - insp_split_w).max(0.0);
        let nav_min = if self.show_navigator {
            NAVIGATOR_MIN_WIDTH
        } else {
            0.0
        };
        let insp_min = if self.show_inspector {
            INSPECTOR_MIN_WIDTH
        } else {
            0.0
        };
        let minimum_width = nav_min + EDITOR_MIN_WIDTH + insp_min;

        let (navigator_width, inspector_width) = match (self.show_navigator, self.show_inspector) {
            (false, false) => (0.0, 0.0),
            (true, false) => {
                if column_width >= minimum_width {
                    let navigator_max = (column_width - EDITOR_MIN_WIDTH).max(NAVIGATOR_MIN_WIDTH);
                    (
                        self.navigator_width
                            .clamp(NAVIGATOR_MIN_WIDTH, navigator_max.min(360.0)),
                        0.0,
                    )
                } else {
                    (column_width * 0.30, 0.0)
                }
            }
            (false, true) => {
                if column_width >= minimum_width {
                    let inspector_max = (column_width - EDITOR_MIN_WIDTH).max(INSPECTOR_MIN_WIDTH);
                    (
                        0.0,
                        self.inspector_width
                            .clamp(INSPECTOR_MIN_WIDTH, inspector_max.min(420.0)),
                    )
                } else {
                    (0.0, column_width * 0.34)
                }
            }
            (true, true) => {
                if column_width >= minimum_width {
                    let navigator_max = (column_width - EDITOR_MIN_WIDTH - INSPECTOR_MIN_WIDTH)
                        .max(NAVIGATOR_MIN_WIDTH);
                    let navigator = self
                        .navigator_width
                        .clamp(NAVIGATOR_MIN_WIDTH, navigator_max.min(360.0));
                    let inspector_max =
                        (column_width - navigator - EDITOR_MIN_WIDTH).max(INSPECTOR_MIN_WIDTH);
                    let inspector = self
                        .inspector_width
                        .clamp(INSPECTOR_MIN_WIDTH, inspector_max.min(420.0));
                    (navigator, inspector)
                } else {
                    (column_width * 0.24, column_width * 0.28)
                }
            }
        };

        let row_height = (total_h - splitter_h).max(0.0);
        let call_stack_height = if !self.show_bottom {
            0.0
        } else if row_height >= EDITOR_MIN_HEIGHT + CALL_STACK_MIN_HEIGHT {
            self.call_stack_height.clamp(
                CALL_STACK_MIN_HEIGHT,
                (row_height - EDITOR_MIN_HEIGHT).min(260.0),
            )
        } else {
            row_height * 0.28
        };

        let main_bottom =
            (bounds.bottom() - call_stack_height - splitter_h).clamp(bounds.top(), bounds.bottom());
        let bottom_top = (main_bottom + splitter_h).min(bounds.bottom());

        let navigator_right =
            (bounds.left() + navigator_width).clamp(bounds.left(), bounds.right());
        let nav_split_right = (navigator_right + nav_split_w).min(bounds.right());
        let inspector_left =
            (bounds.right() - inspector_width).clamp(nav_split_right, bounds.right());
        let insp_split_left = (inspector_left - insp_split_w).max(nav_split_right);

        let (bottom_left, bottom_splitter, bottom_right) = if self.show_bottom {
            let bottom_splitter_w = SPLITTER_SIZE.min(total_w);
            let bottom_ratio = self.bottom_split_ratio.clamp(0.25, 0.75);
            let bottom_content_width = (total_w - bottom_splitter_w).max(0.0);
            let bottom_split_x = (bounds.left() + bottom_content_width * bottom_ratio)
                .clamp(bounds.left(), bounds.right());
            let bottom_split_right = (bottom_split_x + bottom_splitter_w).min(bounds.right());
            (
                Rect::from_min_max(
                    egui::pos2(bounds.left(), bottom_top),
                    egui::pos2(bottom_split_x, bounds.bottom()),
                ),
                Rect::from_min_max(
                    egui::pos2(bottom_split_x, bottom_top),
                    egui::pos2(bottom_split_right, bounds.bottom()),
                ),
                Rect::from_min_max(egui::pos2(bottom_split_right, bottom_top), bounds.max),
            )
        } else {
            let bottom_anchor = egui::pos2(bounds.left(), bounds.bottom());
            (
                empty_rect_at(bottom_anchor),
                empty_rect_at(bottom_anchor),
                empty_rect_at(bottom_anchor),
            )
        };

        WorkspaceRects {
            navigator: if self.show_navigator {
                Rect::from_min_max(bounds.min, egui::pos2(navigator_right, main_bottom))
            } else {
                empty_rect_at(bounds.min)
            },
            navigator_splitter: if self.show_navigator {
                Rect::from_min_max(
                    egui::pos2(navigator_right, bounds.top()),
                    egui::pos2(nav_split_right, main_bottom),
                )
            } else {
                empty_rect_at(bounds.min)
            },
            editor: Rect::from_min_max(
                egui::pos2(nav_split_right, bounds.top()),
                egui::pos2(insp_split_left, main_bottom),
            ),
            inspector_splitter: if self.show_inspector {
                Rect::from_min_max(
                    egui::pos2(insp_split_left, bounds.top()),
                    egui::pos2(inspector_left, main_bottom),
                )
            } else {
                empty_rect_at(egui::pos2(bounds.right(), bounds.top()))
            },
            inspector: if self.show_inspector {
                Rect::from_min_max(
                    egui::pos2(inspector_left, bounds.top()),
                    egui::pos2(bounds.right(), main_bottom),
                )
            } else {
                empty_rect_at(egui::pos2(bounds.right(), bounds.top()))
            },
            call_stack_splitter: if self.show_bottom {
                Rect::from_min_max(
                    egui::pos2(bounds.left(), main_bottom),
                    egui::pos2(bounds.right(), bottom_top),
                )
            } else {
                empty_rect_at(egui::pos2(bounds.left(), bounds.bottom()))
            },
            bottom_left,
            bottom_splitter,
            bottom_right,
        }
    }

    pub fn show_splitters(
        &mut self,
        ui: &mut Ui,
        viewport_id: egui::ViewportId,
        rects: WorkspaceRects,
    ) {
        let colors = theme::palette(ui);

        if self.show_navigator && rects.navigator_splitter.width() > 0.0 {
            let id = ui.id().with(("debug_navigator_splitter", viewport_id));
            let navigator = ui
                .interact(
                    rects.navigator_splitter.expand2(egui::vec2(2.0, 0.0)),
                    id,
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            let max_w = (rects.navigator.width() + rects.editor.width() - EDITOR_MIN_WIDTH)
                .clamp(NAVIGATOR_MIN_WIDTH, 360.0);
            if let Some(target_w) = relative_drag_value(
                ui,
                id,
                &navigator,
                |pos| pos.x,
                rects.navigator.width(),
                1.0,
            ) {
                self.navigator_width = target_w.clamp(NAVIGATOR_MIN_WIDTH, max_w);
            }
            paint_splitter(ui, &navigator, rects.navigator_splitter, true, colors);
        }

        if self.show_inspector && rects.inspector_splitter.width() > 0.0 {
            let id = ui.id().with(("debug_inspector_splitter", viewport_id));
            let inspector = ui
                .interact(
                    rects.inspector_splitter.expand2(egui::vec2(2.0, 0.0)),
                    id,
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            let max_w = (rects.inspector.width() + rects.editor.width() - EDITOR_MIN_WIDTH)
                .clamp(INSPECTOR_MIN_WIDTH, 420.0);
            if let Some(target_w) = relative_drag_value(
                ui,
                id,
                &inspector,
                |pos| pos.x,
                rects.inspector.width(),
                -1.0,
            ) {
                self.inspector_width = target_w.clamp(INSPECTOR_MIN_WIDTH, max_w);
            }
            paint_splitter(ui, &inspector, rects.inspector_splitter, true, colors);
        }

        if self.show_bottom && rects.call_stack_splitter.height() > 0.0 {
            let id = ui.id().with(("debug_call_stack_splitter", viewport_id));
            let call_stack = ui
                .interact(
                    rects.call_stack_splitter.expand2(egui::vec2(0.0, 2.0)),
                    id,
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeVertical);
            let max_h = (rects.bottom_left.height() + rects.editor.height() - EDITOR_MIN_HEIGHT)
                .clamp(CALL_STACK_MIN_HEIGHT, 260.0);
            if let Some(target_h) = relative_drag_value(
                ui,
                id,
                &call_stack,
                |pos| pos.y,
                rects.bottom_left.height(),
                -1.0,
            ) {
                self.call_stack_height = target_h.clamp(CALL_STACK_MIN_HEIGHT, max_h);
            }
            paint_splitter(ui, &call_stack, rects.call_stack_splitter, false, colors);
        }

        if self.show_bottom && rects.bottom_splitter.width() > 0.0 {
            let id = ui.id().with(("debug_bottom_splitter", viewport_id));
            let bottom = ui
                .interact(
                    rects.bottom_splitter.expand2(egui::vec2(2.0, 0.0)),
                    id,
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            let total_width = rects.bottom_right.right() - rects.bottom_left.left() - SPLITTER_SIZE;
            if total_width > 1.0 {
                let effective_ratio = (rects.bottom_left.width() / total_width).clamp(0.25, 0.75);
                if let Some(target_ratio) = relative_drag_value(
                    ui,
                    id,
                    &bottom,
                    |pos| pos.x,
                    effective_ratio,
                    1.0 / total_width,
                ) {
                    self.bottom_split_ratio = target_ratio.clamp(0.25, 0.75);
                }
            }
            paint_splitter(ui, &bottom, rects.bottom_splitter, true, colors);
        }
    }
}

fn paint_splitter(
    ui: &Ui,
    response: &egui::Response,
    rect: Rect,
    vertical: bool,
    colors: theme::Palette,
) {
    let active = response.dragged() || response.hovered();
    let color = if active { colors.accent } else { colors.border };
    let width = if active { 2.0_f32 } else { 1.0_f32 };
    if vertical {
        let x = rect.center().x;
        ui.painter().line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(width, color),
        );
    } else {
        let y = rect.center().y;
        ui.painter().line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(width, color),
        );
    }
}

pub(super) fn show_pane(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    rect: Rect,
    add_contents: impl FnOnce(&mut Ui),
) {
    if rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }
    let colors = theme::palette(ui);
    let mut pane_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    pane_ui.set_clip_rect(rect);
    egui::Frame::NONE
        .fill(colors.surface_bg)
        .stroke(egui::Stroke::new(1.0_f32, colors.border))
        .corner_radius(egui::CornerRadius::same(3))
        .inner_margin(egui::Margin::same(5))
        .show(&mut pane_ui, |ui| {
            let inner = (rect.size() - egui::vec2(10.0, 10.0)).max(egui::Vec2::ZERO);
            ui.set_min_size(inner);
            ui.set_max_size(inner);
            add_contents(ui);
        });
}

#[cfg(test)]
mod tests {
    use super::{SPLITTER_SIZE, WorkspaceLayoutState};
    use eframe::egui::{Rect, pos2};

    fn assert_rect_is_inside(inner: Rect, outer: Rect) {
        assert!(inner.left() >= outer.left() - 0.01);
        assert!(inner.right() <= outer.right() + 0.01);
        assert!(inner.top() >= outer.top() - 0.01);
        assert!(inner.bottom() <= outer.bottom() + 0.01);
        assert!(inner.width() >= 0.0);
        assert!(inner.height() >= 0.0);
    }

    #[test]
    fn layout_stays_inside_normal_small_and_degenerate_workspaces() {
        for size in [
            (1100.0, 620.0),
            (760.0, 350.0),
            (320.0, 180.0),
            (8.0, 4.0),
            (0.0, 0.0),
        ] {
            let bounds = Rect::from_min_max(pos2(10.0, 20.0), pos2(10.0 + size.0, 20.0 + size.1));
            let rects = WorkspaceLayoutState::default().layout(bounds);
            for rect in [
                rects.navigator,
                rects.editor,
                rects.inspector,
                rects.bottom_left,
                rects.bottom_right,
                rects.navigator_splitter,
                rects.inspector_splitter,
                rects.call_stack_splitter,
                rects.bottom_splitter,
            ] {
                assert_rect_is_inside(rect, bounds);
            }
            if size.1 >= SPLITTER_SIZE {
                assert!(
                    (rects.bottom_left.top() - rects.editor.bottom() - SPLITTER_SIZE).abs() < 0.01
                );
            }
        }
    }

    #[test]
    fn narrow_window_clamping_preserves_user_saved_pane_sizes() {
        let layout = WorkspaceLayoutState {
            navigator_width: 310.0,
            inspector_width: 340.0,
            call_stack_height: 210.0,
            bottom_split_ratio: 0.65,
            code_split_ratio: 0.6,
            ..Default::default()
        };
        let tiny_bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 120.0));
        let tiny_rects = layout.layout(tiny_bounds);
        assert_rect_is_inside(tiny_rects.editor, tiny_bounds);

        // Persisted preferences are unchanged when restored to a normal window.
        assert_eq!(layout.navigator_width, 310.0);
        assert_eq!(layout.inspector_width, 340.0);
        assert_eq!(layout.call_stack_height, 210.0);
        assert_eq!(layout.bottom_split_ratio, 0.65);

        let wide_bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 720.0));
        let wide_rects = layout.layout(wide_bounds);
        assert!((wide_rects.navigator.width() - 310.0).abs() < 0.01);
        assert!((wide_rects.inspector.width() - 340.0).abs() < 0.01);
    }

    #[test]
    fn stale_oversized_pane_preferences_are_clamped() {
        let bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(800.0, 420.0));
        let layout = WorkspaceLayoutState {
            navigator_width: 10_000.0,
            inspector_width: 10_000.0,
            call_stack_height: 10_000.0,
            bottom_split_ratio: 10_000.0,
            code_split_ratio: 10_000.0,
            ..Default::default()
        };
        let rects = layout.layout(bounds);
        assert!(rects.editor.width() >= 260.0);
        assert!(rects.editor.height() >= 150.0);
        assert!(rects.bottom_left.height() <= 260.0);
        assert!(rects.bottom_left.width() >= 0.0);
        assert!(rects.bottom_right.width() >= 0.0);
    }

    #[test]
    fn collapsing_side_and_bottom_panes_expands_editor_to_fill_workspace() {
        let bounds = Rect::from_min_max(pos2(10.0, 20.0), pos2(1010.0, 620.0));
        let layout = WorkspaceLayoutState {
            show_navigator: false,
            show_inspector: false,
            show_bottom: false,
            ..Default::default()
        };
        let rects = layout.layout(bounds);
        assert_eq!(rects.editor, bounds);
        assert_eq!(rects.navigator.width(), 0.0);
        assert_eq!(rects.inspector.width(), 0.0);
        assert_eq!(rects.bottom_left.height(), 0.0);
        assert_eq!(rects.bottom_right.height(), 0.0);
    }
}
