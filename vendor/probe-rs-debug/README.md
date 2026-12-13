# MemRW3 debug library patch

This directory contains the Rust library sources of [probe-rs-debug 0.31.0](https://github.com/probe-rs/probe-rs/tree/4f008cdf4829e6e2004eb1facb4e553f76ead6ed/probe-rs-debug) under the [MIT license](LICENSE-MIT). The source is from the crates.io archive with SHA-256 `efe768d701ddc1dd68db27ecdc469c92fad7cc2af656f3934495c31c3b73134c`. Upstream test modules, binary fixtures, dev-dependencies and packaging metadata are omitted. The application still uses the registry version of probe-rs for device access.

The [0.32.0 release](https://github.com/probe-rs/probe-rs/releases/tag/v0.32.0) still matches direct string offsets in the function, type and variable name readers. The [upstream development snapshot](https://github.com/probe-rs/probe-rs/tree/6b45aab6be9957281a9db149a96aa35a484bbf47/probe-rs-debug/src) resolves names and lists through the owning unit and limits live LR fallback to the innermost physical frame. This patch adapts those changes to the existing 0.31.0 probe API and gimli 0.32.

- `function_die.rs` and `unit_info.rs` use gimli for direct and indexed strings, lexical scopes, location lists and indexed expression addresses.
- `debug_info.rs` and `debug_info/unwind.rs` keep unwind diagnostics separate from frame names. The walk checks stack and register-save bounds before reads, tracks physical PC/SP pairs, and lets the application validate callers. The first regular call site is recorded separately for Step Out.
- `exception_handling/armv6m_armv7m_shared.rs` restores the selected process stack and respects the alignment word.
- `exception_handling/armv8m.rs` returns a diagnostic for an unsupported secure function return.

When rebasing, compare these files to the base revision and run the MemRW3 tests under `src/probe/worker/unwind`. Before replacing the local path dependency, check both DWARF versions, the live-link and recursive cases, MSP/PSP transitions and early termination at the stack boundary. The upstream changes alone do not supply MemRW3's RAM map or linker stack limit.

The ordinary test suite constructs ELF samples in memory. For the two optional offline tests, set `MEMRW3_H723_ELF` to the original test ELF with main.c line 112 at `0x08000FC2` and `MEMRW3_TEST_CLANG` to ST Arm Clang 23.1.0. Run `cargo test --release --bin MemRW3 probe::worker::unwind:: -- --include-ignored` to include both. No probe or firmware build directory is required for the compiler sample.
