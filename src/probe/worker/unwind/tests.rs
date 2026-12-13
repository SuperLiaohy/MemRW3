//! Exercise the real gimli reader, CFI walk and lazy locals, without a probe,
//! a cross-compiler, or a checked-in firmware image.
use super::*;
use crate::probe::worker::variables::flatten_variables;
use object::{Architecture, BinaryFormat, Endianness, SectionKind, write};
use probe_rs::CoreDump;

mod locals;
mod tail_calls;

const TOP: u32 = 0x2002_0000;
const MAIN: u32 = 0xf68;
const HAL: u32 = 0xf38;
const TICK: u32 = 0xf28;
const BANK: Range<u64> = 0x2000_0000..0x2002_0000;

fn dump(pc: u32, sp: u32, lr: u32) -> CoreDump {
    let registers = [(15, pc), (13, sp), (14, lr), (16, 0x0100_0000)]
        .into_iter()
        .map(|(id, v)| (RegisterId(id), RegisterValue::U32(v)))
        .collect();
    CoreDump {
        registers,
        data: vec![],
        instruction_set: InstructionSet::Thumb2,
        supports_native_64bit_access: false,
        core_type: CoreType::Armv7em,
        fpu_support: false,
        floating_point_register_count: None,
    }
}

fn words(dump: &mut CoreDump, start: u32, values: &[u32]) {
    let bytes: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let start = u64::from(start);
    dump.data.push((start..start + bytes.len() as u64, bytes));
}

fn trace(
    debug: &DebugInfo,
    code: &ProgramCode,
    dump: &mut CoreDump,
    banks: &[Range<u64>],
) -> StackTrace {
    let regs = DebugRegisters::from_coredump(dump);
    Context {
        core_type: dump.core_type,
        isa: Some(dump.instruction_set),
        code: Some(code),
        banks,
    }
    .walk(dump, regs, debug)
}

fn locals(debug: &DebugInfo, stack: &mut StackTrace, memory: &mut CoreDump) -> Vec<VariableView> {
    let frame = &mut stack.frames[0];
    let cache = frame.local_variables.as_mut().expect("function scope");
    cache.recurse_deferred_variables(
        debug,
        memory,
        2,
        StackFrameInfo {
            registers: &frame.registers,
            frame_base: frame.frame_base,
            canonical_frame_address: frame.canonical_frame_address,
        },
    );
    flatten_variables(cache, 0, &HashMap::new())
}

#[test]
fn optimized_main_stops_before_stale_hal_link_and_reads_volatile_local_in_both_formats() {
    for version in [4, 5] {
        let (debug, code) = fixture(version);
        let mut memory = dump(0xfc2, TOP - 8, 0xf5d);
        // There is deliberately no RAM at TOP, nor any saved R4 to read.
        words(&mut memory, TOP - 8, &[18, 42]);
        let mut stack = trace(&debug, &code, &mut memory, &[BANK]);
        assert_eq!(stack.depth(), Ok(1));
        assert_eq!(stack.frames[0].function_name, "main");
        assert_eq!(stack.step_out_target, None);
        let vars = locals(&debug, &mut stack, &mut memory);
        let xgy = vars.iter().find(|v| v.name == "xgy").unwrap();
        assert!(xgy.type_name.contains("int"), "{}", xgy.type_name);
        assert_eq!(xgy.value, "42");
        if version == 5 {
            assert!(vars.iter().any(|v| v.name == "inner" && v.value == "18"));
        }
    }
}

#[test]
fn indexed_scope_ends_exclusively_and_location_does_not_leak() {
    let (debug, code) = fixture(5);
    let mut memory = dump(0xfc4, TOP - 8, 0xf5d);
    words(&mut memory, TOP - 8, &[18, 42]);
    let mut stack = trace(&debug, &code, &mut memory, &[BANK]);
    let vars = locals(&debug, &mut stack, &mut memory);
    assert!(vars.iter().all(|v| v.name != "inner"));
    assert!(vars.iter().any(|v| v.name == "xgy" && v.value == "42"));
}

