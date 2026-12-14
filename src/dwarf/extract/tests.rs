use std::collections::HashMap;

use gimli::write::{
    Address, AttributeValue as WriteAttr, DwarfUnit, EndianVec, Expression as WriteExpr, Sections,
};
use gimli::{Dwarf, Encoding, EndianSlice, Format, LittleEndian, RunTimeEndian, SectionId};

use super::cus::collect_model;
use super::join_dwarf_path;
use crate::dwarf::model::{CompositeKind, DwarfModel, NodeKind, SymbolPath};
use crate::model::ScalarType;

fn build_model_from_unit(mut unit: DwarfUnit) -> DwarfModel {
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    unit.write(&mut sections).expect("write synthetic DWARF");

    let mut raw: HashMap<SectionId, Vec<u8>> = HashMap::new();
    sections
        .for_each(|id, data| -> gimli::write::Result<()> {
            raw.insert(id, data.slice().to_vec());
            Ok(())
        })
        .expect("collect synthetic DWARF sections");

    let dwarf = Dwarf::load(
        |id: SectionId| -> Result<EndianSlice<'_, RunTimeEndian>, ()> {
            let bytes = raw.get(&id).map(Vec::as_slice).unwrap_or(&[]);
            Ok(EndianSlice::new(bytes, RunTimeEndian::Little))
        },
    )
    .expect("load synthetic DWARF");

    collect_model(&dwarf, &super::storage::Storage::synthetic_ram())
        .expect("extract synthetic DwarfModel")
}

fn default_encoding() -> Encoding {
    Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 4,
    }
}

fn addr_expr(addr: u64) -> WriteAttr {
    let mut expr = WriteExpr::new();
    expr.op_addr(Address::Constant(addr));
    WriteAttr::Exprloc(expr)
}

#[test]
fn only_live_arrays_with_verified_layouts_can_produce_element_addresses() {
    let mut unit = DwarfUnit::new(default_encoding());
    let u = &mut unit.unit;
    let root = u.root();
    u.get_mut(root)
        .set(gimli::DW_AT_name, WriteAttr::String(b"layout.c".to_vec()));
    let scalar = u.add(root, gimli::DW_TAG_base_type);
    u.get_mut(scalar).set(
        gimli::DW_AT_encoding,
        WriteAttr::Encoding(gimli::DW_ATE_signed),
    );
    u.get_mut(scalar)
        .set(gimli::DW_AT_byte_size, WriteAttr::Data1(2));
    for (name, base, row_stride) in [
        ("discarded", 0, 6),
        ("tombstone", 0xffff_ffff, 6),
        ("crosses_end", 0x2001_fff6, 6),
        ("outside", 0x1000_0000, 6),
        ("overlap", 0x2000_0030, 4),
        ("live", 0x2000_0040, 8),
    ] {
        let ty = u.add(root, gimli::DW_TAG_array_type);
        u.get_mut(ty)
            .set(gimli::DW_AT_type, WriteAttr::UnitRef(scalar));
        let row = u.add(ty, gimli::DW_TAG_subrange_type);
        u.get_mut(row).set(gimli::DW_AT_count, WriteAttr::Udata(2));
        u.get_mut(row)
            .set(gimli::DW_AT_byte_stride, WriteAttr::Udata(row_stride));
        let col = u.add(ty, gimli::DW_TAG_subrange_type);
        u.get_mut(col).set(gimli::DW_AT_count, WriteAttr::Udata(3));
        let var = u.add(root, gimli::DW_TAG_variable);
        u.get_mut(var).set(
            gimli::DW_AT_name,
            WriteAttr::String(name.as_bytes().to_vec()),
        );
        u.get_mut(var)
            .set(gimli::DW_AT_type, WriteAttr::UnitRef(ty));
        u.get_mut(var).set(gimli::DW_AT_location, addr_expr(base));
    }
    let model = build_model_from_unit(unit);
    let lookup = |path: &str| model.trace_exact(&SymbolPath::parse(path).unwrap());
    for name in ["discarded", "tombstone", "crosses_end", "outside"] {
        assert!(lookup(name).is_empty(), "{name}");
        assert!(lookup(&format!("{name}[1][2]")).is_empty());
    }
    assert!(lookup("overlap[1][2]").is_empty());
    assert_eq!(lookup("live[1][2]")[0].address, 0x2000_004c);
}

