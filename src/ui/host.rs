//! Owns plugin instances. Dock and the variable tree operate on borrowed slots.
mod bindings;
#[cfg(test)]
mod tests;
mod update;
use super::plugin::*;
use crate::model::{BindingId, DebugSnapshot, RegisterData, VariablePool};
pub use bindings::Bindings;
use bindings::Subscriptions;
type FrameData = std::collections::HashMap<usize, Vec<(f64, [u8; 8])>>;
use eframe::egui::{self, Ui};
use std::sync::atomic::{AtomicU64, Ordering};
pub use update::UpdateHandler;

#[derive(Default, Clone, Copy)]
pub struct Grants {
    pub recording: bool,
    pub timer: bool,
    pub write: bool,
    pub registers: bool,
    pub program: bool,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub struct PluginKey {
    generation: u64,
    index: usize,
}

struct Factory {
    create: fn() -> Box<dyn Plugin>,
    grants: Grants,
    debug: bool,
}
#[derive(Default)]
pub struct PluginRegistry {
    factories: Vec<Factory>,
}

impl PluginRegistry {
    pub fn register<P: Plugin + Default + 'static>(&mut self, grants: Grants) {
        self.factories.push(Factory {
            create: || Box::new(P::default()),
            grants,
            debug: false,
        });
    }
    pub fn debug<P: Plugin + DebugSink + Default + 'static>(&mut self) {
        self.factories.push(Factory {
            create: || Box::new(P::default()),
            grants: Grants {
                program: true,
                ..Default::default()
            },
            debug: true,
        });
    }
    pub fn instantiate(&self) -> Result<PluginHost, String> {
        let mut host = PluginHost::new();
        for f in &self.factories {
            host.install((f.create)(), f.grants, f.debug)?;
        }
        if host.debug.is_none() {
            return Err("Missing debugger".into());
        }
        Ok(host)
    }
}

pub struct PluginHost {
    generation: u64,
    slots: Vec<Slot>,
    debug: Option<usize>,
}
/// Built once from the actual trait objects, independent of the grants.
struct Interfaces {
    scalar: bool,
    composite: bool,
    stream: bool,
    latest: bool,
    registers: bool,
    debug: bool,
}
impl Interfaces {
    fn discover(p: &mut dyn Plugin) -> Self {
        Self {
            scalar: p.scalar().is_some(),
            composite: p.composite().is_some(),
            stream: p.streams().is_some(),
            latest: p.latest().is_some(),
            registers: p.registers().is_some(),
            debug: p.debugger().is_some(),
        }
    }
}
#[derive(Clone, Copy)]
pub struct VariableTargets {
    pub scalar: bool,
    pub composite: bool,
}

pub struct Slot {
    interfaces: Interfaces,
    key: PluginKey,
    plugin: Box<dyn Plugin>,
    subscriptions: Subscriptions,
    paused: bool,
    grants: Grants,
    registers: RegisterData,
}

