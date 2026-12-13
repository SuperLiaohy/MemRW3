use super::*;
use crate::model::{SamplingDemand, ScalarType};
use crate::ui::builtins::registry;
use serde_json::{Value, json};

#[derive(Default)]
struct Monitor<const N: usize> {
    variable: Option<usize>,
    values: Vec<u8>,
}
impl<const N: usize> Panel for Monitor<N> {
    fn id(&self) -> &'static str {
        if N == 0 { "first" } else { "second" }
    }
    fn title(&self) -> &'static str {
        self.id()
    }
    fn render(&mut self, _: &mut Ui, _: PluginRenderContext<'_>) -> Vec<PluginAction> {
        vec![]
    }
}
impl<const N: usize> Lifecycle for Monitor<N> {}
impl<const N: usize> Config for Monitor<N> {
    fn save_config(&self, _: &dyn Samples) -> Value {
        json!(self.values)
    }
    fn load_config(&mut self, _: &Value, _: &mut dyn RestoreBindings) -> Result<(), String> {
        Ok(())
    }
}
impl<const N: usize> Plugin for Monitor<N> {
    fn streams(&mut self) -> Option<&mut dyn StreamSink> {
        Some(self)
    }
    fn scalar(&mut self) -> Option<&mut dyn ScalarTarget> {
        Some(self)
    }
}
impl<const N: usize> ScalarTarget for Monitor<N> {
    fn add_variable_ui(
        &mut self,
        _: &mut Ui,
        _: usize,
        _: &str,
        _: &mut dyn FnMut() -> Result<VariableCandidate, String>,
        _: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        Ok(false)
    }
    fn quick_add_scalar(
        &mut self,
        v: VariableCandidate,
        p: &mut dyn VariableBinder,
    ) -> Result<bool, String> {
        let (id, _) = p.bind_candidate(&v, SamplingDemand::FullSpeed);
        if v.name == "bad" {
            return Err("rollback".into());
        }
        self.variable = Some(id);
        Ok(true)
    }
}
impl<const N: usize> StreamSink for Monitor<N> {
    fn update(&mut self, c: StreamUpdate<'_>) -> Vec<PluginAction> {
        if let Some(id) = self.variable
            && c.running
        {
            let data = c.frame_data.get(&id).unwrap();
            self.values.extend(data.iter().map(|v| v.1[0]));
        }
        vec![]
    }
}
fn candidate(name: &str) -> VariableCandidate {
    VariableCandidate {
        label: name.into(),
        name: name.into(),
        address: 0x20000000,
        ext_type: ScalarType::U8,
        size: 1,
        children: vec![],
    }
}
#[test]
fn one_producer_two_consumers_with_independent_clear_boundaries() {
    let mut registry = registry();
    registry.register::<Monitor<0>>(Default::default());
    registry.register::<Monitor<1>>(Default::default());
    let mut host = registry.instantiate().unwrap();
    let mut pool = VariablePool::default();
    assert!(
        host.by_id("first")
            .unwrap()
            .quick_add_scalar(candidate("bad"), &mut Bindings::new(&mut pool))
            .is_err()
    );
    assert_eq!(pool.iter().count(), 0);
    for id in ["first", "second"] {
        host.by_id(id)
            .unwrap()
            .quick_add_scalar(candidate("value"), &mut Bindings::new(&mut pool))
            .unwrap();
    }
    assert_eq!(pool.iter().count(), 1);
    let var = pool.iter().next().unwrap();
    assert_eq!(var.stream_readers(), 2);
    let buffer = var.stream_buffer().unwrap();
    let mut updates = UpdateHandler::default();
    let tick = |updates: &mut UpdateHandler, host: &mut PluginHost| {
        updates.collect(host, &pool, true);
        host.update(Frame {
            data: updates.data(),
            snapshot: &Default::default(),
            pool: &pool,
            running: true,
            requested: true,
            connected: true,
            busy: false,
            ctx: &egui::Context::default(),
        });
    };
    buffer.push((0., [1; 8]));
    tick(&mut updates, &mut host);
    buffer.push((1., [2; 8]));
    updates.clear_for(host.by_id("first").unwrap(), &pool);
    buffer.push((2., [3; 8]));
    tick(&mut updates, &mut host);
    buffer.push((3., [4; 8]));
    tick(&mut updates, &mut host);
    assert_eq!(
        host.by_id("first").unwrap().save_config(&pool),
        json!([1, 3, 4])
    );
    assert_eq!(
        host.by_id("second").unwrap().save_config(&pool),
        json!([1, 2, 3, 4])
    );
    assert_eq!(buffer.discard_all(), 0);
}