#[test]
fn live_leaf_link_and_spilled_lr_work_but_outer_main_cannot_reuse_lr() {
    let (debug, code) = fixture(5);
    let mut memory = dump(TICK + 4, TOP - 24, 0xf5d);
    memory
        .registers
        .insert(RegisterId(7), RegisterValue::U32(TOP - 16));
    words(&mut memory, TOP - 24, &[1, 2, 3, 0xfaf, 0, 2]);
    // Simulate a board with no known stack top. Reusing the already
    // unwound LR here used to generate a long chain of identical main PCs.
    let stack = trace(&debug, &code, &mut memory, &[]);
    assert_eq!(stack.depth(), Ok(3));
    assert_eq!(stack.frames[2].function_name, "main");
    assert_eq!(stack.step_out_target, Some(0xf5c));
    assert_eq!(stack.frames[1].pc, RegisterValue::U32(0xf5a));
    assert_eq!(
        stack.frames[1]
            .registers
            .get_register_value_by_role(&RegisterRole::FramePointer)
            .unwrap(),
        u64::from(TOP - 16)
    );
    assert_eq!(stack.frames[2].pc, RegisterValue::U32(0xfac));
}

#[test]
fn invalid_saved_register_offset_is_rejected_before_a_read_at_top() {
    let (debug, code) = fixture(5);
    let mut memory = dump(0xf1a, TOP - 8, 0xf5d);
    let stack = trace(&debug, &code, &mut memory, &[BANK]);
    assert!(stack.depth().unwrap_err().contains("offset=0"));
    assert_eq!(stack.frames.len(), 1);
    assert_eq!(stack.step_out_target, None);
}

#[test]
fn recursion_with_saved_links_may_revisit_the_same_pc() {
    let (debug, code) = fixture(4);
    let mut memory = dump(HAL + 4, TOP - 56, 0xf5d);
    words(
        &mut memory,
        TOP - 56,
        &[0, 0, 0, 0xf5d, 0, 0, 0, 0xf5d, 0, 0, 0, 0xfaf],
    );
    let stack = trace(&debug, &code, &mut memory, &[BANK]);
    assert_eq!(stack.depth(), Ok(4));
    assert_eq!(stack.frames[1].pc, stack.frames[2].pc);
    assert_eq!(stack.frames[3].function_name, "main");
}

#[test]
fn invalid_cfa_and_read_errors_preserve_current_frame_but_block_stepping() {
    let (debug, code) = fixture(5);
    for (sp, expected) in [(TOP - 8, "CFA"), (TOP - 32, "R4")] {
        let mut memory = dump(HAL + 4, sp, 0xf5d);
        let stack = trace(&debug, &code, &mut memory, &[BANK]);
        assert_eq!(stack.frames.len(), 1);
        assert!(stack.depth().unwrap_err().contains(expected));
        assert_eq!(stack.step_out_target, None);
        assert!(!stack.frames[0].function_name.contains("ERROR"));
    }
}

#[test]
fn elf_stack_top_within_a_larger_bank_and_invalid_live_link() {
    let (debug, mut code) = fixture(4);
    let mut memory = dump(0xfc2, TOP - 8, 0xf5d);
    code.stack_top = Some(TOP.into());
    let bank = 0x2000_0000..0x2004_0000;
    let stack = trace(&debug, &code, &mut memory, std::slice::from_ref(&bank));
    assert_eq!(stack.depth(), Ok(1));
    code.stack_top = None;
    // BL at 0xf58 calls HAL_GetTick, not the currently executing main.
    let stack = trace(&debug, &code, &mut memory, &[]);
    assert!(stack.depth().is_err());
    assert_eq!(stack.frames.len(), 1);
    assert_eq!(stack.step_out_target, None);
}

