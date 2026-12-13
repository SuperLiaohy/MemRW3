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

use crate::model::{AppSession, DebugSnapshot, RegisterData};
use crate::probe::ProbeWorkerHandle;
use crate::ui;
use crate::ui::chart_plugin::ChartPluginState;
use crate::ui::debug_plugin::DebugPluginState;
use crate::ui::dock::DockLayoutState;
use crate::ui::plugin::{FrameData, MemRWPlugin};
use crate::ui::table_plugin::TablePluginState;
use crate::ui::variable_tree_panel::VariableTreePanel;
use eframe::egui;

pub struct MemRW3App {
    dock: DockLayoutState,
    session: AppSession,
    service: service::SessionService,
    handoff: Option<crate::automation::Handoff>,
    control_bar: ui::ControlBar,
    variable_tree: VariableTreePanel,
    plugins: Vec<Box<dyn MemRWPlugin>>,
    target_memory: crate::model::TargetMemory,
    mcp: ui::mcp::Panel,
    server: Option<crate::mcp::Server>,
    probe_worker: ProbeWorkerHandle,
    toasts: egui_notify::Toasts,
    frame_data: FrameData,
    pending_stream_clear_vars: std::collections::HashSet<usize>,
    register_data: RegisterData,
    register_sequence: u64,
    system_theme_monitor: ui::theme::SystemThemeMonitor,
    debug_snapshot: DebugSnapshot,
    program: program::ProgramState,
}

impl MemRW3App {
    fn default_plugins() -> Vec<Box<dyn MemRWPlugin>> {
        vec![
            Box::new(ChartPluginState::default()),
            Box::new(TablePluginState::default()),
            Box::new(DebugPluginState::default()),
        ]
    }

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

        Self {
            dock: DockLayoutState::default(),
            session,
            service: Default::default(),
            handoff: None,
            control_bar: ui::ControlBar::default(),
            variable_tree: VariableTreePanel::new(Default::default()),
            plugins: Self::default_plugins(),
            target_memory: Default::default(),
            mcp: Default::default(),
            server: None,
            probe_worker,
            toasts: egui_notify::Toasts::default().with_anchor(egui_notify::Anchor::BottomRight),
            frame_data: FrameData::default(),
            pending_stream_clear_vars: std::collections::HashSet::new(),
            register_data: RegisterData::default(),
            register_sequence: 0,
            system_theme_monitor,
            debug_snapshot: DebugSnapshot::default(),
            program: program::ProgramState::default(),
        }
    }
}
