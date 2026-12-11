use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::dwarf::extract::{DebugSourceIndex, SourceLineRecord};
use crate::model::{SourceLocationView, canonical_source_path, split_canonical_root};

/// Authoritative per-program source path index built once at `ProbeCommand::LoadProgram`.
///
/// Reconciles toolchain path spellings (e.g., Keil MDK emitting `MDK\\\\../Core/Src/main.c`
/// in DWARF line tables while `probe-rs-debug` reports `MDK/Core/Src/main.c`) on the Worker
/// side using unique multi-segment suffixes (`suffix_len >= 2`), never merging unrelated
/// files that happen to share a basename (`suffix_len == 1`).
#[derive(Debug, Clone)]
pub(super) struct SourceIndex {
    canonical_files: Vec<String>,
    canonical_set: HashSet<String>,
    /// Canonical path -> raw DWARF spellings present in the ELF (so `probe-rs-debug`
    /// receives exact strings matching its internal line-program entries).
    raw_variants: HashMap<String, Vec<String>>,
    /// Deduplicated `(canonical_path, line) -> min_address` records shared zero-copy via `Arc`.
    executable_lines: Arc<[SourceLineRecord]>,
    /// Precomputed suffix (`suffix_len >= 2`) -> `Some(canonical_path)` if unique, `None` if ambiguous.
    multi_segment_suffixes: HashMap<String, Option<String>>,
    /// Basename (`suffix_len == 1`) -> all canonical paths with that filename.
    /// Used ONLY when a user explicitly queries a bare filename without any directory component.
    basename_index: HashMap<String, Vec<String>>,
}

impl Default for SourceIndex {
    fn default() -> Self {
        Self {
            canonical_files: Vec::new(),
            canonical_set: HashSet::new(),
            raw_variants: HashMap::new(),
            executable_lines: Arc::from([]),
            multi_segment_suffixes: HashMap::new(),
            basename_index: HashMap::new(),
        }
    }
}

impl SourceIndex {
    pub(super) fn from_debug_index(raw: DebugSourceIndex) -> Self {
        let mut canonical_set_ordered = BTreeSet::new();
        let mut raw_variants: HashMap<String, Vec<String>> = HashMap::new();

        for raw_path in raw.files {
            let canonical = canonical_source_path(&raw_path);
            if canonical.is_empty() {
                continue;
            }
            canonical_set_ordered.insert(canonical.clone());
            let entry = raw_variants.entry(canonical).or_default();
            if !entry.contains(&raw_path) {
                entry.push(raw_path);
            }
        }

        let mut dedup_lines: BTreeMap<(String, u64), u64> = BTreeMap::new();
        for row in raw.executable_lines {
            let canonical = canonical_source_path(&row.path);
            if canonical.is_empty() {
                continue;
            }
            canonical_set_ordered.insert(canonical.clone());
            let entry = raw_variants.entry(canonical.clone()).or_default();
            if !entry.contains(&row.path) {
                entry.push(row.path);
            }
            dedup_lines
                .entry((canonical, row.line))
                .and_modify(|addr| *addr = (*addr).min(row.address))
                .or_insert(row.address);
        }

        let canonical_files: Vec<String> = canonical_set_ordered.into_iter().collect();
        let canonical_set: HashSet<String> = canonical_files.iter().cloned().collect();
        let executable_lines: Arc<[SourceLineRecord]> = dedup_lines
            .into_iter()
            .map(|((path, line), address)| SourceLineRecord {
                path,
                line,
                address,
            })
            .collect::<Vec<_>>()
            .into();

        let mut multi_segment_suffixes: HashMap<String, Option<String>> = HashMap::new();
        let mut basename_index: HashMap<String, Vec<String>> = HashMap::new();

        for path in &canonical_files {
            let (_, comps) = split_canonical_root(path);
            if let Some(last) = comps.last() {
                basename_index
                    .entry((*last).to_owned())
                    .or_default()
                    .push(path.clone());
            }
            for suffix_len in 2..=comps.len() {
                let suffix = comps[comps.len() - suffix_len..].join("/");
                multi_segment_suffixes
                    .entry(suffix)
                    .and_modify(|slot| {
                        if slot.as_deref() != Some(path.as_str()) {
                            *slot = None;
                        }
                    })
                    .or_insert_with(|| Some(path.clone()));
            }
        }

        Self {
            canonical_files,
            canonical_set,
            raw_variants,
            executable_lines,
            multi_segment_suffixes,
            basename_index,
        }
    }

