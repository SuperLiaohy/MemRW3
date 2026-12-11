mod acquisition;
mod actions;
mod config;
mod flash;
mod fonts;
mod probe;
mod shell;

pub use fonts::setup_fonts;

use crate::dwarf;
use crate::model::{AppSession, ChipEntry, DebugSnapshot, RegisterData};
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
    pub session: AppSession,
    pub probe_settings: ui::ProbeSettingsModal,
    variable_tree: VariableTreePanel,
    plugins: Vec<Box<dyn MemRWPlugin>>,
    probe_worker: ProbeWorkerHandle,
    pub toasts: egui_notify::Toasts,
    frame_data: FrameData,
    pending_stream_clear_vars: std::collections::HashSet<usize>,
    pub always_on_top: bool,
    register_data: RegisterData,
    register_sequence: u64,
    system_theme_monitor: ui::theme::SystemThemeMonitor,
    flashing: bool,
    flashing_file_name: Option<String>,
    connection_pending: bool,
    next_request_id: u64,
    rebuild_after_flash: bool,
    debug_snapshot: DebugSnapshot,
    sent_program_generation: u64,
}

impl MemRW3App {
    fn default_plugins() -> Vec<Box<dyn MemRWPlugin>> {
        vec![
            Box::new(ChartPluginState::default()),
            Box::new(TablePluginState::default()),
            Box::new(DebugPluginState::default()),
        ]
    }

    pub fn new(dwarf_model: dwarf::model::DwarfModel, repaint_ctx: egui::Context) -> Self {
        let mut session = AppSession::default();
        let mut chips: Vec<String> = probe_rs::config::Registry::from_builtin_families()
            .families()
            .iter()
            .flat_map(|f| f.variants.iter().map(|v| v.name.clone()))
            .collect();
        chips.sort();
        session.all_chips = chips.into_iter().map(ChipEntry::new).collect();

        let system_theme_monitor = ui::theme::SystemThemeMonitor::new(repaint_ctx.clone());
        let probe_worker = ProbeWorkerHandle::spawn(
            session.acquisition_requested.clone(),
            session.running.clone(),
            session.config.delay_us.clone(),
            session.acq_cycle_count.clone(),
            repaint_ctx,
        );

        Self {
            dock: DockLayoutState::default(),
            session,
            probe_settings: ui::ProbeSettingsModal::default(),
            variable_tree: VariableTreePanel::new(dwarf_model),
            plugins: Self::default_plugins(),
            probe_worker,
            toasts: egui_notify::Toasts::default().with_anchor(egui_notify::Anchor::BottomRight),
            frame_data: FrameData::default(),
            pending_stream_clear_vars: std::collections::HashSet::new(),
            always_on_top: false,
            register_data: RegisterData::default(),
            register_sequence: 0,
            system_theme_monitor,
            flashing: false,
            flashing_file_name: None,
            connection_pending: false,
            next_request_id: 1,
            rebuild_after_flash: false,
            debug_snapshot: DebugSnapshot::default(),
            sent_program_generation: 0,
        }
    }
}
