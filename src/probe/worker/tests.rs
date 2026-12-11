use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use probe_rs::{CoreStatus, HaltReason, MemoryInterface, RegisterValue};

use super::code::disassemble_bytes;
use super::source_step::{
    check_step_interrupt, cortex_m_interrupt_masked, direct_call_return_address,
    nearest_executable_source_line, normalize_code_address, normalized_source_path,
    register_value_u64, same_source_line, source_path_candidates, source_step_was_interrupted,
    target_state, unwind_caller_resume_address, valid_source_location,
};
use super::variables::{cpp_type_name, is_cpp_language, sign_extend_bits};
use super::{
    BreakpointView, DebugStartMode, ProbeCommand, ProbeWorker, STEP_INTERRUPT_HALT,
    STEP_INTERRUPT_NONE, STEP_INTERRUPT_RESET, STEP_INTERRUPT_SHUTDOWN, STEP_INTERRUPT_STOP,
};
use crate::dwarf::extract::SourceLineRecord;
use crate::model::{
    BreakpointStatus, HaltReason as ModelHaltReason, LogicalBreakpoint, SourceLocationView,
    TargetState, WireProtocol,
};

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
fn normalizes_thumb_addresses_and_register_widths() {
    assert_eq!(normalize_code_address(0x0800_0101), 0x0800_0100);
    assert_eq!(register_value_u64(RegisterValue::U32(42)), Some(42));
    assert_eq!(
        register_value_u64(RegisterValue::U64(u64::MAX)),
        Some(u64::MAX)
    );
    assert_eq!(register_value_u64(RegisterValue::U128(u128::MAX)), None);
    assert!(matches!(
        cortex_m_interrupt_masked(RegisterValue::U32(0x0102_0300)),
        Some(RegisterValue::U32(0x0102_0301))
    ));
    assert!(cortex_m_interrupt_masked(RegisterValue::U64(0)).is_none());
}

#[test]
fn reset_has_priority_over_manual_step_interrupt() {
    let interrupt = AtomicU8::new(STEP_INTERRUPT_NONE);
    assert!(check_step_interrupt(&interrupt).is_ok());
    interrupt.fetch_max(STEP_INTERRUPT_HALT, Ordering::AcqRel);
    assert_eq!(
        check_step_interrupt(&interrupt).unwrap_err(),
        "源码步进已收到手动打断请求"
    );
    interrupt.fetch_max(STEP_INTERRUPT_RESET, Ordering::AcqRel);
    interrupt.fetch_max(STEP_INTERRUPT_HALT, Ordering::AcqRel);
    assert_eq!(interrupt.load(Ordering::Acquire), STEP_INTERRUPT_RESET);
    assert_eq!(
        check_step_interrupt(&interrupt).unwrap_err(),
        "源码步进已收到复位请求"
    );
}

#[test]
fn stop_and_shutdown_cancel_source_steps_with_stable_priority() {
    let interrupt = AtomicU8::new(STEP_INTERRUPT_STOP);
    assert!(
        check_step_interrupt(&interrupt)
            .unwrap_err()
            .contains("停止")
    );
    interrupt.fetch_max(STEP_INTERRUPT_SHUTDOWN, Ordering::AcqRel);
    interrupt.fetch_max(STEP_INTERRUPT_HALT, Ordering::AcqRel);
    assert_eq!(interrupt.load(Ordering::Acquire), STEP_INTERRUPT_SHUTDOWN);
    assert!(
        check_step_interrupt(&interrupt)
            .unwrap_err()
            .contains("退出")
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
fn direct_arm_calls_resolve_their_fallthrough_address() {
    let call = crate::model::InstructionView {
        address: 0x0800_0100,
        bytes: "00 F0 06 F8".to_owned(),
        instruction: "bl       #0x08000110".to_owned(),
        source: None,
    };
    assert_eq!(
        direct_call_return_address(&[call], 0x0800_0101),
        Some(0x0800_0104)
    );

    let branch = crate::model::InstructionView {
        address: 0x0800_0100,
        bytes: "06 E0".to_owned(),
        instruction: "b        #0x08000110".to_owned(),
        source: None,
    };
    assert_eq!(direct_call_return_address(&[branch], 0x0800_0100), None);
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
        line: Some(10),
        column: None,
    }));
    assert!(valid_source_location(&SourceLocationView {
        path: "/src/main.c".to_owned(),
        line: Some(10),
        column: None,
    }));
}

