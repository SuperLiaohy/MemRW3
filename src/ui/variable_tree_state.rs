use std::collections::{HashMap, HashSet};

use egui_ltreeview::TreeViewState;

use crate::dwarf::model::{DwarfModel, NodeId};
use crate::model::ScalarType;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TreeEntryId {
    Cu(usize),
    Node(NodeId),
}

#[derive(Debug, Clone)]
pub struct NodeEditConfig {
    pub name: String,
    pub address: u64,
    pub address_draft: String,
    pub address_valid: bool,
    pub address_overridden: bool,
    pub ext_type: ScalarType,
    pub size: u32,
}

impl NodeEditConfig {
    pub fn from_node(
        model: &DwarfModel,
        node_id: NodeId,
        array_indices: &HashMap<NodeId, u64>,
    ) -> Option<Self> {
        let node = model.node(node_id)?;
        let ext_type = node.default_scalar_type();
        let size = ext_type.byte_size().unwrap_or(node.size);
        let address = model.compute_address(node_id, array_indices).unwrap_or(0);
        let name = model.compute_name(node_id, array_indices);
        Some(Self {
            name,
            address,
            address_draft: format!("0x{address:X}"),
            address_valid: true,
            address_overridden: false,
            ext_type,
            size,
        })
    }

    /// Recompute `name` (and `address` if not manually overridden) from the immutable `DwarfModel`
    /// and the current UI array index map.
    pub fn sync_from_model(
        &mut self,
        model: &DwarfModel,
        node_id: NodeId,
        array_indices: &HashMap<NodeId, u64>,
        force_refresh_address: bool,
    ) {
        self.name = model.compute_name(node_id, array_indices);
        if force_refresh_address || !self.address_overridden {
            if let Some(addr) = model.compute_address(node_id, array_indices) {
                self.address = addr;
                self.address_draft = format!("0x{addr:X}");
                self.address_valid = true;
                if force_refresh_address {
                    self.address_overridden = false;
                }
            }
        }
    }
}

/// Parse an explicit hex (`0x...`/`0X...`) or decimal address string.
pub fn parse_address_input(input: &str) -> Option<u64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        if hex.is_empty() {
            return None;
        }
        let compact: String = hex.chars().filter(|&c| c != '_').collect();
        u64::from_str_radix(&compact, 16).ok()
    } else {
        let compact: String = trimmed.chars().filter(|&c| c != '_').collect();
        compact.parse::<u64>().ok()
    }
}

pub struct VariableTreeState {
    pub model: DwarfModel,
    pub selected_node: Option<NodeId>,
    pub tree_state: TreeViewState<TreeEntryId>,
    pub search_text: String,
    pub search_mode: bool,
    pub search_results: Vec<NodeId>,
    pub search_result_set: HashSet<NodeId>,
    pub search_path_nodes: HashSet<NodeId>,
    pub search_matched_cus: HashSet<usize>,
    /// UI-only selected index for each array prototype node (never mutates `DwarfModel`).
    pub selected_array_indices: HashMap<NodeId, u64>,
    pub needs_all_reset: bool,
    pub scroll_target_id: Option<NodeId>,
}

impl VariableTreeState {
    pub fn new(model: DwarfModel) -> Self {
        Self {
            model,
            selected_node: None,
            tree_state: TreeViewState::default(),
            search_text: String::new(),
            search_mode: false,
            search_results: Vec::new(),
            search_result_set: HashSet::new(),
            search_path_nodes: HashSet::new(),
            search_matched_cus: HashSet::new(),
            selected_array_indices: HashMap::new(),
            needs_all_reset: true,
            scroll_target_id: None,
        }
    }

    pub fn perform_search(&mut self) {
        let result = self.model.search(&self.search_text);
        self.search_results = result.matches;
        self.search_result_set = result.match_set;
        self.search_path_nodes = result.path_nodes;
        self.search_matched_cus = result.matched_cus;
        for (proto_id, index) in result.array_indices {
            self.selected_array_indices.insert(proto_id, index);
        }

        for &cu_idx in &self.search_matched_cus {
            self.tree_state.set_openness(TreeEntryId::Cu(cu_idx), true);
        }
        for &node_id in &self.search_path_nodes {
            self.tree_state
                .set_openness(TreeEntryId::Node(node_id), true);
        }

        if let Some(&first_id) = self.search_results.first() {
            let selected_entries: Vec<TreeEntryId> = self
                .search_results
                .iter()
                .copied()
                .map(TreeEntryId::Node)
                .collect();
            self.tree_state.set_selected(selected_entries);
            self.selected_node = Some(first_id);
            self.scroll_target_id = Some(first_id);
        }
    }

