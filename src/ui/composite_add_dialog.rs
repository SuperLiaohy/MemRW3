use eframe::egui::{self, RichText, Ui};

use crate::dwarf::model::{DwarfModel, NodeId, NodeKind, NodeLocation};
use crate::model::ScalarType;
use crate::tr;
use crate::ui::plugin::VariableCandidate;
use crate::ui::theme;

pub const DEFAULT_ARRAY_SLICE_LEN: u64 = 32;
pub const MAX_COMPOSITE_ADD_LEAVES: usize = 512;

#[derive(Debug, Clone)]
pub enum SelectionKind {
    Scalar {
        scalar_type: ScalarType,
    },
    Composite {
        children: Vec<SelectionNode>,
    },
    Array {
        total_count: u64,
        stride: u64,
        slice_start: u64,
        slice_len: u64,
        element: Box<SelectionNode>,
    },
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct SelectionNode {
    pub label: String,
    pub type_name: String,
    pub field_offset: u64,
    pub size: u32,
    pub checked: bool,
    pub kind: SelectionKind,
}

impl SelectionNode {
    fn from_model(
        model: &DwarfModel,
        node_id: NodeId,
        override_label: Option<String>,
    ) -> Option<Self> {
        let node = model.node(node_id)?;
        let label = override_label.unwrap_or_else(|| node.name.clone());
        let field_offset = match node.location {
            NodeLocation::FieldOffset(off) => off,
            NodeLocation::Absolute(_) | NodeLocation::ArrayPrototype => 0,
        };
        let (kind, checked) = match &node.kind {
            NodeKind::Scalar { scalar_type } | NodeKind::Pointer { scalar_type, .. } => {
                if scalar_type.is_readable() {
                    (
                        SelectionKind::Scalar {
                            scalar_type: *scalar_type,
                        },
                        true,
                    )
                } else {
                    (SelectionKind::Unsupported, false)
                }
            }
            NodeKind::Composite { .. } => {
                let children: Vec<SelectionNode> = node
                    .children
                    .iter()
                    .filter_map(|&child_id| Self::from_model(model, child_id, None))
                    .collect();
                let readable = children.iter().any(Self::has_readable_leaf);
                (SelectionKind::Composite { children }, readable)
            }
            NodeKind::Array {
                element,
                count,
                stride,
            } => {
                if let Some(elem_node) =
                    Self::from_model(model, *element, Some(tr!("元素", "Element").to_owned()))
                {
                    let slice_len = (*count).min(DEFAULT_ARRAY_SLICE_LEN);
                    let readable = *count > 0 && *stride > 0 && elem_node.has_readable_leaf();
                    (
                        SelectionKind::Array {
                            total_count: *count,
                            stride: *stride,
                            slice_start: 0,
                            slice_len,
                            element: Box::new(elem_node),
                        },
                        readable,
                    )
                } else {
                    (SelectionKind::Unsupported, false)
                }
            }
            NodeKind::Bitfield { .. } | NodeKind::Other => (SelectionKind::Unsupported, false),
        };

        Some(Self {
            label,
            type_name: node.type_name.clone(),
            field_offset,
            size: node.size,
            checked,
            kind,
        })
    }

    pub fn has_readable_leaf(&self) -> bool {
        match &self.kind {
            SelectionKind::Scalar { .. } => true,
            SelectionKind::Composite { children } => children.iter().any(Self::has_readable_leaf),
            SelectionKind::Array {
                total_count,
                stride,
                element,
                ..
            } => *total_count > 0 && *stride > 0 && element.has_readable_leaf(),
            SelectionKind::Unsupported => false,
        }
    }

    /// Count how many scalar leaves will be materialized under the current checkboxes & slices.
    pub fn selected_leaf_count(&self) -> u64 {
        match &self.kind {
            SelectionKind::Scalar { .. } => u64::from(self.checked),
            SelectionKind::Composite { children } => children.iter().fold(0u64, |acc, child| {
                acc.saturating_add(child.selected_leaf_count())
            }),
            SelectionKind::Array {
                slice_len, element, ..
            } => {
                if !self.checked {
                    0
                } else {
                    slice_len.saturating_mul(element.selected_leaf_count())
                }
            }
            SelectionKind::Unsupported => 0,
        }
    }