#[test]
fn anonymous_aggregates_promote_offsets_without_hiding_ambiguity() {
    for version in [4, 5] {
        let mut dwarf = DwarfUnit::new(Encoding {
            version,
            ..default_encoding()
        });
        let u = &mut dwarf.unit;
        let root = u.root();
        u.get_mut(root).set(
            gimli::DW_AT_name,
            WriteAttr::String(b"anonymous.c".to_vec()),
        );
        let scalar = u.add(root, gimli::DW_TAG_base_type);
        u.get_mut(scalar).set(
            gimli::DW_AT_name,
            WriteAttr::String(b"unsigned short".to_vec()),
        );
        u.get_mut(scalar).set(
            gimli::DW_AT_encoding,
            WriteAttr::Encoding(gimli::DW_ATE_unsigned),
        );
        u.get_mut(scalar)
            .set(gimli::DW_AT_byte_size, WriteAttr::Data1(2));
        let outer = u.add(root, gimli::DW_TAG_structure_type);
        let union = u.add(root, gimli::DW_TAG_union_type);
        let inner = u.add(root, gimli::DW_TAG_structure_type);
        for (id, size) in [(outer, 24), (union, 8), (inner, 8)] {
            u.get_mut(id)
                .set(gimli::DW_AT_byte_size, WriteAttr::Data1(size));
        }
        let mut member = |parent, ty, name: &str, offset| {
            let id = u.add(parent, gimli::DW_TAG_member);
            let node = u.get_mut(id);
            if !name.is_empty() {
                node.set(
                    gimli::DW_AT_name,
                    WriteAttr::String(name.as_bytes().to_vec()),
                );
            }
            node.set(gimli::DW_AT_type, WriteAttr::UnitRef(ty));
            if parent != union {
                node.set(gimli::DW_AT_data_member_location, WriteAttr::Udata(offset));
            }
            id
        };
        member(outer, union, "", 4);
        member(outer, inner, "named", 12);
        member(union, scalar, "raw", 0);
        member(union, inner, "", 0);
        member(inner, scalar, "lo", 0);
        member(inner, scalar, "hi", 2);
        member(inner, scalar, "past_inner", 7);
        member(inner, scalar, "duplicate", 4);
        member(outer, scalar, "duplicate", 20);
        member(outer, scalar, "past_end", 23);
        member(inner, outer, "", 0); // malformed recursive aggregate
        let flags = member(inner, scalar, "flags", 6);
        u.get_mut(flags)
            .set(gimli::DW_AT_data_bit_offset, WriteAttr::Udata(49));
        u.get_mut(flags)
            .set(gimli::DW_AT_bit_size, WriteAttr::Udata(3));
        let var = u.add(root, gimli::DW_TAG_variable);
        u.get_mut(var)
            .set(gimli::DW_AT_name, WriteAttr::String(b"state".to_vec()));
        u.get_mut(var)
            .set(gimli::DW_AT_type, WriteAttr::UnitRef(outer));
        u.get_mut(var)
            .set(gimli::DW_AT_location, addr_expr(0x20000000));
        let model = build_model_from_unit(dwarf);
        let lookup = |path| model.trace_exact(&SymbolPath::parse(path).unwrap());
        for (path, offset) in [
            ("state.lo", 4),
            ("state.raw", 4),
            ("state.hi", 6),
            ("state.named.hi", 14),
        ] {
            let hits = lookup(path);
            assert_eq!(hits.len(), 1, "{path}");
            assert_eq!(hits[0].address, 0x20000000 + offset);
        }
        assert_eq!(lookup("state.duplicate").len(), 2);
        assert!(lookup("state.past_end").is_empty());
        assert!(lookup("state.past_inner").is_empty());
        let flags = &lookup("state.flags")[0];
        assert!(matches!(
            model.node(flags.node_id).unwrap().kind,
            NodeKind::Bitfield {
                bit_offset: 81,
                bit_size: 3
            }
        ));
    }
}

