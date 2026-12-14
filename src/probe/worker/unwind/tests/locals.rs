use super::*;
use crate::automation::artifact::{Checkpoint, exact_line, signal};
use crate::dwarf::extract;
use crate::model::VariableAvailability as Availability;
use crate::probe::worker::variables::refresh_cpp_values;
use gimli::write::{AttributeValue as Attr, DwarfUnit, EndianVec, Expression, Sections};

mod arrays;
mod edge;
mod records;

const BASE: u32 = TOP - 512;
const DATA: u32 = BASE + 128;

fn inspect(
    debug: &DebugInfo,
    memory: &mut CoreDump,
    cache: &mut VariableCache,
    ram: Option<&[Range<u64>]>,
) -> Vec<VariableView> {
    let registers = DebugRegisters::from_coredump(memory);
    let mut inspection = Inspection { core: memory, ram };
    cache.recurse_deferred_variables(
        debug,
        &mut inspection,
        2,
        StackFrameInfo {
            registers: &registers,
            frame_base: Some(BASE.into()),
            canonical_frame_address: Some(BASE.into()),
        },
    );
    let mut overrides = HashMap::new();
    refresh_cpp_values(cache, 0, &mut inspection, &mut overrides);
    flatten_variables(cache, 0, &overrides)
}

fn find<'a>(vars: &'a [VariableView], name: &str) -> &'a VariableView {
    vars.iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("Missing {name} in {vars:#?}"))
}

fn check(vars: &[VariableView], name: &str, value: &str) {
    let actual = find(vars, name);
    assert_eq!(
        actual.availability,
        Availability::Available,
        "{name}: {actual:?}"
    );
    assert_eq!(actual.value, value, "{name}: {actual:?}");
}

