use std::collections::{HashMap, HashSet};

use crate::model::ScalarType;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositeKind {
    Struct,
    Union,
    Class,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Scalar {
        scalar_type: ScalarType,
    },
    Pointer {
        pointee_desc: String,
        scalar_type: ScalarType,
    },
    Composite {
        kind: CompositeKind,
    },
    Array {
        element: NodeId,
        count: u64,
        stride: u64,
    },
    Bitfield {
        bit_offset: u64,
        bit_size: u64,
    },
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeLocation {
    /// Root global/static variable with an absolute target address.
    Absolute(u64),
    /// Struct/union/class member with byte offset relative to its parent.
    FieldOffset(u64),
    /// Prototype element node inside a `NodeKind::Array`.
    /// Its runtime offset is computed read-only as `index * parent_array.stride`.
    ArrayPrototype,
}

#[derive(Debug, Clone)]
pub struct DwarfNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    pub type_name: String,
    pub kind: NodeKind,
    pub location: NodeLocation,
    pub size: u32,
    pub children: Vec<NodeId>,
}

impl DwarfNode {
    pub fn default_scalar_type(&self) -> ScalarType {
        match &self.kind {
            NodeKind::Scalar { scalar_type } | NodeKind::Pointer { scalar_type, .. } => {
                *scalar_type
            }
            NodeKind::Composite { .. }
            | NodeKind::Array { .. }
            | NodeKind::Bitfield { .. }
            | NodeKind::Other => ScalarType::Other,
        }
    }

    pub fn is_array(&self) -> bool {
        matches!(self.kind, NodeKind::Array { .. })
    }

    pub fn is_array_prototype(&self) -> bool {
        matches!(self.location, NodeLocation::ArrayPrototype)
    }
}

