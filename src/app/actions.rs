use super::{MemRW3App, program::ProgramLoad};
use crate::model::BindingId;
use crate::tr;
use crate::ui::host::{PluginKey, Slot};
use crate::ui::plugin::*;
use std::{collections::HashMap, time::Duration};

#[derive(Default)]
pub(super) struct Requests {
    next: u64,
    reads: HashMap<u64, (PluginKey, u64)>,
    writes: HashMap<u64, PluginKey>,
}
impl Requests {
    pub fn has_pending_writes(&self) -> bool {
        !self.writes.is_empty()
    }
    pub fn clear(&mut self) {
        self.reads.clear();
        self.writes.clear();
    }
    fn issue(&mut self, source: PluginKey, local: u64) -> u64 {
        self.next += 1;
        self.reads.insert(self.next, (source, local));
        self.next
    }
}

/// One adapter per batch. Operations can only request a plan, never
/// rebuild it in the middle of another plugin's lifecycle callback.
struct Dispatch<'a> {
    app: &'a mut MemRW3App,
    dirty: bool,
}
impl ActionPorts for Dispatch<'_> {}

impl MemRW3App {
    pub(super) fn handle_plugin_actions(&mut self, actions: Vec<PluginAction>) {
        let mut batch = Dispatch {
            app: self,
            dirty: false,
        };
        for action in actions {
            action.dispatch(&mut batch);
        }
        batch.dirty |= batch
            .app
            .plugins
            .flush_bindings(&mut batch.app.session.pool);
        if batch.dirty && !batch.app.service.defer_plan() {
            batch.app.rebuild_slots();
        }
    }

    pub(super) fn clear_registers(&mut self) {
        self.requests.reads.clear();
        for s in self.plugins.iter_mut() {
            s.clear_registers();
        }
    }

    pub(super) fn accept_registers(&mut self, id: u64, results: Vec<(u64, Result<u64, String>)>) {
        let Some((source, local)) = self.requests.reads.remove(&id) else {
            return;
        };
        let allow = self.service.ready() && !self.mcp_blocks_gui();
        let Some(slot) = self.plugins.resolve(source) else {
            return;
        };
        if allow && !slot.paused() {
            slot.deliver_read(local, id, results);
        } else {
            slot.finish_read(local);
        }
    }
    pub(super) fn accept_write(&mut self, id: u64) -> bool {
        self.requests
            .writes
            .remove(&id)
            .is_some_and(|s| self.plugins.resolve(s).is_some())
    }

    pub(super) fn show_toast(&mut self, level: ToastLevel, message: String) {
        match level {
            ToastLevel::Success => {
                self.toasts
                    .success(message)
                    .duration(Some(Duration::from_secs(2)));
            }
            ToastLevel::Error => {
                self.toasts
                    .error(message)
                    .duration(Some(Duration::from_secs(3)));
            }
        }
    }
}