fn synthetic(version: u16, lang: gimli::DwLang) -> DebugInfo {
    let mut dwarf = DwarfUnit::new(gimli::Encoding {
        format: gimli::Format::Dwarf32,
        version,
        address_size: 4,
    });
    let u = &mut dwarf.unit;
    let root = u.root();
    u.get_mut(root)
        .set(gimli::DW_AT_language, Attr::Language(lang));
    u.get_mut(root)
        .set(gimli::DW_AT_name, Attr::String(b"sample".to_vec()));
    let short = u.add(root, gimli::DW_TAG_base_type);
    u.get_mut(short)
        .set(gimli::DW_AT_name, Attr::String(b"short".to_vec()));
    u.get_mut(short)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_signed));
    u.get_mut(short).set(gimli::DW_AT_byte_size, Attr::Data1(2));
    let long = u.add(root, gimli::DW_TAG_base_type);
    u.get_mut(long)
        .set(gimli::DW_AT_name, Attr::String(b"unsigned long".to_vec()));
    u.get_mut(long).set(
        gimli::DW_AT_encoding,
        Attr::Encoding(gimli::DW_ATE_unsigned),
    );
    u.get_mut(long).set(gimli::DW_AT_byte_size, Attr::Data1(4));
    let pointer = u.add(root, gimli::DW_TAG_pointer_type);
    u.get_mut(pointer)
        .set(gimli::DW_AT_type, Attr::UnitRef(short));
    let function = u.add(root, gimli::DW_TAG_subroutine_type);
    u.get_mut(function)
        .set(gimli::DW_AT_type, Attr::UnitRef(short));
    let callback = u.add(root, gimli::DW_TAG_pointer_type);
    u.get_mut(callback)
        .set(gimli::DW_AT_type, Attr::UnitRef(function));
    let reference = u.add(root, gimli::DW_TAG_rvalue_reference_type);
    u.get_mut(reference)
        .set(gimli::DW_AT_type, Attr::UnitRef(short));
    let outer = u.add(root, gimli::DW_TAG_structure_type);
    let union = u.add(root, gimli::DW_TAG_union_type);
    let inner = u.add(root, gimli::DW_TAG_structure_type);
    for aggregate in [outer, union, inner] {
        u.get_mut(aggregate)
            .set(gimli::DW_AT_byte_size, Attr::Data1(4));
    }
    for (owner, ty, name, offset) in [
        (outer, union, "", 0),
        (union, inner, "", 0),
        (inner, short, "low", 0),
        (inner, short, "high", 2),
    ] {
        let member = u.add(owner, gimli::DW_TAG_member);
        if !name.is_empty() {
            u.get_mut(member)
                .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        }
        u.get_mut(member).set(gimli::DW_AT_type, Attr::UnitRef(ty));
        u.get_mut(member)
            .set(gimli::DW_AT_data_member_location, Attr::Udata(offset));
    }
    let float = u.add(root, gimli::DW_TAG_base_type);
    u.get_mut(float)
        .set(gimli::DW_AT_name, Attr::String(b"float".to_vec()));
    u.get_mut(float)
        .set(gimli::DW_AT_encoding, Attr::Encoding(gimli::DW_ATE_float));
    u.get_mut(float).set(gimli::DW_AT_byte_size, Attr::Data1(4));
    let mut add = |name: &str, ty, loc| {
        let var = u.add(root, gimli::DW_TAG_variable);
        u.get_mut(var)
            .set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        u.get_mut(var).set(gimli::DW_AT_type, Attr::UnitRef(ty));
        u.get_mut(var)
            .set(gimli::DW_AT_location, Attr::Exprloc(loc));
    };
    let reg = |n| {
        let mut e = Expression::new();
        e.op_reg(gimli::Register(n));
        e
    };
    let mut location = Expression::new();
    location.op_fbreg(0);
    add("aggregate", outer, location);
    add("nonfinite", float, reg(4));
    add("ptr", pointer, reg(1));
    add("null", pointer, reg(2));
    add("callback", callback, reg(3));
    add("ref", reference, reg(1));
    let mut split = reg(0);
    split.op_piece(2);
    split.op_fbreg(4);
    split.op_piece(2);
    add("split", long, split);
    let mut gap = reg(0);
    gap.op_piece(2);
    gap.op_piece(2);
    add("gap", long, gap);
    let mut unaligned = reg(0);
    unaligned.op_bit_piece(5, 0);
    add("unaligned", long, unaligned);
    let closure = u.add(root, gimli::DW_TAG_variable);
    u.get_mut(closure)
        .set(gimli::DW_AT_name, Attr::String(b"closure".to_vec()));
    u.get_mut(closure)
        .set(gimli::DW_AT_type, Attr::UnitRef(inner));
    let missing = u.add(root, gimli::DW_TAG_variable);
    u.get_mut(missing)
        .set(gimli::DW_AT_name, Attr::String(b"missing".to_vec()));
    u.get_mut(missing)
        .set(gimli::DW_AT_type, Attr::UnitRef(long));
    finish_dwarf(dwarf)
}

fn finish_dwarf(mut dwarf: DwarfUnit) -> DebugInfo {
    let mut elf = write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
    let mut sections = Sections::new(EndianVec::new(gimli::LittleEndian));
    dwarf.write(&mut sections).unwrap();
    sections
        .for_each(|id, data| -> gimli::write::Result<()> {
            if !data.slice().is_empty() {
                let section =
                    elf.add_section(vec![], id.name().as_bytes().to_vec(), SectionKind::Debug);
                elf.append_section_data(section, data.slice(), 1);
            }
            Ok(())
        })
        .unwrap();
    DebugInfo::from_raw(&elf.write().unwrap()).unwrap()
}