    fn set_all_checked(&mut self, checked: bool) {
        if !self.has_readable_leaf() {
            self.checked = false;
            return;
        }
        self.checked = checked;
        match &mut self.kind {
            SelectionKind::Composite { children } => {
                for child in children {
                    child.set_all_checked(checked);
                }
            }
            SelectionKind::Array { element, .. } => {
                if checked {
                    element.set_all_checked(true);
                }
            }
            SelectionKind::Scalar { .. } | SelectionKind::Unsupported => {}
        }
    }

    fn check_state(&self) -> TriState {
        if !self.has_readable_leaf() {
            return TriState::Disabled;
        }
        match &self.kind {
            SelectionKind::Scalar { .. } => {
                if self.checked {
                    TriState::Checked
                } else {
                    TriState::Unchecked
                }
            }
            SelectionKind::Composite { children } => {
                let mut any_checked = false;
                let mut any_unchecked = false;
                for child in children {
                    match child.check_state() {
                        TriState::Checked => any_checked = true,
                        TriState::Unchecked => any_unchecked = true,
                        TriState::Partial => {
                            any_checked = true;
                            any_unchecked = true;
                        }
                        TriState::Disabled => {}
                    }
                }
                match (any_checked, any_unchecked) {
                    (true, false) => TriState::Checked,
                    (false, _) => TriState::Unchecked,
                    (true, true) => TriState::Partial,
                }
            }
            SelectionKind::Array { element, .. } => {
                if !self.checked {
                    TriState::Unchecked
                } else {
                    match element.check_state() {
                        TriState::Checked => TriState::Checked,
                        TriState::Partial => TriState::Partial,
                        TriState::Unchecked | TriState::Disabled => TriState::Unchecked,
                    }
                }
            }
            SelectionKind::Unsupported => TriState::Disabled,
        }
    }

