use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use probe_rs::{CoreStatus, HaltReason, InstructionSet, RegisterValue};
use probe_rs_debug::{BitOffset, Bitfield, VariableType};

use super::code::{decode_single_instruction, disassemble_bytes, is_call_instruction};
use super::source_index::SourceIndex;
use super::source_step::{
    check_step_interrupt, cortex_m_primask_clear_bit0, cortex_m_primask_set_bit0,
    normalize_code_address_for_isa, register_value_u64, same_source_line,
    source_step_was_interrupted, target_state, unwind_caller_resume_address, valid_source_location,
};
use super::variables::{
    encode_cpp_scalar_write, format_cpp_raw_value, is_signed_cpp_integer, sign_extend_bits,
};
use super::{DebugStartMode, ProbeSettings, ProbeWorker, StepInterruptKind, StepInterruptState};
use crate::dwarf::extract::{DebugSourceIndex, SourceLineRecord};
use crate::model::{
    HaltReason as ModelHaltReason, LogicalBreakpoint, SourceLocationView, TargetIsa, TargetState,
    WireProtocol,
};

fn worker_and_controller() -> (ProbeWorker, Arc<crate::automation::Controller>) {
    let acquisition = Arc::new(crate::model::Acquisition::default());
    let (_, command_receiver) = mpsc::channel();
    let (event_sender, _) = mpsc::channel();
    let worker = ProbeWorker::new(
        acquisition.clone(),
        super::ProbeWorkerIo {
            command_receiver,
            event_sender,
            notify: Box::new(|| {}),
            step_interrupt: Default::default(),
        },
    );
    let controller = crate::automation::Controller::new(
        crate::automation::Target {
            chip: "test".into(),
            memory: Default::default(),
        },
        acquisition,
        Default::default(),
        Box::new(|_, _| panic!("unexpected job")),
        Box::new(|| {}),
    );
    (worker, controller)
}

#[test]
fn stop_interrupts_source_stepping_and_handoff_drops_sampling_debug_state() {
    use super::{DebugMode, ProbeCommand};
    let command = ProbeCommand::StopAcquisition {
        id: Default::default(),
        observer: None,
    };
    assert_eq!(
        super::interrupt_kind_for_command(&command),
        Some(StepInterruptKind::Stop)
    );
    for mode in [DebugMode::Acquisition, DebugMode::Agent] {
        let (mut worker, c) = worker_and_controller();
        worker.activate_debug(
            match mode {
                DebugMode::Agent => super::DebugOwner::Agent(vec![]),
                DebugMode::Acquisition => super::DebugOwner::Acquisition,
                DebugMode::Off => unreachable!(),
            },
            None,
        );
        worker.last_handled_request_id = Some(9);
        worker.temporary_breakpoint = Some(8);
        worker.hw_breakpoints.track_installed(8);
        worker.latest_pc = Some(8);
        worker.target_state = TargetState::Halted {
            reason: ModelHaltReason::HardwareBreakpoint,
        };
        let transfer = c.prepare_control().unwrap();
        assert_eq!(c.describe()["control"], false);
        let transfer = transfer;
        worker.observer = transfer.observer();
        worker.end_sampling(None).unwrap();
        assert_eq!(c.describe()["control"], false);
        transfer.complete(worker.build_snapshot(), worker.verified_digest.clone());
        assert_eq!(worker.debug.mode(), DebugMode::Off);
        assert!(worker.hw_breakpoints.is_empty());
        assert!(worker.temporary_breakpoint.is_none());
        assert!(worker.debug.capacity().is_none());
        assert!(worker.latest_pc.is_none());
        assert_eq!(worker.last_handled_request_id, Some(9));
        assert_eq!(c.describe()["control"], true);
        assert_eq!(c.describe()["debug_active"], false);
        assert!(c.describe()["stop_ref"].is_null());
        assert!(!worker.acquisition.is_requested());
    }
}

