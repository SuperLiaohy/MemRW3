//! Offline replay of the extended H723 fixtures. All reads use synthetic RAM.
use super::*;
use crate::model::ScalarType;

fn slots(pc: u32, values: &[(i32, u32)]) -> CoreDump {
    let mut mem = dump(pc, BASE, 0);
    let mut data = vec![0; 512];
    for &(offset, value) in values {
        let start = (offset + 128) as usize;
        data[start..start + 4].copy_from_slice(&value.to_le_bytes());
    }
    mem.data
        .push((u64::from(BASE - 128)..u64::from(BASE + 384), data));
    mem
}

fn variables_at(
    debug: &DebugInfo,
    code: &ProgramCode,
    mut mem: CoreDump,
    function: &str,
) -> Vec<VariableView> {
    let mut stack = trace(debug, code, &mut mem, &[BANK]);
    let frame = &mut stack.frames[0];
    assert_eq!(frame.function_name, function);
    assert!(
        !frame.is_inlined,
        "an optimized clone still has a physical frame"
    );
    inspect(
        debug,
        &mut mem,
        frame.local_variables.as_mut().unwrap(),
        Some(&[BANK]),
    )
}

fn check_chain(debug: &DebugInfo, code: &ProgramCode, pc: u32, clang: bool) {
    // The leaf reserves one (Clang) or two (GCC) words. The boot routine
    // pushes two words. main reserves two or four before calling boot.
    let (lr, saved) = if clang {
        (0x08001bfd, vec![142, 0, 0x08000f97, 0, 0])
    } else {
        (0x08002495, vec![0, 142, 0, 0x08001701, 0, 0, 0, 0])
    };
    let sp = TOP - saved.len() as u32 * 4;
    let mut mem = dump(pc, sp, lr);
    words(&mut mem, sp, &saved);
    let stack = trace(debug, code, &mut mem, &[BANK]);
    assert_eq!(stack.depth(), Ok(3));
    let names: Vec<_> = stack
        .frames
        .iter()
        .map(|f| f.function_name.as_str())
        .collect();
    assert_eq!(names, ["edge_tail2_leaf", "mcp_edge_c_run_boot", "main"]);
    assert!(stack.frames.iter().all(|f| !f.is_inlined));
    assert_eq!(stack.step_out_target, Some(u64::from(lr - 1)));
}

#[test]
#[ignore = "set MEMRW3_MATRIX_BUILD to the build directory containing the five edge presets"]
fn replay_edge_matrix() {
    let root = std::path::PathBuf::from(std::env::var_os("MEMRW3_MATRIX_BUILD").unwrap());
    for preset in [
        "edge-armgcc-o2-dwarf4",
        "edge-armgcc-o2-dwarf5",
        "edge-starmclang-o2-dwarf4",
        "edge-starmclang-o2-dwarf5",
        "edge-armgcc-o0-dwarf5",
    ] {
        eprintln!("Replaying {preset}");
        let clang = preset.contains("clang");
        let o0 = preset.contains("-o0-");
        let bytes = std::fs::read(root.join(preset).join("MemRW_TestProject.elf")).unwrap();
        let model = extract::load_elf_model_from_bytes(&bytes).unwrap();
        let raw = signal(&model, "g_edge.raw", &[BANK]).unwrap();
        let lo = signal(&model, "g_edge.lo", &[BANK]).unwrap();
        let hi = signal(&model, "g_edge.hi", &[BANK]).unwrap();
        assert_eq!((lo.address, hi.address), (raw.address, raw.address + 2));
        assert_eq!(
            (lo.scalar_type, hi.scalar_type, raw.scalar_type),
            (ScalarType::U16, ScalarType::U16, ScalarType::U32)
        );
        let anchor = signal(&model, "g_edge.cpp_edge_res", &[BANK]).unwrap();
        assert_eq!(raw.address, anchor.address + 4);
        assert_eq!(signal(&model, "g_edge.lo", &[]).unwrap_err(), "outside_ram");
        let index = extract::source_index_from_bytes(&bytes).unwrap();
        let checkpoint = |file, line| {
            exact_line(
                &index,
                &Checkpoint {
                    path: format!("Core/Src/{file}"),
                    line,
                },
            )
            .unwrap() as u32
        };
        let debug = DebugInfo::from_raw(&bytes).unwrap();
        let code = ProgramCode::from_bytes(&bytes).unwrap();
        if !o0 {
            check_chain(&debug, &code, checkpoint("mcp_edge_suite.c", 96), clang);
        }
        let pc = checkpoint("mcp_edge_suite.c", 70);
        let layout = |gcc, llvm, unoptimized| {
            if o0 {
                unoptimized
            } else if clang {
                llvm
            } else {
                gcc
            }
        };
        let ninf = layout(-24, 0, -104);
        let data = [
            (layout(-60, 20, -84), (-0.0f32).to_bits()),
            (layout(-56, 16, -88), f32::INFINITY.to_bits()),
            (layout(-52, 12, -92), f32::NAN.to_bits()),
            (ninf + 4, (f64::NEG_INFINITY.to_bits() >> 32) as u32),
            (layout(-68, 64, -40), 0x08000000),
            (layout(-64, 60, -44), 0x40020000),
            (
                layout(-16, 56, -52),
                if clang { 0x1234 } else { 0xcafe1234 },
            ),
            // Clang places the high half in a separate DW_OP_piece.
            (layout(-12, 52, -48), if clang { 0xcafe005a } else { 0x5a }),
        ];
        let vars = variables_at(&debug, &code, slots(pc, &data), "edge_tail1_leaf");
        for (name, value) in [
            ("l_f32_neg0", "-0.0"),
            ("l_f32_inf", "inf"),
            ("l_f32_nan", "NaN"),
            ("l_f64_ninf", "-inf"),
            ("low", "4660"),
            ("high", "51966"),
            ("tag", "90"),
        ] {
            check(&vars, name, value);
        }
        for name in ["*p_flash_ro", "*p_mmio_periph"] {
            let v = find(&vars, name);
            assert_eq!(v.availability, Availability::ReadError);
            assert!(v.value.is_empty() && !v.writable);
        }
        assert_eq!(find(&vars, "pp_c_v").type_name, "int32_t *const *volatile");
        assert_eq!(
            find(&vars, "pp_cv_cv").type_name,
            "const int32_t *volatile *const volatile"
        );
        assert!(!vars.iter().any(|v| v.value.contains("<<unnamed")));
        let pc = checkpoint("mcp_edge_cpp.cpp", 32);
        let mut data = Vec::new();
        if o0 {
            data.extend([
                (-68, DATA + 32),
                (-72, DATA),
                (-76, DATA + 4),
                (-80, DATA + 12),
                (128, (-42i32) as u32),
                (132, DATA + 8),
                (136, 7777),
                (140, 0xffec000a),
                (144, 0xffd8012f),
            ]);
        }
        let vars = variables_at(&debug, &code, slots(pc, &data), "inspect_const_method");
        if o0 {
            check(&vars, "rref", "-42");
            check(&vars, "*ptr_cref", "7777");
            check(&vars, "__2", "303");
            assert_eq!(find(&vars, "arr_ref").type_name, "const int16_t (&)[4]");
        }
    }
}
