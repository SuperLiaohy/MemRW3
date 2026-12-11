use super::*;

use crate::tr;
use crate::ui;
use crate::ui::plugin::PluginUpdateContext;
use eframe::egui;
use egui::Ui;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

impl eframe::App for MemRW3App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let _dialog_parent = ui::bind_native_dialog_parent(frame);
        self.system_theme_monitor.apply(ui.ctx());
        self.poll_probe_events();
        self.sync_program_to_worker();
        if self.is_flashing() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        let running = self.session.is_running();
        if running {
            ui.ctx().request_repaint();
        }

        let cycles = self.session.acq_cycle_count.load(Ordering::Relaxed);
        let elapsed = self.session.hz_last_time.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            self.session.sampling_hz = (cycles - self.session.hz_last_cycles) as f64 / elapsed;
            self.session.hz_last_cycles = cycles;
            self.session.hz_last_time = Instant::now();
        }

        let mut frame_data = std::mem::take(&mut self.frame_data);
        frame_data.retain(|id, samples| {
            samples.clear();
            self.session.config.pool.contains(*id)
        });
        if running {
            for var in self.session.config.pool.iter() {
                let samples = frame_data.entry(var.id).or_default();
                var.incoming.drain_into(samples);
            }
        }
        let connected = self.session.connected;
        let acquisition_requested = self.session.acquisition_requested.load(Ordering::Acquire);
        let hardware_busy = self.is_flashing();
        let mut update_actions = Vec::new();
        for plugin in &mut self.plugins {
            if self.dock.is_plugin_paused(plugin.id()) {
                continue;
            }
            update_actions.extend(plugin.update(PluginUpdateContext {
                pool: &self.session.config.pool,
                frame_data: &frame_data,
                register_data: &self.register_data,
                running,
                acquisition_requested,
                connected,
                hardware_busy,
                debug_snapshot: &self.debug_snapshot,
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
        let dialog_open = self.plugins.iter().any(|plugin| plugin.is_dialog_open());
        let running = self.session.is_running();
        let interaction_enabled = !self.is_flashing();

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
                ui.add_enabled_ui(!bs_open && !dialog_open, |ui| {
                    ui::control_bar(ui, self);
                });

                let dock_h = ui.available_height();
                if dock_h > 0.0 {
                    let timer_started = self.session.timer_was_started;
                    let pool = &mut self.session.config.pool;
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

            let timer_started = self.session.timer_was_started;
            let pool = &mut self.session.config.pool;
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
                &mut self.session.config.pool,
                &mut variable_tree_actions,
            );
            self.handle_plugin_actions(variable_tree_actions);
            if let Some(plugin_id) = pop_in_plugin {
                self.dock.focus_plugin(&plugin_id);
            }
        });
        self.frame_data = frame_data;
        if let Some(file_name) = self.flashing_file_name.as_deref() {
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
