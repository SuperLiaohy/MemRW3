//! Guard the direct dependency paths of the single-binary crate.
//! Rust visibility additionally keeps the worker queue and hardware session private.
use std::{fs, path::Path};

fn check_module(directory: &Path, forbidden: &[&str]) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_module(&path, forbidden);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = fs::read_to_string(&path).unwrap();
            for (index, line) in source.lines().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                for dependency in forbidden {
                    assert!(
                        !code.contains(dependency),
                        "{}:{} crosses a module boundary via {dependency}",
                        path.display(),
                        index + 1
                    );
                }
            }
        }
    }
}

#[test]
fn debug_and_server_transitions_stay_in_their_lifecycle_modules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (directory, owner, forbidden) in [
        (
            "probe/worker",
            "debug.rs",
            &["self.debug=", "self.debug_mode="][..],
        ),
        ("automation", "control.rs", &[".control=Control::"][..]),
        (
            "app",
            "mcp.rs",
            &["self.server=", "self.server.take(", "self.closing_mcp="][..],
        ),
    ] {
        for entry in fs::read_dir(root.join(directory)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "rs")
                || path
                    .file_name()
                    .is_some_and(|n| n == owner || n == "tests.rs")
            {
                continue;
            }
            let source = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
            let production = source.split("#[cfg(test)]\nmod tests {").next().unwrap();
            let code: String = production.split_whitespace().collect();
            for raw in forbidden {
                assert!(
                    !code.contains(raw),
                    "{} bypasses {owner} via {raw}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn hardware_dependencies_stay_in_probe() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for layer in ["model", "dwarf", "app", "ui", "automation", "mcp"] {
        check_module(&root.join(layer), &["probe_rs::", "probe_rs_debug::"]);
    }
}

#[test]
fn ui_and_worker_only_communicate_through_the_application() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for layer in ["model", "dwarf", "probe", "automation", "mcp"] {
        check_module(
            &root.join(layer),
            &["crate::ui", "crate::app", "eframe::", "egui::"],
        );
    }
    for layer in ["model", "dwarf", "ui", "automation", "mcp"] {
        check_module(&root.join(layer), &["crate::probe"]);
    }
    check_module(&root.join("ui"), &["crate::app", "crate::dwarf::extract"]);
    check_module(&root.join("model"), &["crate::dwarf"]);
}

#[test]
fn transport_and_shared_session_logic_stay_separate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    check_module(&root.join("mcp"), &["crate::dwarf", "crate::model"]);
    for layer in ["automation", "probe", "ui"] {
        check_module(&root.join(layer), &["crate::mcp", "rmcp::", "axum::"]);
    }
}

#[test]
fn app_routes_sampling_transitions_through_the_lifecycle_module() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app");
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && path.file_name().unwrap() != "acquisition.rs" {
            let source = fs::read_to_string(&path).unwrap();
            let source = source.replace("\r\n", "\n");
            let production = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            let code: String = production.split_whitespace().collect();
            for raw in [".acquisition.stop(", ".acquisition.start("] {
                assert!(
                    !code.contains(raw),
                    "{} bypasses app acquisition cleanup via {raw}",
                    path.display()
                );
            }
        }
    }
}
