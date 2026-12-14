# MemRW3 debug library patch

This directory contains the Rust library sources of [probe-rs-debug 0.31.0](https://github.com/probe-rs/probe-rs/tree/4f008cdf4829e6e2004eb1facb4e553f76ead6ed/probe-rs-debug) under the [MIT license](LICENSE-MIT). The source is from the crates.io archive with SHA-256 `efe768d701ddc1dd68db27ecdc469c92fad7cc2af656f3934495c31c3b73134c`. Upstream test modules, binary fixtures, dev-dependencies and packaging metadata are omitted. The application still uses the registry version of probe-rs for device access.

The [0.32.0 release](https://github.com/probe-rs/probe-rs/releases/tag/v0.32.0) still matches direct string offsets in the function, type and variable name readers. The [upstream development snapshot](https://github.com/probe-rs/probe-rs/tree/6b45aab6be9957281a9db149a96aa35a484bbf47/probe-rs-debug/src) resolves names and lists through the owning unit and limits live LR fallback to the innermost physical frame. This patch adapts those changes to the existing 0.31.0 probe API and gimli 0.32.

- `function_die.rs` and `unit_info.rs` use gimli for direct and indexed strings, lexical scopes, location lists and indexed expression addresses.
- `debug_info/tail_call.rs` follows up to eight DWARF 5 or GNU tail calls from a known direct callee. It visits each entry once and expands at most 64 functions. The worker verifies every Thumb branch in the loaded image before accepting a live LR.
- `function_die.rs` resolves names through abstract origins and specifications, including GCC optimizer clones. Only inline instance tags produce inline frames.
- `variable_cache.rs` keeps anonymous members, base classes and array coordinates in the tree without charging these structural levels against the named expansion depth. Automatic expansion stops at physical depth 32 or before visiting another node once the cache reaches 4096 entries.
- `language/c/declarator.rs` formats C and C++ qualifiers at each level of indirection. `VariableValue` retains typed failures so the application can localize them separately from the MCP response.
- `unit_info/array.rs` computes checked row-major layouts from the element type, bounds and strides before expanding any elements. It accepts up to 32 dimensions per array type and 4096 array children per expansion. Split storage stays read-only.
- `unit_info.rs` resolves pointer slots, register values, C++ references and function pointers from their type DIEs. Null targets stop expansion. C++ scalar decoding runs in the MemRW3 worker after qualifiers and bitfields have been resolved, through the same inspection adapter used for DWARF reads.
- `variable.rs`, `pieces.rs` and `language/c.rs` share scalar storage and signedness handling. Byte-aligned pieces are read-only, bounded to 64 KiB per object and rejected when a fragment is missing. The memory adapter still checks each source read.
- `debug_info.rs` and `debug_info/unwind.rs` keep unwind diagnostics separate from frame names. The worker also uses the physical function range containing the PC to bound disassembly. The walk checks stack and register-save bounds before reads, tracks physical PC/SP pairs, and lets the application validate callers. The first regular call site is recorded separately for Step Out.
- `exception_handling/armv6m_armv7m_shared.rs` restores the selected process stack and respects the alignment word.
- `exception_handling/armv8m.rs` returns a diagnostic for an unsupported secure function return.

When rebasing, compare these files to the base revision and run the MemRW3 tests under `src/probe/worker/unwind`. Before replacing the local path dependency, check both DWARF versions, the live-link and recursive cases, MSP/PSP transitions and early termination at the stack boundary. The upstream changes alone do not supply MemRW3's RAM map or linker stack limit.

The ordinary test suite constructs ELF samples in memory. Optional offline tests can be selected individually with `cargo test --release --bin MemRW3 <test_name> -- --ignored`.

- `replay_h723_main_and_hal_with_existing_elf` uses `MEMRW3_H723_ELF` for the original test ELF with main.c line 112 at `0x08000FC2`.
- `clang_dwarf5_source_and_volatile_local` uses `MEMRW3_TEST_CLANG` for the ST Arm Clang 23.1.0 driver.
- `replay_h723_c_and_cpp_matrix` uses `MEMRW3_MATRIX_BUILD` for the firmware build directory with `armgcc-dwarf4`, `armgcc-dwarf5`, `starmclang-dwarf4` and `starmclang-dwarf5` presets. It uses the ELF line tables at C lines 89 and 126, extended C line 61, C++ line 117 and extended C++ line 88 with synthetic registers and RAM for the corresponding layouts. Changes to the fixture source or compiler flags can change those layouts.
- `replay_clang_recursion_after_tail_elimination` uses the two Clang presets in the same directory. It checks all 11 surviving physical frames and the first return address after a tail branch.
- `replay_edge_matrix` uses the same build root with `edge-{armgcc,starmclang}-o2-dwarf{4,5}` and `edge-armgcc-o0-dwarf5`. It checks static and local anonymous records, non-finite floats, pointer qualifiers, RAM boundaries, physical frames and step-out after chained tail calls. The fixture locations are C lines 70 and 96 and C++ line 32.
- `replay_r5_matrix` uses `r5-{armgcc,starmclang}-o2-dwarf5` under the same build root. It checks discarded globals even with RAM at zero and all six elements of the inline helper's matrix at C line 53, including Clang's split stack layout.
- `replay_r6_records_and_inline_disassembly` uses `r6-{armgcc,starmclang}-o2-dwarf5` in that directory. It checks C arrays of records, C++ base class members, empty bases, unsupported member pointers and disassembly around an inline checkpoint.
