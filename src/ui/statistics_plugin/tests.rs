use super::*;
use crate::model::{ScalarType, VariablePool};
use crate::ui::{
    builtins::registry,
    host::{Bindings, Frame, UpdateHandler},
};

#[test]
fn finite_values_are_accumulated_without_a_history_or_overflowing_the_delta() {
    let mut stats = Summary::default();
    for x in [f64::NAN, f64::INFINITY, -5., 2., 9., f64::NEG_INFINITY] {
        stats.push(x);
    }
    assert_eq!(
        (stats.count, stats.min, stats.max, stats.mean),
        (3, -5., 9., 2.)
    );
    let mut stats = Summary::default();
    stats.push(f64::MAX);
    stats.push(-f64::MAX);
    assert_eq!(stats.mean, 0.);
    assert_eq!(number(100.), "100");
}

fn candidate() -> VariableCandidate {
    VariableCandidate {
        label: "speed".into(),
        name: "motor.speed".into(),
        address: 0x20000010,
        ext_type: ScalarType::I16,
        size: 2,
        children: vec![],
    }
}

#[test]
fn rendered_statistics_include_the_prefix_discarded_only_by_the_other_subscriber() {
    let mut host = registry().instantiate().unwrap();
    let mut pool = VariablePool::default();
    for id in ["chart", "statistics"] {
        assert!(
            host.by_id(id)
                .unwrap()
                .quick_add_scalar(candidate(), &mut Bindings::new(&mut pool))
                .unwrap()
        );
    }
    assert_eq!(pool.iter().count(), 1);
    let v = pool.iter().next().unwrap();
    assert_eq!(v.stream_readers(), 2);
    let buf = v.stream_buffer().unwrap();
    let mut updates = UpdateHandler::default();
    buf.push((0., (-11_i64).to_le_bytes()));
    updates.clear_for(host.by_id("chart").unwrap(), &pool);
    buf.push((1., 36_i64.to_le_bytes()));
    let ctx = egui::Context::default();
    assert!(updates.collect(&mut host, &pool, true));
    host.update(Frame {
        snapshot: &Default::default(),
        pool: &pool,
        data: updates.data(),
        running: true,
        requested: true,
        connected: true,
        busy: false,
        ctx: &ctx,
    });
    assert_eq!(buf.discard_all(), 0);
    let stats = host.by_id("statistics").unwrap();
    let g = stats.grants();
    assert!(!g.write && !g.timer && !g.program && !g.registers && !g.recording);
    let mut draw = || {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                stats.render(
                    ui,
                    &Bindings::new(&mut pool),
                    true,
                    true,
                    HardwareAccess::Gui,
                    false,
                );
            });
        })
    };
    let _ = draw();
    let output = draw();
    let texts: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    for value in ["motor.speed", "2", "-11", "36", "12.5"] {
        assert!(texts.contains(&value), "{texts:?}");
    }
}

#[test]
fn rejects_duplicate_variables_and_invalid_indices_without_new_subscriptions() {
    let mut p = StatisticsPlugin::default();
    let mut pool = VariablePool::default();
    p.quick_add_scalar(candidate(), &mut pool).unwrap();
    assert!(p.quick_add_scalar(candidate(), &mut pool).is_err());
    for payload in [
        serde_json::json!({"pool_indices":[0,0]}),
        serde_json::json!({"pool_indices":[0,1]}),
    ] {
        assert!(
            StatisticsPlugin::default()
                .load_config(&payload, &mut pool)
                .is_err()
        );
    }
    assert_eq!(pool.get(0).unwrap().stream_readers(), 1);
    p.rows[0].stats.push(42.);
    p.reset_data();
    assert_eq!(p.rows[0].stats.count, 0);
    assert_eq!(p.on_enabled_changed(false).len(), 1);
}