#[test]
fn clang_static_definition_keeps_its_declaring_class_inside_a_namespace() {
    for version in [4, 5] {
        let mut dwarf = DwarfUnit::new(Encoding {
            version,
            ..default_encoding()
        });
        let u = &mut dwarf.unit;
        let root = u.root();
        u.get_mut(root)
            .set(gimli::DW_AT_name, WriteAttr::String(b"scope.cpp".to_vec()));
        let int = u.add(root, gimli::DW_TAG_base_type);
        u.get_mut(int)
            .set(gimli::DW_AT_name, WriteAttr::String(b"int".to_vec()));
        u.get_mut(int).set(
            gimli::DW_AT_encoding,
            WriteAttr::Encoding(gimli::DW_ATE_signed),
        );
        u.get_mut(int)
            .set(gimli::DW_AT_byte_size, WriteAttr::Data1(4));
        let ns = u.add(root, gimli::DW_TAG_namespace);
        u.get_mut(ns)
            .set(gimli::DW_AT_name, WriteAttr::String(b"demo".to_vec()));
        for (name, addr) in [("A", 0x2000_0040), ("B", 0x2000_0044)] {
            let class = u.add(ns, gimli::DW_TAG_class_type);
            u.get_mut(class).set(
                gimli::DW_AT_name,
                WriteAttr::String(name.as_bytes().to_vec()),
            );
            let decl = u.add(class, gimli::DW_TAG_member);
            u.get_mut(decl)
                .set(gimli::DW_AT_name, WriteAttr::String(b"count".to_vec()));
            u.get_mut(decl)
                .set(gimli::DW_AT_type, WriteAttr::UnitRef(int));
            u.get_mut(decl)
                .set(gimli::DW_AT_declaration, WriteAttr::Flag(true));
            let def = u.add(ns, gimli::DW_TAG_variable);
            u.get_mut(def)
                .set(gimli::DW_AT_specification, WriteAttr::UnitRef(decl));
            u.get_mut(def).set(gimli::DW_AT_location, addr_expr(addr));
        }
        let model = build_model_from_unit(dwarf);
        for (name, addr) in [("A", 0x2000_0040), ("B", 0x2000_0044)] {
            let path = SymbolPath::parse(&format!("demo::{name}::count")).unwrap();
            let found = model.trace_exact(&path);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].address, addr);
        }
        assert!(
            model
                .trace_exact(&SymbolPath::parse("demo::count").unwrap())
                .is_empty()
        );
    }
}

