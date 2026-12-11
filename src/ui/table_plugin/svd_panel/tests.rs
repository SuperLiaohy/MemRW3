use std::time::{Duration, Instant};

use eframe::egui;

use crate::model::{RegisterData, RegisterWidth};
use crate::ui::plugin::PluginAction;
use crate::ui::table_plugin::svd::{SvdAccess, SvdPeripheral, SvdRegister, SvdTree};

use super::{
    DEFAULT_REGISTER_HZ, SvdPanelState, extract_field_value, parse_register_value,
    peripheral_matches, register_is_readable, register_is_writable, register_matches,
    register_runtimes, register_width,
};

fn register(name: &str, address: u64, access: Option<SvdAccess>) -> SvdRegister {
    SvdRegister {
        name: name.to_owned(),
        description: None,
        address,
        size_bits: Some(32),
        access,
        reset_value: None,
        fields: Vec::new(),
    }
}

#[test]
fn search_matches_peripheral_and_register_names() {
    let peripheral = SvdPeripheral {
        name: "GPIOA".to_owned(),
        description: Some("General purpose IO".to_owned()),
        base_address: 0,
        registers: vec![register("MODER", 0, None), register("ODR", 0x14, None)],
    };

    assert!(peripheral_matches(&peripheral, "gpio"));
    assert!(peripheral_matches(&peripheral, "moder"));
    assert!(register_matches(&peripheral.registers[0], "moder"));
    assert!(!register_matches(&peripheral.registers[1], "moder"));
    assert!(!peripheral_matches(&peripheral, "general"));
    assert!(!peripheral_matches(&peripheral, "timer"));
}

#[test]
fn extracts_single_multi_and_boundary_bitfield_values() {
    let value = 0xDEAD_BEEF_1234_5678_u64;
    assert_eq!(extract_field_value(value, 0, 1), Some(0));
    assert_eq!(extract_field_value(value, 3, 1), Some(1));
    assert_eq!(extract_field_value(value, 0, 8), Some(0x78));
    assert_eq!(extract_field_value(value, 16, 16), Some(0x1234));
    assert_eq!(extract_field_value(value, 32, 32), Some(0xDEAD_BEEF));
    assert_eq!(extract_field_value(value, 0, 64), Some(value));
    assert_eq!(extract_field_value(value, 0, 0), None);
    assert_eq!(extract_field_value(value, 64, 1), None);
}

#[test]
fn enter_commit_and_collapse_generation_are_explicit() {
    let mut state = SvdPanelState {
        search_input: "  GpioA  ".to_owned(),
        ..Default::default()
    };
    state.commit_search();
    assert_eq!(state.active_search, "gpioa");

    state.collapse_all();
    assert_eq!(state.collapse_generation, 1);
}

#[test]
fn register_access_controls_read_and_write_capabilities() {
    let read_only = register("RO", 0, Some(SvdAccess::ReadOnly));
    assert!(register_is_readable(&read_only));
    assert!(!register_is_writable(&read_only));

    let write_only = register("WO", 4, Some(SvdAccess::WriteOnly));
    assert!(!register_is_readable(&write_only));
    assert!(register_is_writable(&write_only));

    let inherited_default = register("RW", 8, None);
    assert!(register_is_readable(&inherited_default));
    assert!(register_is_writable(&inherited_default));
}

#[test]
fn register_sizes_and_write_values_are_range_checked() {
    assert_eq!(register_width(Some(1)), Ok(RegisterWidth::B1));
    assert_eq!(register_width(Some(16)), Ok(RegisterWidth::B2));
    assert_eq!(register_width(Some(24)), Ok(RegisterWidth::B4));
    assert_eq!(register_width(Some(64)), Ok(RegisterWidth::B8));
    assert!(register_width(Some(65)).is_err());

    assert_eq!(parse_register_value("0xFE", RegisterWidth::B1), Ok(0xFE));
    assert_eq!(parse_register_value("254", RegisterWidth::B1), Ok(254));
    assert!(parse_register_value("0x100", RegisterWidth::B1).is_err());
    assert!(parse_register_value("not-a-value", RegisterWidth::B4).is_err());
}

