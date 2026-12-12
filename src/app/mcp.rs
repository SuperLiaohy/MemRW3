use super::MemRW3App;
use crate::{
    automation::{Controller, Target, nonce},
    mcp::Server,
    model::{BearerMode, ConnectionState},
    tr,
    ui::mcp::{Action, View},
};
use eframe::egui;

// Public across all installations. This value cannot distinguish local clients.
const FIXED_BEARER: &str = "memrw3-local-fixed";

impl MemRW3App {
    fn mcp_bearer(&self) -> String {
        match self.mcp.bearer_mode {
            BearerMode::Fixed => FIXED_BEARER.to_owned(),
            BearerMode::PerApp => self.mcp_app_token.get_or_init(nonce).clone(),
            BearerMode::PerServer => nonce(),
        }
    }

    pub(super) fn mcp_blocks_gui(&self) -> bool {
        self.server
            .as_ref()
            .is_some_and(|s| s.controller.blocks_gui(self.debug_snapshot.revision))
    }

    pub(super) fn start_mcp(&mut self, ctx: &egui::Context) -> Result<(), String> {
        if self.session.connection != ConnectionState::Connected {
            return Err(tr!("请先连接目标板。", "Connect the target first.").into());
        }
        if self.target_memory.flash.is_empty() || self.target_memory.ram.is_empty() {
            return Err(tr!(
                "未找到可用的程序 Flash 或 RAM，请核对芯片型号。",
                "No program flash or RAM found. Check the selected chip."
            )
            .into());
        }
        if self.server.is_some() {
            return Err(tr!("MCP 服务已开启。", "MCP is already running.").into());
        }
        let port = self.mcp.port()?;
        let ctx = ctx.clone();
        let c = Controller::new(
            Target {
                chip: self.session.probe.chip_name.clone(),
                memory: self.target_memory.clone(),
            },
            self.session.acquisition.clone(),
            self.debug_snapshot.clone(),
            self.probe_worker.dispatch(),
            Box::new(move || ctx.request_repaint_of(egui::ViewportId::ROOT)),
        );
        let server = Server::start(port, c.clone(), self.mcp_bearer()).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                tr!(
                    "端口 {} 已被占用，请更换端口。",
                    "Port {} is in use. Choose another port.",
                    port
                )
            } else {
                tr!(
                    "无法启动本机服务。{}",
                    "Cannot start the local server. {}",
                    error
                )
            }
        })?;
        self.transfer_to_agent(&c)?;
        self.mcp.on_started(server.port);
        self.server = Some(server);
        Ok(())
    }

    fn transfer_to_agent(&mut self, controller: &std::sync::Arc<Controller>) -> Result<(), String> {
        if self.session.connection != ConnectionState::Connected
            || self.closing_mcp
            || self.mcp_blocks_gui()
        {
            return Err(tr!("设备未就绪。", "Target is not ready.").into());
        }
        let transfer = controller.prepare_control().map_err(|_| {
            tr!(
                "无法交接调试，请检查目标和当前作业。",
                "Check the target and current job before returning control."
            )
        })?;
        self.stop_acquisition(Some(transfer))
    }

    pub(super) fn take_over_mcp(&mut self) {
        if let Some(s) = &self.server {
            s.controller.revoke();
        }
    }

    pub(super) fn mcp_panel(&mut self, ui: &mut egui::Ui) {
        if self.closing_mcp && !self.mcp_blocks_gui() {
            if let Some(s) = self.server.take() {
                self.mcp.on_stopped(s.controller.stop_log());
            }
            self.closing_mcp = false;
        }
        if !self.mcp.open {
            return;
        }
        let status = self.server.as_ref().map(|s| s.controller.status());
        let action = self.mcp.show(
            ui,
            View {
                status: status.as_ref(),
                chip: self
                    .server
                    .as_ref()
                    .map_or(&self.session.probe.chip_name, |s| &s.controller.target.chip),
                connected: self.session.connection.is_connected(),
                busy: self.session.connection.is_busy() || self.mcp_blocks_gui(),
                acquiring: self.session.acquisition.is_requested(),
                closing: self.closing_mcp,
            },
        );
        let Some(action) = action else { return };
        self.mcp.error.clear();
        if let Err(e) = self.mcp_action(action, ui.ctx()) {
            self.mcp.error = e;
        }
        ui.ctx().request_repaint();
    }

    fn mcp_action(&mut self, action: Action, ctx: &egui::Context) -> Result<(), String> {
        match action {
            Action::Start => self.start_mcp(ctx)?,
            Action::Stop | Action::TakeOver => {
                self.take_over_mcp();
                self.closing_mcp = matches!(action, Action::Stop);
            }
            Action::HandBack => {
                if let Some(controller) = self.server.as_ref().map(|s| s.controller.clone()) {
                    self.transfer_to_agent(&controller)?;
                }
            }
            Action::CopyToken => {
                if let Some(s) = &self.server {
                    ctx.copy_text(s.token.clone());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_lifetime_matches_the_selected_mode() {
        let mut app = MemRW3App::new_for_test();
        assert_eq!(app.mcp_bearer(), FIXED_BEARER);
        app.mcp.bearer_mode = BearerMode::PerApp;
        let first = app.mcp_bearer();
        assert_ne!(first, FIXED_BEARER);
        assert_eq!(app.mcp_bearer(), first);
        app.mcp.bearer_mode = BearerMode::PerServer;
        let single = app.mcp_bearer();
        assert_ne!(single, first);
        assert_ne!(single, FIXED_BEARER);
        assert_ne!(app.mcp_bearer(), single);
        app.mcp.bearer_mode = BearerMode::PerApp;
        assert_eq!(app.mcp_bearer(), first);
        drop(app);
        let mut next = MemRW3App::new_for_test();
        assert_eq!(next.mcp_bearer(), FIXED_BEARER);
        next.mcp.bearer_mode = BearerMode::PerApp;
        assert_ne!(next.mcp_bearer(), first);
    }

    #[test]
    fn start_requires_a_connected_target_and_memory_map() {
        let mut app = MemRW3App::new_for_test();
        let ctx = egui::Context::default();
        assert!(app.start_mcp(&ctx).is_err());
        app.session.connection = ConnectionState::Connected;
        assert!(app.start_mcp(&ctx).is_err());
        assert!(app.server.is_none());
    }

    #[test]
    fn gui_connection_alone_cannot_grant_control_and_token_copy_is_explicit() {
        let mut app = MemRW3App::new_for_test();
        let ctx = egui::Context::default();
        app.session.connection = ConnectionState::Connected;
        app.session.probe.chip_name = "test".into();
        app.target_memory.flash.push(0x08000000..0x08020000);
        app.target_memory.ram.push(0x20000000..0x20010000);
        app.session.acquisition.start(false);
        let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        for invalid in ["0", "65536", "abc", ""] {
            app.mcp.port_text = invalid.into();
            assert!(app.mcp_action(Action::Start, &ctx).is_err());
            assert!(app.server.is_none());
            assert!(app.session.acquisition.is_running());
        }
        app.mcp.port_text = port.to_string();
        let error = app.mcp_action(Action::Start, &ctx).unwrap_err();
        assert!(error.contains(&port.to_string()), "{error}");
        assert!(app.server.is_none());
        assert!(app.session.acquisition.is_running());
        assert_eq!(app.mcp.port(), Ok(port));
        drop(occupied);
        app.mcp_action(Action::Start, &ctx).unwrap();
        assert!(!app.session.acquisition.is_requested());
        assert!(app.start_mcp(&ctx).is_err());
        assert_eq!(app.server.as_ref().unwrap().port, port);
        let server = app.server.as_ref().unwrap();
        let token = server.token.clone();
        assert_eq!(token, FIXED_BEARER);
        let status = server.controller.describe();
        assert_eq!(status["control"], false);
        assert_eq!(status["target"], "test");
        // The test GUI claims to be connected, but the worker has no live session.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while server.controller.describe()["preparing"] == true {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!app.mcp_blocks_gui());
        assert_eq!(server.controller.describe()["connected"], false);
        while app.session.connection.is_busy() {
            assert!(std::time::Instant::now() < deadline);
            app.poll_probe_events();
            std::thread::yield_now();
        }
        assert_eq!(app.session.connection, ConnectionState::Disconnected);
        let out = ctx.run_ui(Default::default(), |ui| {
            app.mcp_action(Action::CopyToken, ui.ctx()).unwrap();
        });
        assert!(
            out.platform_output
                .commands
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(s)
            if s == &token))
        );
        app.mcp_action(Action::Stop, &ctx).unwrap();
        let _ = ctx.run_ui(Default::default(), |ui| app.mcp_panel(ui));
        assert!(app.server.is_none());
        assert_eq!(app.mcp.port(), Ok(port));
    }
}
