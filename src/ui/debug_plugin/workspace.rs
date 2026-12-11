use eframe::egui::{self, Rect, Ui};
use serde::{Deserialize, Serialize};

const SPLITTER_SIZE: f32 = 5.0;
const NAVIGATOR_MIN_WIDTH: f32 = 160.0;
const INSPECTOR_MIN_WIDTH: f32 = 190.0;
const EDITOR_MIN_WIDTH: f32 = 260.0;
const EDITOR_MIN_HEIGHT: f32 = 150.0;
const CALL_STACK_MIN_HEIGHT: f32 = 72.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct WorkspaceLayoutState {
    pub navigator_width: f32,
    pub inspector_width: f32,
    pub call_stack_height: f32,
    pub bottom_split_ratio: f32,
    pub code_split_ratio: f32,
}

impl Default for WorkspaceLayoutState {
    fn default() -> Self {
        Self {
            navigator_width: 230.0,
            inspector_width: 280.0,
            call_stack_height: 140.0,
            bottom_split_ratio: 0.55,
            code_split_ratio: 0.5,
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

impl WorkspaceLayoutState {
    /// Compute clamped render rectangles without mutating the user's persisted pane preferences.
    /// Guarantees every returned `Rect` stays inside `bounds` with non-negative width & height.
    pub fn layout(&self, bounds: Rect) -> WorkspaceRects {
        let total_w = bounds.width().max(0.0);
        let total_h = bounds.height().max(0.0);
        let splitter_w = SPLITTER_SIZE.min(total_w * 0.5);
        let splitter_h = SPLITTER_SIZE.min(total_h);

        let column_width = (total_w - splitter_w * 2.0).max(0.0);
        let minimum_width = NAVIGATOR_MIN_WIDTH + EDITOR_MIN_WIDTH + INSPECTOR_MIN_WIDTH;

        let (navigator_width, inspector_width) = if column_width >= minimum_width {
            let navigator_max =
                (column_width - EDITOR_MIN_WIDTH - INSPECTOR_MIN_WIDTH).max(NAVIGATOR_MIN_WIDTH);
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
        };

        let row_height = (total_h - splitter_h).max(0.0);
        let call_stack_height = if row_height >= EDITOR_MIN_HEIGHT + CALL_STACK_MIN_HEIGHT {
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
        let nav_split_right = (navigator_right + splitter_w).min(bounds.right());
        let inspector_left =
            (bounds.right() - inspector_width).clamp(nav_split_right, bounds.right());
        let insp_split_left = (inspector_left - splitter_w).max(nav_split_right);

        let bottom_splitter_w = SPLITTER_SIZE.min(total_w);
        let bottom_ratio = self.bottom_split_ratio.clamp(0.25, 0.75);
        let bottom_content_width = (total_w - bottom_splitter_w).max(0.0);
        let bottom_split_x = (bounds.left() + bottom_content_width * bottom_ratio)
            .clamp(bounds.left(), bounds.right());
        let bottom_split_right = (bottom_split_x + bottom_splitter_w).min(bounds.right());

        WorkspaceRects {
            navigator: Rect::from_min_max(bounds.min, egui::pos2(navigator_right, main_bottom)),
            navigator_splitter: Rect::from_min_max(
                egui::pos2(navigator_right, bounds.top()),
                egui::pos2(nav_split_right, main_bottom),
            ),
            editor: Rect::from_min_max(
                egui::pos2(nav_split_right, bounds.top()),
                egui::pos2(insp_split_left, main_bottom),
            ),
            inspector_splitter: Rect::from_min_max(
                egui::pos2(insp_split_left, bounds.top()),
                egui::pos2(inspector_left, main_bottom),
            ),
            inspector: Rect::from_min_max(
                egui::pos2(inspector_left, bounds.top()),
                egui::pos2(bounds.right(), main_bottom),
            ),
            call_stack_splitter: Rect::from_min_max(
                egui::pos2(bounds.left(), main_bottom),
                egui::pos2(bounds.right(), bottom_top),
            ),
            bottom_left: Rect::from_min_max(
                egui::pos2(bounds.left(), bottom_top),
                egui::pos2(bottom_split_x, bounds.bottom()),
            ),
            bottom_splitter: Rect::from_min_max(
                egui::pos2(bottom_split_x, bottom_top),
                egui::pos2(bottom_split_right, bounds.bottom()),
            ),
            bottom_right: Rect::from_min_max(
                egui::pos2(bottom_split_right, bottom_top),
                bounds.max,
            ),
        }
    }

    pub fn show_splitters(
        &mut self,
        ui: &mut Ui,
        viewport_id: egui::ViewportId,
        rects: WorkspaceRects,
    ) {
        let navigator = ui.interact(
            rects.navigator_splitter.expand2(egui::vec2(2.0, 0.0)),
            ui.id().with(("debug_navigator_splitter", viewport_id)),
            egui::Sense::drag(),
        );
        if navigator.dragged() {
            self.navigator_width = (rects.navigator.width() + navigator.drag_delta().x)
                .clamp(NAVIGATOR_MIN_WIDTH, 360.0);
        }

        let inspector = ui.interact(
            rects.inspector_splitter.expand2(egui::vec2(2.0, 0.0)),
            ui.id().with(("debug_inspector_splitter", viewport_id)),
            egui::Sense::drag(),
        );
        if inspector.dragged() {
            self.inspector_width = (rects.inspector.width() - inspector.drag_delta().x)
                .clamp(INSPECTOR_MIN_WIDTH, 420.0);
        }

        let call_stack = ui.interact(
            rects.call_stack_splitter.expand2(egui::vec2(0.0, 2.0)),
            ui.id().with(("debug_call_stack_splitter", viewport_id)),
            egui::Sense::drag(),
        );
        if call_stack.dragged() {
            self.call_stack_height = (rects.bottom_left.height() - call_stack.drag_delta().y)
                .clamp(CALL_STACK_MIN_HEIGHT, 260.0);
        }

        let bottom = ui.interact(
            rects.bottom_splitter.expand2(egui::vec2(2.0, 0.0)),
            ui.id().with(("debug_bottom_splitter", viewport_id)),
            egui::Sense::drag(),
        );
        if bottom.dragged() && rects.bottom_splitter.left() > rects.bottom_left.left() {
            let total_width = rects.bottom_right.right() - rects.bottom_left.left() - SPLITTER_SIZE;
            if total_width > 0.0 {
                self.bottom_split_ratio = (self.bottom_split_ratio
                    + bottom.drag_delta().x / total_width)
                    .clamp(0.25, 0.75);
            }
        }

        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        for (response, rect) in [
            (&navigator, rects.navigator_splitter),
            (&inspector, rects.inspector_splitter),
            (&call_stack, rects.call_stack_splitter),
            (&bottom, rects.bottom_splitter),
        ] {
            let color = if response.dragged() || response.hovered() {
                ui.visuals().selection.stroke.color
            } else {
                stroke.color
            };
            ui.painter().rect_filled(rect, 0.0, color);
        }
    }
}

pub(super) fn show_pane(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    rect: Rect,
    add_contents: impl FnOnce(&mut Ui),
) {
    let mut pane_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    pane_ui.set_clip_rect(rect);
    egui::Frame::NONE
        .fill(ui.visuals().panel_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .inner_margin(egui::Margin::same(6))
        .show(&mut pane_ui, |ui| {
            ui.set_min_size((rect.size() - egui::vec2(12.0, 12.0)).max(egui::Vec2::ZERO));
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
        };
        let rects = layout.layout(bounds);
        assert!(rects.editor.width() >= 260.0);
        assert!(rects.editor.height() >= 150.0);
        assert!(rects.bottom_left.height() <= 260.0);
        assert!(rects.bottom_left.width() >= 0.0);
        assert!(rects.bottom_right.width() >= 0.0);
    }
}