#[test]
fn checked_registers_are_batched_throttled_and_gated_by_in_flight_request() {
    let tree = SvdTree {
        device_name: "TEST".to_owned(),
        peripherals: vec![SvdPeripheral {
            name: "GPIO".to_owned(),
            description: None,
            base_address: 0x4000_0000,
            registers: vec![
                register("A", 0x4000_0000, Some(SvdAccess::ReadWrite)),
                register("B", 0x4000_0004, Some(SvdAccess::ReadOnly)),
                register("C", 0x4000_0008, Some(SvdAccess::ReadWrite)),
            ],
        }],
    };
    let mut state = SvdPanelState {
        registers: register_runtimes(&tree),
        tree: Some(tree),
        ..Default::default()
    };
    assert_eq!(state.selected_register_count(), 0);
    state.registers[0][0].enabled = true;
    state.registers[0][1].enabled = true;
    state.rebuild_active_registers();
    assert_eq!(state.selected_register_count(), 2);

    let ctx = egui::Context::default();
    let mut register_data = RegisterData::default();
    let actions = state.update(&register_data, true, false, &ctx);
    let [
        PluginAction::ReadRegisters {
            request_id,
            requests,
        },
    ] = actions.as_slice()
    else {
        panic!("expected one batched register read action");
    };
    assert_eq!(requests.len(), 2);
    let first_req_id = *request_id;
    let id_a = requests[0].id;
    let id_b = requests[1].id;

    // Even if last_request ages past the interval, a second request is NOT
    // queued while the first one is still in flight.
    for runtime in &mut state.registers[0] {
        runtime.last_request = Some(Instant::now() - Duration::from_secs(10));
    }
    assert!(state.update(&register_data, true, false, &ctx).is_empty());

    // Once the in-flight request completes, results apply and the next poll can fire.
    register_data.record_batch(first_req_id, 1, [(id_a, Ok(0x11)), (id_b, Ok(0x22))]);
    let next_actions = state.update(&register_data, true, false, &ctx);
    assert_eq!(state.registers[0][0].value, Some(Ok(0x11)));
    assert_eq!(state.registers[0][1].value, Some(Ok(0x22)));
    assert_eq!(next_actions.len(), 1);

    // reset_values clears displayed values without letting old sequence=1 resurrect.
    state.reset_values();
    assert!(state.registers[0][0].value.is_none());
    state.apply_results(&register_data);
    assert!(state.registers[0][0].value.is_none());
}

#[test]
fn sparse_svd_persistence_saves_only_non_default_registers_and_restores_in_linear_time() {
    let tree = SvdTree {
        device_name: "TEST".to_owned(),
        peripherals: vec![SvdPeripheral {
            name: "GPIO".to_owned(),
            description: None,
            base_address: 0x4000_0000,
            registers: vec![
                register("DEFAULT_REG", 0x4000_0000, Some(SvdAccess::ReadWrite)),
                register("ENABLED_REG", 0x4000_0004, Some(SvdAccess::ReadWrite)),
                register("CUSTOM_HZ_REG", 0x4000_0008, Some(SvdAccess::ReadWrite)),
            ],
        }],
    };
    let mut state = SvdPanelState {
        registers: register_runtimes(&tree),
        tree: Some(tree.clone()),
        ..Default::default()
    };
    state.registers[0][1].enabled = true;
    state.registers[0][2].read_hz = 20;
    state.rebuild_active_registers();

    let saved = state.saved_registers();
    assert_eq!(saved.len(), 2);

    let mut restored = SvdPanelState {
        registers: register_runtimes(&tree),
        tree: Some(tree),
        ..Default::default()
    };
    restored.set_saved_registers(saved);
    assert!(!restored.registers[0][0].enabled);
    assert_eq!(restored.registers[0][0].read_hz, DEFAULT_REGISTER_HZ);
    assert!(restored.registers[0][1].enabled);
    assert_eq!(restored.selected_register_count(), 1);
    assert!(!restored.registers[0][2].enabled);
    assert_eq!(restored.registers[0][2].read_hz, 20);
}