#[test]
fn decodes_arm_gcc_signed_long_and_template_struct_by_encoding_not_name() {
    let mut unit = DwarfUnit::new(default_encoding());
    let root = unit.unit.root();
    unit.unit
        .get_mut(root)
        .set(gimli::DW_AT_name, WriteAttr::String(b"main.cpp".to_vec()));

    // ARM GCC int32_t -> typedef -> base_type "long int" (DW_ATE_signed, 4)
    let long_int = unit.unit.add(root, gimli::DW_TAG_base_type);
    unit.unit
        .get_mut(long_int)
        .set(gimli::DW_AT_name, WriteAttr::String(b"long int".to_vec()));
    unit.unit
        .get_mut(long_int)
        .set(gimli::DW_AT_byte_size, WriteAttr::Data1(4));
    unit.unit.get_mut(long_int).set(
        gimli::DW_AT_encoding,
        WriteAttr::Encoding(gimli::DW_ATE_signed),
    );

    let int32_td = unit.unit.add(root, gimli::DW_TAG_typedef);
    unit.unit
        .get_mut(int32_td)
        .set(gimli::DW_AT_name, WriteAttr::String(b"int32_t".to_vec()));
    unit.unit
        .get_mut(int32_td)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(long_int));

    let outer_td = unit.unit.add(root, gimli::DW_TAG_typedef);
    unit.unit
        .get_mut(outer_td)
        .set(gimli::DW_AT_name, WriteAttr::String(b"my_i32_t".to_vec()));
    unit.unit
        .get_mut(outer_td)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(int32_td));

    // ARM GCC int64_t -> "long long int" (DW_ATE_signed, 8)
    let long_long = unit.unit.add(root, gimli::DW_TAG_base_type);
    unit.unit.get_mut(long_long).set(
        gimli::DW_AT_name,
        WriteAttr::String(b"long long int".to_vec()),
    );
    unit.unit
        .get_mut(long_long)
        .set(gimli::DW_AT_byte_size, WriteAttr::Data1(8));
    unit.unit.get_mut(long_long).set(
        gimli::DW_AT_encoding,
        WriteAttr::Encoding(gimli::DW_ATE_signed),
    );

    // Template struct containing '*' in name: Span<int *>
    let span_struct = unit.unit.add(root, gimli::DW_TAG_structure_type);
    unit.unit.get_mut(span_struct).set(
        gimli::DW_AT_name,
        WriteAttr::String(b"Span<int *>".to_vec()),
    );
    unit.unit
        .get_mut(span_struct)
        .set(gimli::DW_AT_byte_size, WriteAttr::Data1(8));
    let span_len = unit.unit.add(span_struct, gimli::DW_TAG_member);
    unit.unit
        .get_mut(span_len)
        .set(gimli::DW_AT_name, WriteAttr::String(b"len".to_vec()));
    unit.unit
        .get_mut(span_len)
        .set(gimli::DW_AT_data_member_location, WriteAttr::Data1(4));
    unit.unit
        .get_mut(span_len)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(long_int));

    // Global variables
    let v_i32 = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(v_i32)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_i32".to_vec()));
    unit.unit
        .get_mut(v_i32)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(outer_td));
    unit.unit
        .get_mut(v_i32)
        .set(gimli::DW_AT_location, addr_expr(0x2000_0000));

    let v_i64 = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(v_i64)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_i64".to_vec()));
    unit.unit
        .get_mut(v_i64)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(long_long));
    unit.unit
        .get_mut(v_i64)
        .set(gimli::DW_AT_location, addr_expr(0x2000_0008));

    let v_span = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(v_span)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_span".to_vec()));
    unit.unit
        .get_mut(v_span)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(span_struct));
    unit.unit
        .get_mut(v_span)
        .set(gimli::DW_AT_location, addr_expr(0x2000_0010));

    let model = build_model_from_unit(unit);

    // Outermost typedef name wins and encoding resolves to I32 (not U32).
    let t_i32 = model.trace_exact(&SymbolPath::parse("g_i32").unwrap());
    assert_eq!(t_i32.len(), 1);
    assert_eq!(t_i32[0].scalar_type, ScalarType::I32);
    assert_eq!(model.node(t_i32[0].node_id).unwrap().type_name, "my_i32_t");

    let t_i64 = model.trace_exact(&SymbolPath::parse("g_i64").unwrap());
    assert_eq!(t_i64.len(), 1);
    assert_eq!(t_i64[0].scalar_type, ScalarType::I64);

    // Span<int *> is recognized as a Struct composite, NOT a Pointer!
    let t_span = model.trace_exact(&SymbolPath::parse("g_span").unwrap());
    assert_eq!(t_span.len(), 1);
    assert!(matches!(
        model.node(t_span[0].node_id).unwrap().kind,
        NodeKind::Composite {
            kind: CompositeKind::Struct
        }
    ));
    let t_len = model.trace_exact(&SymbolPath::parse("g_span.len").unwrap());
    assert_eq!(t_len.len(), 1);
    assert_eq!(t_len[0].address, 0x2000_0014);
    assert_eq!(t_len[0].scalar_type, ScalarType::I32);
}