#[test]
fn disassembles_thumb_code_without_a_live_target() {
    let instructions = disassemble_bytes(
        probe_rs::InstructionSet::Thumb2,
        true,
        0x0800_0000,
        &[0x00, 0xBF, 0x70, 0x47],
        None,
        8,
    )
    .unwrap();
    assert_eq!(instructions.len(), 2);
    assert_eq!(instructions[0].address, 0x0800_0000);
    assert!(instructions[0].instruction.contains("nop"));
}

#[test]
fn recognizes_cpp_languages_and_sign_extends_values() {
    assert!(is_cpp_language(gimli::DW_LANG_C_plus_plus));
    assert!(is_cpp_language(gimli::DW_LANG_C_plus_plus_14));
    assert!(is_cpp_language(gimli::DW_LANG_C_plus_plus_17));
    assert!(is_cpp_language(gimli::DW_LANG_C_plus_plus_20));
    assert!(!is_cpp_language(gimli::DW_LANG_C11));
    assert_eq!(sign_extend_bits(0xFF, 8), -1);
    assert_eq!(sign_extend_bits(0x7F, 8), 127);
    assert_eq!(
        cpp_type_name(&probe_rs_debug::VariableType::Pointer(Some(
            "Widget".to_owned()
        ))),
        "Widget*"
    );
    assert_eq!(
        cpp_type_name(&probe_rs_debug::VariableType::Array {
            item_type_name: Box::new(probe_rs_debug::VariableType::Base("int".to_owned())),
            count: 4,
        }),
        "int[4]"
    );
}

#[test]
fn resolves_mapped_source_paths_by_the_longest_unique_suffix() {
    let sources = vec![
        "/build/firmware/src/main.c".to_owned(),
        "/build/firmware/drivers/gpio.c".to_owned(),
    ];
    assert_eq!(
        source_path_candidates("/workspace/src/main.c", &sources).unwrap(),
        vec!["/build/firmware/src/main.c".to_owned()]
    );
    assert_eq!(
        normalized_source_path(r"C:\firmware\src\..\src\main.c"),
        "C:/firmware/src/main.c"
    );
}

#[test]
fn rejects_ambiguous_source_basenames() {
    let sources = vec![
        "/build/app/main.c".to_owned(),
        "/build/boot/main.c".to_owned(),
    ];
    assert!(source_path_candidates("main.c", &sources).is_err());
}