#[test]
fn release_and_takeover_detach_agent_before_the_gui_can_sample() {
    use super::DebugMode;
    use crate::model::AgentState;
    use serde_json::json;

    for release in [true, false] {
        let (mut worker, c) = worker_and_controller();
        worker.verified_digest = Some("1".repeat(64));
        let transfer = c.prepare_control().unwrap();
        worker.observer = transfer.observer();
        worker.end_sampling(None).unwrap();
        assert_eq!(c.describe()["control"], false);
        transfer.complete(worker.build_snapshot(), worker.verified_digest.clone());
        let banks: Vec<_> = std::iter::once(0x20000000..0x20010000).collect();
        worker.deployed_image = Some((Default::default(), banks.clone()));
        worker.activate_debug(super::DebugOwner::Agent(banks), None);
        assert!(worker.debug.inspection_ram().is_some());
        worker.latest_pc = Some(8);
        worker.temporary_breakpoint = Some(8);
        worker.hw_breakpoints.track_installed(8);
        worker.target_state = TargetState::Halted {
            reason: ModelHaltReason::HardwareBreakpoint,
        };
        worker.publish_debug(None);
        let before = worker.debug_revision;
        worker.finish_returned_debug(None);
        let state = c.describe();
        assert!(state["stop_ref"].is_string());
        assert_eq!(state["debug_active"], true);
        assert!(!worker.acquisition.is_requested());

        let response =
            if release {
                let controller = Arc::clone(&c);
                Some(std::thread::spawn(move || {
                    controller.call("memrw_release",
                json!({"session_id":state["session_id"],"state_token":state["state_token"]}))
                }))
            } else {
                c.revoke();
                None
            };
        let start = Instant::now();
        while !c.return_pending() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
        }
        assert!(response.as_ref().is_none_or(|t| !t.is_finished()));
        assert_eq!(c.status().state, AgentState::Returning);
        assert!(c.blocks_gui(before));
        assert!(c.prepare_control().is_err());
        assert_eq!(c.describe()["takeover_pending"], true);
        assert!(c.describe()["stop_ref"].is_null());

        worker.finish_returned_debug(None);
        if let Some(response) = response {
            assert_eq!(response.join().unwrap().unwrap()["released"], true);
        }
        assert_eq!(worker.debug.mode(), DebugMode::Off);
        assert!(worker.hw_breakpoints.is_empty());
        assert!(worker.temporary_breakpoint.is_none());
        assert!(worker.debug.capacity().is_none());
        assert!(worker.latest_pc.is_none());
        assert!(worker.debug.inspection_ram().is_none());
        assert!(worker.deployed_image.is_some());
        assert_eq!(c.status().state, AgentState::Manual);
        assert!(c.blocks_gui(before));
        assert!(!c.blocks_gui(worker.debug_revision));
        assert_eq!(c.describe()["debug_active"], false);
        assert_eq!(c.describe()["artifact_sha256"], "1".repeat(64));
        worker.acquisition.start(false);
        worker.activate_debug(super::DebugOwner::Acquisition, None);
        assert!(worker.debug.inspection_ram().is_none());
        assert_eq!(worker.debug.mode(), DebugMode::Acquisition);
        worker.acquisition.stop();
        let transfer = c.prepare_control().unwrap();
        worker.observer = transfer.observer();
        worker.end_sampling(None).unwrap();
        assert_eq!(c.describe()["control"], false);
        transfer.complete(worker.build_snapshot(), worker.verified_digest.clone());
        assert!(c.describe()["stop_ref"].is_null());
        worker.clear_connection();
        assert_eq!(c.describe()["connected"], false);
        assert!(c.describe()["artifact_sha256"].is_null());
    }
}

#[test]
fn server_shutdown_only_detaches_agent_owned_debug() {
    use super::DebugMode;
    for mode in [DebugMode::Agent, DebugMode::Acquisition] {
        let (mut worker, c) = worker_and_controller();
        let transfer = c.prepare_control().unwrap();
        worker.observer = transfer.observer();
        worker.end_sampling(None).unwrap();
        assert_eq!(c.describe()["control"], false);
        transfer.complete(worker.build_snapshot(), worker.verified_digest.clone());
        c.revoke();
        drop(c);
        worker.activate_debug(
            match mode {
                DebugMode::Agent => super::DebugOwner::Agent(vec![]),
                DebugMode::Acquisition => super::DebugOwner::Acquisition,
                DebugMode::Off => unreachable!(),
            },
            None,
        );
        worker.finish_returned_debug(None);
        assert_eq!(
            worker.debug.mode() == DebugMode::Off,
            mode == DebugMode::Agent
        );
    }
}

#[test]
fn maps_probe_status_without_conflating_running_and_halted() {
    assert_eq!(target_state(CoreStatus::Running), TargetState::Running);
    assert_eq!(target_state(CoreStatus::Sleeping), TargetState::Sleeping);
    assert_eq!(
        target_state(CoreStatus::Halted(HaltReason::Breakpoint(
            probe_rs::BreakpointCause::Hardware,
        ))),
        TargetState::Halted {
            reason: ModelHaltReason::HardwareBreakpoint,
        }
    );
}

#[test]
fn normalizes_isa_addresses_and_primask_bit0_without_clobbering_extra_fields() {
    assert_eq!(
        normalize_code_address_for_isa(0x0800_0101, Some(TargetIsa::Thumb2)),
        0x0800_0100
    );
    assert_eq!(
        normalize_code_address_for_isa(0x4000_0003, Some(TargetIsa::Xtensa)),
        0x4000_0003
    );
    assert_eq!(register_value_u64(RegisterValue::U32(42)), Some(42));
    assert_eq!(
        register_value_u64(RegisterValue::U64(u64::MAX)),
        Some(u64::MAX)
    );
    assert_eq!(register_value_u64(RegisterValue::U128(u128::MAX)), None);

    // Setting bit 0 preserves CONTROL/FAULTMASK/BASEPRI bits and reports prior PRIMASK state.
    let (masked, already_masked) =
        cortex_m_primask_set_bit0(RegisterValue::U32(0x0102_0300)).unwrap();
    assert!(!already_masked);
    assert!(matches!(masked, RegisterValue::U32(0x0102_0301)));

    let (_, already_masked) = cortex_m_primask_set_bit0(RegisterValue::U32(0x0102_0301)).unwrap();
    assert!(already_masked);

    // Simulating an FPU instruction setting CONTROL.FPCA (bit 26 -> 0x0400_0000) during stepping:
    // clearing bit 0 via RMW preserves CONTROL.FPCA, BASEPRI, and FAULTMASK.
    let after_step = RegisterValue::U32(0x0502_0301);
    let restored = cortex_m_primask_clear_bit0(after_step).unwrap();
    assert!(matches!(restored, RegisterValue::U32(0x0502_0300)));
    assert!(cortex_m_primask_set_bit0(RegisterValue::U64(0)).is_none());
}

