use crate::model::SourcePathMappingRule;

/// Extract the final filename segment from a source path regardless of separator style.
pub fn short_path(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Normalize a compiler or debugger source path lexically without hitting the filesystem.
///
/// Rules:
/// - Converts backslashes to forward slashes.
/// - Uppercases Windows drive letters (`d:/foo` -> `D:/foo`).
/// - Preserves UNC prefixes (`//server/share/...`) and protects host/share from `..`.
/// - Collapses `.` and internal `..` segments while preserving leading `..` on relative paths.
pub fn canonical_source_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let replaced = trimmed.replace('\\', "/");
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

/// Split a canonicalized path into its root prefix (e.g. `"//"`, `"/"`, `"D:/"`, `"D:"`, or `""`)
/// and its non-empty path components.
pub fn split_canonical_root(canonical: &str) -> (&str, Vec<&str>) {
    let bytes = canonical.as_bytes();
    let (prefix, rest) = if let Some(rest) = canonical.strip_prefix("//") {
        ("//", rest)
    } else if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'/'
    {
        (&canonical[..3], &canonical[3..])
    } else if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        (&canonical[..2], &canonical[2..])
    } else if let Some(rest) = canonical.strip_prefix('/') {
        ("/", rest)
    } else {
        ("", canonical)
    };
    let components = rest
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    (prefix, components)
}

/// Detect the deepest common directory shared by all canonicalized `files`.
/// Preserves UNC (`//server/share`) and POSIX (`/`) prefixes, and never trims past the shortest
/// file's parent directory.
pub fn detect_common_source_root(files: &[String]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let parsed: Vec<(String, Vec<String>)> = files
        .iter()
        .map(|raw| {
            let canonical = canonical_source_path(raw);
            let (prefix, comps) = split_canonical_root(&canonical);
            (
                prefix.to_owned(),
                comps.into_iter().map(str::to_owned).collect(),
            )
        })
        .collect();

    let first_prefix = &parsed[0].0;
    if !parsed.iter().all(|(prefix, _)| prefix == first_prefix) {
        return String::new();
    }

    let min_dir_len = parsed
        .iter()
        .map(|(_, comps)| comps.len().saturating_sub(1))
        .min()
        .unwrap_or(0);
    let mut common_len = 0usize;
    while common_len < min_dir_len {
        let candidate = &parsed[0].1[common_len];
        if parsed
            .iter()
            .all(|(_, comps)| comps.get(common_len) == Some(candidate))
        {
            common_len += 1;
        } else {
            break;
        }
    }

    // For UNC roots (`//server/share`), require at least server + share to form a valid root.
    if first_prefix == "//" && common_len < 2 {
        return String::new();
    }
    if common_len == 0 {
        return if first_prefix.ends_with('/') && first_prefix != "//" {
            first_prefix.trim_end_matches('/').to_owned()
        } else {
            String::new()
        };
    }

    format!("{first_prefix}{}", parsed[0].1[..common_len].join("/"))
}

/// Resolve a DWARF debug path to a local filesystem path using ordered `SourcePathMappingRule`s.
///
/// User rules take priority over the raw DWARF path on disk, and matching is performed strictly on
/// path-segment boundaries (`prefix` == `path` or `path` starts with `prefix/`). When no rule
/// matches, returns the canonicalized `debug_path`.
pub fn resolve_local_source_path(debug_path: &str, rules: &[SourcePathMappingRule]) -> String {
    let canonical = canonical_source_path(debug_path);
    if canonical.is_empty() {
        return canonical;
    }

    for rule in rules {
        let prefix = canonical_source_path(&rule.dwarf_prefix);
        let local_dir = canonical_source_path(&rule.local_dir);
        let prefix_trimmed = trim_trailing_slash(&prefix);
        let local_trimmed = trim_trailing_slash(&local_dir);
        if prefix_trimmed.is_empty() || local_trimmed.is_empty() {
            continue;
        }

        if let Some(relative) = strip_path_prefix_segment_boundary(&canonical, prefix_trimmed) {
            return if relative.is_empty() {
                local_trimmed.to_owned()
            } else if local_trimmed == "/" {
                format!("/{relative}")
            } else {
                format!("{local_trimmed}/{relative}")
            };
        }
    }

    canonical
}

