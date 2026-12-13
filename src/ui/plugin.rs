use std::collections::HashMap;

use eframe::egui::{self, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{
    BindingId, DebugCommand, DebugSnapshot, RegisterData, RegisterReadRequest,
    RegisterWriteRequest, SamplingRequest, ScalarType, VariablePool, VariableSpec,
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

/// Live plugins can inspect the pool and bind a new candidate. Removal and
/// enable/disable changes go through PluginAction so the app can rebuild slots.
pub trait VariableBinder {
    fn variables(&self) -> &VariablePool;
    fn bind_candidate(
        &mut self,
        candidate: &VariableCandidate,
        enabled: bool,
        request: SamplingRequest,
    ) -> (usize, BindingId);
}

impl VariableBinder for VariablePool {
    fn variables(&self) -> &VariablePool {
        self
    }

    fn bind_candidate(
        &mut self,
        candidate: &VariableCandidate,
        enabled: bool,
        request: SamplingRequest,
    ) -> (usize, BindingId) {
        self.intern_and_bind(&candidate.to_spec(), enabled, request)
    }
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

#[derive(Debug)]
pub enum PluginAction {
    OpenVariableTree {
        plugin_id: String,
        viewport_id: egui::ViewportId,
    },
    LoadProgram {
        path: String,
        trace: bool,
    },
    RemoveVariable {
        binding_id: BindingId,
    },
    SetVariableEnabled {
        binding_id: BindingId,
        enabled: bool,
    },
    SetPeriodicRate {
        binding_id: BindingId,
        hz: std::num::NonZeroU32,
    },
    WriteVariable {
        var_id: usize,
        value: u64,
    },
    ReadRegisters {
        request_id: u64,
        requests: Vec<RegisterReadRequest>,
    },
    ClearRegisterCache,
    ClearStreamBuffers {
        var_ids: Vec<usize>,
    },
    ResetAcquisitionTimer,
    WriteRegister {
        request: RegisterWriteRequest,
    },
    RebuildSlots,
    Debug {
        request_id: u64,
        command: DebugCommand,
    },
    Toast {
        level: ToastLevel,
        message: String,
    },
}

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
    pub pool: &'a VariablePool,
    pub running: bool,
    pub timer_started: bool,
    pub viewport_id: egui::ViewportId,
}

pub struct PluginUpdateContext<'a> {
    pub pool: &'a VariablePool,
    pub frame_data: &'a FrameData,
    pub register_data: &'a RegisterData,
    pub running: bool,
    pub acquisition_requested: bool,
    pub connected: bool,
    pub hardware_busy: bool,
    pub egui_ctx: &'a egui::Context,
}

pub trait MemRWPlugin {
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

    fn supports_composite_variables(&self) -> bool {
        false
    }

    fn update(&mut self, _ctx: PluginUpdateContext<'_>) -> Vec<PluginAction> {
        Vec::new()
    }

    fn on_enabled_changed(&mut self, _enabled: bool) -> Vec<PluginAction> {
        Vec::new()
    }

    /// End the global sampling session immediately, even for hidden or paused
    /// plugins. A target halt is only a suspension and never triggers this hook.
    fn on_acquisition_stopped(&mut self) -> Vec<PluginAction> {
        Vec::new()
    }

    /// A paused view must still consume stop acknowledgements and release stale data.
    fn on_debug_snapshot(&mut self, _snapshot: &DebugSnapshot) {}

    /// A local rejection never produces a worker acknowledgement.
    fn on_debug_rejected(&mut self, _request_id: u64) {}

    fn reset_data(&mut self) {}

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

    fn add_composite_candidate(
        &mut self,
        _display_name: String,
        _candidate: VariableCandidate,
        _pool: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        Err(crate::tr!(
            "该插件不支持添加复合变量",
            "This plugin does not support composite variables."
        )
        .to_owned())
    }

    fn is_dialog_open(&self) -> bool {
        false
    }

    fn save_config(&self, _pool: &VariablePool) -> Value {
        Value::Null
    }

    /// The app passes a temporary pool here, never the live session's pool.
    fn load_config(&mut self, _payload: &Value, _pool: &mut VariablePool) -> Result<(), String> {
        Ok(())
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
