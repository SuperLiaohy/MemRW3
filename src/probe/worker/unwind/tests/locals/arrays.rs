use super::*;

const MATRIX: [i16; 6] = [11, -22, 33, -44, 55, -66];

fn indexed<'a>(vars: &'a [VariableView], parent: &VariableView, index: usize) -> &'a VariableView {
    let name = format!("__{index}");
    let item = vars
        .iter()
        .find(|v| v.parent_reference == parent.reference && v.name == name)
        .unwrap_or_else(|| panic!("Missing {name} under {parent:?}"));
    assert_eq!(item.availability, Availability::Available, "{item:?}");
    item
}

fn check_matrix(vars: &[VariableView], name: &str, lower: usize, read_only: bool) {
    let matrix = find(vars, name);
    assert_eq!(matrix.availability, Availability::Available, "{matrix:?}");
    for (i, expected) in MATRIX.into_iter().enumerate() {
        let row = indexed(vars, matrix, lower + i / 3);
        let element = indexed(vars, row, i % 3);
        assert_eq!(
            element.value,
            expected.to_string(),
            "{name}[{}][{}]",
            i / 3,
            i % 3
        );
        if read_only {
            assert!(!element.writable, "{element:?}");
        }
    }
}

fn array_fixture(version: u16) -> DebugInfo {
    let mut dwarf = DwarfUnit::new(gimli::Encoding {
        format: gimli::Format::Dwarf32,
        version,
        address_size: 4,
    });
    let u = &mut dwarf.unit;
    let root = u.root();
    u.get_mut(root)
        .set(gimli::DW_AT_language, Attr::Language(gimli::DW_LANG_C11));
    u.get_mut(root)
        .set(gimli::DW_AT_name, Attr::String(b"arrays.c".to_vec()));
    let short = u.add(root, gimli::DW_TAG_base_type);
    u.get_mut(short)
        .set(gimli::DW_AT_name, Attr::String(b"short".to_vec()));
    u.get_mut(short)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_signed));
    u.get_mut(short).set(gimli::DW_AT_byte_size, Attr::Data1(2));
    let alias = u.add(root, gimli::DW_TAG_typedef);
    u.get_mut(alias)
        .set(gimli::DW_AT_name, Attr::String(b"int16_t".to_vec()));
    u.get_mut(alias)
        .set(gimli::DW_AT_type, Attr::UnitRef(short));
    let volatile = u.add(root, gimli::DW_TAG_volatile_type);
    u.get_mut(volatile)
        .set(gimli::DW_AT_type, Attr::UnitRef(alias));
    let constant = u.add(root, gimli::DW_TAG_const_type);
    u.get_mut(constant)
        .set(gimli::DW_AT_type, Attr::UnitRef(volatile));
    for (name, ty, offset, lower, stride) in [
        ("plain", short, 0, 0, None),
        ("qualified", volatile, 0, 0, None),
        ("padded", constant, 16, 3, Some(8)),
        ("overlap", short, 0, 0, Some(4)),
        ("overflow", short, 0, 0, Some(u64::MAX)),
        ("unknown", short, 0, 0, None),
        ("huge", short, 0, 0, None),
        ("cube", short, 32, 0, None),
        ("nested", short, 0, 0, None),
    ] {
        let array = u.add(root, gimli::DW_TAG_array_type);
        let element = if name == "nested" {
            let inner = u.add(root, gimli::DW_TAG_array_type);
            u.get_mut(inner).set(gimli::DW_AT_type, Attr::UnitRef(ty));
            let col = u.add(inner, gimli::DW_TAG_subrange_type);
            u.get_mut(col).set(gimli::DW_AT_count, Attr::Udata(3));
            inner
        } else {
            ty
        };
        u.get_mut(array)
            .set(gimli::DW_AT_type, Attr::UnitRef(element));
        let row = u.add(array, gimli::DW_TAG_subrange_type);
        u.get_mut(row)
            .set(gimli::DW_AT_lower_bound, Attr::Udata(lower));
        u.get_mut(row)
            .set(gimli::DW_AT_upper_bound, Attr::Udata(lower + 1));
        if let Some(bytes) = stride {
            u.get_mut(row)
                .set(gimli::DW_AT_byte_stride, Attr::Udata(bytes));
        }
        if name != "nested" {
            let col = u.add(array, gimli::DW_TAG_subrange_type);
            if name != "unknown" {
                let count = match name {
                    "cube" => 2,
                    "huge" => 4096,
                    _ => 3,
                };
                u.get_mut(col).set(gimli::DW_AT_count, Attr::Udata(count));
            }
            if name == "cube" {
                let depth = u.add(array, gimli::DW_TAG_subrange_type);
                u.get_mut(depth).set(gimli::DW_AT_count, Attr::Udata(2));
            }
        }
        let var = u.add(root, gimli::DW_TAG_variable);
        let mut expr = Expression::new();
        expr.op_fbreg(offset);
        u.get_mut(var)
            .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        u.get_mut(var).set(gimli::DW_AT_type, Attr::UnitRef(array));
        u.get_mut(var)
            .set(gimli::DW_AT_location, Attr::Exprloc(expr));
    }
    finish_dwarf(dwarf)
}

