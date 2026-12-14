use std::collections::HashSet;

use anyhow::Result;
use gimli::AttributeValue;

use super::fields::{attr_to_string, attr_value_to_i64, attr_value_to_u64, is_declaration};
use super::{DieKey, DwarfContext, ResolvedKind, ResolvedType, TypeDefTag};
use crate::model::ScalarType;

const MAX_TYPE_RESOLVE_DEPTH: usize = 128;

pub(super) fn resolve_type(ctx: &mut DwarfContext<'_>, key: DieKey) -> Result<ResolvedType> {
    if let Some(cached) = ctx.resolved_type_cache.get(&key) {
        return Ok(cached.clone());
    }
    let mut resolving = HashSet::new();
    let (resolved, cycle_hit) = resolve_type_impl(ctx, key, &mut resolving, 0)?;
    if !cycle_hit {
        ctx.resolved_type_cache.insert(key, resolved.clone());
    }
    Ok(resolved)
}

fn resolve_type_impl(
    ctx: &mut DwarfContext<'_>,
    key: DieKey,
    resolving: &mut HashSet<DieKey>,
    depth: usize,
) -> Result<(ResolvedType, bool)> {
    if let Some(cached) = ctx.resolved_type_cache.get(&key) {
        return Ok((cached.clone(), false));
    }
    if depth >= MAX_TYPE_RESOLVE_DEPTH || !resolving.insert(key) {
        return Ok((ResolvedType::opaque(None, None), true));
    }

    let result = resolve_type_uncached(ctx, key, resolving, depth);
    resolving.remove(&key);
    let (resolved, cycle_hit) = result?;
    if !cycle_hit {
        ctx.resolved_type_cache.insert(key, resolved.clone());
    }
    Ok((resolved, cycle_hit))
}

