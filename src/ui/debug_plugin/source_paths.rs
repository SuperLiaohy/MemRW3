use super::*;

pub(super) fn breakpoint_label(spec: &BreakpointSpec) -> String {
    match spec {
        BreakpointSpec::Instruction { address } => format!("0x{address:08X}"),
        BreakpointSpec::Source { path, line, .. } => format!("{}:{line}", short_path(path)),
    }
}

pub(super) fn short_path(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Normalize a source path lexically instead of using `std::fs::canonicalize`.
///
/// DWARF paths may refer to files from another machine, so they do not
/// necessarily exist on the host running MemRW3. In particular, Windows build
/// tools commonly emit mixed separators and unresolved parent components.
pub(super) fn canonical_source_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let bytes = replaced.as_bytes();
    let (prefix, rest, rooted, protected_components) = if replaced.starts_with("//") {
        ("//".to_owned(), replaced.trim_start_matches('/'), true, 2)
    } else if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let after_drive = &replaced[2..];
        if after_drive.starts_with('/') {
            (
                format!("{drive}:/"),
                after_drive.trim_start_matches('/'),
                true,
                0,
            )
        } else {
            (format!("{drive}:"), after_drive, false, 0)
        }
    } else if replaced.starts_with('/') {
        ("/".to_owned(), replaced.trim_start_matches('/'), true, 0)
    } else {
        (String::new(), replaced.as_str(), false, 0)
    };

    let mut components: Vec<&str> = Vec::new();
    for component in rest.split('/') {
        match component {
            "" | "." => {}
            ".." if components.len() > protected_components && components.last() != Some(&"..") => {
                components.pop();
            }
            ".." if !rooted => components.push(component),
            ".." => {}
            other => components.push(other),
        }
    }

    format!("{prefix}{}", components.join("/"))
}

pub(super) fn canonicalize_breakpoint_spec(spec: &mut BreakpointSpec) {
    if let BreakpointSpec::Source { path, .. } = spec {
        *path = canonical_source_path(path);
    }
}

/// Resolve a runtime/debugger spelling back to the authoritative path in the
/// DWARF source index. This mirrors breakpoint resolution's longest unique
/// suffix matching and covers toolchains that report the same source once as
/// `build/../src/file.c` and once as `build/src/file.c`.
pub(super) fn indexed_source_path(path: &str, source_files: &[String]) -> String {
    let normalized = canonical_source_path(path);
    if source_files
        .iter()
        .any(|candidate| candidate == &normalized)
    {
        return normalized;
    }

    let components: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for suffix_len in (1..=components.len()).rev() {
        let suffix = components[components.len() - suffix_len..].join("/");
        let matches = source_files
            .iter()
            .filter(|candidate| {
                candidate.as_str() == suffix || candidate.ends_with(&format!("/{suffix}"))
            })
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [candidate] => return (*candidate).clone(),
            [] => {}
            _ => return normalized,
        }
    }
    normalized
}

pub(super) fn aliased_source_path(
    path: &str,
    aliases: &BTreeMap<String, String>,
    source_files: &[String],
) -> String {
    let normalized = canonical_source_path(path);
    let normalized = aliases.get(&normalized).unwrap_or(&normalized);
    indexed_source_path(normalized, source_files)
}