#[test]
fn a_process_stack_is_not_clipped_to_the_main_stack_symbol() {
    let (_, mut code) = fixture(5);
    code.stack_top = Some(u64::from(TOP - 8));
    let memory = dump(TICK, TOP - 16, 0xf5d);
    let mut registers = DebugRegisters::from_coredump(&memory);
    registers
        .get_register_mut_by_role(&RegisterRole::ProcessStackPointer)
        .unwrap()
        .value = Some(RegisterValue::U32(TOP - 16));
    let context = Context {
        core_type: memory.core_type,
        isa: Some(memory.instruction_set),
        code: Some(&code),
        banks: &[BANK],
    };
    assert_eq!(
        context
            .stack_range(&registers, u64::from(TOP - 16))
            .unwrap(),
        Some(BANK)
    );
    assert!(context.stack_range(&registers, u64::from(TOP + 4)).is_err());
}

#[test]
fn exception_switches_to_psp_without_using_a_call_site_as_a_step_out_target() {
    let (debug, code) = fixture(5);
    let mut memory = dump(TICK, TOP, 0xffff_fffd);
    memory
        .registers
        .insert(RegisterId(16), RegisterValue::U32(0x0100_000f));
    memory
        .registers
        .insert(RegisterId(18), RegisterValue::U32(TOP - 40));
    words(
        &mut memory,
        TOP - 40,
        &[0, 0, 0, 0, 0, 0xf5d, 0xfc4, 0x0100_0000],
    );
    let stack = trace(&debug, &code, &mut memory, &[BANK]);
    assert_eq!(stack.depth(), Ok(3));
    assert_eq!(stack.frames[2].function_name, "main");
    assert_eq!(stack.step_out_target, None);
}

#[test]
fn an_identical_physical_frame_terminates_with_a_diagnostic() {
    let (debug, code) = fixture(5);
    let mut memory = dump(0xf12, TOP - 8, 0xf15);
    let stack = trace(&debug, &code, &mut memory, &[BANK]);
    assert_eq!(stack.frames.len(), 1);
    assert!(stack.depth().unwrap_err().contains("重复"));
    assert_eq!(stack.step_out_target, None);
}