    pub(super) fn files(&self) -> &[String] {
        &self.canonical_files
    }

    pub(super) fn executable_lines(&self) -> Arc<[SourceLineRecord]> {
        Arc::clone(&self.executable_lines)
    }

    pub(super) fn first_executable_address(&self) -> Option<u64> {
        self.executable_lines.first().map(|line| line.address)
    }

    /// Reconcile a runtime/debugger path (e.g., from stack unwinding, disassembly, or
    /// `probe-rs-debug` breakpoint resolution) onto its authoritative canonical path in the index.
    ///
    /// Requires exact match or a unique suffix of length >= 2 (never blindly merges unrelated
    /// directories sharing only a filename).
    pub(super) fn canonicalize_runtime_path(&self, runtime_path: &str) -> String {
        let canonical = canonical_source_path(runtime_path);
        if self.canonical_set.contains(&canonical) {
            return canonical;
        }
        let (_, comps) = split_canonical_root(&canonical);
        if comps.len() >= 2 {
            for suffix_len in (2..=comps.len()).rev() {
                let suffix = comps[comps.len() - suffix_len..].join("/");
                if let Some(slot) = self.multi_segment_suffixes.get(&suffix) {
                    return match slot {
                        Some(matched) => matched.clone(),
                        None => canonical, // Ambiguous suffix -> keep original canonical path.
                    };
                }
            }
        }
        canonical
    }

    pub(super) fn canonicalize_location(&self, mut loc: SourceLocationView) -> SourceLocationView {
        loc.path = self.canonicalize_runtime_path(&loc.path);
        loc
    }

    /// Resolve a user-requested source path into raw ELF DWARF path candidate(s) for
    /// `probe_rs_debug::DebugInfo::get_breakpoint_location`.
    pub(super) fn raw_candidates_for(&self, requested: &str) -> Result<Vec<String>, String> {
        let canonical = canonical_source_path(requested);
        let (_, comps) = split_canonical_root(&canonical);

        // 1. Direct match in canonical index
        if let Some(variants) = self.raw_variants.get(&canonical) {
            return Ok(expand_with_canonical(variants, &canonical));
        }

        // 2. Bare filename with no directory component (e.g. `gpio.c`): match uniquely by basename
        if comps.len() == 1 {
            let basename = comps[0];
            if let Some(matches) = self.basename_index.get(basename) {
                return match matches.as_slice() {
                    [only] => Ok(expand_with_canonical(
                        self.raw_variants
                            .get(only)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]),
                        only,
                    )),
                    [] => Ok(vec![requested.to_owned()]),
                    many => Err(format!(
                        "源码文件名不唯一，请从工程树选择完整路径：{}",
                        many.join(", ")
                    )),
                };
            }
            return Ok(vec![requested.to_owned()]);
        }

        // 3. Multi-segment suffix match (length >= 2)
        for suffix_len in (2..=comps.len()).rev() {
            let suffix = comps[comps.len() - suffix_len..].join("/");
            if let Some(slot) = self.multi_segment_suffixes.get(&suffix) {
                match slot {
                    Some(matched) => {
                        return Ok(expand_with_canonical(
                            self.raw_variants
                                .get(matched)
                                .map(Vec::as_slice)
                                .unwrap_or(&[]),
                            matched,
                        ));
                    }
                    None => {
                        let matches: Vec<String> = self
                            .canonical_files
                            .iter()
                            .filter(|candidate| {
                                candidate.as_str() == suffix
                                    || candidate.ends_with(&format!("/{suffix}"))
                            })
                            .flat_map(|c| {
                                expand_with_canonical(
                                    self.raw_variants.get(c).map(Vec::as_slice).unwrap_or(&[]),
                                    c,
                                )
                            })
                            .collect();
                        if !matches.is_empty() {
                            return Ok(matches);
                        }
                    }
                }
            }
        }

        // 4. Fallback to raw requested spelling so DebugInfo reports authoritative error
        Ok(vec![requested.to_owned()])
    }

    pub(super) fn nearest_executable_line(
        &self,
        path: &str,
        requested_line: u64,
        forward_limit: u64,
    ) -> Option<&SourceLineRecord> {
        let canonical = self.canonicalize_runtime_path(path);
        let max_line = requested_line.saturating_add(forward_limit);
        self.executable_lines
            .iter()
            .filter(|record| {
                record.path == canonical && record.line >= requested_line && record.line <= max_line
            })
            .min_by_key(|record| (record.line, record.address))
    }
}