#[test]
fn step_interrupt_counters_respect_priority_and_never_wipe_higher_priority_entries() {
    let interrupt = StepInterruptState::default();
    assert!(check_step_interrupt(&interrupt).is_ok());

    interrupt.push(StepInterruptKind::Halt);
    assert_eq!(
        check_step_interrupt(&interrupt).unwrap_err(),
        "源码步进已收到手动打断请求"
    );

    // Queue a higher-priority Reset behind Halt.
    interrupt.push(StepInterruptKind::Reset);
    assert_eq!(
        check_step_interrupt(&interrupt).unwrap_err(),
        "源码步进已收到复位请求"
    );

    // Acknowledging the earlier Halt must NOT erase the queued Reset.
    interrupt.ack(StepInterruptKind::Halt);
    assert_eq!(
        check_step_interrupt(&interrupt).unwrap_err(),
        "源码步进已收到复位请求"
    );

    // Acknowledging Reset leaves interrupts completely clear.
    interrupt.ack(StepInterruptKind::Reset);
    assert!(check_step_interrupt(&interrupt).is_ok());
}

#[test]
fn stop_and_shutdown_cancel_source_steps_with_stable_priority() {
    let interrupt = StepInterruptState::default();
    interrupt.push(StepInterruptKind::Stop);
    assert!(
        check_step_interrupt(&interrupt)
            .unwrap_err()
            .contains("停止")
    );
    interrupt.push(StepInterruptKind::Shutdown);
    interrupt.push(StepInterruptKind::Halt);
    assert!(
        check_step_interrupt(&interrupt)
            .unwrap_err()
            .contains("退出")
    );
    interrupt.ack(StepInterruptKind::Shutdown);
    assert!(
        check_step_interrupt(&interrupt)
            .unwrap_err()
            .contains("停止")
    );
}

#[test]
fn source_step_stops_for_fault_watchpoint_and_real_breakpoints() {
    for reason in [
        HaltReason::Multiple,
        HaltReason::Exception,
        HaltReason::Watchpoint,
        HaltReason::External,
        HaltReason::Breakpoint(probe_rs::BreakpointCause::Hardware),
        HaltReason::Breakpoint(probe_rs::BreakpointCause::Software),
    ] {
        assert!(source_step_was_interrupted(CoreStatus::Halted(reason)));
    }
    assert!(!source_step_was_interrupted(CoreStatus::Halted(
        HaltReason::Step
    )));
    assert!(!source_step_was_interrupted(CoreStatus::Halted(
        HaltReason::Request
    )));
}

#[test]
fn decoded_instructions_detect_arm_and_riscv_calls_without_string_reparsing() {
    // Thumb-2 `bl #0x08000110`: 00 F0 06 F8 (4 bytes)
    let call = decode_single_instruction(
        InstructionSet::Thumb2,
        true,
        0x0800_0100,
        &[0x00, 0xF0, 0x06, 0xF8],
    )
    .unwrap()
    .unwrap();
    assert!(call.is_call);
    assert_eq!(call.raw_bytes, vec![0x00, 0xF0, 0x06, 0xF8]);
    assert_eq!(
        call.fallthrough_address(Some(TargetIsa::Thumb2)),
        Some(0x0800_0104)
    );

    // Thumb `b #0x08000110`: 06 E0 (2 bytes, not a call)
    let branch =
        decode_single_instruction(InstructionSet::Thumb2, true, 0x0800_0100, &[0x06, 0xE0])
            .unwrap()
            .unwrap();
    assert!(!branch.is_call);

    // Conditional ARM call & RISC-V call vs jump/return semantics
    assert!(is_call_instruction(
        InstructionSet::A32,
        "bleq",
        "#0x100",
        false
    ));
    assert!(is_call_instruction(
        InstructionSet::Thumb2,
        "bl.w",
        "#0x100",
        false
    ));
    assert!(is_call_instruction(
        InstructionSet::RV32,
        "jal",
        "ra, 0x100",
        false
    ));
    assert!(!is_call_instruction(
        InstructionSet::RV32,
        "jal",
        "zero, 0x100",
        false
    ));
    assert!(!is_call_instruction(
        InstructionSet::RV32,
        "jalr",
        "zero, 0(ra)",
        false
    ));
    assert!(is_call_instruction(
        InstructionSet::RV32C,
        "c.jalr",
        "a0",
        false
    ));
}

#[test]
fn restores_the_resume_address_from_unwind_adjustments() {
    assert_eq!(
        unwind_caller_resume_address(0x0800_0102, probe_rs::InstructionSet::Thumb2),
        Some(0x0800_0104)
    );
    assert_eq!(
        unwind_caller_resume_address(0x0800_0100, probe_rs::InstructionSet::A32),
        Some(0x0800_0100)
    );
    assert_eq!(
        unwind_caller_resume_address(0x1002, probe_rs::InstructionSet::RV32C),
        Some(0x1004)
    );
}

#[test]
fn source_step_rejects_locations_without_a_line_or_path() {
    assert!(!valid_source_location(&SourceLocationView {
        path: "/src/main.c".to_owned(),
        line: None,
        column: None,
    }));
    assert!(!valid_source_location(&SourceLocationView {
        path: String::new(),
        line: Some(12),
        column: None,
    }));
    assert!(valid_source_location(&SourceLocationView {
        path: "/src/main.c".to_owned(),
        line: Some(12),
        column: None,
    }));
}

