mod acquisition;
mod actions;
mod config;
mod control;
mod flash;
mod fonts;
mod mcp;
#[cfg(test)]
mod mcp_board;
mod probe;
mod program;
mod service;
mod shell;

pub use fonts::setup_fonts;

use crate::model::{AppSession, DebugSnapshot};
use crate::probe::ProbeWorkerHandle;
use crate::ui;
use crate::ui::dock::DockLayoutState;
use crate::ui::host::UpdateHandler;
use crate::ui::host::{PluginHost, PluginRegistry};
use crate::ui::variable_tree_panel::VariableTreePanel;
use eframe::egui;

pub struct MemRW3App {
    dock: DockLayoutState,
    session: AppSession,
    service: service::SessionService,
    handoff: Option<crate::automation::Handoff>,
    control_bar: ui::ControlBar,
    variable_tree: VariableTreePanel,
    plugins: PluginHost,
    registry: PluginRegistry,
    target_memory: crate::model::TargetMemory,
    mcp: ui::mcp::Panel,
    server: Option<crate::mcp::Server>,
    probe_worker: ProbeWorkerHandle,
    toasts: egui_notify::Toasts,
    updates: UpdateHandler,
    requests: actions::Requests,
    system_theme_monitor: ui::theme::SystemThemeMonitor,
    debug_snapshot: DebugSnapshot,
    program: program::ProgramState,
}

impl MemRW3App {
    pub fn new(repaint_ctx: egui::Context) -> Self {
        let session = AppSession::new(crate::probe::available_chips());
        Self::with_session(session, repaint_ctx)
    }

    #[cfg(test)]
    fn new_for_test() -> Self {
        Self::with_session(AppSession::new(Vec::new()), Default::default())
    }

    fn with_session(session: AppSession, repaint_ctx: egui::Context) -> Self {
        let system_theme_monitor = ui::theme::SystemThemeMonitor::new(repaint_ctx.clone());
        let probe_worker = ProbeWorkerHandle::spawn(
            session.acquisition.clone(),
            Box::new(move || repaint_ctx.request_repaint()),
        );

        let registry = ui::builtins::registry();
        Self {
            dock: DockLayoutState::default(),
            session,
            service: Default::default(),
            handoff: None,
            control_bar: ui::ControlBar::default(),
            variable_tree: VariableTreePanel::new(Default::default()),
            plugins: registry.instantiate().expect("valid built-in plugins"),
            registry,
            target_memory: Default::default(),
            mcp: Default::default(),
            server: None,
            probe_worker,
            toasts: egui_notify::Toasts::default().with_anchor(egui_notify::Anchor::BottomRight),
            updates: Default::default(),
            requests: Default::default(),
            system_theme_monitor,
            debug_snapshot: DebugSnapshot::default(),
            program: program::ProgramState::default(),
        }
    }
}