    /// Count currently visible rows (respecting both collapsed CUs and collapsed nodes)
    /// preceding `target_id`.
    pub fn count_nodes_before(&self, target_id: NodeId) -> usize {
        let mut count = 0usize;
        for (cu_idx, cu) in self.model.cus.iter().enumerate() {
            if cu.variables.is_empty() {
                continue;
            }
            if self.search_mode && !self.search_matched_cus.contains(&cu_idx) {
                continue;
            }
            count += 1; // CU header row
            if !self
                .tree_state
                .is_open(&TreeEntryId::Cu(cu_idx))
                .unwrap_or(false)
            {
                continue;
            }
            for &var_id in &cu.variables {
                if self.count_in_subtree_before(var_id, target_id, &mut count) {
                    return count;
                }
            }
        }
        count
    }

    fn count_in_subtree_before(
        &self,
        node_id: NodeId,
        target_id: NodeId,
        count: &mut usize,
    ) -> bool {
        if node_id == target_id {
            return true;
        }
        *count += 1;
        let Some(node) = self.model.node(node_id) else {
            return false;
        };
        if node.children.is_empty() {
            return false;
        }
        if self
            .tree_state
            .is_open(&TreeEntryId::Node(node_id))
            .unwrap_or(false)
        {
            for &child_id in &node.children {
                if self.count_in_subtree_before(child_id, target_id, count) {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{TreeEntryId, VariableTreeState, parse_address_input};
    use crate::dwarf::model::{
        CompositeKind, DwarfModel, DwarfNode, ModelCuInfo, NodeId, NodeKind, NodeLocation,
    };
    use crate::model::ScalarType;

    #[test]
    fn parse_address_input_distinguishes_hex_and_decimal() {
        assert_eq!(parse_address_input("0x20000010"), Some(0x2000_0010));
        assert_eq!(parse_address_input("0X2000_0010"), Some(0x2000_0010));
        assert_eq!(parse_address_input("10"), Some(10));
        assert_eq!(parse_address_input("0x10"), Some(16));
        assert_eq!(parse_address_input("0x"), None);
        assert_eq!(parse_address_input("xyz"), None);
        assert_eq!(parse_address_input(""), None);
    }

    #[test]
    fn count_nodes_before_skips_collapsed_cus() {
        let nodes = vec![
            DwarfNode {
                parent: None,
                name: "a".to_owned(),
                type_name: "u32".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::Absolute(0x2000_0000),
                size: 4,
                children: Vec::new(),
            },
            DwarfNode {
                parent: None,
                name: "b".to_owned(),
                type_name: "u32".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::Absolute(0x2000_0004),
                size: 4,
                children: Vec::new(),
            },
            DwarfNode {
                parent: None,
                name: "c".to_owned(),
                type_name: "S".to_owned(),
                kind: NodeKind::Composite {
                    kind: CompositeKind::Struct,
                },
                location: NodeLocation::Absolute(0x2000_0008),
                size: 4,
                children: Vec::new(),
            },
        ];
        let model = DwarfModel::new(
            vec![
                ModelCuInfo {
                    cu_name: "cu0.c".to_owned(),
                    variables: vec![NodeId(0), NodeId(1)],
                },
                ModelCuInfo {
                    cu_name: "cu1.c".to_owned(),
                    variables: vec![NodeId(2)],
                },
            ],
            nodes,
        );
        let mut state = VariableTreeState::new(model);
        // CU 0 is collapsed, CU 1 is open -> before NodeId(2) there are only CU 0 header + CU 1 header = 2 rows.
        state.tree_state.set_openness(TreeEntryId::Cu(0), false);
        state.tree_state.set_openness(TreeEntryId::Cu(1), true);
        assert_eq!(state.count_nodes_before(NodeId(2)), 2);

        // When CU 0 is opened, its 2 variables also count -> 4 rows before NodeId(2).
        state.tree_state.set_openness(TreeEntryId::Cu(0), true);
        assert_eq!(state.count_nodes_before(NodeId(2)), 4);
    }
}