#[test]
fn anonymous_members_preserve_parent_links_and_unknown_storage_stays_unavailable() {
    for version in [4, 5] {
        for lang in [gimli::DW_LANG_C11, gimli::DW_LANG_C_plus_plus_14] {
            let debug = synthetic(version, lang);
            let mut mem = dump(MAIN, BASE, 0);
            for (id, v) in [
                (0, 0),
                (1, DATA),
                (2, 0),
                (3, 0),
                (4, f32::INFINITY.to_bits()),
            ] {
                mem.registers.insert(RegisterId(id), RegisterValue::U32(v));
            }
            words(&mut mem, BASE, &[0x00020001, 0]);
            words(&mut mem, DATA, &[0]);
            let vars = inspect(
                &debug,
                &mut mem,
                &mut debug.create_static_scope_cache(),
                Some(&[BANK]),
            );
            check(&vars, "nonfinite", "inf");
            let child = |parent: i64, name: &str| {
                vars.iter()
                    .find(|v| v.parent_reference == parent && v.name == name)
                    .unwrap()
            };
            let union = child(find(&vars, "aggregate").reference, "<anonymous>");
            let inner = child(union.reference, "<anonymous>");
            assert!(!union.value.contains("<<unnamed"));
            let closure = find(&vars, "closure");
            assert_eq!(closure.availability, Availability::Unavailable);
            assert!(closure.value.is_empty() && closure.has_children);
            for (name, value) in [("low", "1"), ("high", "2")] {
                assert_eq!(child(inner.reference, name).value, value);
                assert_eq!(
                    child(closure.reference, name).availability,
                    Availability::Unavailable
                );
            }
        }
    }
}

#[test]
fn pointer_and_split_scalar_locations_preserve_values_and_access_boundaries() {
    for version in [4, 5] {
        for lang in [gimli::DW_LANG_C11, gimli::DW_LANG_C_plus_plus_14] {
            let cpp = lang == gimli::DW_LANG_C_plus_plus_14;
            let debug = synthetic(version, lang);
            let mut mem = dump(MAIN, BASE, 0);
            for (id, v) in [(0, 0xaaaa_00ff), (1, DATA), (2, 0), (3, 0x0800_0201)] {
                mem.registers.insert(RegisterId(id), RegisterValue::U32(v));
            }
            words(&mut mem, BASE, &[0, 0x1234]);
            words(&mut mem, DATA, &[0xff91]);
            for ram in [None, Some(&[BANK][..])] {
                let vars = inspect(
                    &debug,
                    &mut mem,
                    &mut debug.create_static_scope_cache(),
                    ram,
                );
                check(&vars, "*ptr", "-111");
                check(&vars, "null", "NULL");
                check(&vars, "ref", "-111");
                assert!(find(&vars, "ref").type_name.ends_with("&&"));
                check(&vars, "callback", "0x08000201");
                for name in ["null", "callback"] {
                    let v = find(&vars, name);
                    assert!(!v.has_children && !v.writable);
                }
                check(
                    &vars,
                    "split",
                    if cpp {
                        "305398015 (0x123400FF)"
                    } else {
                        "305398015"
                    },
                );
                assert!(!find(&vars, "split").writable);
                for (name, expected) in [
                    ("gap", Availability::OptimizedOut),
                    ("unaligned", Availability::Unsupported),
                    ("missing", Availability::Unavailable),
                ] {
                    let v = find(&vars, name);
                    assert_eq!(v.availability, expected, "{v:?}");
                    assert!(v.value.is_empty() && !v.writable && v.editable_value.is_none());
                }
            }
            let vars = inspect(
                &debug,
                &mut mem,
                &mut debug.create_static_scope_cache(),
                Some(&[]),
            );
            for name in ["*ptr", "split"] {
                let v = find(&vars, name);
                assert_eq!(v.availability, Availability::ReadError, "{v:?}");
                assert!(v.value.is_empty() && !v.writable && v.editable_value.is_none());
            }
        }
    }
}