    fn materialize(
        &self,
        label: String,
        symbol_name: String,
        address: u64,
    ) -> Result<Option<VariableCandidate>, String> {
        match &self.kind {
            SelectionKind::Scalar { scalar_type } => {
                if !self.checked {
                    return Ok(None);
                }
                Ok(Some(VariableCandidate {
                    label,
                    name: symbol_name,
                    address,
                    ext_type: *scalar_type,
                    size: scalar_type.byte_size().unwrap_or(self.size),
                    children: Vec::new(),
                }))
            }
            SelectionKind::Composite { children } => {
                let mut materialized_children = Vec::new();
                for child in children {
                    let child_address =
                        address.checked_add(child.field_offset).ok_or_else(|| {
                            tr!(
                                "字段 {}.{} 的地址溢出",
                                "Address overflow for field {}.{}",
                                symbol_name,
                                child.label
                            )
                        })?;
                    let child_symbol = format!("{symbol_name}.{}", child.label);
                    if let Some(candidate) =
                        child.materialize(child.label.clone(), child_symbol, child_address)?
                    {
                        materialized_children.push(candidate);
                    }
                }
                if materialized_children.is_empty() {
                    return Ok(None);
                }
                Ok(Some(VariableCandidate {
                    label,
                    name: symbol_name,
                    address,
                    ext_type: ScalarType::Other,
                    size: self.size,
                    children: materialized_children,
                }))
            }
            SelectionKind::Array {
                total_count,
                stride,
                slice_start,
                slice_len,
                element,
            } => {
                if !self.checked || *slice_len == 0 {
                    return Ok(None);
                }
                if *stride == 0 {
                    return Err(tr!(
                        "数组 {} 的元素大小为 0，无法展开",
                        "Elements of array {} have size 0 and cannot be expanded.",
                        symbol_name
                    ));
                }
                let end = slice_start
                    .checked_add(*slice_len)
                    .filter(|&e| e <= *total_count)
                    .ok_or_else(|| {
                        tr!(
                            "数组 {} 的切片范围超出长度 {}",
                            "Slice range for array {} exceeds length {}",
                            symbol_name,
                            total_count
                        )
                    })?;

                let mut materialized_children =
                    Vec::with_capacity((*slice_len).min(MAX_COMPOSITE_ADD_LEAVES as u64) as usize);
                for index in *slice_start..end {
                    let offset = index.checked_mul(*stride).ok_or_else(|| {
                        tr!(
                            "数组 {} 的元素偏移溢出",
                            "Element offset overflow for array {}.",
                            symbol_name
                        )
                    })?;
                    let child_address = address.checked_add(offset).ok_or_else(|| {
                        tr!(
                            "数组 {} 的元素地址溢出",
                            "Element address overflow for array {}.",
                            symbol_name
                        )
                    })?;
                    if let Some(candidate) = element.materialize(
                        format!("[{index}]"),
                        format!("{symbol_name}[{index}]"),
                        child_address,
                    )? {
                        materialized_children.push(candidate);
                    }
                }
                if materialized_children.is_empty() {
                    return Ok(None);
                }
                Ok(Some(VariableCandidate {
                    label,
                    name: symbol_name,
                    address,
                    ext_type: ScalarType::Other,
                    size: self.size,
                    children: materialized_children,
                }))
            }
            SelectionKind::Unsupported => Ok(None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriState {
    Checked,
    Unchecked,
    Partial,
    Disabled,
}

pub enum CompositeAddOutcome {
    Open,
    Cancel,
    Confirm {
        display_name: String,
        candidate: VariableCandidate,
    },
}

pub struct CompositeAddDialog {
    pub plugin_id: String,
    pub display_name: String,
    pub symbol_name: String,
    pub base_address: u64,
    pub root: SelectionNode,
    pub error: Option<String>,
}

impl CompositeAddDialog {
    pub fn new(
        model: &DwarfModel,
        root_node_id: NodeId,
        display_name: String,
        symbol_name: String,
        base_address: u64,
        plugin_id: String,
    ) -> Option<Self> {
        let root_label = model.node(root_node_id)?.name.clone();
        let root = SelectionNode::from_model(model, root_node_id, Some(root_label))?;
        Some(Self {
            plugin_id,
            display_name,
            symbol_name,
            base_address,
            root,
            error: None,
        })
    }

    pub fn selected_leaf_count(&self) -> u64 {
        self.root.selected_leaf_count()
    }

    pub fn materialize(&self) -> Result<VariableCandidate, String> {
        let leaf_count = self.selected_leaf_count();
        if leaf_count == 0 {
            return Err(tr!(
                "请至少选择一个可读取的成员或数组元素",
                "Select at least one readable member or array element."
            )
            .to_owned());
        }
        if leaf_count > MAX_COMPOSITE_ADD_LEAVES as u64 {
            return Err(tr!(
                "已选 {} 个标量叶子，超过上限 {}，请缩小勾选或数组切片范围",
                "Selected {} scalar leaves, exceeding limit {}; narrow the selection or array slice.",
                leaf_count,
                MAX_COMPOSITE_ADD_LEAVES
            ));
        }
        self.root
            .materialize(
                self.root.label.clone(),
                self.symbol_name.clone(),
                self.base_address,
            )?
            .ok_or_else(|| {
                tr!(
                    "{} 中没有已勾选的可读取标量字段",
                    "{} has no checked readable scalar fields.",
                    self.symbol_name
                )
            })
    }

    pub fn show(&mut self, ctx: &egui::Context) -> CompositeAddOutcome {
        let mut cancel = false;
        let mut confirm = false;
        let leaf_count = self.selected_leaf_count();
        let over_limit = leaf_count > MAX_COMPOSITE_ADD_LEAVES as u64;
        let can_confirm = leaf_count > 0 && !over_limit;

        let modal_id = egui::Id::new(("composite_add_modal", ctx.viewport_id()));
        let response = egui::Modal::new(modal_id).show(ctx, |ui| {
            ui.set_min_width(480.0);
            ui.set_max_width(640.0);

            ui.heading(tr!("选择要添加的复合变量成员", "Select Composite Members"));
            ui.horizontal(|ui| {
                ui.label(tr!("显示名:", "Display name:"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.display_name)
                        .desired_width(220.0),
                );
                ui.label(
                    RichText::new(format!("{} @ 0x{:X}", self.symbol_name, self.base_address))
                        .monospace()
                        .size(11.0)
                        .color(theme::muted_text(ui)),
                );
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.small_button(tr!("全选", "Select all")).clicked() {
                    self.root.set_all_checked(true);
                    self.error = None;
                }
                if ui.small_button(tr!("全不选", "Select none")).clicked() {
                    self.root.set_all_checked(false);
                    self.error = None;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(tr!(
                            "数组默认切片前 {} 项，单次上限 {} 叶子",
                            "Arrays default to first {} items; limit {} leaves",
                            DEFAULT_ARRAY_SLICE_LEN,
                            MAX_COMPOSITE_ADD_LEAVES
                        ))
                        .size(11.0)
                        .color(theme::muted_text(ui)),
                    );
                });
            });
            ui.separator();

            egui::ScrollArea::vertical()
                .id_salt(("composite_add_tree", ctx.viewport_id()))
                .max_height(340.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    render_selection_node(ui, &mut self.root, 0, "root");
                });

            ui.separator();
            let updated_count = self.selected_leaf_count();
            let updated_over_limit = updated_count > MAX_COMPOSITE_ADD_LEAVES as u64;
            let status_text = if updated_over_limit {
                RichText::new(tr!(
                    "已选 {} 个标量叶子，超过上限 {}！请缩小勾选或数组切片范围。",
                    "Selected {} scalar leaves, exceeding limit {}! Narrow your selection or slice.",
                    updated_count,
                    MAX_COMPOSITE_ADD_LEAVES
                ))
                .color(theme::danger_text(ui))
            } else if updated_count == 0 {
                RichText::new(tr!(
                    "已选 0 个标量叶子，请至少勾选一个可读成员。",
                    "Selected 0 scalar leaves. Check at least one readable member."
                ))
                .color(theme::muted_text(ui))
            } else {
                RichText::new(tr!(
                    "将添加 {} / {} 个标量叶子",
                    "Will add {} / {} scalar leaves",
                    updated_count,
                    MAX_COMPOSITE_ADD_LEAVES
                ))
                .color(theme::palette(ui).text)
            };
            ui.label(status_text);

            if let Some(error) = &self.error {
                ui.label(RichText::new(error).color(theme::danger_text(ui)).size(11.5));
            }

            ui.add_space(6.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let confirm_enabled = updated_count > 0 && !updated_over_limit;
                if ui
                    .add_enabled(
                        confirm_enabled && can_confirm,
                        egui::Button::new(tr!("确认添加", "Add Selected")),
                    )
                    .clicked()
                {
                    confirm = true;
                }
                if ui.button(tr!("取消", "Cancel")).clicked() {
                    cancel = true;
                }
            });
        });

        cancel |= response.backdrop_response.clicked()
            || ctx.input(|input| input.key_pressed(egui::Key::Escape));

        if cancel {
            return CompositeAddOutcome::Cancel;
        }
        if confirm {
            match self.materialize() {
                Ok(candidate) => {
                    let display_name = if self.display_name.trim().is_empty() {
                        self.symbol_name.clone()
                    } else {
                        self.display_name.trim().to_owned()
                    };
                    return CompositeAddOutcome::Confirm {
                        display_name,
                        candidate,
                    };
                }
                Err(error) => {
                    self.error = Some(error);
                }
            }
        }
        CompositeAddOutcome::Open
    }
}

fn render_selection_node(ui: &mut Ui, node: &mut SelectionNode, depth: usize, id_path: &str) {
    let state = node.check_state();
    ui.push_id(id_path, |ui| match &mut node.kind {
        SelectionKind::Scalar { .. } => {
            ui.horizontal(|ui| {
                ui.checkbox(&mut node.checked, &node.label);
                ui.label(
                    RichText::new(&node.type_name)
                        .size(11.0)
                        .color(theme::muted_text(ui)),
                );
                if depth > 0 {
                    ui.label(
                        RichText::new(format!("+0x{:X}", node.field_offset))
                            .monospace()
                            .size(10.5)
                            .color(theme::muted_text(ui)),
                    );
                }
            });
        }
        SelectionKind::Unsupported => {
            ui.horizontal(|ui| {
                let mut disabled_check = false;
                ui.add_enabled(false, egui::Checkbox::new(&mut disabled_check, &node.label));
                ui.label(
                    RichText::new(format!(
                        "{} ({})",
                        node.type_name,
                        tr!("不可读", "unreadable")
                    ))
                    .size(11.0)
                    .color(theme::muted_text(ui)),
                );
            });
        }
        SelectionKind::Composite { .. } => {
            let mut checked = state == TriState::Checked;
            let indeterminate = state == TriState::Partial;
            let disabled = state == TriState::Disabled;
            let label = node.label.clone();
            let type_name = node.type_name.clone();
            let leaf_count = node.selected_leaf_count();

            let mut toggle_to: Option<bool> = None;
            egui::CollapsingHeader::new(format!("{label}  ({type_name})"))
                .id_salt(("comp_hdr", id_path))
                .default_open(depth < 2)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let cb = egui::Checkbox::new(
                            &mut checked,
                            tr!(
                                "勾选此组 ({} 叶子)",
                                "Include group ({} leaves)",
                                leaf_count
                            ),
                        )
                        .indeterminate(indeterminate);
                        if ui.add_enabled(!disabled, cb).changed() {
                            toggle_to = Some(checked);
                        }
                    });
                    if let Some(target) = toggle_to {
                        node.set_all_checked(target);
                    }
                    if let SelectionKind::Composite { children } = &mut node.kind {
                        for (idx, child) in children.iter_mut().enumerate() {
                            render_selection_node(
                                ui,
                                child,
                                depth + 1,
                                &format!("{id_path}_{idx}"),
                            );
                        }
                    }
                });
        }
        SelectionKind::Array {
            total_count,
            stride: _,
            slice_start,
            slice_len,
            element,
        } => {
            let total = *total_count;
            let disabled = state == TriState::Disabled;
            let elem_has_children = matches!(
                element.kind,
                SelectionKind::Composite { .. } | SelectionKind::Array { .. }
            );
            ui.horizontal(|ui| {
                let mut checked = node.checked;
                let cb = egui::Checkbox::new(&mut checked, &node.label)
                    .indeterminate(state == TriState::Partial);
                if ui.add_enabled(!disabled, cb).changed() {
                    node.checked = checked;
                    if checked && element.selected_leaf_count() == 0 {
                        element.set_all_checked(true);
                    }
                }
                ui.label(
                    RichText::new(&node.type_name)
                        .size(11.0)
                        .color(theme::muted_text(ui)),
                );
                if total > 0 && !disabled {
                    ui.label(tr!("起始:", "Start:"));
                    let max_start = total.saturating_sub(1);
                    if ui
                        .add(
                            egui::DragValue::new(slice_start)
                                .range(0..=max_start)
                                .speed(1),
                        )
                        .changed()
                    {
                        let remaining = total.saturating_sub(*slice_start);
                        if *slice_len > remaining {
                            *slice_len = remaining;
                        }
                    }
                    let max_len = total.saturating_sub(*slice_start);
                    ui.label(tr!("长度:", "Len:"));
                    ui.add(egui::DragValue::new(slice_len).range(0..=max_len).speed(1));
                    let slice_end = slice_start.saturating_add(*slice_len);
                    ui.label(
                        RichText::new(format!("[{slice_start}..{slice_end}] / {total}"))
                            .monospace()
                            .size(10.5)
                            .color(theme::muted_text(ui)),
                    );
                }
            });
            if elem_has_children && node.checked {
                ui.indent(("arr_elem_indent", id_path), |ui| {
                    render_selection_node(ui, element, depth + 1, &format!("{id_path}_elem"));
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{
        CompositeAddDialog, DEFAULT_ARRAY_SLICE_LEN, MAX_COMPOSITE_ADD_LEAVES, SelectionKind,
    };
    use crate::dwarf::model::{
        CompositeKind, DwarfModel, DwarfNode, ModelCuInfo, NodeId, NodeKind, NodeLocation,
    };
    use crate::model::ScalarType;

    fn big_buffer_model() -> DwarfModel {
        // Node 0: big_buf: uint8_t[65536] @ 0x2000_0000
        // Node 1: prototype u8
        let nodes = vec![
            DwarfNode {
                parent: None,
                name: "big_buf".to_owned(),
                type_name: "uint8_t[65536]".to_owned(),
                kind: NodeKind::Array {
                    element: NodeId(1),
                    count: 65536,
                    stride: 1,
                },
                location: NodeLocation::Absolute(0x2000_0000),
                size: 65536,
                children: vec![NodeId(1)],
            },
            DwarfNode {
                parent: Some(NodeId(0)),
                name: "[0]".to_owned(),
                type_name: "uint8_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U8,
                },
                location: NodeLocation::ArrayPrototype,
                size: 1,
                children: Vec::new(),
            },
        ];
        DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "main.c".to_owned(),
                variables: vec![NodeId(0)],
            }],
            nodes,
        )
    }

    fn struct_with_nested_array_model() -> DwarfModel {
        // Node 0: state: State @ 0x2000_1000 (size 204)
        // Node 1: count: u32 @ +0
        // Node 2: samples: u16[100] @ +4
        // Node 3: prototype u16
        // Node 4: flags: bitfield @ +204 (unreadable)
        let nodes = vec![
            DwarfNode {
                parent: None,
                name: "state".to_owned(),
                type_name: "State".to_owned(),
                kind: NodeKind::Composite {
                    kind: CompositeKind::Struct,
                },
                location: NodeLocation::Absolute(0x2000_1000),
                size: 208,
                children: vec![NodeId(1), NodeId(2), NodeId(4)],
            },
            DwarfNode {
                parent: Some(NodeId(0)),
                name: "count".to_owned(),
                type_name: "uint32_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U32,
                },
                location: NodeLocation::FieldOffset(0),
                size: 4,
                children: Vec::new(),
            },
            DwarfNode {
                parent: Some(NodeId(0)),
                name: "samples".to_owned(),
                type_name: "uint16_t[100]".to_owned(),
                kind: NodeKind::Array {
                    element: NodeId(3),
                    count: 100,
                    stride: 2,
                },
                location: NodeLocation::FieldOffset(4),
                size: 200,
                children: vec![NodeId(3)],
            },
            DwarfNode {
                parent: Some(NodeId(2)),
                name: "[0]".to_owned(),
                type_name: "uint16_t".to_owned(),
                kind: NodeKind::Scalar {
                    scalar_type: ScalarType::U16,
                },
                location: NodeLocation::ArrayPrototype,
                size: 2,
                children: Vec::new(),
            },
            DwarfNode {
                parent: Some(NodeId(0)),
                name: "flags".to_owned(),
                type_name: "uint32_t : 3".to_owned(),
                kind: NodeKind::Bitfield {
                    bit_offset: 0,
                    bit_size: 3,
                },
                location: NodeLocation::FieldOffset(204),
                size: 4,
                children: Vec::new(),
            },
        ];
        DwarfModel::new(
            vec![ModelCuInfo {
                cu_name: "main.c".to_owned(),
                variables: vec![NodeId(0)],
            }],
            nodes,
        )
    }

    #[test]
    fn large_array_defaults_to_first_32_elements_and_enforces_512_leaf_cap() {
        let model = big_buffer_model();
        let mut dialog = CompositeAddDialog::new(
            &model,
            NodeId(0),
            "big_buf".to_owned(),
            "big_buf".to_owned(),
            0x2000_0000,
            "table".to_owned(),
        )
        .unwrap();

        assert_eq!(dialog.selected_leaf_count(), DEFAULT_ARRAY_SLICE_LEN);
        let candidate = dialog.materialize().unwrap();
        assert_eq!(candidate.children.len(), 32);
        assert_eq!(candidate.children[0].name, "big_buf[0]");
        assert_eq!(candidate.children[31].address, 0x2000_001F);

        // Exceeding MAX_COMPOSITE_ADD_LEAVES is rejected cleanly.
        if let SelectionKind::Array {
            slice_start,
            slice_len,
            ..
        } = &mut dialog.root.kind
        {
            *slice_start = 100;
            *slice_len = (MAX_COMPOSITE_ADD_LEAVES + 1) as u64;
        }
        assert!(dialog.materialize().is_err());

        // Adjusting slice to [100..104] materializes exact addresses & indices.
        if let SelectionKind::Array {
            slice_start,
            slice_len,
            ..
        } = &mut dialog.root.kind
        {
            *slice_start = 100;
            *slice_len = 4;
        }
        let sliced = dialog.materialize().unwrap();
        assert_eq!(sliced.children.len(), 4);
        assert_eq!(sliced.children[0].label, "[100]");
        assert_eq!(sliced.children[0].name, "big_buf[100]");
        assert_eq!(sliced.children[0].address, 0x2000_0064);
        assert_eq!(sliced.children[3].address, 0x2000_0067);
    }

    #[test]
    fn struct_with_nested_array_defaults_members_checked_and_slices_array_field() {
        let model = struct_with_nested_array_model();
        let mut dialog = CompositeAddDialog::new(
            &model,
            NodeId(0),
            "state".to_owned(),
            "state".to_owned(),
            0x2000_1000,
            "table".to_owned(),
        )
        .unwrap();

        // count (1) + samples[0..32] (32) + bitfield (0) = 33 leaves.
        assert_eq!(dialog.selected_leaf_count(), 33);

        // Uncheck `count` and narrow `samples` to [10..13].
        if let SelectionKind::Composite { children } = &mut dialog.root.kind {
            children[0].checked = false;
            if let SelectionKind::Array {
                slice_start,
                slice_len,
                ..
            } = &mut children[1].kind
            {
                *slice_start = 10;
                *slice_len = 3;
            }
        }
        assert_eq!(dialog.selected_leaf_count(), 3);

        let candidate = dialog.materialize().unwrap();
        assert_eq!(candidate.children.len(), 1);
        let samples = &candidate.children[0];
        assert_eq!(samples.label, "samples");
        assert_eq!(samples.children.len(), 3);
        assert_eq!(samples.children[0].name, "state.samples[10]");
        assert_eq!(samples.children[0].address, 0x2000_1004 + 20);
        assert_eq!(samples.children[2].address, 0x2000_1004 + 24);
    }
}