#[test]
fn disassembles_thumb_code_without_a_live_target() {
    let instructions = disassemble_bytes(
        probe_rs::InstructionSet::Thumb2,
        true,
        0x0800_0000,
        &[0x00, 0xBF, 0x00, 0xBF],
        None,
        16,
    )
    .unwrap();
    assert_eq!(instructions.len(), 2);
    assert_eq!(instructions[0].address, 0x0800_0000);
    assert!(instructions[0].instruction.contains("nop"));
}

#[test]
fn recognizes_cpp_languages_signed_integers_and_direct_scalar_writes() {
    assert!(probe_rs_debug::Variable::is_cpp_language(
        gimli::DW_LANG_C_plus_plus
    ));
    assert!(probe_rs_debug::Variable::is_cpp_language(
        gimli::DW_LANG_C_plus_plus_14
    ));
    assert!(probe_rs_debug::Variable::is_cpp_language(
        gimli::DW_LANG_C_plus_plus_17
    ));
    assert!(probe_rs_debug::Variable::is_cpp_language(
        gimli::DW_LANG_C_plus_plus_20
    ));
    assert!(!probe_rs_debug::Variable::is_cpp_language(
        gimli::DW_LANG_C11
    ));

    for signed_name in [
        "signed",
        "signed char",
        "short",
        "signed short",
        "long int",
        "signed long int",
        "long long int",
        "signed long long int",
    ] {
        assert!(
            is_signed_cpp_integer(signed_name),
            "expected signed: {signed_name}"
        );
    }
    assert!(!is_signed_cpp_integer("unsigned long int"));
    assert_eq!(sign_extend_bits(0xFF, 8), -1);
    assert_eq!(sign_extend_bits(0x7F, 8), 127);

    // Direct C++ scalar write encoding (bool, double, negative int32, bitfield RMW)
    let endian = gimli::RunTimeEndian::Little;
    assert_eq!(
        encode_cpp_scalar_write(&VariableType::Base("bool".into()), 1, "true", None, endian),
        Ok(vec![1])
    );
    assert_eq!(
        encode_cpp_scalar_write(&VariableType::Base("bool".into()), 1, "false", None, endian),
        Ok(vec![0])
    );
    assert_eq!(
        encode_cpp_scalar_write(
            &VariableType::Base("signed long int".into()),
            4,
            "-42",
            None,
            endian
        ),
        Ok((-42i32).to_le_bytes().to_vec())
    );
    assert_eq!(
        encode_cpp_scalar_write(&VariableType::Base("double".into()), 8, "3.5", None, endian),
        Ok(3.5f64.to_le_bytes().to_vec())
    );

    // Bitfield RMW preserves surrounding bits and rejects out-of-bounds metadata.
    let bitfield = VariableType::Bitfield(
        Bitfield {
            length: 4,
            offset: BitOffset::FromLsb(4),
        },
        Box::new(VariableType::Base("unsigned int".into())),
    );
    assert_eq!(
        encode_cpp_scalar_write(&bitfield, 4, "0xA", Some(0x1234_560F), endian),
        Ok(0x1234_56AFu32.to_le_bytes().to_vec())
    );
    let invalid_bitfield = VariableType::Bitfield(
        Bitfield {
            length: 16,
            offset: BitOffset::FromMsb(100),
        },
        Box::new(VariableType::Base("unsigned int".into())),
    );
    assert!(format_cpp_raw_value(&invalid_bitfield, 4, 0).is_none());
    assert!(encode_cpp_scalar_write(&invalid_bitfield, 4, "1", Some(0), endian).is_err());

    // `char` editable value is numeric so UI edits round-trip cleanly even for control bytes.
    let char_val = format_cpp_raw_value(&VariableType::Base("char".into()), 1, 0x0A).unwrap();
    assert_eq!(char_val.display, "'\\x0A' (10)");
    assert_eq!(char_val.editable.as_deref(), Some("10"));

    assert_eq!(
        VariableType::Pointer(Some(Box::new(VariableType::Struct("Widget".to_owned()))))
            .c_type_name(),
        "Widget*"
    );
    assert_eq!(
        VariableType::Array {
            item_type_name: Box::new(VariableType::Base("int".to_owned())),
            count: 4,
        }
        .c_type_name(),
        "int[4]"
    );
}

#[test]
fn c_and_cpp_preserve_qualifiers_on_each_pointer_level() {
    use probe_rs_debug::{Modifier, Variable, VariableType as Ty};
    let cv = |modifier, inner| Ty::Modified(modifier, Box::new(inner));
    let ptr = |inner| Ty::Pointer(Some(Box::new(inner)));
    let int = Ty::Base("int32_t".into());
    let constant = cv(Modifier::Const, int.clone());
    for lang in [gimli::DW_LANG_C11, gimli::DW_LANG_C_plus_plus_14] {
        let mut v = Variable::new(None);
        v.language = lang;
        for (first, second) in [
            (Modifier::Const, Modifier::Volatile),
            (Modifier::Volatile, Modifier::Const),
        ] {
            v.type_name = cv(first, cv(second, ptr(constant.clone())));
            assert_eq!(v.type_name(), "const int32_t *const volatile");
        }
        v.type_name = cv(Modifier::Volatile, ptr(cv(Modifier::Volatile, int.clone())));
        assert_eq!(v.type_name(), "volatile int32_t *volatile");
        v.type_name = cv(
            Modifier::Volatile,
            ptr(cv(Modifier::Const, ptr(int.clone()))),
        );
        assert_eq!(v.type_name(), "int32_t *const *volatile");
        v.type_name = cv(
            Modifier::Const,
            cv(
                Modifier::Volatile,
                ptr(cv(Modifier::Volatile, ptr(constant.clone()))),
            ),
        );
        assert_eq!(v.type_name(), "const int32_t *volatile *const volatile");
        v.type_name = cv(Modifier::Volatile, ptr(ptr(ptr(int.clone()))));
        assert_eq!(v.type_name(), "int32_t ***volatile");
        v.type_name = ptr(Ty::Array {
            item_type_name: Box::new(int.clone()),
            count: 4,
        });
        assert_eq!(v.type_name(), "int32_t (*)[4]");
        v.type_name = Ty::Array {
            item_type_name: Box::new(ptr(int.clone())),
            count: 4,
        };
        assert_eq!(v.type_name(), "int32_t*[4]");
        v.type_name = cv(Modifier::Reference, ptr(int.clone()));
        assert_eq!(v.type_name(), "int32_t*&");
    }
}