#[test]
fn handles_empty_namespace_multidim_arrays_flexible_arrays_bitfields_and_references() {
    let mut unit = DwarfUnit::new(default_encoding());
    let root = unit.unit.root();
    unit.unit
        .get_mut(root)
        .set(gimli::DW_AT_name, WriteAttr::String(b"edge.cpp".to_vec()));

    let u32_ty = unit.unit.add(root, gimli::DW_TAG_base_type);
    unit.unit
        .get_mut(u32_ty)
        .set(gimli::DW_AT_name, WriteAttr::String(b"uint32_t".to_vec()));
    unit.unit
        .get_mut(u32_ty)
        .set(gimli::DW_AT_byte_size, WriteAttr::Data1(4));
    unit.unit.get_mut(u32_ty).set(
        gimli::DW_AT_encoding,
        WriteAttr::Encoding(gimli::DW_ATE_unsigned),
    );

    // Empty namespace followed by sibling global variable (must NOT leak namespace!).
    let empty_ns = unit.unit.add(root, gimli::DW_TAG_namespace);
    unit.unit
        .get_mut(empty_ns)
        .set(gimli::DW_AT_name, WriteAttr::String(b"EmptyNs".to_vec()));

    let sibling_var = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(sibling_var)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_after".to_vec()));
    unit.unit
        .get_mut(sibling_var)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(u32_ty));
    // Also test DW_OP_addr + DW_OP_plus_uconst
    let mut offset_expr = WriteExpr::new();
    offset_expr.op_addr(Address::Constant(0x2000_1000));
    offset_expr.op_plus_uconst(8);
    unit.unit
        .get_mut(sibling_var)
        .set(gimli::DW_AT_location, WriteAttr::Exprloc(offset_expr));

    // Multi-dimensional array: uint32_t mat[3][4]
    let mat_ty = unit.unit.add(root, gimli::DW_TAG_array_type);
    unit.unit
        .get_mut(mat_ty)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(u32_ty));
    let sub0 = unit.unit.add(mat_ty, gimli::DW_TAG_subrange_type);
    unit.unit
        .get_mut(sub0)
        .set(gimli::DW_AT_upper_bound, WriteAttr::Data1(2)); // count = 3
    let sub1 = unit.unit.add(mat_ty, gimli::DW_TAG_subrange_type);
    unit.unit
        .get_mut(sub1)
        .set(gimli::DW_AT_upper_bound, WriteAttr::Data1(3)); // count = 4

    let mat_var = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(mat_var)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_mat".to_vec()));
    unit.unit
        .get_mut(mat_var)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(mat_ty));
    unit.unit
        .get_mut(mat_var)
        .set(gimli::DW_AT_location, addr_expr(0x2000_2000));

    // Flexible array: uint32_t flex[]
    let flex_ty = unit.unit.add(root, gimli::DW_TAG_array_type);
    unit.unit
        .get_mut(flex_ty)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(u32_ty));
    let _flex_sub = unit.unit.add(flex_ty, gimli::DW_TAG_subrange_type);

    // Struct with static member (must be skipped), bitfield, and flexible array
    let rec_ty = unit.unit.add(root, gimli::DW_TAG_structure_type);
    unit.unit
        .get_mut(rec_ty)
        .set(gimli::DW_AT_name, WriteAttr::String(b"Rec".to_vec()));
    unit.unit
        .get_mut(rec_ty)
        .set(gimli::DW_AT_byte_size, WriteAttr::Data1(8));

    let static_decl = unit.unit.add(rec_ty, gimli::DW_TAG_member);
    unit.unit
        .get_mut(static_decl)
        .set(gimli::DW_AT_name, WriteAttr::String(b"s_count".to_vec()));
    unit.unit
        .get_mut(static_decl)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(u32_ty));
    unit.unit
        .get_mut(static_decl)
        .set(gimli::DW_AT_declaration, WriteAttr::Flag(true));

    let bitfield = unit.unit.add(rec_ty, gimli::DW_TAG_member);
    unit.unit
        .get_mut(bitfield)
        .set(gimli::DW_AT_name, WriteAttr::String(b"flags".to_vec()));
    unit.unit
        .get_mut(bitfield)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(u32_ty));
    unit.unit
        .get_mut(bitfield)
        .set(gimli::DW_AT_data_bit_offset, WriteAttr::Data1(3));
    unit.unit
        .get_mut(bitfield)
        .set(gimli::DW_AT_bit_size, WriteAttr::Data1(5));

    let flex_field = unit.unit.add(rec_ty, gimli::DW_TAG_member);
    unit.unit
        .get_mut(flex_field)
        .set(gimli::DW_AT_name, WriteAttr::String(b"data".to_vec()));
    unit.unit
        .get_mut(flex_field)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(flex_ty));
    unit.unit
        .get_mut(flex_field)
        .set(gimli::DW_AT_data_member_location, WriteAttr::Data1(4));

    // Out-of-line static member definition via DW_AT_specification
    let static_def = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(static_def)
        .set(gimli::DW_AT_specification, WriteAttr::UnitRef(static_decl));
    unit.unit
        .get_mut(static_def)
        .set(gimli::DW_AT_location, addr_expr(0x2000_3000));

    let rec_var = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(rec_var)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_rec".to_vec()));
    unit.unit
        .get_mut(rec_var)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(rec_ty));
    unit.unit
        .get_mut(rec_var)
        .set(gimli::DW_AT_location, addr_expr(0x2000_4000));

    // Reference to struct: Rec & (must be Pointer, NOT Composite!)
    let ref_ty = unit.unit.add(root, gimli::DW_TAG_reference_type);
    unit.unit
        .get_mut(ref_ty)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(rec_ty));
    let ref_var = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(ref_var)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_ref".to_vec()));
    unit.unit
        .get_mut(ref_var)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(ref_ty));
    unit.unit
        .get_mut(ref_var)
        .set(gimli::DW_AT_location, addr_expr(0x2000_5000));

    let model = build_model_from_unit(unit);

    // Sibling after empty namespace is NOT prefixed with EmptyNs::
    let after = model.trace_exact(&SymbolPath::parse("g_after").unwrap());
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].address, 0x2000_1008);

    // Multi-dimensional array keeps outer-to-inner dimension order.
    let mat = model.trace_exact(&SymbolPath::parse("g_mat").unwrap());
    assert_eq!(mat.len(), 1);
    assert_eq!(
        model.node(mat[0].node_id).unwrap().type_name,
        "uint32_t[3][4]"
    );
    let mat_elem = model.trace_exact(&SymbolPath::parse("g_mat[2][1]").unwrap());
    assert_eq!(mat_elem.len(), 1);
    // 0x2000_2000 + (2 * 4 + 1) * 4 = 0x2000_2024
    assert_eq!(mat_elem[0].address, 0x2000_2024);

    // Out-of-line static member resolved under `Rec::s_count` and skipped from `g_rec` fields.
    let static_sym = model.trace_exact(&SymbolPath::parse("Rec::s_count").unwrap());
    assert_eq!(static_sym.len(), 1);
    assert_eq!(static_sym[0].address, 0x2000_3000);
    assert!(
        model
            .trace_exact(&SymbolPath::parse("g_rec.s_count").unwrap())
            .is_empty()
    );

    // Bitfield is typed as NodeKind::Bitfield (not a plain U32).
    let flags = model.trace_exact(&SymbolPath::parse("g_rec.flags").unwrap());
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].scalar_type, ScalarType::Other);
    assert!(matches!(
        model.node(flags[0].node_id).unwrap().kind,
        NodeKind::Bitfield {
            bit_offset: 3,
            bit_size: 5
        }
    ));

    // Flexible array stays NodeKind::Other instead of collapsing to U32.
    let flex = model.trace_exact(&SymbolPath::parse("g_rec.data").unwrap());
    assert_eq!(flex.len(), 1);
    assert_eq!(flex[0].scalar_type, ScalarType::Other);
    assert_eq!(model.node(flex[0].node_id).unwrap().kind, NodeKind::Other);

    // Reference to struct is Pointer (U32 on 32-bit target), with no struct children.
    let ref_hit = model.trace_exact(&SymbolPath::parse("g_ref").unwrap());
    assert_eq!(ref_hit.len(), 1);
    assert_eq!(ref_hit[0].scalar_type, ScalarType::U32);
    let ref_node = model.node(ref_hit[0].node_id).unwrap();
    assert!(matches!(ref_node.kind, NodeKind::Pointer { .. }));
    assert!(ref_node.children.is_empty());
}