impl PluginKey {
    /// Zero is reserved for application work. No plugin type crosses the port.
    pub(crate) fn lane(self) -> usize {
        self.index + 1
    }
    pub(crate) const TREE: Self = Self {
        generation: 0,
        index: 0,
    };
}
impl PluginHost {
    fn new() -> Self {
        static GENERATION: AtomicU64 = AtomicU64::new(1);
        Self {
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
            slots: Vec::new(),
            debug: None,
        }
    }
    fn install(
        &mut self,
        mut plugin: Box<dyn Plugin>,
        grants: Grants,
        debug: bool,
    ) -> Result<(), String> {
        let index = self.slots.len();
        if debug && self.debug.is_some() {
            return Err("Duplicate debugger".into());
        }
        if self.iter().any(|s| s.id() == plugin.id()) {
            return Err(format!("Duplicate plugin {}", plugin.id()));
        }
        let interfaces = Interfaces::discover(plugin.as_mut());
        if debug != interfaces.debug
            || grants.registers != interfaces.registers
            || ((interfaces.scalar || interfaces.composite)
                && !(interfaces.stream || interfaces.latest))
        {
            return Err(format!("Invalid interfaces for {}", plugin.id()));
        }
        if debug {
            self.debug = Some(index);
        }
        self.slots.push(Slot {
            interfaces,
            plugin,
            key: PluginKey {
                generation: self.generation,
                index,
            },
            grants,
            paused: false,
            subscriptions: Default::default(),
            registers: Default::default(),
        });
        Ok(())
    }
    pub fn iter(&self) -> impl Iterator<Item = &Slot> {
        self.slots.iter()
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Slot> {
        self.slots.iter_mut()
    }
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
    pub fn by_id(&mut self, id: &str) -> Option<&mut Slot> {
        self.iter_mut().find(|s| s.id() == id)
    }
    pub fn resolve(&mut self, key: PluginKey) -> Option<&mut Slot> {
        self.slots.get_mut(key.index).filter(|s| s.key == key)
    }
    pub fn is_debug(&self, key: PluginKey) -> bool {
        self.generation == key.generation && self.debug == Some(key.index)
    }
    fn scheduled(&mut self) -> impl Iterator<Item = &mut Slot> {
        let split = self.debug.unwrap_or(self.slots.len());
        let (left, right) = self.slots.split_at_mut(split);
        let mut right = right.iter_mut();
        right.next().into_iter().chain(left).chain(right)
    }
    pub fn reset(&mut self, all: bool) {
        for slot in self.scheduled() {
            if all || !slot.paused {
                slot.plugin.reset_data();
            }
        }
    }
    pub fn poll_cleanup(&mut self) -> Cleanup {
        let mut report = Cleanup::default();
        for slot in self.scheduled().filter(|s| s.grants.recording) {
            let mut local = Cleanup::default();
            slot.plugin.poll_cleanup(&mut local);
            report.pending |= local.pending;
            report.failed |= local.failed;
            report.actions.extend(slot.stamp(local.actions));
        }
        report
    }

    pub fn stop(&mut self) -> Vec<PluginAction> {
        self.scheduled()
            .flat_map(|s| {
                let actions = s.plugin.on_acquisition_stopped();
                s.stamp(actions)
            })
            .collect()
    }
    pub fn reject(&mut self, request_id: u64) {
        if let Some(index) = self.debug
            && let Some(sink) = self.slots[index].plugin.debugger()
        {
            sink.on_debug_rejected(request_id);
        }
    }
    /// Commit the requested selection and the panel pause mask together.
    pub fn flush_bindings(&mut self, pool: &mut VariablePool) -> bool {
        let mut dirty = false;
        for slot in &mut self.slots {
            dirty |= slot.subscriptions.flush(pool, slot.paused);
        }
        dirty
    }
    pub fn update(&mut self, input: Frame<'_>) -> Vec<PluginAction> {
        let mut actions = Vec::new();
        for s in self.scheduled() {
            let start = actions.len();
            let view = s.subscriptions.reader(input.pool);
            if s.interfaces.debug
                && let Some(debug) = s.plugin.debugger()
            {
                debug.on_debug_snapshot(input.snapshot);
                if !s.paused {
                    actions.extend(debug.update(DebugUpdate {
                        acquisition_requested: input.requested,
                        connected: input.connected,
                        hardware_busy: input.busy,
                    }));
                }
            }
            if s.paused {
                continue;
            }
            if s.interfaces.stream
                && let Some(stream) = s.plugin.streams()
            {
                actions.extend(stream.update(StreamUpdate {
                    pool: &view,
                    frame_data: &s.subscriptions.frames(input.data),
                    running: input.running,
                    acquisition_requested: input.requested,
                }));
            }
            if s.interfaces.latest
                && !input.busy
                && let Some(latest) = s.plugin.latest()
            {
                latest.on_latest(&view);
            }
            if s.interfaces.registers
                && let Some(sink) = s.plugin.registers()
            {
                actions.extend(sink.on_registers(
                    &s.registers,
                    input.connected,
                    input.busy,
                    input.ctx,
                ));
            }
            s.identify(&mut actions[start..]);
        }
        actions
    }
}

pub struct Frame<'a> {
    pub snapshot: &'a DebugSnapshot,
    pub pool: &'a VariablePool,
    pub data: &'a FrameData,
    pub running: bool,
    pub requested: bool,
    pub connected: bool,
    pub busy: bool,
    pub ctx: &'a egui::Context,
}

impl Slot {
    pub fn grants(&self) -> Grants {
        self.grants
    }
    pub fn clear_registers(&mut self) {
        self.registers.clear_results();
    }
    pub fn finish_read(&mut self, request: u64) {
        self.registers.mark_completed(request);
    }
    pub fn deliver_read(
        &mut self,
        request: u64,
        sequence: u64,
        results: Vec<(u64, Result<u64, String>)>,
    ) {
        self.registers.record_batch(request, sequence, results);
    }
    #[cfg(test)]
    pub fn register_data(&self) -> &RegisterData {
        &self.registers
    }

