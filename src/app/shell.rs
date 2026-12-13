use super::MemRW3App;
use crate::model::ConnectionState;

use crate::tr;
use crate::ui;
use crate::ui::plugin::{HardwareAccess, PluginUpdateContext};
use eframe::egui;
use egui::Ui;
use std::time::Duration;

impl eframe::App for MemRW3App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_session(ctx);
        // eframe skips App::ui for minimized or occluded roots. Native immediate
        // viewports still need registration on every root pass. Each child runs
        // in its own viewport, never draw an embedded window on the hidden root.
        if !ctx.embed_viewports() && ctx.input(|i| i.viewport().visible() == Some(false)) {
            self.mcp_panel(ctx);
            self.show_popouts(ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let _dialog_parent = ui::bind_native_dialog_parent(frame);
        self.mcp_panel(ui.ctx());
        self.show_main_window(ui);
        self.show_popouts(ui.ctx());
        if let ConnectionState::Flashing { file_name, .. } = &self.session.connection {
            firmware_flash_modal(ui.ctx(), file_name);
        }
        self.toasts.show(ui.ctx());
    }
}

impl MemRW3App {
    fn hardware_access(&self) -> HardwareAccess {
        if self.mcp_blocks_gui() {
            HardwareAccess::Agent
        } else if self.session.connection.is_busy() {
            HardwareAccess::Busy
        } else {
            HardwareAccess::Gui
        }
    }