#[test]
fn array_locations_use_checked_row_strides_before_reading_any_element() {
    for version in [4, 5] {
        let debug = array_fixture(version);
        let mut mem = dump(MAIN, BASE, 0);
        let mut bytes = vec![0; 48];
        for (i, n) in MATRIX.into_iter().enumerate() {
            let padded = 16 + 8 * (i / 3) + 2 * (i % 3);
            bytes[2 * i..2 * i + 2].copy_from_slice(&n.to_le_bytes());
            bytes[padded..padded + 2].copy_from_slice(&n.to_le_bytes());
        }
        for i in 0..8 {
            bytes[32 + 2 * i] = i as u8 + 1;
        }
        mem.data
            .push((u64::from(BASE)..u64::from(BASE + 48), bytes));
        let vars = inspect(
            &debug,
            &mut mem,
            &mut debug.create_static_scope_cache(),
            Some(&[BANK]),
        );
        for name in ["plain", "qualified", "nested"] {
            check_matrix(&vars, name, 0, false);
        }
        check_matrix(&vars, "padded", 3, true);
        for n in 0..8 {
            let plane = indexed(&vars, find(&vars, "cube"), n / 4);
            let line = indexed(&vars, plane, n / 2 % 2);
            assert_eq!(indexed(&vars, line, n % 2).value, (n + 1).to_string());
        }
        for name in ["overlap", "overflow", "unknown", "huge"] {
            let v = find(&vars, name);
            assert_eq!(v.availability, Availability::Unsupported, "{v:?}");
            assert!(
                v.value.is_empty() && !v.has_children && !v.writable,
                "{v:?}"
            );
        }
    }
}

#[test]
#[ignore = "set MEMRW3_MATRIX_BUILD to the build directory with both R5 presets"]
fn replay_r5_matrix() {
    let root = std::path::PathBuf::from(std::env::var_os("MEMRW3_MATRIX_BUILD").unwrap());
    for preset in ["r5-armgcc-o2-dwarf5", "r5-starmclang-o2-dwarf5"] {
        eprintln!("Replaying {preset}");
        let clang = preset.contains("clang");
        let bytes = std::fs::read(root.join(preset).join("MemRW_TestProject.elf")).unwrap();
        let model = extract::load_elf_model_from_bytes(&bytes).unwrap();
        let ram = &[0..0x1_0000, BANK];
        assert_eq!(
            signal(&model, "g_r5_mat[1][2]", ram).unwrap_err(),
            "symbol_not_found"
        );
        assert!(signal(&model, "g_r5_cmsis.w", ram).is_ok());
        let index = extract::source_index_from_bytes(&bytes).unwrap();
        let pc = exact_line(
            &index,
            &Checkpoint {
                path: "Core/Src/mcp_r5_a.c".into(),
                line: 53,
            },
        )
        .unwrap();
        let debug = DebugInfo::from_raw(&bytes).unwrap();
        let code = ProgramCode::from_bytes(&bytes).unwrap();
        let mut mem = dump(pc as u32, BASE, 0);
        let mut stack = vec![0; 512];
        // GCC stores all 12 bytes at fbreg -20. Clang splits them into two DW_OP_piece ranges.
        for (i, n) in MATRIX.into_iter().enumerate() {
            let start = match (clang, i) {
                (false, _) => 128 - 20 + 2 * i,
                (true, 5) => 128 + 6,
                (true, _) => 128 + 8 + 2 * i,
            };
            stack[start..start + 2].copy_from_slice(&n.to_le_bytes());
        }
        mem.data
            .push((u64::from(BASE - 128)..u64::from(BASE + 384), stack));
        let mut result = trace(&debug, &code, &mut mem, &[BANK]);
        let frame = &mut result.frames[0];
        assert_eq!(frame.function_name, "r5_inline_helper");
        let vars = inspect(
            &debug,
            &mut mem,
            frame.local_variables.as_mut().unwrap(),
            Some(ram),
        );
        check_matrix(&vars, "l_r5_mat", 0, clang);
    }
}
