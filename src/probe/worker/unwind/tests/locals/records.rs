use super::*;

fn child<'a>(vars: &'a [VariableView], parent: &VariableView, name: &str) -> &'a VariableView {
    vars.iter()
        .find(|v| v.parent_reference == parent.reference && v.name == name)
        .unwrap_or_else(|| panic!("Missing {name} under {parent:?}"))
}

fn check_bases(vars: &[VariableView]) {
    let derived = find(vars, "l_multi");
    let base = |name| child(vars, derived, name);
    assert!(!base("EmptyTag").has_children);
    for (parent, name, expected) in [("BaseA", "a_val", "1001"), ("BaseB", "b_val", "-202")] {
        let field = child(vars, base(parent), name);
        assert_eq!(field.availability, Availability::Available, "{field:?}");
        assert_eq!(field.value, expected);
    }
    for name in ["p_data_mem", "p_mem_fn"] {
        let pointer = find(vars, name);
        assert_eq!(
            pointer.availability,
            Availability::Unsupported,
            "{pointer:?}"
        );
        assert_eq!(pointer.type_name, "<unknown>");
        assert!(pointer.value.is_empty() && !pointer.writable && !pointer.has_children);
    }
}

fn check_pairs(vars: &[VariableView]) {
    let pairs = find(vars, "l_pairs");
    for (i, value) in [10, -20, 30, -40].into_iter().enumerate() {
        let row = child(vars, pairs, &format!("__{}", i / 2));
        let item = child(vars, row, &format!("__{}", i % 2));
        assert_eq!(child(vars, item, "a").value, value.to_string());
        let b = child(vars, item, "b");
        assert_eq!(b.availability, Availability::Available);
        // Unsigned C++ values include a second, hexadecimal representation.
        assert_eq!(
            b.value.split_whitespace().next().unwrap(),
            (i + 1).to_string()
        );
    }
}

fn memory(pc: u32, offset: i32, data: &[u32]) -> CoreDump {
    let mut mem = dump(pc, BASE, 0);
    let mut bytes = vec![0; 512];
    for (i, n) in data.iter().enumerate() {
        let start = (128 + offset) as usize + 4 * i;
        bytes[start..start + 4].copy_from_slice(&n.to_le_bytes());
    }
    mem.data
        .push((u64::from(BASE - 128)..u64::from(BASE + 384), bytes));
    mem
}

const MULTI: [u32; 3] = [1001, 0x5a0f_ff36, 3003];
const PAIRS: [u32; 4] = [0x1000a, 0x2ffec, 0x3001e, 0x4ffd8];