fn expand_with_canonical(variants: &[String], canonical: &str) -> Vec<String> {
    let mut out = variants.to_vec();
    if !out.iter().any(|v| v == canonical) {
        out.push(canonical.to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::SourceIndex;
    use crate::dwarf::extract::{DebugSourceIndex, SourceLineRecord};

    #[test]
    fn reconciles_keil_mdk_runtime_paths_without_merging_distinct_basenames() {
        let raw = DebugSourceIndex {
            files: vec![
                r"D:\User\Code\Stm32\MDK\\\\../Core/Src/main.c".to_owned(),
                "/sdk/init.c".to_owned(),
                "/app/init.c".to_owned(),
                "/drivers/gpio.c".to_owned(),
            ],
            executable_lines: vec![
                SourceLineRecord {
                    path: r"D:\User\Code\Stm32\MDK\\\\../Core/Src/main.c".to_owned(),
                    line: 103,
                    address: 0x0800_0F88,
                },
                SourceLineRecord {
                    path: "D:/User/Code/Stm32/Core/Src/main.c".to_owned(),
                    line: 103,
                    address: 0x0800_0F8C,
                },
            ],
        };
        let index = SourceIndex::from_debug_index(raw);

        // Deduplicated executable line keeps minimum address under canonical path.
        assert_eq!(index.executable_lines().len(), 1);
        assert_eq!(
            index.executable_lines()[0].path,
            "D:/User/Code/Stm32/Core/Src/main.c"
        );
        assert_eq!(index.executable_lines()[0].address, 0x0800_0F88);

        // Keil MDK runtime spelling reconciles cleanly via unique `Core/Src/main.c` suffix (len 3).
        assert_eq!(
            index.canonicalize_runtime_path(r"D:\User\Code\Stm32\MDK\Core\Src\main.c"),
            "D:/User/Code/Stm32/Core/Src/main.c"
        );

        // Distinct directories sharing a basename (`init.c` or `gpio.c`) must NEVER merge via len-1 suffix.
        assert_eq!(
            index.canonicalize_runtime_path("/other/gpio.c"),
            "/other/gpio.c"
        );
        assert_eq!(
            index.canonicalize_runtime_path("/other/init.c"),
            "/other/init.c"
        );

        // Raw candidates preserve original ELF spelling for probe-rs-debug lookup.
        let candidates = index
            .raw_candidates_for("D:/User/Code/Stm32/Core/Src/main.c")
            .unwrap();
        assert!(
            candidates
                .iter()
                .any(|c| c == r"D:\User\Code\Stm32\MDK\\\\../Core/Src/main.c")
        );

        // Bare filename succeeds when unique, errors when ambiguous.
        assert!(index.raw_candidates_for("gpio.c").is_ok());
        assert!(index.raw_candidates_for("init.c").is_err());
    }
}