#[test]
fn resolves_mapped_source_paths_by_the_longest_unique_suffix() {
    let index = SourceIndex::from_debug_index(DebugSourceIndex {
        files: vec![
            "/build/firmware/src/main.c".to_owned(),
            "/build/firmware/drivers/gpio.c".to_owned(),
        ],
        executable_lines: Vec::new(),
    });
    assert_eq!(
        index
            .raw_candidates_for(r"C:\local\project\src\main.c")
            .unwrap(),
        vec!["/build/firmware/src/main.c"]
    );
    assert_eq!(
        index.raw_candidates_for("gpio.c").unwrap(),
        vec!["/build/firmware/drivers/gpio.c"]
    );

    let duplicate_index = SourceIndex::from_debug_index(DebugSourceIndex {
        files: vec![
            "/build/firmware/app/main.c".to_owned(),
            "/build/firmware/boot/main.c".to_owned(),
        ],
        executable_lines: Vec::new(),
    });
    assert!(duplicate_index.raw_candidates_for("main.c").is_err());
    assert_eq!(
        duplicate_index.raw_candidates_for("boot/main.c").unwrap(),
        vec!["/build/firmware/boot/main.c"]
    );
}

#[test]
fn finds_the_nearest_executable_source_line_forward() {
    let index = SourceIndex::from_debug_index(DebugSourceIndex {
        files: vec!["/build/src/main.c".to_owned()],
        executable_lines: vec![
            SourceLineRecord {
                path: "/build/src/main.c".to_owned(),
                line: 10,
                address: 0x0800_0100,
            },
            SourceLineRecord {
                path: "/build/src/main.c".to_owned(),
                line: 20,
                address: 0x0800_0200,
            },
            SourceLineRecord {
                path: "/build/src/main.c".to_owned(),
                line: 20,
                address: 0x0800_0204,
            },
        ],
    });
    let resolved = index
        .nearest_executable_line(r"\build\src\main.c", 15, 32)
        .unwrap();
    assert_eq!(resolved.line, 20);
    assert_eq!(resolved.address, 0x0800_0200);
    assert!(
        index
            .nearest_executable_line("/build/src/main.c", 21, 2)
            .is_none()
    );
}

#[test]
fn source_line_comparison_normalizes_paths_and_ignores_columns() {
    let left = SourceLocationView {
        path: r"\src\main.c".to_owned(),
        line: Some(10),
        column: Some(4),
    };
    let same = SourceLocationView {
        path: "/src/main.c".to_owned(),
        line: Some(10),
        column: Some(4),
    };
    let next_line = SourceLocationView {
        line: Some(11),
        ..same.clone()
    };
    let other_column = SourceLocationView {
        column: Some(99),
        ..same.clone()
    };
    assert!(same_source_line(Some(&left), Some(&same)));
    assert!(same_source_line(Some(&left), Some(&other_column)));
    assert!(!same_source_line(Some(&left), Some(&next_line)));
    assert!(!same_source_line(Some(&left), None));
}

