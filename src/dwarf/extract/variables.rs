use super::*;

use super::fields::*;
pub(super) fn build_variable_node(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    variable_name: &str,
    type_ref: &TypeRef,
    address: u64,
    type_defs: &HashMap<String, TypeDefInfo>,
    next_id: &mut usize,
) -> Result<TreeNode> {
    *next_id += 1;
    let my_id = *next_id;
    let type_name = type_ref
        .name
        .clone()
        .unwrap_or_else(|| "<unnamed-type>".to_string());
    let size = type_ref.size.unwrap_or(0) as u32;
    let mut basic_type =
        type_name_to_basic_type(&type_name, type_ref.size.unwrap_or(0), type_ref.kind);

    let mut children = Vec::new();
    if matches!(
        type_ref.kind,
        TypeKind::Struct | TypeKind::Union | TypeKind::Class
    ) {
        let fields = struct_fields(dwarf, type_ref, type_defs)?;
        let mut root_visited = BTreeSet::new();
        let key = (type_ref.unit_header_offset, type_ref.unit_offset);
        root_visited.insert(key);
        for field in fields {
            children.push(build_field_node(
                dwarf,
                unit,
                &field,
                address,
                &root_visited,
                type_defs,
                next_id,
            )?);
        }
    }
    if let Some(elem) = type_ref.element_type.as_deref() {
        let mut elem_child = build_variable_node(dwarf, unit, "[0]", elem, 0, type_defs, next_id)?;
        elem_child.parent_id = Some(my_id);
        let elem_size_u64 = elem.size.unwrap_or(0);
        let total = type_ref.size.unwrap_or(0);
        if elem_size_u64 > 0 && total > 0 {
            basic_type = BasicType::ArrayElem(
                Box::new(elem_child.basic_type.clone()),
                total / elem_size_u64,
            );
        }
        children.push(elem_child);
    }
    for child in &mut children {
        child.parent_id = Some(my_id);
    }

    Ok(TreeNode {
        id: my_id,
        parent_id: None,
        name: variable_name.to_string(),
        type_name,
        basic_type,
        address,
        size,
        children,
    })
}

pub(super) fn build_field_node(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    field: &FieldInfo,
    _parent_address: u64,
    visited: &BTreeSet<VisitedKey>,
    type_defs: &HashMap<String, TypeDefInfo>,
    next_id: &mut usize,
) -> Result<TreeNode> {
    *next_id += 1;
    let my_id = *next_id;
    let name = field
        .name
        .clone()
        .unwrap_or_else(|| "<unnamed>".to_string());
    let type_name = field
        .type_ref
        .name
        .clone()
        .unwrap_or_else(|| "<unnamed-type>".to_string());
    let address = field.offset;
    let size = field.type_ref.size.unwrap_or(0) as u32;
    let mut basic_type = type_name_to_basic_type(
        &type_name,
        field.type_ref.size.unwrap_or(0),
        field.type_ref.kind,
    );

    let mut children = Vec::new();
    if matches!(
        field.type_ref.kind,
        TypeKind::Struct | TypeKind::Union | TypeKind::Class
    ) {
        let key = (
            field.type_ref.unit_header_offset,
            field.type_ref.unit_offset,
        );
        if !visited.contains(&key) {
            let mut nested_visited = visited.clone();
            nested_visited.insert(key);
            let nested_fields = struct_fields(dwarf, &field.type_ref, type_defs)?;
            for nested in nested_fields {
                children.push(build_field_node(
                    dwarf,
                    unit,
                    &nested,
                    0,
                    &nested_visited,
                    type_defs,
                    next_id,
                )?);
            }
        }
    }
    if let Some(elem) = field.type_ref.element_type.as_deref() {
        let mut elem_child = build_variable_node(dwarf, unit, "[0]", elem, 0, type_defs, next_id)?;
        elem_child.parent_id = Some(my_id);
        let elem_size_u64 = elem.size.unwrap_or(0);
        let total = field.type_ref.size.unwrap_or(0);
        if elem_size_u64 > 0 && total > 0 {
            basic_type = BasicType::ArrayElem(
                Box::new(elem_child.basic_type.clone()),
                total / elem_size_u64,
            );
        }
        children.push(elem_child);
    }
    for child in &mut children {
        child.parent_id = Some(my_id);
    }

    Ok(TreeNode {
        id: my_id,
        parent_id: None,
        name,
        type_name,
        basic_type,
        address,
        size,
        children,
    })
}