impl Dispatch<'_> {
    fn slot(&mut self, key: PluginKey) -> Option<&mut Slot> {
        if !self.app.service.gui_available(self.app.mcp_blocks_gui()) {
            return None;
        }
        self.app.plugins.resolve(key)
    }
    fn owns(&mut self, key: PluginKey, b: BindingId) -> bool {
        self.slot(key).is_some_and(|s| s.owns(b))
    }
    fn track_write(&mut self, key: PluginKey, result: Result<u64, String>) {
        match result {
            Ok(id) => {
                self.app.requests.writes.insert(id, key);
            }
            Err(e) => self.app.show_toast(ToastLevel::Error, e),
        }
    }
    fn registers(&mut self, key: PluginKey) -> bool {
        self.app.service.ready()
            && self
                .slot(key)
                .is_some_and(|s| s.grants().registers && !s.paused())
    }
}
impl UiPort for Dispatch<'_> {
    fn open_tree(&mut self, key: PluginKey, r: OpenVariableTree) {
        if let Some(id) = self.slot(key).filter(|s| !s.paused()).map(|s| s.id()) {
            self.app.variable_tree.open(id, r.viewport_id);
        }
    }
    fn toast(&mut self, key: PluginKey, r: Toast) {
        if key == PluginKey::TREE || self.app.plugins.resolve(key).is_some() {
            self.app.show_toast(r.level, r.message);
        }
    }
}
impl ProgramPort for Dispatch<'_> {
    fn load_program(&mut self, key: PluginKey, LoadProgram { path, trace }: LoadProgram) {
        if !self.app.service.gui_available(self.app.mcp_blocks_gui()) {
            return;
        }
        if key != PluginKey::TREE
            && !self
                .slot(key)
                .is_some_and(|s| s.grants().program && !s.paused())
        {
            return;
        }
        match self.app.program.load(
            &self.app.probe_worker,
            &path,
            if trace {
                ProgramLoad::Trace(&mut self.app.session.pool)
            } else {
                ProgramLoad::Symbols(&mut self.app.session.pool)
            },
        ) {
            Ok(model) => {
                self.app
                    .variable_tree
                    .set_program(self.app.program.path(), model);
                self.app.updates.reset(&mut self.app.plugins);
                self.app.clear_registers();
                self.dirty = true;
                let disabled = self
                    .app
                    .session
                    .pool
                    .iter()
                    .filter(|v| !v.is_resolved())
                    .count();
                if disabled != 0 {
                    self.app.show_toast(
                        ToastLevel::Error,
                        tr!(
                            "已加载符号，已禁用 {} 个失效变量。请追踪或重新添加变量。",
                            "Symbols loaded. Disabled {} invalid watches. Trace or re-add them.",
                            disabled
                        ),
                    );
                    return;
                }
                let message = if trace {
                    tr!(
                        "追踪完成，所有变量已更新",
                        "Trace complete. All variables updated."
                    )
                } else {
                    tr!("ELF 符号已加载", "ELF symbols loaded")
                };
                self.app.show_toast(ToastLevel::Success, message.to_owned());
            }
            Err(error) => {
                self.app
                    .toasts
                    .error(error)
                    .duration(Some(Duration::from_secs(8)))
                    .closable(true);
            }
        }
    }
}
impl BindingPort for Dispatch<'_> {
    fn remove(&mut self, key: PluginKey, r: RemoveVariable) {
        if self.owns(key, r.binding_id) {
            self.app.plugins.resolve(key).unwrap().unbind(r.binding_id);
            self.dirty |= self.app.session.pool.unbind(r.binding_id);
        }
    }
    fn set_enabled(&mut self, key: PluginKey, r: SetVariableEnabled) {
        if let Some(slot) = self.slot(key) {
            slot.select_binding(r.binding_id, r.enabled);
        }
    }
    fn set_rate(&mut self, key: PluginKey, r: SetPeriodicRate) {
        if self.owns(key, r.binding_id) {
            self.dirty |= self.app.session.pool.set_periodic_rate(r.binding_id, r.hz);
        }
    }
    fn clear_history(&mut self, key: PluginKey, _: ClearHistory) {
        if let Some(slot) = self.app.plugins.resolve(key) {
            self.app.updates.clear_for(slot, &self.app.session.pool);
        }
    }
    fn reset_timer(&mut self, key: PluginKey, _: ResetAcquisitionTimer) {
        if self
            .slot(key)
            .is_some_and(|s| s.grants().timer && !s.paused())
        {
            self.app.reset_acquisition_timer();
        }
    }
}
impl WritePort for Dispatch<'_> {
    fn write_variable(&mut self, key: PluginKey, r: WriteVariable) {
        if !self.app.service.ready()
            || !self
                .slot(key)
                .is_some_and(|s| s.grants().write && !s.paused() && s.owns(r.binding_id))
        {
            return;
        }
        let pool = &self.app.session.pool;
        if let Some(var) = pool
            .binding_var_id(r.binding_id)
            .and_then(|id| pool.get(id))
        {
            let result = self
                .app
                .probe_worker
                .write_variable(key.lane(), var, r.value);
            self.track_write(key, result);
        }
    }
}
impl RegisterPort for Dispatch<'_> {
    fn clear_registers(&mut self, key: PluginKey, _: ClearRegisterCache) {
        if let Some(s) = self.app.plugins.resolve(key) {
            s.clear_registers();
            self.app
                .requests
                .reads
                .retain(|_, (owner, _)| *owner != key);
        }
    }
    fn read_registers(&mut self, key: PluginKey, r: ReadRegisters) {
        if !r.requests.is_empty() && self.registers(key) {
            let id = self.app.requests.issue(key, r.request_id);
            match self
                .app
                .probe_worker
                .read_registers(key.lane(), id, r.requests)
            {
                Ok(()) => return,
                Err(e) => {
                    self.app.requests.reads.remove(&id);
                    self.app.show_toast(ToastLevel::Error, e);
                }
            }
        }
        if let Some(s) = self.app.plugins.resolve(key) {
            s.finish_read(r.request_id);
        }
    }
    fn write_register(&mut self, key: PluginKey, r: WriteRegister) {
        if self.registers(key) && self.slot(key).is_some_and(|s| s.grants().write) {
            let result = self.app.probe_worker.write_register(key.lane(), r.request);
            self.track_write(key, result);
        }
    }
}
impl DebugPort for Dispatch<'_> {
    fn debug(&mut self, key: PluginKey, r: DebugRequest) {
        if !self.app.plugins.is_debug(key) {
            return;
        }
        let result = if self
            .slot(key)
            .is_some_and(|s| !s.paused() || matches!(r.command, crate::model::DebugCommand::Stop))
        {
            self.app.probe_worker.debug(r.request_id, r.command)
        } else {
            Err(tr!("调试操作暂不可用", "Debugger unavailable during transition").to_owned())
        };
        if let Err(error) = result {
            self.app.plugins.reject(r.request_id);
            self.app.show_toast(ToastLevel::Error, error);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ConnectionState, SamplingDemand, ScalarType};
    use crate::ui::host::Bindings;
    use crate::ui::plugin::VariableCandidate;

    #[test]
    fn table_rate_survives_chart_promotion_pause_and_removal() {
        let mut app = MemRW3App::new_for_test();
        let candidate = VariableCandidate {
            label: "speed".into(),
            name: "motor.speed".into(),
            address: 0x2000_0010,
            ext_type: ScalarType::Float,
            size: 4,
            children: vec![],
        };
        let demand = |app: &MemRW3App| app.session.pool.iter().next().unwrap().effective_demand();
        let rate = |hz| {
            Some(SamplingDemand::Periodic(
                std::num::NonZeroU32::new(hz).unwrap(),
            ))
        };

        app.plugins
            .by_id("table")
            .unwrap()
            .quick_add_scalar(candidate.clone(), &mut Bindings::new(&mut app.session.pool))
            .unwrap();
        app.handle_plugin_actions(vec![]);
        assert_eq!(app.session.slot_count, 1);
        assert_eq!(demand(&app), rate(10));

        app.plugins
            .by_id("chart")
            .unwrap()
            .quick_add_scalar(candidate, &mut Bindings::new(&mut app.session.pool))
            .unwrap();
        app.handle_plugin_actions(vec![]);
        assert_eq!(app.session.pool.iter().count(), 1);
        assert_eq!(demand(&app), Some(SamplingDemand::FullSpeed));
        let actions = app.plugins.by_id("table").unwrap().set_enabled(false);
        let binding_id = app
            .plugins
            .by_id("table")
            .unwrap()
            .binding_ids()
            .next()
            .unwrap();
        app.handle_plugin_actions(actions);
        let actions = app
            .plugins
            .by_id("table")
            .unwrap()
            .stamp(vec![PluginAction::set_rate(
                binding_id,
                25.try_into().unwrap(),
            )]);
        app.handle_plugin_actions(actions);
        let actions = app.plugins.by_id("table").unwrap().set_enabled(true);
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), Some(SamplingDemand::FullSpeed));

        let actions = app.plugins.by_id("chart").unwrap().set_enabled(false);
        let chart_id = app
            .plugins
            .by_id("chart")
            .unwrap()
            .binding_ids()
            .next()
            .unwrap();
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), rate(25));
        let actions = app
            .plugins
            .by_id("table")
            .unwrap()
            .stamp(vec![PluginAction::set_rate(
                binding_id,
                7.try_into().unwrap(),
            )]);
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), rate(7));
        let actions = app.plugins.by_id("chart").unwrap().set_enabled(true);
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), Some(SamplingDemand::FullSpeed));
        let actions = app
            .plugins
            .by_id("chart")
            .unwrap()
            .stamp(vec![PluginAction::remove(chart_id)]);
        app.handle_plugin_actions(actions);
        assert_eq!(demand(&app), rate(7));
        let actions = app.plugins.by_id("table").unwrap().set_enabled(false);
        app.handle_plugin_actions(actions);
        assert_eq!(app.session.slot_count, 0);
        assert_eq!(demand(&app), None);
    }

    #[test]
    fn two_local_request_numbers_and_a_replaced_instance_remain_isolated() {
        let mut app = MemRW3App::new_for_test();
        app.service.set_for_test(ConnectionState::Connected);
        let a = app.plugins.by_id("table").unwrap().key();
        let b = app.plugins.by_id("chart").unwrap().key();
        let first = app.requests.issue(a, 1);
        let second = app.requests.issue(b, 1);
        app.accept_registers(second, vec![(8, Ok(22))]);
        app.accept_registers(first, vec![(8, Ok(11))]);
        assert_eq!(
            app.plugins
                .resolve(a)
                .unwrap()
                .register_data()
                .get(&8)
                .unwrap()
                .value,
            Ok(11)
        );
        assert_eq!(
            app.plugins
                .resolve(b)
                .unwrap()
                .register_data()
                .get(&8)
                .unwrap()
                .value,
            Ok(22)
        );
        let stale = app.requests.issue(a, 2);
        app.plugins = app.registry.instantiate().unwrap();
        app.accept_registers(stale, vec![(8, Ok(99))]);
        assert!(
            app.plugins
                .by_id("table")
                .unwrap()
                .register_data()
                .get(&8)
                .is_none()
        );
        assert!(app.requests.reads.is_empty());
    }

    #[test]
    fn a_consumer_cannot_remove_or_write_another_plugins_binding() {
        let mut app = MemRW3App::new_for_test();
        app.service.set_for_test(ConnectionState::Connected);
        let table = app.plugins.by_id("table").unwrap();
        table
            .quick_add_scalar(
                VariableCandidate {
                    label: "val".into(),
                    name: "val".into(),
                    address: 0x20000000,
                    ext_type: ScalarType::U32,
                    size: 4,
                    children: vec![],
                },
                &mut Bindings::new(&mut app.session.pool),
            )
            .unwrap();
        let id = table.binding_ids().next().unwrap();
        let foreign = app.plugins.by_id("chart").unwrap().stamp(vec![
            PluginAction::remove(id),
            PluginAction::write_variable(id, 3),
            PluginAction::set_enabled(id, false),
            PluginAction::set_rate(id, 20.try_into().unwrap()),
        ]);
        app.handle_plugin_actions(foreign);
        assert_eq!(
            app.session.pool.iter().next().unwrap().effective_demand(),
            Some(SamplingDemand::Periodic(10.try_into().unwrap()))
        );
        assert!(app.requests.writes.is_empty());
    }

    #[test]
    fn local_debug_rejections_do_not_forge_worker_acknowledgements() {
        let mut app = MemRW3App::new_for_test();
        app.debug_snapshot.last_handled_request_id = Some(9);
        for state in [
            ConnectionState::StoppingAcquisition,
            ConnectionState::Flashing {
                file_name: "test".into(),
                rebuild_slots: false,
            },
        ] {
            app.service.set_for_test(state);
            let actions = app
                .plugins
                .by_id("debug")
                .unwrap()
                .stamp(vec![PluginAction::debug(
                    10,
                    crate::model::DebugCommand::Halt,
                )]);
            app.handle_plugin_actions(actions);
            assert_eq!(app.debug_snapshot.last_handled_request_id, Some(9));
            assert!(app.debug_snapshot.last_error.is_none());
        }
    }
}
