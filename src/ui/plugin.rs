use std::collections::HashMap;

use eframe::egui::{self, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{
    BindingId, DebugCommand, DebugSnapshot, LatestSample, RegisterData, RegisterReadRequest,
    RegisterWriteRequest, SamplingDemand, ScalarType, VariableSpec,
};

pub type FrameData = HashMap<usize, Vec<(f64, [u8; 8])>>;

#[derive(Debug, Clone)]
pub struct VariableCandidate {
    pub label: String,
    pub name: String,
    pub address: u64,
    pub ext_type: ScalarType,
    pub size: u32,
    pub children: Vec<VariableCandidate>,
}

impl VariableCandidate {
    pub fn is_readable(&self) -> bool {
        self.children.is_empty() && self.ext_type.is_readable()
    }

    pub fn to_spec(&self) -> VariableSpec {
        VariableSpec {
            name: self.name.clone(),
            address: self.address,
            scalar_type: self.ext_type,
            size: self.size,
        }
    }
}

/// Read capabilities expose metadata and samples, never the shared producer handles.
pub struct VariableInfo<'a> {
    pub name: &'a String,
    pub address: u64,
    pub ext_type: ScalarType,
    pub size: u32,
    pub demand: Option<SamplingDemand>,
}

pub trait Samples {
    fn get(&self, id: usize) -> Option<VariableInfo<'_>>;
    fn index_of(&self, id: usize) -> Option<usize>;
    fn latest(&self, id: BindingId) -> Option<LatestSample>;
}

pub trait Frames {
    fn get(&self, id: &usize) -> Option<&[(f64, [u8; 8])]>;
}

pub trait RestoreBindings {
    fn id_at_index(&self, index: usize) -> Option<usize>;
    fn get(&self, id: usize) -> Option<VariableInfo<'_>>;
    fn bind(&mut self, id: usize, enabled: bool, request: SamplingDemand) -> Option<BindingId>;
}

pub trait VariableBinder {
    fn variables(&self) -> &dyn Samples;
    fn bind_candidate(
        &mut self,
        candidate: &VariableCandidate,
        enabled: bool,
        request: SamplingDemand,
    ) -> (usize, BindingId);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedPluginConfig {
    pub plugin_id: String,
    pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Success,
    Error,
}

mod actions;
pub use actions::*;

/// Application-owned access for this frame. Never infer ownership from the
/// origin of an ELF, the connection state alone, or a cached debug snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareAccess {
    Gui,
    Busy,
    Agent,
}

impl HardwareAccess {
    pub fn interactive(self) -> bool {
        self == Self::Gui
    }
}

pub struct PluginRenderContext<'a> {
    pub access: HardwareAccess,
    pub pool: &'a dyn Samples,
    pub running: bool,
    pub timer_started: bool,
    pub viewport_id: egui::ViewportId,
}

pub struct PluginUpdateContext<'a> {
    pub pool: &'a dyn Samples,
    pub frame_data: &'a dyn Frames,
    pub running: bool,
    pub acquisition_requested: bool,
    pub connected: bool,
    pub hardware_busy: bool,
}

pub trait Panel {
    fn id(&self) -> &'static str;
    fn title(&self) -> &'static str;

    fn icon(&self) -> &'static str {
        "□"
    }

    fn short_label(&self) -> &'static str {
        self.native_window_title()
    }

    fn native_window_title(&self) -> &'static str {
        self.id()
    }

    fn viewport_size(&self) -> egui::Vec2 {
        egui::vec2(640.0, 400.0)
    }

    fn min_viewport_size(&self) -> egui::Vec2 {
        egui::vec2(320.0, 220.0)
    }

    /// Render the plugin-owned left/center section of the unified plugin header bar.
    /// Dock-level controls (Pause/Resume and Pop out/in) are placed to the right by the dock.
    fn render_header(&mut self, ui: &mut Ui, _ctx: PluginRenderContext<'_>) -> Vec<PluginAction> {
        let colors = crate::ui::theme::palette(ui);
        ui.label(
            egui::RichText::new(self.title())
                .strong()
                .color(colors.text),
        );
        Vec::new()
    }

    fn render(&mut self, ui: &mut Ui, ctx: PluginRenderContext<'_>) -> Vec<PluginAction>;

    fn is_dialog_open(&self) -> bool {
        false
    }
}

