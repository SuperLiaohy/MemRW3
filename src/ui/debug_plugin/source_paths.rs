use super::*;

pub(super) use crate::model::{
    canonical_source_path, detect_common_source_root, resolve_local_source_path, short_path,
    split_canonical_root,
};

pub(super) fn breakpoint_label(spec: &BreakpointSpec) -> String {
    match spec {
        BreakpointSpec::Instruction { address } => format!("0x{address:08X}"),
        BreakpointSpec::Source { path, line, .. } => format!("{}:{line}", short_path(path)),
    }
}

/// Build the project source tree from already-canonicalized Worker `source_files`.
/// Uses `detect_common_source_root` so UNC/POSIX/Windows roots and `min_len` are exact.
pub(super) fn build_source_tree(files: &[String]) -> (SourceTreeNode, String) {
    let common_root = detect_common_source_root(files);
    let (_, common_comps) = split_canonical_root(&common_root);
    let trim_len = common_comps.len();

    let mut root = SourceTreeNode::root();
    if !common_root.is_empty() && trim_len > 0 {
        root.children.insert(
            common_root.clone(),
            SourceTreeNode {
                name: common_root.clone(),
                ..Default::default()
            },
        );
    }

    for original in files {
        let canonical = canonical_source_path(original);
        let (_, comps) = split_canonical_root(&canonical);
        let mut current = if !common_root.is_empty() && trim_len > 0 {
            root.children
                .get_mut(&common_root)
                .expect("common source root was inserted")
        } else {
            &mut root
        };
        let skip = if !common_root.is_empty() && trim_len > 0 {
            trim_len.min(comps.len().saturating_sub(1))
        } else {
            0
        };
        for (index, component) in comps.iter().enumerate().skip(skip) {
            current = current
                .children
                .entry((*component).to_owned())
                .or_insert_with(|| SourceTreeNode {
                    name: (*component).to_owned(),
                    ..Default::default()
                });
            if index + 1 == comps.len() {
                current.debug_path = Some(canonical.clone());
            }
        }
    }
    (root, common_root)
}

/// Raw paths in DWARF can point to network shares or devices. Permit an
/// explicit user mapping, but never probe an unmapped UNC path automatically.
pub(super) fn read_local_source(debug_path: &str, local_path: &str) -> std::io::Result<String> {
    use std::io::{Error, ErrorKind};
    if local_path == debug_path && canonical_source_path(local_path).starts_with("//") {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            tr!(
                "请先在调试设置中映射到本机源码目录。",
                "Map this path to a local source directory in Debug settings."
            ),
        ));
    }
    if !std::fs::metadata(local_path)?.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            tr!("需要普通源码文件。", "Expected a regular source file."),
        ));
    }
    std::fs::read_to_string(local_path)
}