#[test]
fn moves_source_breakpoints_to_the_next_executable_line() {
    let rows = vec![
        SourceLineRecord {
            path: "/build/src/main.c".to_owned(),
            line: 20,
            address: 0x0800_0200,
        },
        SourceLineRecord {
            path: "/build/src/main.c".to_owned(),
            line: 24,
            address: 0x0800_0240,
        },
    ];
    let resolved = nearest_executable_source_line(&rows, "/build/src/main.c", 18, 32)
        .expect("next executable line");
    assert_eq!(resolved.line, 20);
    assert_eq!(resolved.address, 0x0800_0200);
    assert!(nearest_executable_source_line(&rows, "/build/src/main.c", 21, 2).is_none());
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
    let running = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let acquisition_requested = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (_command_sender, command_receiver) = mpsc::channel();
    let (event_sender, _event_receiver) = mpsc::channel();
    let mut worker = ProbeWorker::new(
        running,
        acquisition_requested,
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
        super::ProbeWorkerIo {
            command_receiver,
            event_sender,
            repaint_ctx: eframe::egui::Context::default(),
            step_interrupt: Arc::new(AtomicU8::new(STEP_INTERRUPT_NONE)),
        },
    );
    let protocol = match string("probe_protocol").to_ascii_uppercase().as_str() {
        "JTAG" => WireProtocol::Jtag,
        _ => WireProtocol::Swd,
    };
    worker.handle_command(ProbeCommand::Connect {
        chip_name: string("probe_chip"),
        protocol,
        speed_khz,
        selected_probe: None,
    });
    assert!(
        worker.probe.connected,
        "hardware connect failed: {:?}",
        worker.probe.last_error
    );

    let was_halted = worker
        .probe
        .core_mut()
        .and_then(|core| core.status())
        .is_ok_and(|status| status.is_halted());
    let test_result = (|| -> Result<(), String> {
        worker.handle_command(ProbeCommand::LoadProgram {
            path: PathBuf::from(string("elf_path")),
            generation: 1,
        });
        if worker.debug_info.is_none() {
            return Err("ELF debug info did not load".to_owned());
        }
        worker.debug_start(DebugStartMode::Attach)?;
        let breakpoint_id = 0xD06;
        let logical = LogicalBreakpoint {
            id: breakpoint_id,
            spec: crate::model::BreakpointSpec::Source {
                path: "main.cpp".to_owned(),
                line: 138,
                column: None,
            },
            enabled: true,
        };
        worker.breakpoints.insert(
            breakpoint_id,
            BreakpointView {
                id: logical.id,
                spec: logical.spec,
                address: None,
                enabled: true,
                verified: false,
                status: BreakpointStatus::Pending,
                relocation: None,
                resolved_source: None,
            },
        );
        worker.install_breakpoint(breakpoint_id)?;
        if worker.target_state.is_halted() {
            worker.debug_continue()?;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.target_state.is_halted() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            worker.poll_target_status();
        }
        if !worker.target_state.is_halted() {
            return Err("main.cpp:138 breakpoint was not hit within 5 seconds".to_owned());
        }
        let before_pc = worker.latest_pc.ok_or_else(|| "missing PC".to_owned())?;
        let before = worker
            .debug_info
            .as_ref()
            .and_then(|info| info.get_source_location(before_pc))
            .as_ref()
            .map(super::source_step::source_location_view)
            .ok_or_else(|| format!("no source location at 0x{before_pc:08X}"))?;
        if before.line != Some(138) {
            return Err(format!(
                "expected main.cpp:138 before step, got {}:{:?}",
                before.path, before.line
            ));
        }

        worker
            .step_interrupt
            .store(STEP_INTERRUPT_HALT, Ordering::Release);
        let interrupt_error = worker
            .debug_step(crate::model::StepKind::Over)
            .expect_err("pre-requested manual interrupt must cancel source stepping");
        worker
            .step_interrupt
            .store(STEP_INTERRUPT_NONE, Ordering::Release);
        if !interrupt_error.contains("手动打断") {
            return Err(format!(
                "unexpected manual interrupt result: {interrupt_error}"
            ));
        }
        let interrupted_pc = worker
            .probe
            .core_mut()
            .and_then(|core| core.read_core_reg(core.program_counter().id()))
            .map_err(|error| format!("read PC after manual interrupt failed: {error}"))?;
        if normalize_code_address(interrupted_pc) != normalize_code_address(before_pc) {
            return Err(format!(
                "manual interrupt moved PC: 0x{before_pc:08X} -> 0x{interrupted_pc:08X}"
            ));
        }
        println!("Manual step interrupt: PC remained at 0x{interrupted_pc:08X}");

        let local = worker
            .stack_frames
            .first()
            .and_then(|frame| frame.local_variables.as_ref())
            .and_then(|cache| {
                super::variables::all_cached_variables(cache)
                    .into_iter()
                    .find(|variable| variable.name.to_string() == "addr_sign")
            })
            .ok_or_else(|| "addr_sign local variable was not resolved".to_owned())?;
        let local_address = match local.memory_location {
            probe_rs_debug::VariableLocation::Address(address) => address,
            location => return Err(format!("addr_sign is not memory-backed: {location}")),
        };
        let local_reference = i64::from(local.variable_key());
        let original_raw = worker
            .probe
            .core_mut()
            .and_then(|core| core.read_word_8(local_address))
            .map_err(|error| format!("read addr_sign before write failed: {error}"))?;
        let replacement = if original_raw == 1 { -1 } else { 1 };
        let write_result = (|| -> Result<(), String> {
            worker.write_local_variable(0, local_reference, replacement.to_string())?;
            let written = worker
                .probe
                .core_mut()
                .and_then(|core| core.read_word_8(local_address))
                .map_err(|error| format!("read addr_sign after write failed: {error}"))?;
            if written != replacement as i8 as u8 {
                return Err(format!(
                    "addr_sign write verification failed: expected {replacement}, raw value is 0x{written:02X}"
                ));
            }
            println!(
                "Local write: addr_sign @ 0x{local_address:08X}: {} -> {replacement}",
                i8::from_le_bytes([original_raw])
            );
            Ok(())
        })();
        let restore_result = worker.write_local_variable(
            0,
            local_reference,
            i8::from_le_bytes([original_raw]).to_string(),
        );
        write_result?;
        restore_result?;

        worker.debug_step(crate::model::StepKind::Over)?;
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
            "Step Over: {}:{:?} @ 0x{before_pc:08X} -> {}:{:?} @ 0x{after_pc:08X}",
            before.path, before.line, after.path, after.line
        );
        if after.line != Some(139)
            || normalized_source_path(&after.path) != normalized_source_path(&before.path)
        {
            return Err(format!(
                "Step Over from line 138 should stop on line 139, got {}:{:?}",
                after.path, after.line
            ));
        }

        worker.debug_step(crate::model::StepKind::Over)?;
        let branch_pc = worker
            .latest_pc
            .ok_or_else(|| "missing PC after if step".to_owned())?;
        let branch = worker
            .debug_info
            .as_ref()
            .and_then(|info| info.get_source_location(branch_pc))
            .as_ref()
            .map(super::source_step::source_location_view)
            .ok_or_else(|| format!("no source location after if step at 0x{branch_pc:08X}"))?;
        println!(
            "Step Over if: {}:{:?} @ 0x{after_pc:08X} -> {}:{:?} @ 0x{branch_pc:08X}",
            after.path, after.line, branch.path, branch.line
        );
        if !matches!(branch.line, Some(140 | 141))
            || normalized_source_path(&branch.path) != normalized_source_path(&after.path)
        {
            return Err(format!(
                "Step Over on line 139 should follow the active branch to line 140 or 141, got {}:{:?}",
                branch.path, branch.line
            ));
        }
        Ok(())
    })();

    let _ = worker.remove_breakpoint(0xD06);
    let actual_halted = worker
        .probe
        .core_mut()
        .and_then(|core| core.status())
        .is_ok_and(|status| status.is_halted());
    if was_halted && !actual_halted {
        let _ = worker.debug_halt();
    } else if !was_halted && actual_halted {
        let _ = worker.debug_continue();
    }
    let _ = worker.debug_stop();
    worker.probe.disconnect();
    if let Err(error) = test_result {
        panic!("hardware source step test failed: {error}");
    }
}

#[test]
#[ignore = "parses the complete host test binary and is intentionally slow"]
fn resolves_a_real_source_breakpoint_from_the_test_elf() {
    if !cfg!(debug_assertions) {
        return;
    }
    let executable = std::env::current_exe().unwrap();
    let debug_info = probe_rs_debug::DebugInfo::from_file(&executable).unwrap();
    let sources = crate::dwarf::extract::load_source_index(executable.to_string_lossy().as_ref())
        .unwrap()
        .files;
    let candidates = source_path_candidates(file!(), &sources).unwrap();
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