fn resolve_type_uncached(
    ctx: &mut DwarfContext<'_>,
    key: DieKey,
    resolving: &mut HashSet<DieKey>,
    depth: usize,
) -> Result<(ResolvedType, bool)> {
    let (uho, offset) = key;
    let Some(unit) = ctx.unit(uho) else {
        return Ok((ResolvedType::opaque(None, None), false));
    };
    let entry = unit.entry(offset)?;
    let tag = entry.tag();
    let address_size = u64::from(unit.header.address_size());

    match tag {
        // Typedef: bottom-up resolution ensures the outermost typedef name wins.
        gimli::DW_TAG_typedef => {
            let typedef_name = match entry.attr_value(gimli::DW_AT_name)? {
                Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                None => None,
            };
            let next_key = entry
                .attr_value(gimli::DW_AT_type)?
                .and_then(|attr| ctx.follow_die_ref(uho, attr));
            if let Some(next_key) = next_key {
                let (mut inner, cycle_hit) =
                    resolve_type_impl(ctx, next_key, resolving, depth + 1)?;
                inner.name = typedef_name.or(inner.name);
                return Ok((inner, cycle_hit));
            }
            Ok((
                ResolvedType::opaque(typedef_name.or_else(|| Some("void".to_owned())), None),
                false,
            ))
        }

        // Type qualifiers: transparent pass-through.
        gimli::DW_TAG_const_type
        | gimli::DW_TAG_volatile_type
        | gimli::DW_TAG_restrict_type
        | gimli::DW_TAG_atomic_type => {
            let next_key = entry
                .attr_value(gimli::DW_AT_type)?
                .and_then(|attr| ctx.follow_die_ref(uho, attr));
            if let Some(next_key) = next_key {
                return resolve_type_impl(ctx, next_key, resolving, depth + 1);
            }
            Ok((ResolvedType::opaque(Some("void".to_owned()), None), false))
        }

        // Pointer & C++ reference types: pointer-sized scalar, NEVER inheriting inner composite kind.
        gimli::DW_TAG_pointer_type
        | gimli::DW_TAG_reference_type
        | gimli::DW_TAG_rvalue_reference_type => {
            let size = entry
                .attr_value(gimli::DW_AT_byte_size)?
                .and_then(attr_value_to_u64)
                .unwrap_or(address_size);
            let next_key = entry
                .attr_value(gimli::DW_AT_type)?
                .and_then(|attr| ctx.follow_die_ref(uho, attr));
            let (pointee_desc, cycle_hit) = if let Some(next_key) = next_key {
                let (inner, hit) = resolve_type_impl(ctx, next_key, resolving, depth + 1)?;
                (inner.name.unwrap_or_else(|| "<unnamed>".to_owned()), hit)
            } else {
                ("void".to_owned(), false)
            };
            let suffix = match tag {
                gimli::DW_TAG_pointer_type => "*",
                gimli::DW_TAG_reference_type => "&",
                _ => "&&",
            };
            let scalar_type = pointer_scalar_type(size);
            Ok((
                ResolvedType {
                    name: Some(format!("{pointee_desc} {suffix}")),
                    size: Some(size),
                    kind: ResolvedKind::Pointer {
                        pointee_desc,
                        scalar_type,
                    },
                },
                cycle_hit,
            ))
        }

        // Array type: preserves outer-to-inner dimension order and handles flexible/zero-length arrays.
        gimli::DW_TAG_array_type => {
            let next_key = entry
                .attr_value(gimli::DW_AT_type)?
                .and_then(|attr| ctx.follow_die_ref(uho, attr));
            let mut dims = Vec::new();
            let mut strides = Vec::new();
            let mut supported = matches!(
                entry.attr_value(gimli::DW_AT_ordering)?,
                None | Some(AttributeValue::Ordering(gimli::DW_ORD_row_major))
            );
            let mut tree = unit.entries_tree(Some(offset))?;
            let root = tree.root()?;
            let mut children = root.children();
            while let Some(child_node) = children.next()? {
                let child = child_node.entry();
                if child.tag() == gimli::DW_TAG_subrange_type {
                    if dims.len() >= 32 {
                        supported = false;
                        break;
                    }
                    dims.push(subrange_count(child)?);
                    strides.push(array_stride(child)?);
                } else if matches!(
                    child.tag(),
                    gimli::DW_TAG_generic_subrange | gimli::DW_TAG_enumeration_type
                ) {
                    supported = false;
                }
            }

            if let Some(stride) = array_stride(&entry)?
                && let Some(last) = strides.last_mut()
            {
                if last.is_some_and(|value| value != stride) {
                    supported = false;
                }
                *last = Some(stride);
            }
            let declared_size = entry.attr_value(gimli::DW_AT_byte_size)?;
            let (elem_opt, cycle_hit) = if let Some(next_key) = next_key {
                let (inner, hit) = resolve_type_impl(ctx, next_key, resolving, depth + 1)?;
                (Some(inner), hit)
            } else {
                (None, false)
            };

            let base_name = elem_opt
                .as_ref()
                .and_then(|e| e.name.clone())
                .unwrap_or_else(|| "<unnamed>".to_owned());

            // Flexible (`T[]`), empty (`T[0]`), or unknown-element arrays never collapse to a scalar.
            let has_unknown_or_zero =
                dims.is_empty() || dims.iter().any(|d| matches!(d, None | Some(0)));
            if !supported || has_unknown_or_zero || elem_opt.is_none() {
                let dim_suffix = if dims.is_empty() {
                    "[]".to_owned()
                } else {
                    dims.iter()
                        .map(|d| match d {
                            Some(n) => format!("[{n}]"),
                            None => "[]".to_owned(),
                        })
                        .collect::<String>()
                };
                let zero_sized = dims.contains(&Some(0));
                return Ok((
                    ResolvedType {
                        name: Some(format!("{base_name}{dim_suffix}")),
                        size: zero_sized.then_some(0),
                        kind: ResolvedKind::UnsizedArray,
                    },
                    cycle_hit,
                ));
            }

            let concrete_dims: Vec<u64> = dims.into_iter().map(|d| d.unwrap()).collect();
            let mut current = elem_opt.unwrap();
            for i in (0..concrete_dims.len()).rev() {
                let count = concrete_dims[i];
                let stride = strides[i].or(current.size);
                let dim_suffix: String = concrete_dims[i..]
                    .iter()
                    .map(|d| format!("[{d}]"))
                    .collect();
                let layer_name = format!("{base_name}{dim_suffix}");
                let checked = stride.and_then(|stride| {
                    let bytes = current.size?;
                    if bytes == 0 || stride < bytes {
                        return None;
                    }
                    let total = stride.checked_mul(count)?;
                    if i == 0
                        && declared_size.is_some_and(|attr| attr_value_to_u64(attr) != Some(total))
                    {
                        return None;
                    }
                    Some((stride, total))
                });
                let Some((stride, total_size)) = checked else {
                    return Ok((
                        ResolvedType {
                            name: Some(layer_name),
                            size: None,
                            kind: ResolvedKind::UnsizedArray,
                        },
                        cycle_hit,
                    ));
                };
                current = ResolvedType {
                    name: Some(layer_name),
                    size: Some(total_size),
                    kind: ResolvedKind::Array {
                        element: Box::new(current),
                        count,
                        stride,
                    },
                };
            }
            Ok((current, cycle_hit))
        }

        // Struct / Union / Class: resolves forward declarations using scoped TypeDefIndex.
        gimli::DW_TAG_structure_type | gimli::DW_TAG_union_type | gimli::DW_TAG_class_type => {
            let def_tag = TypeDefTag::from_dw_tag(tag).expect("composite tag");
            let composite_kind = def_tag.to_composite_kind().expect("composite kind");
            let name = match entry.attr_value(gimli::DW_AT_name)? {
                Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                None => None,
            };
            if is_declaration(&entry)?
                && let Some(ref decl_name) = name
            {
                let scope = ctx.die_scope(key).to_owned();
                if let Some(def) = ctx.type_defs.get(&scope, def_tag, decl_name) {
                    return Ok((
                        ResolvedType {
                            name,
                            size: Some(def.byte_size),
                            kind: ResolvedKind::Composite {
                                kind: composite_kind,
                                def_unit_header_offset: def.unit_header_offset,
                                def_unit_offset: def.unit_offset,
                            },
                        },
                        false,
                    ));
                }
            }
            let size = entry
                .attr_value(gimli::DW_AT_byte_size)?
                .and_then(attr_value_to_u64);
            Ok((
                ResolvedType {
                    name,
                    size,
                    kind: ResolvedKind::Composite {
                        kind: composite_kind,
                        def_unit_header_offset: uho,
                        def_unit_offset: offset,
                    },
                },
                false,
            ))
        }

        // Enumeration: resolves forward decls, underlying DW_AT_type, DW_AT_encoding, or signed enumerators.
        gimli::DW_TAG_enumeration_type => {
            let name = match entry.attr_value(gimli::DW_AT_name)? {
                Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                None => None,
            };
            if is_declaration(&entry)?
                && let Some(ref decl_name) = name
            {
                let scope = ctx.die_scope(key).to_owned();
                if let Some(def) = ctx.type_defs.get(&scope, TypeDefTag::Enum, decl_name) {
                    let def_key = (def.unit_header_offset, def.unit_offset);
                    if def_key != key {
                        let (mut resolved, hit) =
                            resolve_type_impl(ctx, def_key, resolving, depth + 1)?;
                        if resolved.name.is_none() {
                            resolved.name = name;
                        }
                        return Ok((resolved, hit));
                    }
                }
            }

            let own_size = entry
                .attr_value(gimli::DW_AT_byte_size)?
                .and_then(attr_value_to_u64);
            let own_encoding = match entry.attr_value(gimli::DW_AT_encoding)? {
                Some(AttributeValue::Encoding(enc)) => Some(enc),
                _ => None,
            };
            let underlying_key = entry
                .attr_value(gimli::DW_AT_type)?
                .and_then(|attr| ctx.follow_die_ref(uho, attr));

            let has_negative_enumerator = if underlying_key.is_none() && own_encoding.is_none() {
                let mut neg = false;
                let mut tree = unit.entries_tree(Some(offset))?;
                let root = tree.root()?;
                let mut children = root.children();
                while let Some(child_node) = children.next()? {
                    let child = child_node.entry();
                    if child.tag() == gimli::DW_TAG_enumerator
                        && let Some(AttributeValue::Sdata(v)) =
                            child.attr_value(gimli::DW_AT_const_value)?
                        && v < 0
                    {
                        neg = true;
                        break;
                    }
                }
                neg
            } else {
                false
            };

            let (scalar_type, final_size, cycle_hit) = if let Some(u_key) = underlying_key {
                let (underlying, hit) = resolve_type_impl(ctx, u_key, resolving, depth + 1)?;
                let st = match underlying.kind {
                    ResolvedKind::Scalar(st) => st,
                    _ => own_size
                        .map(unsigned_scalar_for_size)
                        .unwrap_or(ScalarType::Other),
                };
                (st, own_size.or(underlying.size), hit)
            } else if let Some(enc) = own_encoding {
                (
                    base_type_encoding_to_scalar(enc, own_size.unwrap_or(0)),
                    own_size,
                    false,
                )
            } else {
                let sz = own_size.unwrap_or(0);
                let st = if has_negative_enumerator {
                    signed_scalar_for_size(sz)
                } else {
                    unsigned_scalar_for_size(sz)
                };
                (st, own_size, false)
            };

            Ok((
                ResolvedType {
                    name,
                    size: final_size,
                    kind: ResolvedKind::Scalar(scalar_type),
                },
                cycle_hit,
            ))
        }

        // Base type: driven strictly by DW_AT_encoding + DW_AT_byte_size (zero string heuristics).
        gimli::DW_TAG_base_type => {
            let name = match entry.attr_value(gimli::DW_AT_name)? {
                Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                None => None,
            };
            let size = entry
                .attr_value(gimli::DW_AT_byte_size)?
                .and_then(attr_value_to_u64);
            let encoding = match entry.attr_value(gimli::DW_AT_encoding)? {
                Some(AttributeValue::Encoding(enc)) => Some(enc),
                _ => None,
            };
            let scalar_type = match (encoding, size) {
                (Some(enc), Some(sz)) => base_type_encoding_to_scalar(enc, sz),
                _ => ScalarType::Other,
            };
            Ok((
                ResolvedType {
                    name,
                    size,
                    kind: ResolvedKind::Scalar(scalar_type),
                },
                false,
            ))
        }

        // Subroutines, ptr-to-member, unspecified types, etc.
        _ => {
            let name = entry
                .attr_value(gimli::DW_AT_name)
                .ok()
                .flatten()
                .and_then(|attr| attr_to_string(ctx.dwarf, unit, attr));
            let size = entry
                .attr_value(gimli::DW_AT_byte_size)
                .ok()
                .flatten()
                .and_then(attr_value_to_u64);
            Ok((ResolvedType::opaque(name, size), false))
        }
    }
}