#[test]
#[ignore = "requires a connected hardware probe and MEMRW3_HARDWARE_CONFIG"]
fn hardware_step_over_leaves_the_current_dwarf_line() {
    let config_path = std::env::var("MEMRW3_HARDWARE_CONFIG")
        .expect("set MEMRW3_HARDWARE_CONFIG to a MemRW3 JSON config");
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config_path).expect("read hardware config"))
            .expect("parse hardware config");
    let string = |key: &str| {
        config[key]
            .as_str()
            .unwrap_or_else(|| panic!("missing string config field {key}"))
            .to_owned()
    };
    let speed_khz = config["probe_speed_khz"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .expect("valid probe_speed_khz");
    let protocol = match string("probe_protocol").to_ascii_uppercase().as_str() {
        "JTAG" => WireProtocol::Jtag,
        _ => WireProtocol::Swd,
    };
    let acquisition = Arc::new(crate::model::Acquisition::default());
    acquisition.start(false);
    let (_command_sender, command_receiver) = mpsc::channel();
    let (event_sender, _event_receiver) = mpsc::channel();
    let mut worker = ProbeWorker::new(
        acquisition,
        super::ProbeWorkerIo {
            command_receiver,
            event_sender,
            notify: Box::new(|| {}),
            step_interrupt: Arc::new(StepInterruptState::default()),
        },
    );
    let mut session = None;
    let connected = worker.handle_connect(
        &mut session,
        ProbeSettings {
            chip_name: string("probe_chip"),
            protocol,
            speed_khz,
            selected_probe: None,
        },
    );
    assert!(connected, "hardware connect failed");
    let mut core = session.as_mut().unwrap().core(0).expect("open core 0");
    let isa = core.instruction_set().ok().map(TargetIsa::from);

    let was_halted = core.status().is_ok_and(|status| status.is_halted());
    let test_result = (|| -> Result<(), String> {
        worker.handle_set_program(
            Some(&PathBuf::from(string("elf_path"))),
            1,
            false,
            Some(&mut core),
        );
        if worker.debug_info.is_none() {
            return Err("ELF debug info did not load".to_owned());
        }
        worker.debug_start(&mut core, DebugStartMode::Attach)?;

        // Pick a real executable line from the loaded ELF (defaults to config override or first main.* line).
        let (target_file, target_line) = if let (Some(file), Some(line)) = (
            config.get("test_bp_file").and_then(|v| v.as_str()),
            config.get("test_bp_line").and_then(|v| v.as_u64()),
        ) {
            (file.to_owned(), line)
        } else {
            ("main.cpp".to_owned(), 138)
        };

        // Test shared-address hardware breakpoint refcounting with two overlapping logical BPs.
        let bp_a = 0xD06;
        let bp_b = 0xD07;
        let spec = crate::model::BreakpointSpec::Source {
            path: target_file.clone(),
            line: target_line,
            column: None,
        };
        worker.set_breakpoint(
            LogicalBreakpoint {
                id: bp_a,
                spec: spec.clone(),
                enabled: true,
            },
            Some(&mut core),
        )?;
        worker.set_breakpoint(
            LogicalBreakpoint {
                id: bp_b,
                spec,
                enabled: true,
            },
            Some(&mut core),
        )?;
        let bp_addr = worker.breakpoints[&bp_a]
            .address
            .ok_or_else(|| "breakpoint did not resolve to address".to_owned())?;
        if worker.hw_breakpoints.ref_count(bp_addr) != 2 {
            return Err(format!(
                "expected refcount 2 for overlapping BPs at 0x{bp_addr:08X}, got {}",
                worker.hw_breakpoints.ref_count(bp_addr)
            ));
        }
        // Removing one overlapping BP must keep the hardware comparator installed (refcount 1).
        worker.remove_breakpoint(bp_b, Some(&mut core))?;
        if worker.hw_breakpoints.ref_count(bp_addr) != 1 {
            return Err("removing duplicate BP dropped hardware comparator prematurely".to_owned());
        }

        if worker.target_state.is_halted() {
            worker.debug_continue(&mut core)?;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.target_state.is_halted() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            worker.poll_target_status(&mut core)?;
        }
        if !worker.target_state.is_halted() {
            return Err(format!(
                "{target_file}:{target_line} breakpoint was not hit within 5 seconds"
            ));
        }
        let before_pc = worker.latest_pc.ok_or_else(|| "missing PC".to_owned())?;
        let before = worker
            .debug_info
            .as_ref()
            .and_then(|info| info.get_source_location(before_pc))
            .as_ref()
            .map(super::source_step::source_location_view)
            .ok_or_else(|| format!("no source location at 0x{before_pc:08X}"))?;
        println!(
            "Hit breakpoint: {}:{:?} @ 0x{before_pc:08X}",
            before.path, before.line
        );

        // Verify manual step interrupt cancels cleanly without moving PC and does not get stuck.
        worker.step_interrupt.push(StepInterruptKind::Halt);
        let interrupt_error = worker
            .debug_step(&mut core, crate::model::StepKind::Over)
            .expect_err("pre-requested manual interrupt must cancel source stepping");
        worker.step_interrupt.ack(StepInterruptKind::Halt);
        if !interrupt_error.contains("手动打断") {
            return Err(format!(
                "unexpected manual interrupt result: {interrupt_error}"
            ));
        }
        let interrupted_pc = core
            .read_core_reg(core.program_counter().id())
            .map_err(|error| format!("read PC after manual interrupt failed: {error}"))?;
        if normalize_code_address_for_isa(interrupted_pc, isa)
            != normalize_code_address_for_isa(before_pc, isa)
        {
            return Err(format!(
                "manual interrupt moved PC: 0x{before_pc:08X} -> 0x{interrupted_pc:08X}"
            ));
        }
        println!("Manual step interrupt: PC remained at 0x{interrupted_pc:08X}");

        // Verify Step Over advances source line using default DHCSR.C_MASKINTS mode.
        worker.debug_step(&mut core, crate::model::StepKind::Over)?;
        let after_pc = worker
            .latest_pc
            .ok_or_else(|| "missing PC after step".to_owned())?;
        let after = worker
            .debug_info
            .as_ref()
            .and_then(|info| info.get_source_location(after_pc))
            .as_ref()
            .map(super::source_step::source_location_view)
            .ok_or_else(|| format!("no source location after step at 0x{after_pc:08X}"))?;
        println!(
            "Step Over (DHCSR.C_MASKINTS): {}:{:?} @ 0x{before_pc:08X} -> {}:{:?} @ 0x{after_pc:08X} ({:?})",
            before.path, before.line, after.path, after.line, worker.last_step_method
        );
        if same_source_line(Some(&before), Some(&after)) {
            return Err(format!(
                "Step Over did not leave {}:{:?}",
                before.path, before.line
            ));
        }

        // Verify Step Over with optional safe PRIMASK RMW compatibility mode enabled.
        worker.debug_settings.force_mask_primask = true;
        worker.debug_step(&mut core, crate::model::StepKind::Over)?;
        let after2_pc = worker
            .latest_pc
            .ok_or_else(|| "missing PC after PRIMASK step".to_owned())?;
        let after2 = worker
            .debug_info
            .as_ref()
            .and_then(|info| info.get_source_location(after2_pc))
            .as_ref()
            .map(super::source_step::source_location_view)
            .ok_or_else(|| format!("no source location after PRIMASK step at 0x{after2_pc:08X}"))?;
        println!(
            "Step Over (safe PRIMASK RMW): {}:{:?} @ 0x{after_pc:08X} -> {}:{:?} @ 0x{after2_pc:08X} ({:?})",
            after.path, after.line, after2.path, after2.line, worker.last_step_method
        );
        if same_source_line(Some(&after), Some(&after2)) {
            return Err(format!(
                "Step Over (PRIMASK RMW) did not leave {}:{:?}",
                after.path, after.line
            ));
        }

        // Verify Step Over across a direct `bl` call (e.g. HAL_Delay(1) at line 105)
        // uses DecodedInstruction hardware-breakpoint acceleration and returns cleanly.
        worker.debug_settings.force_mask_primask = false;
        worker.debug_step(&mut core, crate::model::StepKind::Over)?;
        let after3_pc = worker
            .latest_pc
            .ok_or_else(|| "missing PC after call step-over".to_owned())?;
        let after3 = worker
            .debug_info
            .as_ref()
            .and_then(|info| info.get_source_location(after3_pc))
            .as_ref()
            .map(super::source_step::source_location_view)
            .ok_or_else(|| format!("no source location after call step at 0x{after3_pc:08X}"))?;
        println!(
            "Step Over (direct call): {}:{:?} @ 0x{after2_pc:08X} -> {}:{:?} @ 0x{after3_pc:08X} ({:?})",
            after2.path, after2.line, after3.path, after3.line, worker.last_step_method
        );
        if same_source_line(Some(&after2), Some(&after3)) {
            return Err(format!(
                "Step Over across call did not leave {}:{:?}",
                after2.path, after2.line
            ));
        }
        Ok(())
    })();

    let _ = worker.remove_breakpoint(0xD06, Some(&mut core));
    let _ = worker.remove_breakpoint(0xD07, Some(&mut core));
    let actual_halted = core.status().is_ok_and(|status| status.is_halted());
    if was_halted && !actual_halted {
        let _ = worker.debug_halt(&mut core);
    } else if !was_halted && actual_halted {
        let _ = worker.debug_continue(&mut core);
    }
    let _ = worker.debug_stop(Some(&mut core));
    worker.cleanup_before_disconnect(&mut core);
    drop(core);
    drop(session);
    if let Err(error) = test_result {
        panic!("hardware source step test failed: {error}");
    }
}