#[test]
fn automatic_expansion_preserves_bases_and_indexed_records() {
    let mut dwarf = DwarfUnit::new(gimli::Encoding {
        format: gimli::Format::Dwarf32,
        version: 5,
        address_size: 4,
    });
    let u = &mut dwarf.unit;
    let root = u.root();
    u.get_mut(root).set(
        gimli::DW_AT_language,
        Attr::Language(gimli::DW_LANG_C_plus_plus_14),
    );
    u.get_mut(root)
        .set(gimli::DW_AT_name, Attr::String(b"records.cpp".to_vec()));
    let mut ty = |tag, name: &str, size| {
        let id = u.add(root, tag);
        u.get_mut(id)
            .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        u.get_mut(id).set(gimli::DW_AT_byte_size, Attr::Udata(size));
        id
    };
    let short = ty(gimli::DW_TAG_base_type, "short", 2);
    let unsigned = ty(gimli::DW_TAG_base_type, "unsigned short", 2);
    let empty = ty(gimli::DW_TAG_structure_type, "EmptyTag", 1);
    let a = ty(gimli::DW_TAG_structure_type, "BaseA", 4);
    let b = ty(gimli::DW_TAG_structure_type, "BaseB", 4);
    let derived = ty(gimli::DW_TAG_structure_type, "Derived", 12);
    let pair = ty(gimli::DW_TAG_structure_type, "Pair", 4);
    u.get_mut(short)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_signed));
    u.get_mut(unsigned).set(
        gimli::DW_AT_encoding,
        Attr::Encoding(gimli::DW_ATE_unsigned),
    );
    for (owner, field, name, offset) in [
        (a, short, "a_val", 0),
        (b, short, "b_val", 0),
        (pair, short, "a", 0),
        (pair, unsigned, "b", 2),
    ] {
        let id = u.add(owner, gimli::DW_TAG_member);
        u.get_mut(id)
            .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        u.get_mut(id).set(gimli::DW_AT_type, Attr::UnitRef(field));
        u.get_mut(id)
            .set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
    }
    for (base, offset) in [(empty, 0), (a, 0), (b, 4)] {
        let id = u.add(derived, gimli::DW_TAG_inheritance);
        u.get_mut(id).set(gimli::DW_AT_type, Attr::UnitRef(base));
        u.get_mut(id)
            .set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
    }
    let array = u.add(root, gimli::DW_TAG_array_type);
    u.get_mut(array).set(gimli::DW_AT_type, Attr::UnitRef(pair));
    for _ in 0..2 {
        let dim = u.add(array, gimli::DW_TAG_subrange_type);
        u.get_mut(dim).set(gimli::DW_AT_count, Attr::Udata(2));
    }
    let member = u.add(root, gimli::DW_TAG_ptr_to_member_type);
    u.get_mut(member)
        .set(gimli::DW_AT_containing_type, Attr::UnitRef(derived));
    u.get_mut(member)
        .set(gimli::DW_AT_type, Attr::UnitRef(short));
    for (name, ty, offset) in [
        ("l_multi", derived, 0),
        ("l_pairs", array, 12),
        ("p_data_mem", member, 28),
        ("p_mem_fn", member, 32),
    ] {
        let id = u.add(root, gimli::DW_TAG_variable);
        let mut expr = Expression::new();
        expr.op_fbreg(offset);
        u.get_mut(id)
            .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        u.get_mut(id).set(gimli::DW_AT_type, Attr::UnitRef(ty));
        u.get_mut(id)
            .set(gimli::DW_AT_location, Attr::Exprloc(expr));
    }
    let debug = finish_dwarf(dwarf);
    let mut mem = memory(MAIN, 0, &[&MULTI[..], &PAIRS[..]].concat());
    let vars = inspect(
        &debug,
        &mut mem,
        &mut debug.create_static_scope_cache(),
        Some(&[BANK]),
    );
    check_bases(&vars);
    check_pairs(&vars);
}

#[test]
#[ignore = "set MEMRW3_MATRIX_BUILD to the build directory with both R6 presets"]
fn replay_r6_records_and_inline_disassembly() {
    let root = std::path::PathBuf::from(std::env::var_os("MEMRW3_MATRIX_BUILD").unwrap());
    for preset in ["r6-armgcc-o2-dwarf5", "r6-starmclang-o2-dwarf5"] {
        eprintln!("Replaying {preset}");
        let clang = preset.contains("clang");
        let bytes = std::fs::read(root.join(preset).join("MemRW_TestProject.elf")).unwrap();
        let index = extract::source_index_from_bytes(&bytes).unwrap();
        let debug = DebugInfo::from_raw(&bytes).unwrap();
        let code = ProgramCode::from_bytes(&bytes).unwrap();
        let line_pc = |file, line| {
            exact_line(
                &index,
                &Checkpoint {
                    path: format!("Core/Src/{file}"),
                    line,
                },
            )
            .unwrap()
        };
        let locals = |pc, offset, data: &[u32]| {
            let mut mem = memory(pc, offset, data);
            let mut stack = trace(&debug, &code, &mut mem, &[BANK]);
            let cache = stack.frames[0].local_variables.as_mut().unwrap();
            inspect(&debug, &mut mem, cache, Some(&[BANK]))
        };
        check_pairs(&locals(
            line_pc("mcp_r6_c.c", 106) as u32,
            if clang { -60 } else { -68 },
            &PAIRS,
        ));
        let cpp = locals(
            line_pc("mcp_r6_cpp.cpp", 86) as u32,
            if clang { 24 } else { -40 },
            &MULTI,
        );
        check_bases(&cpp);
        assert_eq!(
            child(&cpp, child(&cpp, find(&cpp, "l_multi"), "BaseB"), "b_flags").value,
            "23055 (0x5A0F)"
        );

        let pc = line_pc("mcp_r6_c.c", 135);
        let range = debug.physical_function_range(pc).unwrap();
        let decoded = code.disassemble(Some(pc), Some(&debug), None).unwrap();
        assert!(decoded.iter().all(|i| range.contains(&i.address)));
        assert!(decoded.iter().take(20).any(|i| i.address == pc));
        if !clang {
            assert_eq!(range.start, 0x08002430);
        }
    }
}