/// None means contiguous. An explicitly unsupported stride must fail the
/// minimum element width check rather than fall back to a guessed address.
fn array_stride(
    entry: &gimli::DebuggingInformationEntry<gimli::EndianSlice<gimli::RunTimeEndian>>,
) -> Result<Option<u64>> {
    let bytes = entry.attr_value(gimli::DW_AT_byte_stride)?;
    let bits = entry.attr_value(gimli::DW_AT_bit_stride)?;
    Ok(match (bytes, bits) {
        (None, None) => None,
        (Some(n), None) => Some(attr_value_to_u64(n).unwrap_or(0)),
        (None, Some(n)) => Some(attr_value_to_u64(n).filter(|v| v % 8 == 0).unwrap_or(0) / 8),
        _ => Some(0),
    })
}

fn subrange_count(
    entry: &gimli::DebuggingInformationEntry<gimli::EndianSlice<gimli::RunTimeEndian>>,
) -> Result<Option<u64>> {
    // Static SymbolPath indices are always zero-based.
    if let Some(lower) = entry.attr_value(gimli::DW_AT_lower_bound)?
        && attr_value_to_i64(lower) != Some(0)
    {
        return Ok(None);
    }
    if let Some(attr) = entry.attr_value(gimli::DW_AT_count)? {
        return Ok(attr_value_to_u64(attr));
    }
    Ok(match entry.attr_value(gimli::DW_AT_upper_bound)? {
        Some(AttributeValue::Sdata(-1)) => Some(0),
        Some(upper) => attr_value_to_u64(upper).and_then(|n| n.checked_add(1)),
        None => None,
    })
}