/// Compile a separate DWARF 5 sample entirely through stdin and stdout.
#[test]
#[ignore = "set MEMRW3_TEST_CLANG to the ST Arm Clang driver"]
fn clang_dwarf5_source_and_volatile_local() {
    use object::ObjectSymbol;
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new(std::env::var_os("MEMRW3_TEST_CLANG").unwrap())
        .args([
            "-mcpu=cortex-m7",
            "-mfpu=fpv5-d16",
            "-mfloat-abi=hard",
            "-Og",
            "-g3",
            "-gdwarf-5",
            "-std=gnu11",
            "-nostdlib",
            "-Wl,-Ttext=0x08000000",
            "-Wl,-e,main",
            "-o",
            "-",
            "-x",
            "c",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            br#"int main(void) {
        volatile int xgy = 2;
        for (;;) {
            __asm__ volatile(".globl sample_pc\nsample_pc:\nnop");
            ++xgy;
        }
    }"#,
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = output.stdout.as_slice();
    let object = object::File::parse(bytes).unwrap();
    let pc = object.symbol_by_name("sample_pc").unwrap().address();
    assert!(object.section_by_name(".debug_str_offsets").is_some());
    let debug = DebugInfo::from_raw(bytes).unwrap();
    let code = ProgramCode::from_bytes(bytes).unwrap();
    let mut memory = dump(pc as u32, TOP - 4, 0);
    words(&mut memory, TOP - 4, &[42]);
    let mut stack = trace(&debug, &code, &mut memory, &[BANK]);
    assert_eq!(stack.depth(), Ok(1));
    assert_eq!(stack.frames[0].function_name, "main");
    assert_eq!(debug.get_source_location(pc).unwrap().line, Some(4));
    let vars = locals(&debug, &mut stack, &mut memory);
    assert!(
        vars.iter()
            .any(|v| v.name == "xgy" && v.type_name.contains("int") && v.value == "42")
    );
}

/// Optional replay against the original H723 Clang -Og image. Never opens
/// a probe. Do not commit the image or bake a developer path into the test.
#[test]
#[ignore = "set MEMRW3_H723_ELF to the matching H723 test image"]
fn replay_h723_main_and_hal_with_existing_elf() {
    let path = std::env::var_os("MEMRW3_H723_ELF").unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let code = ProgramCode::from_bytes(&bytes).unwrap();
    assert_eq!(code.stack_top, Some(TOP.into()));
    for debug in [
        DebugInfo::from_file(&path).unwrap(),
        DebugInfo::from_raw(&bytes).unwrap(),
    ] {
        let mut memory = dump(0x0800_0fc2, TOP - 8, 0x0800_0f5d);
        words(&mut memory, TOP - 8, &[0, 42]);
        let mut stack = trace(&debug, &code, &mut memory, &[BANK]);
        assert_eq!(stack.depth(), Ok(1));
        assert_eq!(stack.frames[0].function_name, "main");
        assert_eq!(stack.step_out_target, None);
        assert!(
            locals(&debug, &mut stack, &mut memory)
                .iter()
                .any(|v| v.name == "xgy" && v.value == "42")
        );

        let mut memory = dump(0x0800_0f30, TOP - 24, 0x0800_0f5d);
        words(&mut memory, TOP - 24, &[0, 0, 0, 0x0800_0faf, 0, 42]);
        let stack = trace(&debug, &code, &mut memory, &[BANK]);
        assert_eq!(stack.depth(), Ok(3));
        let names: Vec<_> = stack
            .frames
            .iter()
            .map(|frame| frame.function_name.as_str())
            .collect();
        assert_eq!(names, ["HAL_GetTick", "HAL_Delay", "main"]);
        assert_eq!(stack.step_out_target, Some(0x0800_0f5c));
    }
}

// Build a relocatable ELF with the same Thumb code offsets as the H723
// example. gimli's writer normally chooses direct forms, so spell out the
// indexed DWARF 5 forms used by Clang here.
fn fixture(version: u8) -> (DebugInfo, ProgramCode) {
    let mut elf = write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
    let mut text = vec![0; 0x1000];
    text[0xf58..0xf5c].copy_from_slice(&[0xff, 0xf7, 0xe6, 0xff]); // BL HAL_GetTick
    let id = elf.add_section(vec![], b".text".to_vec(), SectionKind::Text);
    elf.append_section_data(id, &text, 2);
    for (name, pc, size) in [
        ("main", MAIN, 0x90),
        ("HAL_Delay", HAL, 44),
        ("HAL_GetTick", TICK, 12),
    ] {
        elf.add_symbol(write::Symbol {
            name: name.as_bytes().to_vec(),
            value: u64::from(pc | 1),
            size,
            kind: object::SymbolKind::Text,
            scope: object::SymbolScope::Linkage,
            weak: false,
            section: write::SymbolSection::Section(id),
            flags: object::SymbolFlags::None,
        });
    }
    let mut section = |name: &str, data: Vec<u8>| {
        let id = elf.add_section(vec![], name.as_bytes().to_vec(), SectionKind::Debug);
        elf.append_section_data(id, &data, 1);
    };
    let mut cfi = record(vec![
        255, 255, 255, 255, 4, 0, 4, 0, 1, 0x7c, 14, 0x0c, 13, 0, 0, 0,
    ]);
    for (pc, size, rules) in [
        (MAIN, 0x90u32, vec![0x0e, 8]),
        (HAL, 44, vec![0x0e, 16, 0x84, 4, 0x8e, 1]),
        (TICK, 12, vec![]),
        (0xf10, 8, vec![0x08, 14]), // explicit same_value LR, pathological cycle
        (0xf18, 8, vec![0x0e, 8, 0x84, 0, 0x8e, 1]), // R4 at CFA, outside stack
    ] {
        let mut fde = vec![0; 4];
        fde.extend(pc.to_le_bytes());
        fde.extend(size.to_le_bytes());
        fde.extend(rules);
        fde.resize(fde.len().next_multiple_of(4), 0);
        cfi.extend(record(fde));
    }
    section(".debug_frame", cfi);
    let indexed = version == 5;
    let name = if indexed { 0x25 } else { 0x0e }; // strx1 / strp
    let address = if indexed { 0x1b } else { 0x01 }; // addrx / addr
    let mut abbrev = vec![1, 0x11, 1, 0x13, 5, 0x11, 1, 0x12, 6];
    if indexed {
        // str_offsets_base, addr_base, rnglists_base, loclists_base
        abbrev.extend([0x72, 0x17, 0x73, 0x17, 0x74, 0x17, 0x8c, 1, 0x17]);
    }
    abbrev.extend([
        0, 0, 2, 0x24, 0, 3, name, 0x3e, 0x0b, 0x0b, 0x0b, 0, 0, // signed int
        3, 0x35, 0, 0x49, 0x13, 0, 0, // volatile
        4, 0x2e, 1, 3, name, 0x11, address, 0x12, 6, 0x40, 0x18, 0, 0, // main
        5, 0x34, 0, 3, name, 0x49, 0x13, 2, 0x18, 0, 0, // fbreg
        6, 0x0b, 1, 0x55, 0x23, 0, 0, // lexical block, rnglistx
        7, 0x34, 0, 3, name, 0x49, 0x13, 2, 0x22, 0, 0, // loclistx
        0,
    ]);
    section(".debug_abbrev", abbrev);
    section(".debug_str", b"int\0main\0xgy\0inner\0".to_vec());
    let mut info = if indexed {
        vec![5, 0, 1, 4, 0, 0, 0, 0]
    } else {
        vec![4, 0, 0, 0, 0, 0, 4]
    };
    info.extend([1, 0x1d, 0]); // DW_LANG_C11
    info.extend(MAIN.to_le_bytes());
    info.extend(0x90u32.to_le_bytes());
    if indexed {
        info.extend([8u32, 8, 12, 12].into_iter().flat_map(u32::to_le_bytes));
        section(
            ".debug_str_offsets",
            record(vec![
                5, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 9, 0, 0, 0, 13, 0, 0, 0,
            ]),
        );
        let mut addr = vec![5, 0, 4, 0];
        addr.extend(
            [MAIN, 0xfc2, TOP - 8]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        section(".debug_addr", record(addr));
        // Each list uses startx_length for [0xfc2,0xfc4). The local's
        // expression is DW_OP_addrx(2), pointing at the first stack word.
        section(
            ".debug_rnglists",
            record(vec![5, 0, 4, 0, 1, 0, 0, 0, 4, 0, 0, 0, 3, 1, 2, 0]),
        );
        section(
            ".debug_loclists",
            record(vec![
                5, 0, 4, 0, 1, 0, 0, 0, 4, 0, 0, 0, 3, 1, 2, 2, 0xa1, 2, 0,
            ]),
        );
    }
    let string = |index: u8, offset: u32| {
        if indexed {
            vec![index]
        } else {
            offset.to_le_bytes().to_vec()
        }
    };
    let int = (info.len() as u32 + 4).to_le_bytes();
    info.push(2);
    info.extend(string(0, 0));
    info.extend([5, 4]);
    let volatile = (info.len() as u32 + 4).to_le_bytes();
    info.push(3);
    info.extend(int);
    info.push(4);
    info.extend(string(1, 4));
    if indexed {
        info.push(0);
    } else {
        info.extend(MAIN.to_le_bytes());
    }
    info.extend(0x90u32.to_le_bytes());
    info.extend([1, 0x5d, 5]); // DW_OP_reg13, then variable
    info.extend(string(2, 9));
    info.extend(volatile);
    info.extend([2, 0x91, 4]); // DW_OP_fbreg +4
    if indexed {
        info.extend([6, 0, 7, 3]);
        info.extend(int);
        info.extend([0, 0]);
    }
    info.extend([0, 0]);
    section(".debug_info", record(info));
    let bytes = elf.write().unwrap();
    (
        DebugInfo::from_raw(&bytes).unwrap(),
        ProgramCode::from_bytes(&bytes).unwrap(),
    )
}

fn record(body: Vec<u8>) -> Vec<u8> {
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend(body);
    bytes
}