pub(super) fn canonicalize_snapshot_source_paths(snapshot: &mut DebugSnapshot) {
    let normalized_source_files = snapshot
        .source_files
        .iter()
        .map(|path| canonical_source_path(path))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();

    // A successfully resolved source breakpoint is authoritative evidence that
    // its requested and resolved spellings identify the same source file.
    let aliases = snapshot
        .breakpoints
        .iter()
        .filter_map(|breakpoint| {
            let BreakpointSpec::Source { path, .. } = &breakpoint.spec else {
                return None;
            };
            let resolved = breakpoint.resolved_source.as_ref()?;
            let requested = indexed_source_path(path, &normalized_source_files);
            normalized_source_files
                .contains(&requested)
                .then(|| (canonical_source_path(&resolved.path), requested))
        })
        .collect::<BTreeMap<_, _>>();

    snapshot.source_files = normalized_source_files
        .iter()
        .map(|path| aliases.get(path).unwrap_or(path).clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();

    let source_files = &snapshot.source_files;

    let executable_lines = snapshot
        .executable_lines
        .iter()
        .fold(BTreeMap::new(), |mut lines, source| {
            lines
                .entry((
                    aliased_source_path(&source.path, &aliases, source_files),
                    source.line,
                ))
                .and_modify(|address: &mut u64| *address = (*address).min(source.address))
                .or_insert(source.address);
            lines
        })
        .into_iter()
        .map(|((path, line), address)| crate::model::ExecutableLineView {
            path,
            line,
            address,
        })
        .collect::<Vec<_>>();
    snapshot.executable_lines = executable_lines.into();

    for frame in &mut snapshot.frames {
        if let Some(source) = &mut frame.source {
            source.path = aliased_source_path(&source.path, &aliases, source_files);
        }
    }
    for instruction in &mut snapshot.instructions {
        if let Some(source) = &mut instruction.source {
            source.path = aliased_source_path(&source.path, &aliases, source_files);
        }
    }
    for breakpoint in &mut snapshot.breakpoints {
        canonicalize_breakpoint_spec(&mut breakpoint.spec);
        if let BreakpointSpec::Source { path, .. } = &mut breakpoint.spec {
            *path = aliased_source_path(path, &aliases, source_files);
        }
        if let Some(source) = &mut breakpoint.resolved_source {
            source.path = aliased_source_path(&source.path, &aliases, source_files);
        }
    }
}

pub(super) fn normalized_components(path: &str) -> Vec<String> {
    canonical_source_path(path)
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .map(str::to_owned)
        .collect()
}

pub(super) fn build_source_tree(files: &[String]) -> (SourceTreeNode, String) {
    let components: Vec<Vec<String>> = files
        .iter()
        .map(|path| normalized_components(path))
        .collect();
    let common_len = components
        .first()
        .map(|first| {
            first
                .iter()
                .enumerate()
                .take_while(|(index, component)| {
                    components
                        .iter()
                        .all(|path| path.get(*index) == Some(*component))
                })
                .count()
        })
        .unwrap_or(0);
    let mut common_root = components
        .first()
        .map(|path| path[..common_len.min(path.len().saturating_sub(1))].join("/"))
        .unwrap_or_default();
    if files.first().is_some_and(|path| path.starts_with('/')) && !common_root.is_empty() {
        common_root.insert(0, '/');
    }
    let trim_len = common_len.min(
        components
            .iter()
            .map(Vec::len)
            .min()
            .unwrap_or_default()
            .saturating_sub(1),
    );
    let mut root = SourceTreeNode::root();
    if trim_len > 0 {
        root.children.insert(
            common_root.clone(),
            SourceTreeNode {
                name: common_root.clone(),
                ..Default::default()
            },
        );
    }
    for (original, path) in files.iter().zip(components) {
        let mut current = if trim_len > 0 {
            root.children
                .get_mut(&common_root)
                .expect("common source root was inserted")
        } else {
            &mut root
        };
        for (index, component) in path.iter().enumerate().skip(trim_len) {
            current = current
                .children
                .entry(component.clone())
                .or_insert_with(|| SourceTreeNode {
                    name: component.clone(),
                    ..Default::default()
                });
            if index + 1 == path.len() {
                current.debug_path = Some(original.clone());
            }
        }
    }
    (root, common_root)
}

pub(super) fn resolve_local_source_path(
    debug_path: &str,
    debug_root: &str,
    local_root: Option<&str>,
) -> String {
    if std::path::Path::new(debug_path).is_file() {
        return debug_path.to_owned();
    }
    let Some(local_root) = local_root else {
        return debug_path.to_owned();
    };
    let normalized = debug_path.replace('\\', "/");
    let relative = normalized
        .strip_prefix(debug_root)
        .unwrap_or(&normalized)
        .trim_start_matches('/');
    // Keep mapped source paths in the same separator form as DWARF paths.
    // `Path::join` uses the host separator, which produced mixed paths such
    // as `/workspace/src\\driver/gpio.c` on Windows.  Forward slashes are
    // accepted by Windows filesystem APIs and make path keys/comparisons
    // deterministic across platforms.
    std::path::Path::new(local_root)
        .join(relative)
        .to_string_lossy()
        .replace('\\', "/")
}
