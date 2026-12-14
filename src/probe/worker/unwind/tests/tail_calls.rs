use super::*;
use gimli::write::{Address, AttributeValue as Attr, DwarfUnit, EndianVec, Sections};

fn fixture_with_tail(
    version: u16,
    tail: bool,
    branch: u16,
    indirect: bool,
    via: &[(u32, u16)],
) -> (DebugInfo, ProgramCode) {
    let mut dwarf = DwarfUnit::new(gimli::Encoding {
        version,
        format: gimli::Format::Dwarf32,
        address_size: 4,
    });
    let u = &mut dwarf.unit;
    let root = u.root();
    let mut function = |start: u32, name: &str| {
        let id = u.add(root, gimli::DW_TAG_subprogram);
        let die = u.get_mut(id);
        die.set(
            gimli::DW_AT_low_pc,
            Attr::Address(Address::Constant(start.into())),
        );
        die.set(gimli::DW_AT_high_pc, Attr::Udata(12));
        die.set(gimli::DW_AT_name, Attr::String(name.as_bytes().to_vec()));
        id
    };
    let wrapper = function(TICK, "wrapper");
    let leaf = function(MAIN, "leaf");
    let mut functions = vec![(TICK, wrapper, branch)];
    for &(start, instruction) in via {
        functions.push((start, function(start, "hop"), instruction));
    }
    let (tag, flag, origin, pc, address) = if version == 5 {
        (
            gimli::DW_TAG_call_site,
            gimli::DW_AT_call_tail_call,
            gimli::DW_AT_call_origin,
            gimli::DW_AT_call_pc,
            0xf2a,
        )
    } else {
        (
            gimli::DW_TAG_GNU_call_site,
            gimli::DW_AT_GNU_tail_call,
            gimli::DW_AT_abstract_origin,
            gimli::DW_AT_low_pc,
            0xf2c,
        )
    };
    for (i, &(start, caller, _)) in functions.iter().enumerate() {
        let target = functions.get(i + 1).map_or(leaf, |(_, id, _)| *id);
        let site = u.add(caller, tag);
        u.get_mut(site).set(flag, Attr::Flag(tail));
        u.get_mut(site).set(origin, Attr::UnitRef(target));
        let location = address + u64::from(start - TICK);
        u.get_mut(site)
            .set(pc, Attr::Address(Address::Constant(location)));
    }

    let mut elf = write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
    let mut text = vec![0; 0x1000];
    text[0xf58..0xf5c].copy_from_slice(if indirect {
        &[0, 0xbf, 0x98, 0x47] // nop; blx r3
    } else {
        &[0xff, 0xf7, 0xe6, 0xff] // bl 0xf28
    });
    for (start, _, instruction) in functions {
        let pc = start as usize + 2;
        text[pc..pc + 2].copy_from_slice(&instruction.to_le_bytes());
    }
    let section = elf.add_section(vec![], b".text".to_vec(), SectionKind::Text);
    elf.append_section_data(section, &text, 2);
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
    let bytes = elf.write().unwrap();
    (
        DebugInfo::from_raw(&bytes).unwrap(),
        ProgramCode::from_bytes(&bytes).unwrap(),
    )
}

#[test]
fn live_lr_needs_both_a_tail_record_and_a_matching_unconditional_branch() {
    for version in [4, 5] {
        for (tail, branch, indirect, expected) in [
            (true, 0xe01d, false, true), // b 0xf68
            (false, 0xe01d, false, false),
            (true, 0xe01c, false, false), // wrong destination
            (true, 0xd01d, false, false), // beq
            (true, 0xe01d, true, false),  // blx r3
        ] {
            let (debug, code) = fixture_with_tail(version, tail, branch, indirect, &[]);
            assert_eq!(
                code.valid_thumb_link(&debug, u64::from(MAIN + 4), 0xf5a),
                expected,
                "DWARF {version} tail={tail} branch={branch:#x} indirect={indirect}"
            );
            assert!(!code.valid_thumb_link(&debug, u64::from(HAL), 0xf5a));
        }
    }
}

#[test]
fn tail_chains_require_every_branch_and_obey_the_hop_limit() {
    let branch =
        |from: u32, target: u32| 0xe000 | (((target as i32 - from as i32 - 6) / 2) as u16 & 0x07ff);
    for version in [4, 5] {
        for count in [2usize, 8, 9] {
            let mut via: Vec<_> = (1..count)
                .map(|i| {
                    let start = 0xf80 + (i as u32 - 1) * 16;
                    (
                        start,
                        branch(start, if i + 1 == count { MAIN } else { start + 16 }),
                    )
                })
                .collect();
            let check = |via: &[(u32, u16)], expected: bool| {
                let (debug, code) =
                    fixture_with_tail(version, true, branch(TICK, 0xf80), false, via);
                assert_eq!(
                    code.valid_thumb_link(&debug, u64::from(MAIN + 4), 0xf5a),
                    expected,
                    "version={version} hops={count}"
                );
            };
            check(&via, count <= 8);
            via.last_mut().unwrap().1 = 0xbf00; // No branch at the final call site.
            check(&via, false);
        }
    }
}

#[test]
#[ignore = "set MEMRW3_MATRIX_BUILD to the extended H723 test project's build directory"]
fn replay_clang_recursion_after_tail_elimination() {
    let root = std::path::PathBuf::from(std::env::var_os("MEMRW3_MATRIX_BUILD").unwrap());
    for version in [4, 5] {
        let bytes = std::fs::read(
            root.join(format!("starmclang-dwarf{version}"))
                .join("MemRW_TestProject.elf"),
        )
        .unwrap();
        let code = ProgramCode::from_bytes(&bytes).unwrap();
        let debug = DebugInfo::from_raw(&bytes).unwrap();
        // The depth-zero frame has already popped r7 and LR before B.W.
        let mut saved = vec![0; 72 / 4];
        for depth in 1..=8 {
            let lr = if depth == 8 { 0x08001843 } else { 0x08001877 };
            saved.extend([0, depth, 0, lr]);
        }
        saved.extend([0, 0x08000f8f, 0, 0]); // boot and main
        let sp = TOP - saved.len() as u32 * 4;
        let mut memory = dump(0x080019ae, sp, 0x08001877);
        words(&mut memory, sp, &saved);
        let stack = trace(&debug, &code, &mut memory, &[BANK]);
        assert_eq!(stack.depth(), Ok(11), "DWARF {version}");
        assert_eq!(stack.frames[0].function_name, "mcp_ext_c_leaf");
        assert!(
            stack.frames[1..=8]
                .iter()
                .all(|frame| frame.function_name == "mcp_ext_recurse")
        );
        assert_eq!(stack.frames[9].function_name, "mcp_ext_c_run_boot");
        assert_eq!(stack.frames[10].function_name, "main");
        assert_eq!(stack.step_out_target, Some(0x08001876));
    }
}