pub(super) fn base_type_encoding_to_scalar(encoding: gimli::DwAte, byte_size: u64) -> ScalarType {
    match encoding {
        gimli::DW_ATE_signed | gimli::DW_ATE_signed_char => signed_scalar_for_size(byte_size),
        gimli::DW_ATE_unsigned
        | gimli::DW_ATE_unsigned_char
        | gimli::DW_ATE_boolean
        | gimli::DW_ATE_UTF
        | gimli::DW_ATE_address => unsigned_scalar_for_size(byte_size),
        gimli::DW_ATE_float => match byte_size {
            4 => ScalarType::Float,
            8 => ScalarType::Double,
            _ => ScalarType::Other,
        },
        _ => ScalarType::Other,
    }
}

fn signed_scalar_for_size(byte_size: u64) -> ScalarType {
    match byte_size {
        1 => ScalarType::I8,
        2 => ScalarType::I16,
        4 => ScalarType::I32,
        8 => ScalarType::I64,
        _ => ScalarType::Other,
    }
}

fn unsigned_scalar_for_size(byte_size: u64) -> ScalarType {
    match byte_size {
        1 => ScalarType::U8,
        2 => ScalarType::U16,
        4 => ScalarType::U32,
        8 => ScalarType::U64,
        _ => ScalarType::Other,
    }
}

pub(super) fn pointer_scalar_type(byte_size: u64) -> ScalarType {
    unsigned_scalar_for_size(byte_size)
}