#[test]
fn survives_cyclic_inheritance_and_struct_array_cycles() {
    let mut unit = DwarfUnit::new(default_encoding());
    let root = unit.unit.root();
    unit.unit
        .get_mut(root)
        .set(gimli::DW_AT_name, WriteAttr::String(b"cycle.cpp".to_vec()));

    // Cyclic struct -> array -> struct
    let node_ty = unit.unit.add(root, gimli::DW_TAG_structure_type);
    unit.unit
        .get_mut(node_ty)
        .set(gimli::DW_AT_name, WriteAttr::String(b"CycleNode".to_vec()));
    unit.unit
        .get_mut(node_ty)
        .set(gimli::DW_AT_byte_size, WriteAttr::Data1(8));

    let arr_ty = unit.unit.add(root, gimli::DW_TAG_array_type);
    unit.unit
        .get_mut(arr_ty)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(node_ty));
    let sub = unit.unit.add(arr_ty, gimli::DW_TAG_subrange_type);
    unit.unit
        .get_mut(sub)
        .set(gimli::DW_AT_upper_bound, WriteAttr::Data1(1));

    let self_arr = unit.unit.add(node_ty, gimli::DW_TAG_member);
    unit.unit
        .get_mut(self_arr)
        .set(gimli::DW_AT_name, WriteAttr::String(b"items".to_vec()));
    unit.unit
        .get_mut(self_arr)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(arr_ty));
    unit.unit
        .get_mut(self_arr)
        .set(gimli::DW_AT_data_member_location, WriteAttr::Data1(0));

    // Self-inheritance cycle
    let inh = unit.unit.add(node_ty, gimli::DW_TAG_inheritance);
    unit.unit
        .get_mut(inh)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(node_ty));
    unit.unit
        .get_mut(inh)
        .set(gimli::DW_AT_data_member_location, WriteAttr::Data1(0));

    let var = unit.unit.add(root, gimli::DW_TAG_variable);
    unit.unit
        .get_mut(var)
        .set(gimli::DW_AT_name, WriteAttr::String(b"g_cycle".to_vec()));
    unit.unit
        .get_mut(var)
        .set(gimli::DW_AT_type, WriteAttr::UnitRef(node_ty));
    unit.unit
        .get_mut(var)
        .set(gimli::DW_AT_location, addr_expr(0x2000_6000));

    let model = build_model_from_unit(unit);
    let hits = model.trace_exact(&SymbolPath::parse("g_cycle").unwrap());
    assert_eq!(hits.len(), 1);
}

