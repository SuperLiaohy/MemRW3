use eframe::egui;

use crate::model::{RegisterData, RegisterWidth};
use crate::ui::plugin::PluginAction;
use crate::ui::table_plugin::svd::{SvdPeripheral, SvdRegister, SvdTree};

use super::{
    SvdPanelState, parse_register_value, peripheral_matches, register_is_readable,
    register_is_writable, register_runtimes, register_width,
};

fn register(name: &str, address: u64, access: Option<&str>) -> SvdRegister {
    SvdRegister {
        name: name.to_owned(),
        description: None,
        address,
        size_bits: Some(32),
        access: access.map(str::to_owned),
        reset_value: None,
        fields: Vec::new(),
    }
}

#[test]
fn search_matches_only_top_level_peripheral_names() {
    let peripheral = SvdPeripheral {
        name: "GPIOA".to_owned(),
        description: Some("General purpose IO".to_owned()),
        base_address: 0,
        registers: vec![register("TIMER_MATCH", 0, None)],
    };

    assert!(peripheral_matches(&peripheral, "gpio"));
    assert!(!peripheral_matches(&peripheral, "timer"));
    assert!(!peripheral_matches(&peripheral, "general"));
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
    let read_only = register("RO", 0, Some("read-only"));
    assert!(register_is_readable(&read_only));
    assert!(!register_is_writable(&read_only));

    let write_only = register("WO", 4, Some("write-only"));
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
fn checked_registers_are_batched_and_throttled_outside_variable_slots() {
    let tree = SvdTree {
        device_name: "TEST".to_owned(),
        peripherals: vec![SvdPeripheral {
            name: "GPIO".to_owned(),
            description: None,
            base_address: 0x4000_0000,
            registers: vec![
                register("A", 0x4000_0000, Some("read-write")),
                register("B", 0x4000_0004, Some("read-only")),
            ],
        }],
    };
    let mut state = SvdPanelState {
        registers: register_runtimes(&tree),
        tree: Some(tree),
        ..Default::default()
    };
    assert!(state.registers.values().all(|runtime| !runtime.enabled));
    assert_eq!(state.selected_register_count(), 0);
    for runtime in state.registers.values_mut() {
        runtime.enabled = true;
    }
    assert_eq!(state.selected_register_count(), 2);

    let actions = state.update(
        &RegisterData::default(),
        true,
        false,
        &egui::Context::default(),
    );
    let [PluginAction::ReadRegisters { requests }] = actions.as_slice() else {
        panic!("expected one batched register read action");
    };
    assert_eq!(requests.len(), 2);

    let immediate = state.update(
        &RegisterData::default(),
        true,
        false,
        &egui::Context::default(),
    );
    assert!(immediate.is_empty());
}