#[test]
fn clang_integer_writes_check_width_storage_and_readback() {
    // A byte-only fake detects even a single unexpected store.
    #[derive(Default)]
    struct Slot {
        bytes: [u8; 16],
        stores: usize,
    }
    type Io = Result<(), probe_rs::Error>;
    impl MemoryInterface for Slot {
        fn supports_native_64bit_access(&mut self) -> bool {
            true
        }
        fn supports_8bit_transfers(&self) -> Result<bool, probe_rs::Error> {
            Ok(true)
        }
        fn flush(&mut self) -> Io {
            Ok(())
        }
        fn read_8(&mut self, addr: u64, data: &mut [u8]) -> Io {
            assert_eq!(addr, u64::from(DATA));
            data.copy_from_slice(&self.bytes[..data.len()]);
            Ok(())
        }
        fn write_8(&mut self, addr: u64, data: &[u8]) -> Io {
            assert_eq!(addr, u64::from(DATA));
            self.stores += 1;
            self.bytes[..data.len()].copy_from_slice(data);
            Ok(())
        }
        fn read_16(&mut self, _: u64, _: &mut [u16]) -> Io {
            unreachable!()
        }
        fn read_32(&mut self, _: u64, _: &mut [u32]) -> Io {
            unreachable!()
        }
        fn read_64(&mut self, _: u64, _: &mut [u64]) -> Io {
            unreachable!()
        }
        fn write_16(&mut self, _: u64, _: &[u16]) -> Io {
            unreachable!()
        }
        fn write_32(&mut self, _: u64, _: &[u32]) -> Io {
            unreachable!()
        }
        fn write_64(&mut self, _: u64, _: &[u64]) -> Io {
            unreachable!()
        }
    }
    let mut mem = Slot::default();
    let mut cache = VariableCache::new_static_cache();
    let mut var = Variable::new(None);
    var.language = gimli::DW_LANG_C11;
    var.memory_location = VariableLocation::Address(DATA.into());
    cache
        .add_variable(cache.root_variable().variable_key(), &mut var)
        .unwrap();
    for (name, width, input, output) in [
        ("unsigned short", 2, "0xBEEF", "48879"),
        ("short", 2, "-321", "-321"),
        ("long", 4, "-111", "-111"),
        ("unsigned long long", 8, "0x100000001", "4294967297"),
    ] {
        var.byte_size = Some(width);
        var.type_name = VariableType::Base(name.into());
        var.update_value(&mut mem, &mut cache, input.into())
            .unwrap();
        let saved = cache.get_variable_by_key(var.variable_key()).unwrap();
        assert_eq!(saved.to_string(&cache), output);
    }
    assert_eq!(mem.stores, 4);
    var.type_name = VariableType::Base("short".into());
    var.byte_size = Some(2);
    for s in ["32768", "-32769"] {
        assert!(var.update_value(&mut mem, &mut cache, s.into()).is_err());
    }
    var.read_only = true;
    assert!(var.update_value(&mut mem, &mut cache, "1".into()).is_err());
    var.read_only = false;
    for location in [
        VariableLocation::RegisterValue(RegisterValue::U32(DATA)),
        VariableLocation::Pieces {
            bytes: vec![0; 2].into(),
            offset: 0,
        },
    ] {
        var.memory_location = location;
        assert!(var.update_value(&mut mem, &mut cache, "1".into()).is_err());
    }
    assert_eq!(mem.stores, 4);
}