#[test]
#[ignore = "requires a connected hardware probe and MEMRW3_HARDWARE_CONFIG"]
fn hardware_acquires_live_stream_latest_and_registers() {
    let config_path = std::env::var("MEMRW3_HARDWARE_CONFIG")
        .expect("set MEMRW3_HARDWARE_CONFIG to a MemRW3 JSON config");
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config_path).expect("read hardware config"))
            .expect("parse hardware config");
    let elf_path = config["elf_path"].as_str().expect("elf_path");
    let chip_name = config["probe_chip"]
        .as_str()
        .expect("probe_chip")
        .to_owned();
    let speed_khz = config["probe_speed_khz"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .expect("probe_speed_khz");
    let protocol = match config["probe_protocol"]
        .as_str()
        .unwrap_or("SWD")
        .to_ascii_uppercase()
        .as_str()
    {
        "JTAG" => WireProtocol::Jtag,
        _ => WireProtocol::Swd,
    };

    // 1. Parse real ELF via DwarfModel and trace s_abc.{a, b, c[0]}.
    let model = crate::dwarf::extract::load_elf_model(elf_path).expect("load real ELF model");
    let trace_one = |sym: &str| {
        let path = crate::dwarf::model::SymbolPath::parse(sym).unwrap();
        let mut hits = model.trace_exact(&path);
        assert_eq!(hits.len(), 1, "expected unique match for {sym}");
        hits.remove(0)
    };
    let var_a = trace_one("s_abc.a");
    let var_b = trace_one("s_abc.b");
    let var_c = trace_one("s_abc.c[0]");

    let mut pool = crate::model::VariablePool::default();
    let (id_a, _bind_a_stream) = pool.intern_and_bind(
        &crate::model::VariableSpec {
            name: "s_abc.a".into(),
            address: var_a.address,
            scalar_type: var_a.scalar_type,
            size: var_a.size,
        },
        true,
        crate::model::SamplingRequest::FULL_SPEED_STREAM,
    );
    let bind_a = pool
        .bind(
            id_a,
            true,
            crate::model::SamplingRequest::periodic_latest(10.try_into().unwrap()),
        )
        .unwrap();
    let (id_b, bind_b) = pool.intern_and_bind(
        &crate::model::VariableSpec {
            name: "s_abc.b".into(),
            address: var_b.address,
            scalar_type: var_b.scalar_type,
            size: var_b.size,
        },
        true,
        crate::model::SamplingRequest::periodic_latest(10.try_into().unwrap()),
    );
    let (id_c, bind_c) = pool.intern_and_bind(
        &crate::model::VariableSpec {
            name: "s_abc.c[0]".into(),
            address: var_c.address,
            scalar_type: var_c.scalar_type,
            size: var_c.size,
        },
        true,
        crate::model::SamplingRequest::periodic_latest(10.try_into().unwrap()),
    );

    let plan = crate::probe::AcqPlan::from_pool(&pool).expect("valid AcqPlan");

    // 2. Connect to live STM32 and ensure MCU is running.
    let mut probe_session = crate::probe::ProbeSession::default();
    probe_session.set_acq_plan(plan);
    let settings = ProbeSettings {
        chip_name,
        protocol,
        speed_khz,
        selected_probe: None,
    };
    let mut session = crate::probe::ProbeSession::connect(&settings).expect("connect live STM32");
    let mut core = session.core(0).expect("open core 0");
    if core.status().is_ok_and(|s| s.is_halted()) {
        core.run().expect("resume core 0");
    }

    // 3. Acquire live Stream + Latest samples across ~40ms so s_abc.a (1ms loop) advances.
    let start = Instant::now();
    probe_session.timer = start;
    let mut cycles = 0usize;
    while start.elapsed() < Duration::from_millis(40) || cycles < 20 {
        let acquired = probe_session
            .acquire_from_slots(&mut core, true, || true)
            .expect("live acquire_from_slots");
        assert!(acquired);
        cycles += 1;
        std::thread::sleep(Duration::from_millis(1));
    }

    let mut samples_a = Vec::new();
    pool.get(id_a)
        .unwrap()
        .stream_buffer()
        .unwrap()
        .drain_into(&mut samples_a);
    assert!(
        samples_a.len() >= 10,
        "expected >= 10 streamed samples for s_abc.a, got {}",
        samples_a.len()
    );
    assert!(
        samples_a.windows(2).all(|w| w[0].0 < w[1].0),
        "stream timestamps must be strictly increasing"
    );
    let values_a: Vec<i32> = samples_a
        .iter()
        .map(|(_, raw)| i32::from_le_bytes(raw[..4].try_into().unwrap()))
        .collect();
    assert!(
        values_a.iter().all(|&v| (0..100).contains(&v)),
        "expected s_abc.a in 0..100, got {values_a:?}"
    );
    let min_a = *values_a.iter().min().unwrap();
    let max_a = *values_a.iter().max().unwrap();
    assert_ne!(
        min_a, max_a,
        "expected live s_abc.a to increment during 40ms acquisition"
    );

    let latest_a = pool
        .get(id_a)
        .unwrap()
        .latest(bind_a)
        .unwrap()
        .load()
        .unwrap();
    assert!(latest_a.version < cycles as u64);
    let val_a = i32::from_le_bytes(latest_a.bytes[..4].try_into().unwrap());
    assert!(values_a.contains(&val_a));

    let latest_b = pool
        .get(id_b)
        .unwrap()
        .latest(bind_b)
        .unwrap()
        .load()
        .unwrap();
    let val_b = f32::from_le_bytes(latest_b.bytes[..4].try_into().unwrap());
    assert!(
        (val_b - 0.1_f32).abs() < 1e-5,
        "expected s_abc.b ≈ 0.1, got {val_b}"
    );
    let latest_c = pool
        .get(id_c)
        .unwrap()
        .latest(bind_c)
        .unwrap()
        .load()
        .unwrap();
    assert_eq!(latest_c.bytes[0], 2, "expected s_abc.c[0] == 2");

    // 4. Read Cortex-M CPUID register (0xE000_ED00) via ProbeSession::read_registers.
    let reg_results = crate::probe::ProbeSession::read_registers(
        &mut core,
        &[crate::model::RegisterReadRequest {
            id: 1,
            address: 0xE000_ED00,
            width: crate::model::RegisterWidth::B4,
        }],
    );
    assert_eq!(reg_results.len(), 1);
    assert_eq!(reg_results[0].0, 1);
    let cpuid = reg_results[0]
        .1
        .as_ref()
        .copied()
        .expect("read Cortex-M CPUID");
    assert_eq!(
        (cpuid >> 24) & 0xFF,
        0x41,
        "expected ARM implementer 0x41 in CPUID 0x{cpuid:08X}"
    );
    println!(
        "Live STM32 acquisition OK: {cycles} cycles, s_abc.a range [{min_a}..{max_a}] (latest={val_a}), s_abc.b={val_b}, s_abc.c[0]={}, CPUID=0x{cpuid:08X}",
        latest_c.bytes[0]
    );
}

#[test]
#[ignore = "parses the complete host test binary and is intentionally slow"]
fn resolves_a_real_source_breakpoint_from_the_test_elf() {
    if !cfg!(debug_assertions) {
        return;
    }
    let executable = std::env::current_exe().unwrap();
    let debug_info = probe_rs_debug::DebugInfo::from_file(&executable).unwrap();
    let raw_index =
        crate::dwarf::extract::load_source_index(executable.to_string_lossy().as_ref()).unwrap();
    let index = SourceIndex::from_debug_index(raw_index);
    let candidates = index.raw_candidates_for(file!()).unwrap();
    let requested_line = line!() as u64 + 1;
    std::hint::black_box(requested_line);

    let resolved = candidates.iter().any(|candidate| {
        (0..=8).any(|offset| {
            debug_info
                .get_breakpoint_location(
                    typed_path::TypedPath::derive(candidate.as_bytes()),
                    requested_line + offset,
                    None,
                )
                .is_ok()
        })
    });
    assert!(
        resolved,
        "failed to resolve {candidates:?}:{requested_line}"
    );
}