    #[cfg(test)]
    pub fn key(&self) -> PluginKey {
        self.key
    }
    pub fn id(&self) -> &'static str {
        self.plugin.id()
    }
    pub fn icon(&self) -> &'static str {
        self.plugin.icon()
    }
    pub fn title(&self) -> &'static str {
        self.plugin.title()
    }
    pub fn short_label(&self) -> &'static str {
        self.plugin.short_label()
    }
    pub fn native_window_title(&self) -> &'static str {
        self.plugin.native_window_title()
    }
    pub fn viewport_size(&self) -> egui::Vec2 {
        self.plugin.viewport_size()
    }
    pub fn min_viewport_size(&self) -> egui::Vec2 {
        self.plugin.min_viewport_size()
    }
    pub fn is_dialog_open(&self) -> bool {
        self.plugin.is_dialog_open()
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn owns(&self, b: BindingId) -> bool {
        self.subscriptions.owns(b)
    }
    #[cfg(test)]
    pub fn binding_ids(&self) -> impl Iterator<Item = BindingId> + '_ {
        self.subscriptions.binding_ids()
    }
    pub fn select_binding(&mut self, b: BindingId, selected: bool) {
        self.subscriptions.select(b, selected);
    }
    pub fn unbind(&mut self, b: BindingId) {
        self.subscriptions.remove(b)
    }
    pub fn variable_targets(&self) -> VariableTargets {
        VariableTargets {
            scalar: self.interfaces.scalar,
            composite: self.interfaces.composite,
        }
    }
    pub fn set_enabled(&mut self, enabled: bool) -> Vec<PluginAction> {
        if self.paused != enabled {
            return vec![];
        }
        self.paused = !enabled;
        self.subscriptions.pause_changed();
        let actions = self.plugin.on_enabled_changed(enabled);
        self.stamp(actions)
    }
    fn identify(&self, actions: &mut [PluginAction]) {
        for action in actions {
            action.identify(self.key);
        }
    }
    pub(crate) fn stamp(&self, mut actions: Vec<PluginAction>) -> Vec<PluginAction> {
        self.identify(&mut actions);
        actions
    }
    pub fn save_config(&self, pool: &VariablePool) -> serde_json::Value {
        self.plugin.save_config(&self.subscriptions.reader(pool))
    }
    pub fn load_config(
        &mut self,
        value: &serde_json::Value,
        pool: &mut VariablePool,
    ) -> Result<(), String> {
        self.plugin
            .load_config(value, &mut self.subscriptions.restore(pool))
    }
    pub fn render(
        &mut self,
        ui: &mut Ui,
        pool: &Bindings<'_>,
        running: bool,
        timer_started: bool,
        access: HardwareAccess,
        header: bool,
    ) -> Vec<PluginAction> {
        let view = self.subscriptions.reader(pool.0);
        let ctx = PluginRenderContext {
            access,
            pool: &view,
            running,
            timer_started,
            viewport_id: ui.ctx().viewport_id(),
        };
        let actions = if header {
            self.plugin.render_header(ui, ctx)
        } else {
            self.plugin.render(ui, ctx)
        };
        self.stamp(actions)
    }
    pub fn quick_add_scalar(
        &mut self,
        candidate: VariableCandidate,
        pool: &mut Bindings<'_>,
    ) -> Result<bool, String> {
        let Some(target) = self.plugin.scalar() else {
            return Ok(false);
        };
        self.subscriptions
            .edit(pool.0, |port| target.quick_add_scalar(candidate, port))
    }
    pub fn add_variable_ui(
        &mut self,
        ui: &mut Ui,
        node: usize,
        name: &str,
        candidate: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        pool: &mut Bindings<'_>,
    ) -> Result<bool, String> {
        let Some(target) = self.plugin.scalar() else {
            return Ok(false);
        };
        self.subscriptions.edit(pool.0, |port| {
            target.add_variable_ui(ui, node, name, candidate, port)
        })
    }
    pub fn add_composite_candidate(
        &mut self,
        name: String,
        candidate: VariableCandidate,
        pool: &mut Bindings<'_>,
    ) -> Result<bool, String> {
        let Some(target) = self.plugin.composite() else {
            return Ok(false);
        };
        self.subscriptions.edit(pool.0, |port| {
            target.add_composite_candidate(name, candidate, port)
        })
    }
}