    fn update_session(&mut self, ctx: &egui::Context) {
        self.system_theme_monitor.apply(ctx);
        self.poll_probe_events();
        self.finish_mcp_stop();
        if self.session.connection.is_flashing() {
            ctx.request_repaint_after(Duration::from_millis(50));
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
                if ctx.input(|i| i.viewport().visible() == Some(false)) {
                    // There is no root swapchain to pace full-speed streaming.
                    ctx.request_repaint_after(Duration::from_millis(16));
                } else {
                    ctx.request_repaint();
                }
            } else {
                // The worker wakes Table on delivery. Keep the rate display
                // current even when all rows have been disabled.
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        let connected = self.session.connection.is_connected();
        let acquisition_requested = self.session.acquisition.is_requested();
        let hardware_busy = !self.hardware_access().interactive();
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
                egui_ctx: ctx,
            }));
        }
        self.frame_data = frame_data;
        self.handle_plugin_actions(update_actions);
    }

    fn show_main_window(&mut self, ui: &mut Ui) {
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
                    let access = self.hardware_access();
                    let timer_started = self.session.timer_was_started;
                    let pool = &mut self.session.pool;
                    let actions = ui::dock::show_active_plugin_content(
                        ui,
                        &mut self.dock,
                        &mut self.plugins,
                        pool,
                        running,
                        timer_started,
                        access,
                        &mut self.variable_tree,
                    );
                    self.handle_plugin_actions(actions);
                }
            });
        });
    }

    fn show_popouts(&mut self, ctx: &egui::Context) {
        let running = self.session.acquisition.is_running();
        let access = self.hardware_access();
        let timer_started = self.session.timer_was_started;
        let pool = &mut self.session.pool;
        let popout_actions = ui::dock::show_plugin_popouts(
            ctx,
            &mut self.dock,
            &mut self.plugins,
            pool,
            running,
            timer_started,
            access,
            &mut self.variable_tree,
        );
        self.handle_plugin_actions(popout_actions);

        let mut variable_tree_actions = Vec::new();
        let pop_in_plugin = self.variable_tree.show_popout(
            ctx,
            &mut self.plugins,
            &mut self.session.pool,
            &mut variable_tree_actions,
            |id| access.interactive() && !self.dock.is_plugin_paused(id),
        );
        self.handle_plugin_actions(variable_tree_actions);
        if let Some(plugin_id) = pop_in_plugin {
            self.dock.focus_plugin(&plugin_id);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::App;
    use egui::{Context, RawInput, ViewportEvent, ViewportId};
    use std::sync::{Arc, Mutex};

    fn root_pass(app: &mut MemRW3App, ctx: &Context, minimized: bool, occluded: bool) {
        let mut input = RawInput::default();
        let root = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        root.minimized = Some(minimized);
        root.occluded = Some(occluded);
        let mut frame = eframe::Frame::_new_kittest();
        let _ = ctx.run_ui(input, |ui| {
            app.logic(ui.ctx(), &mut frame);
            if !minimized && !occluded {
                app.ui(ui, &mut frame);
            }
        });
    }

    #[test]
    fn native_windows_stay_interactive_when_only_the_root_is_minimized() {
        // The native viewport renderer is thread-local. Mirror eframe's hidden
        // root pass and deliver a real close event to just one child.
        std::thread::spawn(|| {
            let ctx = Context::default();
            ctx.set_embed_viewports(false);
            let seen = Arc::new(Mutex::new(std::collections::HashSet::new()));
            let closing = Arc::new(Mutex::new(None));
            let rendered = seen.clone();
            let close = closing.clone();
            Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
                let id = viewport.ids.this;
                assert_eq!(viewport.ids.parent, ViewportId::ROOT);
                rendered.lock().unwrap().insert(id);
                let mut input = RawInput {
                    viewport_id: id,
                    screen_rect: viewport
                        .builder
                        .inner_size
                        .map(|size| egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                };
                let info = input.viewports.entry(id).or_default();
                info.parent = Some(ViewportId::ROOT);
                if *close.lock().unwrap() == Some(id) {
                    info.events.push(ViewportEvent::Close);
                }
                let _ = ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui));
            });
            let mut app = MemRW3App::new_for_test();
            app.mcp.request_open();
            for plugin in &app.plugins {
                app.dock.set_popped(plugin.id(), true);
            }
            app.variable_tree.open("chart", ViewportId::ROOT);
            app.variable_tree.set_popped(true);
            root_pass(&mut app, &ctx, false, false);
            let mut expected = std::mem::take(&mut *seen.lock().unwrap());
            assert_eq!(expected.len(), 5);
            for (minimized, occluded) in [(true, false), (false, true), (false, false)] {
                root_pass(&mut app, &ctx, minimized, occluded);
                assert_eq!(std::mem::take(&mut *seen.lock().unwrap()), expected);
            }
            let mcp = ViewportId::from_hash_of("memrw-mcp-service");
            *closing.lock().unwrap() = Some(mcp);
            root_pass(&mut app, &ctx, true, false);
            assert!(!app.mcp.open);
            assert!(expected.remove(&mcp));
            for minimized in [true, false] {
                seen.lock().unwrap().clear();
                root_pass(&mut app, &ctx, minimized, false);
                assert_eq!(*seen.lock().unwrap(), expected);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn closing_mcp_waits_for_detach_and_the_applied_gui_revision() {
        use crate::automation::{Controller, Target};
        use crate::model::{DebugMode, DebugSnapshot};
        let mut app = MemRW3App::new_for_test();
        let controller = Controller::new(
            Target {
                chip: "test".into(),
                memory: Default::default(),
            },
            app.session.acquisition.clone(),
            Default::default(),
            Box::new(|_, _| panic!("unexpected job")),
            Box::new(|| {}),
        );
        app.server = Some(
            crate::mcp::Server::start(0, controller.clone(), crate::automation::nonce()).unwrap(),
        );
        assert_eq!(app.hardware_access(), HardwareAccess::Gui);
        let handoff = controller.prepare_control().unwrap();
        assert_eq!(app.hardware_access(), HardwareAccess::Agent);
        handoff.complete(Default::default(), None);
        controller.observe(DebugSnapshot {
            revision: 1,
            mode: DebugMode::Agent,
            ..Default::default()
        });
        app.server.as_mut().unwrap().request_stop();
        app.finish_mcp_stop();
        assert_eq!(app.hardware_access(), HardwareAccess::Agent);
        let detached = DebugSnapshot {
            revision: 2,
            ..Default::default()
        };
        controller.observe(detached.clone());
        app.finish_mcp_stop();
        assert_eq!(app.hardware_access(), HardwareAccess::Agent);
        app.debug_snapshot = detached;
        app.finish_mcp_stop();
        assert!(app.server.is_none());
        assert_eq!(app.hardware_access(), HardwareAccess::Gui);
    }

    #[test]
    fn minimized_root_still_drains_full_speed_samples() {
        use crate::model::{SamplingRequest, ScalarType, VariableSpec};
        let ctx = Context::default();
        let mut app = MemRW3App::new_for_test();
        let (id, _) = app.session.pool.intern_and_bind(
            &VariableSpec {
                name: "value".into(),
                address: 0x2000_0000,
                scalar_type: ScalarType::U32,
                size: 4,
            },
            true,
            SamplingRequest::FULL_SPEED_STREAM,
        );
        app.session.acquisition.start(false);
        app.session
            .pool
            .get(id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .push((0.5, [7; 8]));
        root_pass(&mut app, &ctx, true, false);
        assert_eq!(app.frame_data[&id], [(0.5, [7; 8])]);
    }
}