#[test]
fn join_dwarf_path_preserves_posix_and_windows_comp_dirs() {
    assert_eq!(
        join_dwarf_path(Some("/workspace/fw"), Some("Core/Src"), "main.c"),
        "/workspace/fw/Core/Src/main.c"
    );
    assert_eq!(
        join_dwarf_path(Some("/workspace/fw"), None, "/abs/other.c"),
        "/abs/other.c"
    );
    assert_eq!(
        join_dwarf_path(Some(r"C:\proj\build"), Some(r"..\Core\Src"), "main.c"),
        r"C:\proj\Core\Src\main.c"
    );
}

#[test]
#[ignore = "parses the complete host test binary and is intentionally slow"]
fn discovers_project_sources_from_the_test_elf() {
    if !cfg!(debug_assertions) {
        return;
    }
    let executable = std::env::current_exe().unwrap();
    let index = super::load_source_index(executable.to_string_lossy().as_ref()).unwrap();
    let sources = index.files;
    assert!(
        sources
            .iter()
            .any(|path| path.ends_with("src/dwarf/extract/mod.rs")),
        "source list did not contain extract/mod.rs: {sources:?}"
    );
    assert!(
        index
            .executable_lines
            .iter()
            .any(|row| row.path.ends_with("src/dwarf/extract/mod.rs") && row.address != 0),
        "source line index did not contain executable extract/mod.rs rows"
    );
}

#[test]
#[ignore = "requires local MEMRW3_HARDWARE_CONFIG pointing to a real STM32 firmware ELF"]
fn parses_real_stm32_firmware_elf_types_accurately() {
    let config_path = std::env::var("MEMRW3_HARDWARE_CONFIG")
        .expect("set MEMRW3_HARDWARE_CONFIG to test real firmware ELF");
    let raw = std::fs::read_to_string(&config_path).expect("read hardware config");
    let json: serde_json::Value = serde_json::from_str(&raw).expect("parse hardware config");
    let elf_path = json["elf_path"]
        .as_str()
        .expect("elf_path in hardware config");

    let started = std::time::Instant::now();
    let model = super::load_elf_model(elf_path).expect("load real STM32 ELF model");
    let elapsed = started.elapsed();

    let a = model.trace_exact(&SymbolPath::parse("s_abc.a").unwrap());
    assert_eq!(a.len(), 1, "expected unique s_abc.a in {elf_path}");
    assert_eq!(a[0].scalar_type, ScalarType::I32);

    let b = model.trace_exact(&SymbolPath::parse("s_abc.b").unwrap());
    assert_eq!(b.len(), 1, "expected unique s_abc.b in {elf_path}");
    assert_eq!(b[0].scalar_type, ScalarType::Float);

    let c = model.trace_exact(&SymbolPath::parse("s_abc.c[0]").unwrap());
    assert_eq!(c.len(), 1, "expected unique s_abc.c[0] in {elf_path}");
    assert_eq!(c[0].size, 1);
    assert!(matches!(c[0].scalar_type, ScalarType::U8 | ScalarType::I8));

    eprintln!(
        "Parsed {} ({} CUs, {} nodes) in {:?}: s_abc.a={:?} @ 0x{:08X}, s_abc.b={:?} @ 0x{:08X}, s_abc.c[0]={:?} @ 0x{:08X}",
        elf_path,
        model.cus.len(),
        model.node_count(),
        elapsed,
        a[0].scalar_type,
        a[0].address,
        b[0].scalar_type,
        b[0].address,
        c[0].scalar_type,
        c[0].address
    );
}