fn trim_trailing_slash(path: &str) -> &str {
    if path == "/" || path == "//" {
        return path;
    }
    let bytes = path.as_bytes();
    if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/' {
        return path;
    }
    path.trim_end_matches('/')
}

fn strip_path_prefix_segment_boundary<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix == "/" {
        return path.strip_prefix('/');
    }
    if prefix.ends_with('/') {
        // e.g. Windows drive root `D:/`
        return path.strip_prefix(prefix);
    }
    if path == prefix {
        return Some("");
    }
    let rest = path.strip_prefix(prefix)?;
    rest.strip_prefix('/')
}

#[cfg(test)]
mod tests {
    use super::{canonical_source_path, detect_common_source_root, resolve_local_source_path};
    use crate::model::SourcePathMappingRule;

    #[test]
    fn canonicalizes_windows_unix_unc_and_relative_paths() {
        assert_eq!(
            canonical_source_path(r"D:\User\Code\Stm32\MDK\\\\../Core/Src/main.c"),
            "D:/User/Code/Stm32/Core/Src/main.c"
        );
        assert_eq!(
            canonical_source_path(r"d:/User/Code/Stm32/Core/./Src/main.c"),
            "D:/User/Code/Stm32/Core/Src/main.c"
        );
        assert_eq!(
            canonical_source_path(r"\\buildsrv\share\a\..\b\main.c"),
            "//buildsrv/share/b/main.c"
        );
        assert_eq!(
            canonical_source_path(r"\\buildsrv\share\..\..\..\main.c"),
            "//buildsrv/share/main.c"
        );
        assert_eq!(
            canonical_source_path("../../src/./main.c"),
            "../../src/main.c"
        );
        assert_eq!(
            canonical_source_path("/workspace/build/../src/main.c"),
            "/workspace/src/main.c"
        );
    }

    #[test]
    fn detect_common_root_handles_unc_posix_windows_and_shorter_files() {
        assert_eq!(
            detect_common_source_root(&[
                "/workspace/proj/Core/Src/main.c".to_owned(),
                "/workspace/proj/app.c".to_owned(),
            ]),
            "/workspace/proj"
        );
        assert_eq!(
            detect_common_source_root(&[
                "//server/share/fw/a.c".to_owned(),
                "//server/share/fw/sub/b.c".to_owned(),
            ]),
            "//server/share/fw"
        );
        assert_eq!(
            detect_common_source_root(&["C:/proj/a.c".to_owned(), "D:/proj/b.c".to_owned(),]),
            ""
        );
    }

    #[test]
    fn multi_prefix_mapping_enforces_segment_boundary_and_user_priority() {
        let rules = vec![
            SourcePathMappingRule {
                dwarf_prefix: "/work/app".to_owned(),
                local_dir: r"C:\local\override_app".to_owned(),
            },
            SourcePathMappingRule {
                dwarf_prefix: "/work".to_owned(),
                local_dir: r"C:\local\root".to_owned(),
            },
        ];

        // Exact segment boundary: `/work/app2/main.c` must NOT match `/work/app`, falls through to `/work`.
        assert_eq!(
            resolve_local_source_path("/work/app/main.c", &rules),
            "C:/local/override_app/main.c"
        );
        assert_eq!(
            resolve_local_source_path("/work/app2/main.c", &rules),
            "C:/local/root/app2/main.c"
        );
        // Unmatched path stays canonicalized.
        assert_eq!(
            resolve_local_source_path(r"d:\other\file.c", &rules),
            "D:/other/file.c"
        );
    }
}
