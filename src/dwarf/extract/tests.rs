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