// The register numbers and frame offsets below describe the four ELF builds
// in the H723 test matrix. No firmware image, target dump or probe is required by CI.
#[test]
#[ignore = "set MEMRW3_MATRIX_BUILD to the directory containing the four preset directories"]
fn replay_h723_c_and_cpp_matrix() {
    let root = std::path::PathBuf::from(std::env::var_os("MEMRW3_MATRIX_BUILD").unwrap());
    for compiler in ["armgcc", "starmclang"] {
        let clang = compiler == "starmclang";
        for version in [4, 5] {
            let preset = format!("{compiler}-dwarf{version}");
            eprintln!("Replaying {preset}");
            let bytes = std::fs::read(root.join(preset).join("MemRW_TestProject.elf")).unwrap();
            let index = extract::source_index_from_bytes(&bytes).unwrap();
            let model = extract::load_elf_model_from_bytes(&bytes).unwrap();
            assert!(
                signal(
                    &model,
                    "mcp::cpp_test::ControllerBase::s_total_steps",
                    &[BANK]
                )
                .is_ok()
            );
            assert_eq!(
                signal(&model, "mcp::cpp_test::s_total_steps", &[BANK]).unwrap_err(),
                "symbol_not_found"
            );
            let debug = DebugInfo::from_raw(&bytes).unwrap();
            let code = ProgramCode::from_bytes(&bytes).unwrap();
            for (file, line) in [
                ("mcp_test_suite.c", 89),
                ("mcp_test_suite.c", 126),
                ("mcp_cpp_suite.cpp", 117),
                ("mcp_extended_c.c", 61),
                ("mcp_extended_cpp.cpp", 88),
            ] {
                let pc = exact_line(
                    &index,
                    &Checkpoint {
                        path: format!("Core/Src/{file}"),
                        line,
                    },
                )
                .unwrap();
                let mut mem = dump(pc as u32, BASE, 0);
                let mut bytes = vec![0u8; 512];
                let mut put = |off: i32, val: &[u8]| {
                    let start = (off + 128) as usize;
                    bytes[start..start + val.len()].copy_from_slice(val);
                };
                let mut reg = |n, v| {
                    mem.registers.insert(RegisterId(n), RegisterValue::U32(v));
                };
                let at = |gcc, llvm| if clang { llvm } else { gcc };
                match line {
                    61 | 88 => {} // Zeroed pointer slots must retain their declared types.
                    89 => {
                        reg(1, DATA);
                        put(-72, &DATA.to_le_bytes());
                        put(128, &55u32.to_le_bytes());
                        put(at(-26, 30), &0xbeefu16.to_le_bytes());
                        put(at(-44, 20), &77u32.to_le_bytes());
                        for (i, n) in [10i16, -20, 30, -40].into_iter().enumerate() {
                            put(
                                at(-40 + 2 * i as i32, [12, 14, 16, 10][i]),
                                &n.to_le_bytes(),
                            );
                        }
                    }
                    126 => {
                        for (gcc, llvm, val) in [
                            (-20, 40, DATA + 4),
                            (-24, 36, DATA + 12),
                            (-28, 32, DATA + 8),
                            (-36, 24, 0),
                            (-40, 20, DATA + 16),
                            (-48, 16, DATA),
                            (-44, 12, DATA + 8),
                            (-52, 8, 0x0800_1001),
                        ] {
                            put(at(gcc, llvm), &val.to_le_bytes());
                        }
                        for (i, value) in [-111i32, -222, 333, (DATA + 4) as i32]
                            .into_iter()
                            .enumerate()
                        {
                            put(128 + i as i32 * 4, &value.to_le_bytes());
                        }
                        for (i, value) in [100i16, -200, -321, 400].into_iter().enumerate() {
                            put(144 + i as i32 * 2, &value.to_le_bytes());
                        }
                    }
                    117 => {
                        for (r, off, val) in [
                            (4, -76, DATA + 32),
                            (6, -80, 75),
                            (7, -88, DATA),
                            (10, -12, DATA + 4),
                            (5, -16, 241),
                        ] {
                            reg(r, val);
                            if !clang {
                                put(off, &val.to_le_bytes());
                            }
                        }
                        reg(8, 3);
                        put(-82, &3u16.to_le_bytes());
                        put(128, &241i32.to_le_bytes());
                        put(132, &256i32.to_le_bytes());
                        put(136, &420i32.to_le_bytes());
                        put(at(-21, 47), &[1]);
                        put(at(-22, 46), b"Z");
                        put(at(-24, 44), &0xcafeu16.to_le_bytes());
                        put(at(-28, 40), &(-54321i32).to_le_bytes());
                        put(at(-40, 32), &(-700000000000i64).to_le_bytes());
                        put(at(-44, 28), &(-6.75f32).to_le_bytes());
                        put(at(-56, 16), &12.125f64.to_le_bytes());
                        put(at(-57, 15), &[2]);
                        put(at(-64, 8), &0x11d5u32.to_le_bytes());
                        put(at(-68, 4), &(DATA + 8).to_le_bytes());
                    }
                    _ => unreachable!(),
                }
                mem.data
                    .push((u64::from(BASE - 128)..u64::from(BASE + 384), bytes));
                let mut stack = trace(&debug, &code, &mut mem, &[BANK]);
                let cache = stack.frames[0].local_variables.as_mut().unwrap();
                let vars = inspect(&debug, &mut mem, cache, Some(&[BANK]));
                match line {
                    88 => {
                        let lambda = find(&vars, "compute_lambda");
                        if clang {
                            assert_eq!(
                                lambda.availability,
                                Availability::Unavailable,
                                "{lambda:?}"
                            );
                            assert!(
                                lambda.has_children && lambda.value.is_empty() && !lambda.writable
                            );
                            let captures: Vec<_> = vars
                                .iter()
                                .filter(|v| v.parent_reference == lambda.reference)
                                .collect();
                            assert!(!captures.is_empty());
                            assert!(
                                captures
                                    .iter()
                                    .all(|v| v.availability != Availability::Available)
                            );
                        }
                    }
                    61 => {
                        check(&vars, "p_const_const", "NULL");
                        assert_eq!(
                            find(&vars, "p_const_const").type_name,
                            "const int32_t *const volatile"
                        );
                    }
                    89 => {
                        assert_eq!(
                            find(&vars, "local_ptr").type_name,
                            "const volatile mcp_nested_t *volatile"
                        );
                        check(&vars, "local_u16", "48879");
                        check(&vars, "pair_ptr", &format!("0x{DATA:08X}"));
                        assert!(
                            find(&vars, "*pair_ptr")
                                .value
                                .contains(&format!("0x{DATA:08X}"))
                        );
                        check(&vars, "id", "77");
                        for (i, v) in ["10", "-20", "30", "-40"].into_iter().enumerate() {
                            check(&vars, &format!("__{i}"), v);
                        }
                        if clang {
                            assert!(!find(&vars, "id").writable);
                        }
                    }
                    126 => {
                        for (name, v) in [
                            ("*p_stack_scalar", "-222"),
                            ("**pp_local", "-222"),
                            ("*p_const_local", "333"),
                            ("p_null_local", "NULL"),
                            ("*[0]", "-111"),
                            ("*[1]", "333"),
                            ("p_fn_local", "0x08001001"),
                            ("__2", "-321"),
                        ] {
                            check(&vars, name, v);
                        }
                        assert!(!find(&vars, "p_fn_local").has_children);
                        assert!(!find(&vars, "p_null_local").has_children);
                        assert!(!find(&vars, "*p_const_local").writable);
                        if clang {
                            assert!(!find(&vars, "*[0]").writable);
                        }
                    }
                    117 => {
                        for (name, v) in [
                            ("raw", "75"),
                            ("scale", "3"),
                            ("out_ref", "241"),
                            ("scaled", "241"),
                            ("cpp_flag", "true"),
                            ("cpp_ch", "'Z' (90)"),
                            ("cpp_u16", "51966 (0xCAFE)"),
                            ("cpp_i32", "-54321"),
                            ("cpp_i64", "-700000000000"),
                            ("cpp_f32", "-6.75"),
                            ("cpp_f64", "12.125"),
                            ("cpp_mode", "Mode::Active"),
                            ("cpp_const_ref", "256"),
                            ("*cpp_ptr", "420"),
                            ("err", "-3"),
                            ("seq", "17 (0x11)"),
                        ] {
                            check(&vars, name, v);
                        }
                        assert!(!find(&vars, "cpp_const_ref").writable);
                        assert!(find(&vars, "out_ref").type_name.ends_with('&'));
                        assert!(find(&vars, "this").has_children);
                        assert_eq!(
                            find(&vars, "cpp_ptr").type_name,
                            "volatile int32_t *volatile"
                        );
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
}
