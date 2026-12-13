use super::MemRW3App;
use crate::model::ConnectionState;

use crate::tr;
use crate::ui;
use crate::ui::plugin::PluginUpdateContext;
use eframe::egui;
use egui::Ui;
use std::time::Duration;

impl eframe::App for MemRW3App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let _dialog_parent = ui::bind_native_dialog_parent(frame);
        self.system_theme_monitor.apply(ui.ctx());
        self.poll_probe_events();
        self.mcp_panel(ui);
        if self.session.connection.is_flashing() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        let running = self.session.acquisition.is_running();
        self.session.update_sampling_rate();

        let mut frame_data = std::mem::take(&mut self.frame_data);
        frame_data.retain(|id, samples| {
            samples.clear();
            self.session
                .pool
                .get(*id)
                .is_some_and(|var| var.stream_buffer().is_some())
        });
        if running {
            let mut streaming = false;
            for var in self.session.pool.iter() {
                if let Some(buffer) = var.stream_buffer() {
                    streaming = true;
                    buffer.drain_into(frame_data.entry(var.id).or_default());
                }
            }
            if streaming {
                ui.ctx().request_repaint();
            } else {
                // The worker wakes Table on delivery. Keep the rate display
                // current even when all rows have been disabled.
                ui.ctx().request_repaint_after(Duration::from_secs(1));
            }
        }
        let connected = self.session.connection.is_connected();
        let acquisition_requested = self.session.acquisition.is_requested();
        let hardware_busy = self.session.connection.is_busy() || self.mcp_blocks_gui();
        let mut update_actions = Vec::new();
        for plugin in &mut self.plugins {
            plugin.on_debug_snapshot(&self.debug_snapshot);
            if self.dock.is_plugin_paused(plugin.id()) {
                continue;
            }
            update_actions.extend(plugin.update(PluginUpdateContext {
                pool: &self.session.pool,
                frame_data: &frame_data,
                register_data: &self.register_data,
                running,
                acquisition_requested,
                connected,
                hardware_busy,
                egui_ctx: ui.ctx(),
            }));
        }
        self.handle_plugin_actions(update_actions);

        if let Some(active_id) = self.dock.active_plugin_id() {
            self.variable_tree
                .close_if_not_plugin(ui.ctx().viewport_id(), active_id);
        } else {
            self.variable_tree.close_in(ui.ctx().viewport_id());
        }
        let bs_open = self
            .variable_tree
            .is_open_in(ui.ctx().viewport_id(), self.dock.active_plugin_id());
        let dialog_open = self
            .plugins
            .iter()
            .any(|plugin| !self.dock.is_plugin_paused(plugin.id()) && plugin.is_dialog_open());

        let colors = ui::theme::palette(ui);
        egui::Frame::NONE.fill(colors.app_bg).show(ui, |ui| {
            let shell_size = ui.available_size();
            let activity_w = 48.0;
            let (shell_rect, _) = ui.allocate_exact_size(shell_size, egui::Sense::hover());
            let activity_rect = egui::Rect::from_min_size(
                shell_rect.min,
                egui::vec2(activity_w, shell_rect.height()),
            );
            let right_rect = egui::Rect::from_min_size(
                egui::pos2(activity_rect.max.x, shell_rect.min.y),
                egui::vec2(
                    (shell_rect.width() - activity_w).max(0.0),
                    shell_rect.height(),
                ),
            );

            let mut activity_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(activity_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            activity_ui.set_clip_rect(activity_rect);
            ui::dock::show_plugin_activity_bar(&mut activity_ui, &mut self.dock, &mut self.plugins);

            let mut right_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(right_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            right_ui.set_clip_rect(right_rect);
            right_ui.vertical(|ui| {
                ui.add_enabled_ui(self.mcp_blocks_gui() || (!bs_open && !dialog_open), |ui| {
                    self.show_controls(ui);
                });

                let dock_h = ui.available_height();
                if dock_h > 0.0 {
                    let running = self.session.acquisition.is_running();
                    let interaction_enabled =
                        !self.session.connection.is_busy() && !self.mcp_blocks_gui();
                    let timer_started = self.session.timer_was_started;
                    let pool = &mut self.session.pool;
                    let actions = ui::dock::show_active_plugin_content(
                        ui,
                        &mut self.dock,
                        &mut self.plugins,
                        pool,
                        running,
                        timer_started,
                        interaction_enabled,
                        &mut self.variable_tree,
                    );
                    self.handle_plugin_actions(actions);
                }
            });

            let running = self.session.acquisition.is_running();
            let interaction_enabled = !self.session.connection.is_busy() && !self.mcp_blocks_gui();
            let timer_started = self.session.timer_was_started;
            let pool = &mut self.session.pool;
            let popout_actions = ui::dock::show_plugin_popouts(
                ui,
                &mut self.dock,
                &mut self.plugins,
                pool,
                running,
                timer_started,
                interaction_enabled,
                &mut self.variable_tree,
            );
            self.handle_plugin_actions(popout_actions);

            let mut variable_tree_actions = Vec::new();
            let pop_in_plugin = self.variable_tree.show_popout(
                ui,
                &mut self.plugins,
                &mut self.session.pool,
                &mut variable_tree_actions,
                |id| interaction_enabled && !self.dock.is_plugin_paused(id),
            );
            self.handle_plugin_actions(variable_tree_actions);
            if let Some(plugin_id) = pop_in_plugin {
                self.dock.focus_plugin(&plugin_id);
            }
        });
        self.frame_data = frame_data;
        if let ConnectionState::Flashing { file_name, .. } = &self.session.connection {
            firmware_flash_modal(ui.ctx(), file_name);
        }
        self.toasts.show(ui.ctx());
    }
}

fn firmware_flash_modal(ctx: &egui::Context, file_name: &str) {
    egui::Modal::new(egui::Id::new("firmware_flash_modal")).show(ctx, |ui| {
        ui.set_min_width(280.0);
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(18.0));
            ui.vertical(|ui| {
                ui.strong(tr!("正在烧录并校验固件", "Flashing and verifying firmware"));
                ui.label(file_name);
            });
        });
        ui.add_space(6.0);
        ui.label(tr!(
            "请保持目标板和调试器连接，完成后目标将自动复位。",
            "Keep the target and probe connected; the target resets automatically when done."
        ));
    });
}