#[test]
fn duplicate_ids_debug_seats_and_missing_interfaces_are_rejected() {
    let mut r = registry();
    r.register::<Monitor<0>>(Default::default());
    r.register::<Monitor<0>>(Default::default());
    assert!(r.instantiate().is_err());
    let mut r = registry();
    r.register::<Monitor<0>>(Grants {
        registers: true,
        ..Default::default()
    });
    assert!(r.instantiate().is_err());
    let mut r = registry();
    let existing = r.factories.iter().find(|f| f.debug).unwrap();
    r.factories.push(Factory {
        create: existing.create,
        grants: existing.grants,
        debug: true,
    });
    assert!(r.instantiate().is_err());
    assert!(PluginRegistry::default().instantiate().is_err());
}
#[test]
fn scheduling_keeps_debug_first_regardless_of_display_order() {
    let mut host = registry().instantiate().unwrap();
    let first = host.scheduled().next().unwrap().key;
    assert!(host.is_debug(first));
    assert_ne!(first, host.iter().next().unwrap().key);
}

#[test]
fn registered_scalar_streams_share_one_variable_across_config_restore() {
    let mut host = registry().instantiate().unwrap();
    let mut pool = VariablePool::default();
    let mut payloads = vec![];
    for s in host
        .iter_mut()
        .filter(|s| s.interfaces.stream && s.interfaces.scalar)
    {
        assert!(
            s.quick_add_scalar(candidate("value"), &mut Bindings::new(&mut pool))
                .unwrap()
        );
        payloads.push((s.id(), s.save_config(&pool)));
    }
    assert!(!payloads.is_empty());
    assert_eq!(pool.iter().count(), 1);
    assert_eq!(pool.iter().next().unwrap().stream_readers(), payloads.len());
    let mut restored = registry().instantiate().unwrap();
    let mut new_pool = VariablePool::default();
    new_pool.add(&candidate("value").to_spec());
    for (id, payload) in &payloads {
        let slot = restored.by_id(id).unwrap();
        slot.load_config(payload, &mut new_pool).unwrap();
        assert_eq!(&slot.save_config(&new_pool), payload);
    }
    for (id, _) in &payloads {
        let slot = restored.by_id(id).unwrap();
        slot.set_enabled(false);
        assert!(slot.paused());
        restored.flush_bindings(&mut new_pool);
        assert_eq!(
            new_pool.get(0).unwrap().stream_readers(),
            payloads.len() - 1
        );
        restored.by_id(id).unwrap().set_enabled(true);
        restored.flush_bindings(&mut new_pool);
    }
    assert_eq!(
        new_pool.iter().next().unwrap().stream_readers(),
        payloads.len()
    );
}

#[test]
fn pause_restores_only_selected_bindings_without_changing_user_selection() {
    let mut host = registry().instantiate().unwrap();
    let mut pool = VariablePool::default();
    let table = host.by_id("table").unwrap();
    for name in ["a", "b"] {
        table
            .quick_add_scalar(candidate(name), &mut Bindings::new(&mut pool))
            .unwrap();
    }
    let first = table
        .binding_ids()
        .find(|id| pool.binding_var_id(*id) == Some(0))
        .unwrap();
    table.select_binding(first, false);
    table.set_enabled(false);
    assert!(host.flush_bindings(&mut pool));
    assert!(pool.iter().all(|v| v.effective_demand().is_none()));
    host.by_id("table").unwrap().set_enabled(true);
    assert!(host.flush_bindings(&mut pool));
    assert!(pool.get(0).unwrap().effective_demand().is_none());
    assert!(pool.get(1).unwrap().effective_demand().is_some());
    assert!(!host.flush_bindings(&mut pool));
}
