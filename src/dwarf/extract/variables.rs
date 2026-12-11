use std::collections::HashSet;

use anyhow::Result;

use super::fields::struct_fields;
use super::{DieKey, DwarfContext, ResolvedKind, ResolvedType};
use crate::dwarf::model::{DwarfNode, NodeId, NodeKind, NodeLocation};

const MAX_NODE_TREE_DEPTH: usize = 64;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_node_in_arena(
    ctx: &mut DwarfContext<'_>,
    nodes: &mut Vec<DwarfNode>,
    parent: Option<NodeId>,
    name: String,
    location: NodeLocation,
    resolved: &ResolvedType,
    visited: &mut HashSet<DieKey>,
    depth: usize,
) -> Result<NodeId> {
    let my_id = NodeId(nodes.len());
    let type_name = resolved
        .name
        .clone()
        .unwrap_or_else(|| "<unnamed-type>".to_owned());
    let size = u32::try_from(resolved.size.unwrap_or(0)).unwrap_or(u32::MAX);

    let initial_kind = match &resolved.kind {
        ResolvedKind::Scalar(scalar_type) => NodeKind::Scalar {
            scalar_type: *scalar_type,
        },
        ResolvedKind::Pointer {
            pointee_desc,
            scalar_type,
        } => NodeKind::Pointer {
            pointee_desc: pointee_desc.clone(),
            scalar_type: *scalar_type,
        },
        ResolvedKind::Composite { kind, .. } => NodeKind::Composite { kind: *kind },
        ResolvedKind::Array { .. } => NodeKind::Other, // patched once prototype child NodeId is allocated
        ResolvedKind::UnsizedArray | ResolvedKind::Other => NodeKind::Other,
    };

    nodes.push(DwarfNode {
        id: my_id,
        parent,
        name,
        type_name,
        kind: initial_kind,
        location,
        size,
        children: Vec::new(),
    });

    if depth >= MAX_NODE_TREE_DEPTH {
        return Ok(my_id);
    }

    match &resolved.kind {
        ResolvedKind::Composite {
            def_unit_header_offset,
            def_unit_offset,
            ..
        } => {
            let key = (*def_unit_header_offset, *def_unit_offset);
            if visited.insert(key) {
                let mut inherit_visited = HashSet::new();
                let fields = struct_fields(
                    ctx,
                    *def_unit_header_offset,
                    *def_unit_offset,
                    &mut inherit_visited,
                )?;
                let mut children = Vec::with_capacity(fields.len());
                for field in fields {
                    let field_name = field.name.unwrap_or_else(|| "<unnamed>".to_owned());
                    if let Some((bit_offset, bit_size)) = field.bitfield {
                        let child_id = NodeId(nodes.len());
                        let field_type_name = field
                            .type_ref
                            .name
                            .clone()
                            .unwrap_or_else(|| "<unnamed-type>".to_owned());
                        let field_size =
                            u32::try_from(field.type_ref.size.unwrap_or(0)).unwrap_or(0);
                        nodes.push(DwarfNode {
                            id: child_id,
                            parent: Some(my_id),
                            name: field_name,
                            type_name: format!("{field_type_name} : {bit_size}"),
                            kind: NodeKind::Bitfield {
                                bit_offset,
                                bit_size,
                            },
                            location: NodeLocation::FieldOffset(field.offset),
                            size: field_size,
                            children: Vec::new(),
                        });
                        children.push(child_id);
                    } else {
                        let child_id = build_node_in_arena(
                            ctx,
                            nodes,
                            Some(my_id),
                            field_name,
                            NodeLocation::FieldOffset(field.offset),
                            &field.type_ref,
                            visited,
                            depth + 1,
                        )?;
                        children.push(child_id);
                    }
                }
                visited.remove(&key);
                nodes[my_id.0].children = children;
            }
        }
        ResolvedKind::Array {
            element,
            count,
            stride,
        } => {
            // Pass the SAME `visited` set through array elements so cyclic struct->array->struct
            // definitions cannot cause stack overflow.
            let elem_id = build_node_in_arena(
                ctx,
                nodes,
                Some(my_id),
                "[0]".to_owned(),
                NodeLocation::ArrayPrototype,
                element,
                visited,
                depth + 1,
            )?;
            nodes[my_id.0].kind = NodeKind::Array {
                element: elem_id,
                count: *count,
                stride: *stride,
            };
            nodes[my_id.0].children = vec![elem_id];
        }
        ResolvedKind::Scalar(_)
        | ResolvedKind::Pointer { .. }
        | ResolvedKind::UnsizedArray
        | ResolvedKind::Other => {}
    }

    Ok(my_id)
}