#[derive(Debug, Clone)]
pub struct ModelCuInfo {
    pub cu_name: String,
    pub variables: Vec<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathSegment {
    Field(String),
    Index(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolPath {
    pub segments: Vec<PathSegment>,
}

impl SymbolPath {
    /// Strictly parse a C/C++ member/array path such as `ns::s_abc.items[2].value`.
    /// Never panics on malformed input and never silently substitutes `0` for invalid indices.
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("empty symbol path".to_owned());
        }

        let mut segments = Vec::new();
        for part in trimmed.split('.') {
            if part.is_empty() {
                return Err(format!("empty path segment in \"{trimmed}\""));
            }
            if let Some(bracket_pos) = part.find('[') {
                let base = &part[..bracket_pos];
                if !base.is_empty() {
                    if base.contains(']') {
                        return Err(format!("unmatched ']' in \"{trimmed}\""));
                    }
                    segments.push(PathSegment::Field(base.to_owned()));
                } else if segments.is_empty() {
                    return Err(format!("path cannot start with '[' in \"{trimmed}\""));
                }

                let mut rest = &part[bracket_pos..];
                while !rest.is_empty() {
                    if !rest.starts_with('[') {
                        return Err(format!(
                            "unexpected trailing text \"{rest}\" in \"{trimmed}\""
                        ));
                    }
                    let Some(close_pos) = rest.find(']') else {
                        return Err(format!("unclosed '[' in \"{trimmed}\""));
                    };
                    let idx_str = &rest[1..close_pos];
                    let idx = idx_str.parse::<u64>().map_err(|_| {
                        format!("invalid array index \"[{idx_str}]\" in \"{trimmed}\"")
                    })?;
                    segments.push(PathSegment::Index(idx));
                    rest = &rest[close_pos + 1..];
                }
            } else {
                if part.contains(']') {
                    return Err(format!("unmatched ']' in \"{trimmed}\""));
                }
                segments.push(PathSegment::Field(part.to_owned()));
            }
        }

        if segments.is_empty() {
            return Err(format!("empty symbol path \"{trimmed}\""));
        }
        Ok(Self { segments })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTarget {
    pub node_id: NodeId,
    pub canonical_name: String,
    pub address: u64,
    pub scalar_type: ScalarType,
    pub size: u32,
    pub array_indices: Vec<(NodeId, u64)>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    /// Deterministic tree-order matched nodes.
    pub matches: Vec<NodeId>,
    pub match_set: HashSet<NodeId>,
    /// All nodes along the path to any match (including matched nodes themselves).
    pub path_nodes: HashSet<NodeId>,
    /// Indices of compilation units (`0..model.cus.len()`) containing at least one match.
    pub matched_cus: HashSet<usize>,
    /// Array prototype indices specified in the search query, applied purely in UI state.
    pub array_indices: HashMap<NodeId, u64>,
}

#[derive(Debug, Clone, Default)]
pub struct DwarfModel {
    pub cus: Vec<ModelCuInfo>,
    nodes: Vec<DwarfNode>,
    root_by_name: HashMap<String, Vec<NodeId>>,
}

impl DwarfModel {
    pub fn new(cus: Vec<ModelCuInfo>, nodes: Vec<DwarfNode>) -> Self {
        let mut root_by_name: HashMap<String, Vec<NodeId>> = HashMap::new();
        for cu in &cus {
            for &var_id in &cu.variables {
                if let Some(node) = nodes.get(var_id.0) {
                    root_by_name
                        .entry(node.name.clone())
                        .or_default()
                        .push(var_id);
                }
            }
        }
        Self {
            cus,
            nodes,
            root_by_name,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cus.is_empty()
    }

    pub fn node(&self, id: NodeId) -> Option<&DwarfNode> {
        self.nodes.get(id.0)
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns true if this node is a struct/union/class with children or a non-empty array.
    pub fn is_expandable_composite(&self, id: NodeId) -> bool {
        let Some(node) = self.node(id) else {
            return false;
        };
        match node.kind {
            NodeKind::Composite { .. } => !node.children.is_empty(),
            NodeKind::Array { count, .. } => count > 0,
            _ => false,
        }
    }

    /// If `id` is the prototype element of an array node, returns `(parent_array_id, count, stride)`.
    pub fn parent_array_info(&self, id: NodeId) -> Option<(NodeId, u64, u64)> {
        let node = self.node(id)?;
        let parent_id = node.parent?;
        let parent = self.node(parent_id)?;
        match parent.kind {
            NodeKind::Array {
                element,
                count,
                stride,
            } if element == id => Some((parent_id, count, stride)),
            _ => None,
        }
    }

    /// Collect the ancestor chain from root down to `id` (inclusive).
    fn ancestor_chain(&self, id: NodeId) -> Option<Vec<NodeId>> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        let mut steps = 0usize;
        while let Some(cur_id) = current {
            let node = self.node(cur_id)?;
            chain.push(cur_id);
            current = node.parent;
            steps += 1;
            if steps > self.nodes.len() {
                return None;
            }
        }
        chain.reverse();
        Some(chain)
    }

    /// Compute the effective address of `id` given UI-selected array prototype indices,
    /// without mutating `DwarfModel`.
    pub fn compute_address(&self, id: NodeId, array_indices: &HashMap<NodeId, u64>) -> Option<u64> {
        let chain = self.ancestor_chain(id)?;
        let mut addr = 0u64;
        for (depth, &cur_id) in chain.iter().enumerate() {
            let node = self.node(cur_id)?;
            match node.location {
                NodeLocation::Absolute(base) => {
                    if depth != 0 {
                        return None;
                    }
                    addr = base;
                }
                NodeLocation::FieldOffset(offset) => {
                    addr = addr.checked_add(offset)?;
                }
                NodeLocation::ArrayPrototype => {
                    let (_, count, stride) = self.parent_array_info(cur_id)?;
                    let index = array_indices.get(&cur_id).copied().unwrap_or(0);
                    if count == 0 || index >= count {
                        return None;
                    }
                    let elem_offset = index.checked_mul(stride)?;
                    addr = addr.checked_add(elem_offset)?;
                }
            }
        }
        Some(addr)
    }

    /// Compute the full display/symbol path of `id` given UI-selected array prototype indices.
    pub fn compute_name(&self, id: NodeId, array_indices: &HashMap<NodeId, u64>) -> String {
        let Some(chain) = self.ancestor_chain(id) else {
            return String::new();
        };
        let mut out = String::new();
        for (depth, &cur_id) in chain.iter().enumerate() {
            let Some(node) = self.node(cur_id) else {
                return String::new();
            };
            if depth == 0 {
                out.push_str(&node.name);
            } else if node.is_array_prototype() {
                let index = array_indices.get(&cur_id).copied().unwrap_or(0);
                out.push_str(&format!("[{index}]"));
            } else {
                out.push('.');
                out.push_str(&node.name);
            }
        }
        out
    }

    /// Case-sensitive exact lookup across all compilation units.
    /// Completely read-only: never mutates the DWARF tree.
    pub fn trace_exact(&self, path: &SymbolPath) -> Vec<ResolvedTarget> {
        let Some(PathSegment::Field(root_name)) = path.segments.first() else {
            return Vec::new();
        };
        let Some(root_ids) = self.root_by_name.get(root_name) else {
            return Vec::new();
        };

        let mut results = Vec::new();
        for &root_id in root_ids {
            let Some(root_node) = self.node(root_id) else {
                continue;
            };
            let NodeLocation::Absolute(base_addr) = root_node.location else {
                continue;
            };
            let mut array_indices = Vec::new();
            self.trace_exact_recursive(
                root_id,
                base_addr,
                root_node.name.clone(),
                &path.segments[1..],
                &mut array_indices,
                &mut results,
            );
        }
        results
    }

    fn trace_exact_recursive(
        &self,
        current_id: NodeId,
        current_addr: u64,
        current_name: String,
        remaining: &[PathSegment],
        array_indices: &mut Vec<(NodeId, u64)>,
        results: &mut Vec<ResolvedTarget>,
    ) {
        let Some(node) = self.node(current_id) else {
            return;
        };
        if remaining.is_empty() {
            let scalar_type = node.default_scalar_type();
            let size = scalar_type.byte_size().unwrap_or(node.size);
            results.push(ResolvedTarget {
                node_id: current_id,
                canonical_name: current_name,
                address: current_addr,
                scalar_type,
                size,
                array_indices: array_indices.clone(),
            });
            return;
        }

        match &remaining[0] {
            PathSegment::Index(idx) => {
                if let NodeKind::Array {
                    element,
                    count,
                    stride,
                } = node.kind
                    && *idx < count
                    && let Some(elem_offset) = idx.checked_mul(stride)
                    && let Some(next_addr) = current_addr.checked_add(elem_offset)
                {
                    array_indices.push((element, *idx));
                    self.trace_exact_recursive(
                        element,
                        next_addr,
                        format!("{current_name}[{idx}]"),
                        &remaining[1..],
                        array_indices,
                        results,
                    );
                    array_indices.pop();
                }
            }
            PathSegment::Field(field_name) => {
                for &child_id in &node.children {
                    let Some(child) = self.node(child_id) else {
                        continue;
                    };
                    if child.is_array_prototype() || child.name != *field_name {
                        continue;
                    }
                    let NodeLocation::FieldOffset(offset) = child.location else {
                        continue;
                    };
                    let Some(next_addr) = current_addr.checked_add(offset) else {
                        continue;
                    };
                    self.trace_exact_recursive(
                        child_id,
                        next_addr,
                        format!("{current_name}.{}", child.name),
                        &remaining[1..],
                        array_indices,
                        results,
                    );
                }
            }
        }
    }

    /// Interactive case-insensitive search for the variable tree UI.
    /// Returns results in deterministic tree order without mutating `DwarfModel`.
    pub fn search(&self, query: &str) -> SearchResult {
        let mut out = SearchResult::default();
        let segments = parse_search_query(query);
        if segments.is_empty() {
            return out;
        }

        let total = segments.len();
        for (cu_idx, cu) in self.cus.iter().enumerate() {
            let before_len = out.matches.len();
            for &var_id in &cu.variables {
                let Some(var) = self.node(var_id) else {
                    continue;
                };
                match &segments[0] {
                    SearchSegment::Field(q) => {
                        if total == 1 {
                            if contains_ignore_ascii_case(&var.name, q) {
                                if out.match_set.insert(var_id) {
                                    out.matches.push(var_id);
                                }
                                out.path_nodes.insert(var_id);
                            }
                        } else if var.name.eq_ignore_ascii_case(q) {
                            let mut path = vec![var_id];
                            let mut indices = Vec::new();
                            self.search_recursive(
                                var_id,
                                &segments,
                                1,
                                &mut path,
                                &mut indices,
                                &mut out,
                            );
                        }
                    }
                    SearchSegment::Index(_) => {}
                }
            }
            if out.matches.len() > before_len {
                out.matched_cus.insert(cu_idx);
            }
        }
        out
    }

    fn search_recursive(
        &self,
        current_id: NodeId,
        segments: &[SearchSegment],
        level: usize,
        path: &mut Vec<NodeId>,
        indices: &mut Vec<(NodeId, u64)>,
        out: &mut SearchResult,
    ) {
        let Some(node) = self.node(current_id) else {
            return;
        };
        let is_last = level + 1 == segments.len();
        match &segments[level] {
            SearchSegment::Index(idx) => {
                if let NodeKind::Array { element, count, .. } = node.kind
                    && *idx < count
                {
                    path.push(element);
                    indices.push((element, *idx));
                    if is_last {
                        record_search_match(path, indices, out);
                    } else {
                        self.search_recursive(element, segments, level + 1, path, indices, out);
                    }
                    indices.pop();
                    path.pop();
                }
            }
            SearchSegment::Field(q) => {
                for &child_id in &node.children {
                    let Some(child) = self.node(child_id) else {
                        continue;
                    };
                    if child.is_array_prototype() {
                        continue;
                    }
                    let matched = if is_last {
                        contains_ignore_ascii_case(&child.name, q)
                    } else {
                        child.name.eq_ignore_ascii_case(q)
                    };
                    if matched {
                        path.push(child_id);
                        if is_last {
                            record_search_match(path, indices, out);
                        } else {
                            self.search_recursive(
                                child_id,
                                segments,
                                level + 1,
                                path,
                                indices,
                                out,
                            );
                        }
                        path.pop();
                    }
                }
            }
        }
    }
}

fn record_search_match(path: &[NodeId], indices: &[(NodeId, u64)], out: &mut SearchResult) {
    for &id in path {
        out.path_nodes.insert(id);
    }
    for &(elem_id, idx) in indices {
        out.array_indices.insert(elem_id, idx);
    }
    if let Some(&leaf) = path.last()
        && out.match_set.insert(leaf)
    {
        out.matches.push(leaf);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SearchSegment {
    Field(String),
    Index(u64),
}

fn parse_search_query(query: &str) -> Vec<SearchSegment> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for part in trimmed.split('.') {
        if part.is_empty() {
            continue;
        }
        if let Some(bracket_pos) = part.find('[') {
            let base = &part[..bracket_pos];
            if !base.is_empty() {
                out.push(SearchSegment::Field(base.to_owned()));
            }
            let mut rest = &part[bracket_pos..];
            while let Some(open) = rest.find('[') {
                let after_open = &rest[open + 1..];
                let Some(close) = after_open.find(']') else {
                    // Unclosed bracket: invalid search syntax, return empty so no false matches appear.
                    return Vec::new();
                };
                let idx_str = &after_open[..close];
                let Ok(idx) = idx_str.parse::<u64>() else {
                    return Vec::new();
                };
                out.push(SearchSegment::Index(idx));
                rest = &after_open[close + 1..];
            }
        } else {
            out.push(SearchSegment::Field(part.to_owned()));
        }
    }
    out
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::model::ScalarType;

    use super::{
        CompositeKind, DwarfModel, DwarfNode, ModelCuInfo, NodeId, NodeKind, NodeLocation,
        PathSegment, SymbolPath,
    };

    fn sample_model() -> DwarfModel {
        // Root 0: samples: Sample[2] @ 0x2000_0000 (size 8)
        // Node 1: prototype Sample (size 4)
        // Node 2: field `value` u32 @ offset 0
        // Root 3: Samples: u32 @ 0x2000_0100 (case-sensitivity check)
        let nodes = vec![
            DwarfNode {
                id: NodeId(0),
                parent: None,
                name: "samples".to_owned(),
                type_name: "Sample[2]".to_owned(),
                kind: NodeKind::Array {
                    element: NodeId(1),
                    count: 2,
                    stride: 4,
                },
                location: NodeLocation::Absolute(0x2000_0000),
                size: 8,
                children: vec![NodeId(1)],
            },
            DwarfNode {
                id: NodeId(1),
                parent: Some(NodeId(0)),
                name: "[0]".to_owned(),
                type_name: "Sample".to_owned(),
                kind: NodeKind::Composite {
                    kind: CompositeKind::Struct,
                },
                location: NodeLocation::ArrayPrototype,
                size: 4,
                children: vec![NodeId(2)],
            },
            DwarfNode {
                id: NodeId(2),
                parent: Some(NodeId(1)),
                name: "value".to_owned(),
                type_name: "uint32_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::FieldOffset(0),
                size: 4,
                children: Vec::new(),
            },
            DwarfNode {
                id: NodeId(3),
                parent: None,
                name: "Samples".to_owned(),
                type_name: "uint32_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::Absolute(0x2000_0100),
                size: 4,
                children: Vec::new(),
            },
        ];
        DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "test.c".to_owned(),
                variables: vec![NodeId(0), NodeId(3)],
            }],
            nodes,
        )
    }

    #[test]
    fn symbol_path_rejects_malformed_brackets_without_panicking() {
        assert_eq!(
            SymbolPath::parse("samples[1].value").unwrap().segments,
            vec![
                PathSegment::Field("samples".to_owned()),
                PathSegment::Index(1),
                PathSegment::Field("value".to_owned()),
            ]
        );
        assert!(SymbolPath::parse("[").is_err());
        assert!(SymbolPath::parse("samples[").is_err());
        assert!(SymbolPath::parse("samples[]").is_err());
        assert!(SymbolPath::parse("samples[abc]").is_err());
        assert!(SymbolPath::parse("samples[1]extra").is_err());
        assert!(SymbolPath::parse("samples[1].").is_err());
        assert!(SymbolPath::parse("").is_err());
    }

    #[test]
    fn trace_exact_is_case_sensitive_and_never_mutates_model() {
        let model = sample_model();
        let path = SymbolPath::parse("samples[1].value").unwrap();
        let matches = model.trace_exact(&path);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].node_id, NodeId(2));
        assert_eq!(matches[0].canonical_name, "samples[1].value");
        assert_eq!(matches[0].address, 0x2000_0004);
        assert_eq!(matches[0].scalar_type, ScalarType::U32);
        assert_eq!(matches[0].array_indices, vec![(NodeId(1), 1)]);

        // Model itself remained completely immutable (default index 0):
        let empty = HashMap::new();
        assert_eq!(model.compute_name(NodeId(2), &empty), "samples[0].value");
        assert_eq!(model.compute_address(NodeId(2), &empty), Some(0x2000_0000));

        // Case-sensitive exact lookup distinguishes `Samples` from `samples`:
        let upper = model.trace_exact(&SymbolPath::parse("Samples").unwrap());
        assert_eq!(upper.len(), 1);
        assert_eq!(upper[0].node_id, NodeId(3));
        assert_eq!(upper[0].address, 0x2000_0100);
    }

    #[test]
    fn search_returns_deterministic_order_and_array_indices_without_mutating() {
        let model = sample_model();
        let res = model.search("samples[1].val");
        assert_eq!(res.matches, vec![NodeId(2)]);
        assert_eq!(res.array_indices.get(&NodeId(1)), Some(&1));
        assert_eq!(
            model.compute_name(NodeId(2), &res.array_indices),
            "samples[1].value"
        );
        assert_eq!(
            model.compute_address(NodeId(2), &res.array_indices),
            Some(0x2000_0004)
        );

        // Malformed bracket search produces empty results instead of panicking or matching [0].
        let bad = model.search("samples[abc].val");
        assert!(bad.matches.is_empty());
    }
}
