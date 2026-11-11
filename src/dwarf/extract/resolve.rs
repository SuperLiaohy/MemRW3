use super::*;

use super::cus::*;
use super::fields::*;
pub(super) fn resolve_type(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    offset: UnitOffset,
    unit_header_offset: UnitSectionOffset,
    type_defs: &HashMap<String, TypeDefInfo>,
) -> Result<TypeRef> {
    resolve_type_impl(dwarf, unit, offset, unit_header_offset, None, type_defs)
}

pub(super) fn resolve_type_impl(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    offset: UnitOffset,
    unit_header_offset: UnitSectionOffset,
    outer_name: Option<String>,
    type_defs: &HashMap<String, TypeDefInfo>,
) -> Result<TypeRef> {
    let entry = unit.entry(offset)?;

    match entry.tag() {
        // Follow typedef: preserve the alias name, recurse for size/kind
        gimli::DW_TAG_typedef => {
            let typedef_name = match entry.attr_value(gimli::DW_AT_name)? {
                Some(attr) => attr_to_string(dwarf, unit, attr)?,
                None => None,
            };
            // Prefer the outermost typedef name
            let effective_name = typedef_name.or(outer_name);
            if let Some(attr) = entry.attr_value(gimli::DW_AT_type)? {
                if let Some((next, uho, pre)) = follow_type_attr_or_resolve(
                    dwarf,
                    unit,
                    unit_header_offset,
                    attr,
                    effective_name.clone(),
                    type_defs,
                )? {
                    if let Some(typeref) = pre {
                        return Ok(typeref);
                    }
                    return resolve_type_impl(dwarf, unit, next, uho, effective_name, type_defs);
                }
            }
            Ok(TypeRef {
                name: effective_name.or_else(|| Some("<unnamed-typedef>".to_string())),
                size: None,
                kind: TypeKind::Other,
                unit_offset: offset,
                unit_header_offset,
                element_type: None,
            })
        }

        // Pointer type: "element_type *"
        gimli::DW_TAG_pointer_type => {
            let size = entry
                .attr_value(gimli::DW_AT_byte_size)?
                .and_then(|a| attr_value_to_u64(a))
                .or(Some(u64::from(unit.header.address_size())));
            let pointed_name = if let Some(attr) = entry.attr_value(gimli::DW_AT_type)? {
                if let Some((next, uho, pre)) = follow_type_attr_or_resolve(
                    dwarf,
                    unit,
                    unit_header_offset,
                    attr,
                    None,
                    type_defs,
                )? {
                    let inner = if let Some(typeref) = pre {
                        typeref
                    } else {
                        resolve_type_impl(dwarf, unit, next, uho, None, type_defs)?
                    };
                    inner.name.unwrap_or_else(|| "<unnamed>".to_string())
                } else {
                    "<unnamed>".to_string()
                }
            } else {
                "void".to_string()
            };
            Ok(TypeRef {
                name: Some(format!("{} *", pointed_name)),
                size: size.or(Some(u64::from(unit.header.address_size()))),
                kind: TypeKind::Other,
                unit_offset: offset,
                unit_header_offset,
                element_type: None,
            })
        }

        // Const / volatile: transparent pass-through
        gimli::DW_TAG_const_type | gimli::DW_TAG_volatile_type => {
            if let Some(attr) = entry.attr_value(gimli::DW_AT_type)? {
                if let Some((next, uho, pre)) = follow_type_attr_or_resolve(
                    dwarf,
                    unit,
                    unit_header_offset,
                    attr,
                    outer_name.clone(),
                    type_defs,
                )? {
                    if let Some(typeref) = pre {
                        return Ok(typeref);
                    }
                    return resolve_type_impl(dwarf, unit, next, uho, outer_name, type_defs);
                }
            }
            Ok(TypeRef {
                name: outer_name.or_else(|| Some("<unnamed>".to_string())),
                size: None,
                kind: TypeKind::Other,
                unit_offset: offset,
                unit_header_offset,
                element_type: None,
            })
        }

        // Reference type: "T &"
        gimli::DW_TAG_reference_type => {
            let inner = if let Some(attr) = entry.attr_value(gimli::DW_AT_type)? {
                if let Some((next, uho, pre)) = follow_type_attr_or_resolve(
                    dwarf,
                    unit,
                    unit_header_offset,
                    attr,
                    outer_name.clone(),
                    type_defs,
                )? {
                    if let Some(typeref) = pre {
                        typeref
                    } else {
                        resolve_type_impl(dwarf, unit, next, uho, outer_name, type_defs)?
                    }
                } else {
                    TypeRef {
                        name: outer_name.or_else(|| Some("<unnamed>".to_string())),
                        size: None,
                        kind: TypeKind::Other,
                        unit_offset: offset,
                        unit_header_offset,
                        element_type: None,
                    }
                }
            } else {
                TypeRef {
                    name: outer_name.or_else(|| Some("<unnamed>".to_string())),
                    size: None,
                    kind: TypeKind::Other,
                    unit_offset: offset,
                    unit_header_offset,
                    element_type: None,
                }
            };
            let inner_name = inner
                .name
                .clone()
                .unwrap_or_else(|| "<unnamed>".to_string());
            Ok(TypeRef {
                name: Some(format!("{} &", inner_name)),
                size: Some(u64::from(unit.header.address_size())),
                kind: inner.kind,
                unit_offset: offset,
                unit_header_offset,
                element_type: None,
            })
        }

        // Rvalue reference type: "T &&"
        gimli::DW_TAG_rvalue_reference_type => {
            let inner = if let Some(attr) = entry.attr_value(gimli::DW_AT_type)? {
                if let Some((next, uho, pre)) = follow_type_attr_or_resolve(
                    dwarf,
                    unit,
                    unit_header_offset,
                    attr,
                    outer_name.clone(),
                    type_defs,
                )? {
                    if let Some(typeref) = pre {
                        typeref
                    } else {
                        resolve_type_impl(dwarf, unit, next, uho, outer_name, type_defs)?
                    }
                } else {
                    TypeRef {
                        name: outer_name.or_else(|| Some("<unnamed>".to_string())),
                        size: None,
                        kind: TypeKind::Other,
                        unit_offset: offset,
                        unit_header_offset,
                        element_type: None,
                    }
                }
            } else {
                TypeRef {
                    name: outer_name.or_else(|| Some("<unnamed>".to_string())),
                    size: None,
                    kind: TypeKind::Other,
                    unit_offset: offset,
                    unit_header_offset,
                    element_type: None,
                }
            };
            let inner_name = inner
                .name
                .clone()
                .unwrap_or_else(|| "<unnamed>".to_string());
            Ok(TypeRef {
                name: Some(format!("{} &&", inner_name)),
                size: Some(u64::from(unit.header.address_size())),
                kind: inner.kind,
                unit_offset: offset,
                unit_header_offset,
                element_type: None,
            })
        }

        // Array type: construct "uint8_t[N]" name
        gimli::DW_TAG_array_type => {
            let (element_type_ref, elem_name, elem_size) =
                if let Some(attr) = entry.attr_value(gimli::DW_AT_type)? {
                    if let Some((next, uho, pre)) = follow_type_attr_or_resolve(
                        dwarf,
                        unit,
                        unit_header_offset,
                        attr,
                        None,
                        type_defs,
                    )? {
                        let inner = if let Some(typeref) = pre {
                            typeref
                        } else {
                            resolve_type_impl(dwarf, unit, next, uho, None, type_defs)?
                        };
                        let elem_name = inner
                            .name
                            .clone()
                            .unwrap_or_else(|| "<unnamed>".to_string());
                        let elem_size = inner.size;
                        (Some(inner), elem_name, elem_size)
                    } else {
                        (None, "<unnamed>".to_string(), None)
                    }
                } else {
                    (None, "<unnamed>".to_string(), None)
                };

            // Read subrange children for array dimensions
            let mut dims = Vec::new();
            let mut total_size = elem_size.unwrap_or(0);
            // Use a ref instead of moving offset
            let array_offset = offset;
            let mut tree = unit.entries_tree(Some(array_offset))?;
            let root = tree.root()?;
            let mut children = root.children();
            while let Some(child_node) = children.next()? {
                let child = child_node.entry();
                if child.tag() == gimli::DW_TAG_subrange_type {
                    let count = match child.attr_value(gimli::DW_AT_upper_bound)? {
                        Some(attr) => attr_value_to_u64(attr).map(|v| v + 1),
                        None => child
                            .attr_value(gimli::DW_AT_count)?
                            .and_then(|a| attr_value_to_u64(a)),
                    };
                    if let Some(c) = count {
                        dims.push(c);
                        total_size *= c;
                    }
                }
            }

            // Build nested TypeRefs for multi-dimensional arrays.
            // dims are ordered outer→inner; we wrap from inner→outer.
            let array_type = if let Some(inner) = element_type_ref {
                let mut current = inner;
                for &count in dims.iter().rev() {
                    let elem_name = current
                        .name
                        .clone()
                        .unwrap_or_else(|| "<unnamed>".to_string());
                    let elem_size = current.size.unwrap_or(0);
                    current = TypeRef {
                        name: Some(format!("{}[{}]", elem_name, count)),
                        size: Some(elem_size * count),
                        kind: TypeKind::Other,
                        unit_offset: offset,
                        unit_header_offset,
                        element_type: Some(Box::new(current)),
                    };
                }
                current
            } else {
                let array_name = if dims.is_empty() {
                    format!("{}[]", elem_name)
                } else {
                    let dims_str = dims
                        .iter()
                        .map(|d| d.to_string())
                        .collect::<Vec<_>>()
                        .join("][");
                    format!("{}[{}]", elem_name, dims_str)
                };
                TypeRef {
                    name: Some(array_name),
                    size: Some(total_size),
                    kind: TypeKind::Other,
                    unit_offset: offset,
                    unit_header_offset,
                    element_type: None,
                }
            };
            Ok(array_type)
        }

        // Struct / union / class: read name, size, kind. Use outer typedef name if inner is unnamed.
        gimli::DW_TAG_structure_type
        | gimli::DW_TAG_union_type
        | gimli::DW_TAG_class_type
        | gimli::DW_TAG_enumeration_type => {
            let is_decl = matches!(
                entry.attr_value(gimli::DW_AT_declaration)?,
                Some(AttributeValue::Flag(true))
            );
            if is_decl {
                let inner_name = match entry.attr_value(gimli::DW_AT_name)? {
                    Some(attr) => attr_to_string(dwarf, unit, attr)?,
                    None => None,
                };
                if let Some(def_name) = &inner_name {
                    if let Some(def) = type_defs.get(def_name) {
                        let name = inner_name.or(outer_name);
                        return Ok(TypeRef {
                            name,
                            size: Some(def.byte_size),
                            kind: match entry.tag() {
                                gimli::DW_TAG_structure_type => TypeKind::Struct,
                                gimli::DW_TAG_union_type => TypeKind::Union,
                                gimli::DW_TAG_class_type => TypeKind::Class,
                                _ => TypeKind::Other,
                            },
                            unit_offset: def.unit_offset,
                            unit_header_offset: def.unit_header_offset,
                            element_type: None,
                        });
                    }
                }
            }
            let inner_name = match entry.attr_value(gimli::DW_AT_name)? {
                Some(attr) => attr_to_string(dwarf, unit, attr)?,
                None => None,
            };
            let name = inner_name.or(outer_name);

            let size = {
                let attr = entry.attr_value(gimli::DW_AT_byte_size)?;
                attr.and_then(attr_value_to_u64)
            };
            let kind = match entry.tag() {
                gimli::DW_TAG_structure_type => TypeKind::Struct,
                gimli::DW_TAG_union_type => TypeKind::Union,
                gimli::DW_TAG_class_type => TypeKind::Class,
                _ => TypeKind::Other,
            };
            Ok(TypeRef {
                name,
                size,
                kind,
                unit_offset: offset,
                unit_header_offset,
                element_type: None,
            })
        }

        // Base type (int, float, char, ...) or anything else
        _ => {
            let name = entry
                .attr_value(gimli::DW_AT_name)
                .ok()
                .flatten()
                .and_then(|attr| attr_to_string(dwarf, unit, attr).ok().flatten())
                .or(outer_name);
            let size = entry
                .attr_value(gimli::DW_AT_byte_size)
                .ok()
                .flatten()
                .and_then(attr_value_to_u64);
            let kind = match entry.tag() {
                gimli::DW_TAG_structure_type => TypeKind::Struct,
                gimli::DW_TAG_union_type => TypeKind::Union,
                gimli::DW_TAG_class_type => TypeKind::Class,
                _ => TypeKind::Other,
            };
            Ok(TypeRef {
                name,
                size,
                kind,
                unit_offset: offset,
                unit_header_offset,
                element_type: None,
            })
        }
    }
}