/// Polled even when a panel is paused or hidden. A closing resource can
/// delay handoff, but can never change the worker's hardware result.
#[derive(Default)]
pub struct Cleanup {
    pub pending: bool,
    pub failed: bool,
    pub actions: Vec<PluginAction>,
}

pub trait Lifecycle {
    fn poll_cleanup(&mut self, _report: &mut Cleanup) {}

    fn on_enabled_changed(&mut self, _enabled: bool) -> Vec<PluginAction> {
        Vec::new()
    }

    /// End the global sampling session immediately, even for hidden or paused
    /// plugins. A target halt is only a suspension and never triggers this hook.
    fn on_acquisition_stopped(&mut self) -> Vec<PluginAction> {
        Vec::new()
    }

    fn reset_data(&mut self) {}
}

pub trait DebugSink {
    fn on_debug_snapshot(&mut self, snapshot: &DebugSnapshot);
    fn on_debug_rejected(&mut self, request_id: u64);
    fn update(&mut self, ctx: PluginUpdateContext<'_>) -> Vec<PluginAction>;
}

pub trait StreamSink {
    fn update(&mut self, ctx: PluginUpdateContext<'_>) -> Vec<PluginAction>;
}

pub trait LatestSink {
    fn on_latest(&mut self, samples: &dyn Samples);
}

pub trait RegisterSink {
    fn on_registers(
        &mut self,
        data: &RegisterData,
        connected: bool,
        busy: bool,
        ctx: &egui::Context,
    ) -> Vec<PluginAction>;
}

pub trait ScalarTarget {
    fn add_variable_ui(
        &mut self,
        ui: &mut Ui,
        node_id: usize,
        default_name: &str,
        candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String>;

    /// Immediately add a scalar variable using default display/style settings
    /// (used by double-click quick-add in the variable tree).
    fn quick_add_scalar(
        &mut self,
        _candidate: VariableCandidate,
        _pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        Ok(false)
    }
}

pub trait CompositeTarget {
    fn add_composite_candidate(
        &mut self,
        display_name: String,
        candidate: VariableCandidate,
        pool: &mut dyn VariableBinder,
    ) -> Result<bool, String>;
}

pub trait Config {
    fn save_config(&self, pool: &dyn Samples) -> Value;
    fn load_config(
        &mut self,
        payload: &Value,
        pool: &mut dyn RestoreBindings,
    ) -> Result<(), String>;
}

/// Each returned interface borrows the same instance. An absent interface
/// cannot accidentally receive callbacks or advertise an empty UI operation.
pub trait Plugin: Panel + Lifecycle + Config {
    fn scalar(&mut self) -> Option<&mut dyn ScalarTarget> {
        None
    }
    fn composite(&mut self) -> Option<&mut dyn CompositeTarget> {
        None
    }
    fn streams(&mut self) -> Option<&mut dyn StreamSink> {
        None
    }
    fn latest(&mut self) -> Option<&mut dyn LatestSink> {
        None
    }
    fn registers(&mut self) -> Option<&mut dyn RegisterSink> {
        None
    }
    fn debugger(&mut self) -> Option<&mut dyn DebugSink> {
        None
    }
}

pub fn temp_text_value(
    ui: &mut Ui,
    value_id: egui::Id,
    default_id: egui::Id,
    default_name: &str,
) -> String {
    ui.data_mut(|data| {
        let previous_default = data.get_temp::<String>(default_id);
        let mut value = data
            .get_temp::<String>(value_id)
            .unwrap_or_else(|| default_name.to_owned());
        if value.is_empty() || previous_default.as_deref() != Some(default_name) {
            value = default_name.to_owned();
        }
        data.insert_temp(default_id, default_name.to_owned());
        value
    })
}
