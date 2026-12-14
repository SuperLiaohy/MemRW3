use std::collections::HashSet;

use anyhow::Result;
use gimli::{
    AttributeValue, DebuggingInformationEntry, Dwarf, EndianSlice, RunTimeEndian, Unit, UnitOffset,
    UnitSectionOffset,
};

use super::resolve::resolve_type;
use super::{DieKey, DwarfContext, FieldInfo, ResolvedKind, ResolvedType};
use crate::dwarf::model::CompositeKind;

pub(super) fn attr_value_to_u64(attr: AttributeValue<EndianSlice<RunTimeEndian>>) -> Option<u64> {
    match attr {
        AttributeValue::Udata(v) => Some(v),
        AttributeValue::Data1(v) => Some(u64::from(v)),
        AttributeValue::Data2(v) => Some(u64::from(v)),
        AttributeValue::Data4(v) => Some(u64::from(v)),
        AttributeValue::Data8(v) => Some(v),
        AttributeValue::Sdata(v) if v >= 0 => Some(v as u64),
        _ => None,
    }
}

pub(super) fn attr_value_to_i64(attr: AttributeValue<EndianSlice<RunTimeEndian>>) -> Option<i64> {
    match attr {
        AttributeValue::Sdata(v) => Some(v),
        AttributeValue::Udata(v) => i64::try_from(v).ok(),
        AttributeValue::Data1(v) => Some(i64::from(v)),
        AttributeValue::Data2(v) => Some(i64::from(v)),
        AttributeValue::Data4(v) => Some(i64::from(v)),
        AttributeValue::Data8(v) => i64::try_from(v).ok(),
        _ => None,
    }
}

/// Extract a static memory address from `DW_AT_location`.
/// Supports `Exprloc`, DWARF 2/3 `Block`, and single-entry `LocationListsRef`,
/// allowing `DW_OP_addr` / `DW_OP_addrx` optionally followed by `DW_OP_plus_uconst`.
pub(super) struct StaticLocation {
    pub base: u64,
    pub address: u64,
}

pub(super) fn location_address(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
) -> Result<Option<StaticLocation>> {
    let Some(attr) = entry.attr_value(gimli::DW_AT_location)? else {
        return Ok(None);
    };
    let expr = match attr {
        AttributeValue::Exprloc(expr) => expr,
        AttributeValue::Block(data) => gimli::Expression(data),
        AttributeValue::LocationListsRef(offset) => {
            let mut locs = dwarf.locations(unit, offset)?;
            let Some(first) = locs.next()? else {
                return Ok(None);
            };
            if locs.next()?.is_some() {
                // Multi-range location list is not a single static address.
                return Ok(None);
            }
            first.data
        }
        _ => return Ok(None),
    };

    evaluate_static_location_expr(dwarf, unit, expr)
}

fn evaluate_static_location_expr(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    expr: gimli::Expression<EndianSlice<RunTimeEndian>>,
) -> Result<Option<StaticLocation>> {
    let mut ops = expr.operations(unit.encoding());
    let Some(first) = ops.next()? else {
        return Ok(None);
    };
    let base = match first {
        gimli::Operation::Address { address } => address,
        gimli::Operation::AddressIndex { index } => {
            match dwarf
                .debug_addr
                .get_address(unit.encoding().address_size, unit.addr_base, index)
            {
                Ok(address) => address,
                Err(_) => return Ok(None),
            }
        }
        _ => return Ok(None),
    };

    match ops.next()? {
        None => Ok(Some(StaticLocation {
            base,
            address: base,
        })),
        Some(gimli::Operation::PlusConstant { value }) => {
            if ops.next()?.is_some() {
                return Ok(None);
            }
            Ok(base
                .checked_add(value)
                .map(|address| StaticLocation { base, address }))
        }
        Some(_) => Ok(None),
    }
}

pub(super) fn is_declaration(
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
) -> Result<bool> {
    Ok(matches!(
        entry.attr_value(gimli::DW_AT_declaration)?,
        Some(AttributeValue::Flag(true))
    ))
}

pub(super) fn is_external(
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
) -> Result<bool> {
    Ok(matches!(
        entry.attr_value(gimli::DW_AT_external)?,
        Some(AttributeValue::Flag(true))
    ))
}

/// Collect and cache all non-static members (including inherited fields) of a struct/union/class.
/// Uses `visited` to break cyclic `DW_TAG_inheritance` graphs safely.
pub(super) fn struct_fields(
    ctx: &mut DwarfContext<'_>,
    def_uho: UnitSectionOffset,
    def_uo: UnitOffset,
    visited: &mut HashSet<DieKey>,
) -> Result<Vec<FieldInfo>> {
    let key = (def_uho, def_uo);
    if let Some(cached) = ctx.fields_cache.get(&key) {
        return Ok(cached.clone());
    }
    if visited.len() >= 64 || !visited.insert(key) {
        return Ok(Vec::new());
    }

    let result = collect_fields_uncached(ctx, def_uho, def_uo, visited);
    visited.remove(&key);
    let fields = result?;
    // Only cache when at top-level or non-cyclic traversal completes cleanly.
    ctx.fields_cache.insert(key, fields.clone());
    Ok(fields)
}

enum RawMemberItem {
    Member {
        name: Option<String>,
        offset: u64,
        bitfield: Option<(u64, u64)>,
        type_key: Option<DieKey>,
    },
    Inheritance {
        base_offset: u64,
        type_key: DieKey,
    },
}

fn collect_fields_uncached(
    ctx: &mut DwarfContext<'_>,
    def_uho: UnitSectionOffset,
    def_uo: UnitOffset,
    visited: &mut HashSet<DieKey>,
) -> Result<Vec<FieldInfo>> {
    // First pass over the immediate DIE children while borrowing `ctx.unit(def_uho)` immutably.
    let (raw_items, bytes) = {
        let Some(unit) = ctx.unit(def_uho) else {
            return Ok(Vec::new());
        };
        let mut tree = unit.entries_tree(Some(def_uo))?;
        let root = tree.root()?;
        let Some(bytes) = root
            .entry()
            .attr_value(gimli::DW_AT_byte_size)?
            .and_then(attr_value_to_u64)
            .filter(|&size| size > 0)
        else {
            return Ok(Vec::new());
        };
        let container_tag = root.entry().tag();
        let mut items = Vec::new();
        let mut children = root.children();
        while let Some(child) = children.next()? {
            let entry = child.entry();
            match entry.tag() {
                gimli::DW_TAG_member => {
                    // C++ static class members are declarations/external symbols, not instance fields.
                    if is_declaration(entry)? || is_external(entry)? {
                        continue;
                    }
                    let name = match entry.attr_value(gimli::DW_AT_name)? {
                        Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                        None => None,
                    };
                    let Some((offset, bitfield)) = member_layout(unit, entry, container_tag)?
                    else {
                        continue;
                    };
                    let type_key = entry
                        .attr_value(gimli::DW_AT_type)?
                        .and_then(|attr| ctx.follow_die_ref(def_uho, attr));
                    items.push(RawMemberItem::Member {
                        name,
                        offset,
                        bitfield,
                        type_key,
                    });
                }
                gimli::DW_TAG_inheritance => {
                    // Skip virtual base classes whose offset requires runtime vtable lookup.
                    if let Some(AttributeValue::Virtuality(v)) =
                        entry.attr_value(gimli::DW_AT_virtuality)?
                        && v != gimli::DW_VIRTUALITY_none
                    {
                        continue;
                    }
                    let Some(base_offset) = member_offset(unit, entry, container_tag)? else {
                        continue;
                    };
                    let Some(type_key) = entry
                        .attr_value(gimli::DW_AT_type)?
                        .and_then(|attr| ctx.follow_die_ref(def_uho, attr))
                    else {
                        continue;
                    };
                    items.push(RawMemberItem::Inheritance {
                        base_offset,
                        type_key,
                    });
                }
                _ => {}
            }
        }
        (items, bytes)
    };

    let mut fields = Vec::new();
    for item in raw_items {
        // Anonymous aggregate members and base classes both introduce the
        // child fields in the enclosing scope. Named members keep their node.
        let (offset, aggregate) = match item {
            RawMemberItem::Member {
                name,
                offset,
                bitfield,
                type_key,
            } => {
                let type_ref = match type_key {
                    Some(tk) => resolve_type(ctx, tk)?,
                    None => ResolvedType::opaque(None, None),
                };
                if name.as_deref().is_none_or(str::is_empty)
                    && bitfield.is_none()
                    && matches!(
                        type_ref.kind,
                        ResolvedKind::Composite {
                            kind: CompositeKind::Struct | CompositeKind::Union,
                            ..
                        }
                    )
                {
                    (offset, type_ref)
                } else {
                    fields.push(FieldInfo {
                        name,
                        offset,
                        bitfield,
                        type_ref,
                    });
                    continue;
                }
            }
            RawMemberItem::Inheritance {
                base_offset,
                type_key,
            } => (base_offset, resolve_type(ctx, type_key)?),
        };
        let ResolvedKind::Composite {
            def_unit_header_offset,
            def_unit_offset,
            ..
        } = aggregate.kind
        else {
            continue;
        };
        if !aggregate
            .size
            .and_then(|size| offset.checked_add(size))
            .is_some_and(|end| end <= bytes)
        {
            continue;
        }
        let nested = struct_fields(ctx, def_unit_header_offset, def_unit_offset, visited)?;
        // Keep duplicate names visible to exact lookup so ambiguous paths
        // cannot silently select the wrong address.
        for mut field in nested {
            let Some(new_offset) = field.offset.checked_add(offset) else {
                continue;
            };
            field.offset = new_offset;
            if let Some((bit_offset, size)) = field.bitfield {
                let Some(shifted) = offset
                    .checked_mul(8)
                    .and_then(|bits| bits.checked_add(bit_offset))
                else {
                    continue;
                };
                field.bitfield = Some((shifted, size));
            }
            fields.push(field);
        }
    }

    // Validate at each level, before an anonymous member is promoted into a larger parent.
    fields.retain(|field| match field.bitfield {
        Some((offset, width)) => offset
            .checked_add(width)
            .is_some_and(|end| end <= bytes.saturating_mul(8)),
        None => field
            .offset
            .checked_add(field.type_ref.size.unwrap_or(0))
            .is_some_and(|end| end <= bytes),
    });
    fields.sort_by_key(|field| (field.offset, field.bitfield.map(|(bo, _)| bo).unwrap_or(0)));
    Ok(fields)
}

type MemberLayout = (u64, Option<(u64, u64)>);

/// Returns `Some((byte_offset, Option<(bit_offset, bit_size)>))`, or `None` if the member's
/// offset cannot be statically resolved (e.g., complex expression or missing non-union offset).
fn member_layout(
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
    container_tag: gimli::DwTag,
) -> Result<Option<MemberLayout>> {
    let data_bit_offset = entry
        .attr_value(gimli::DW_AT_data_bit_offset)?
        .and_then(attr_value_to_u64);
    let bit_size = entry
        .attr_value(gimli::DW_AT_bit_size)?
        .and_then(attr_value_to_u64);
    let legacy_bit_offset = entry
        .attr_value(gimli::DW_AT_bit_offset)?
        .and_then(attr_value_to_u64);

    // DWARF 4/5 bitfield with DW_AT_data_bit_offset
    if let Some(bit_offset) = data_bit_offset {
        let byte_offset = bit_offset / 8;
        let bit_size = bit_size.unwrap_or(0);
        return Ok(Some((byte_offset, Some((bit_offset, bit_size)))));
    }

    let Some(byte_offset) = member_offset(unit, entry, container_tag)? else {
        return Ok(None);
    };

    // DWARF 2/3 bitfield with DW_AT_bit_size (and optional DW_AT_bit_offset)
    if let Some(bit_size) = bit_size {
        let bit_offset = byte_offset
            .checked_mul(8)
            .and_then(|b| b.checked_add(legacy_bit_offset.unwrap_or(0)))
            .unwrap_or(0);
        return Ok(Some((byte_offset, Some((bit_offset, bit_size)))));
    }

    Ok(Some((byte_offset, None)))
}

pub(super) fn member_offset(
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
    container_tag: gimli::DwTag,
) -> Result<Option<u64>> {
    match entry.attr_value(gimli::DW_AT_data_member_location)? {
        Some(AttributeValue::Udata(value)) => Ok(Some(value)),
        Some(AttributeValue::Data1(value)) => Ok(Some(u64::from(value))),
        Some(AttributeValue::Data2(value)) => Ok(Some(u64::from(value))),
        Some(AttributeValue::Data4(value)) => Ok(Some(u64::from(value))),
        Some(AttributeValue::Data8(value)) => Ok(Some(value)),
        Some(AttributeValue::Sdata(value)) if value >= 0 => Ok(Some(value as u64)),
        Some(AttributeValue::Exprloc(expr)) => {
            parse_data_member_expr(expr.operations(unit.encoding()))
        }
        Some(AttributeValue::Block(data)) => {
            // DWARF 2/3: DW_FORM_block{1,2,4} with DW_OP_plus_uconst
            let expr = gimli::Expression(data);
            parse_data_member_expr(expr.operations(unit.encoding()))
        }
        Some(_) => Ok(None),
        None => {
            // Union members legitimately omit DW_AT_data_member_location and sit at offset 0.
            if container_tag == gimli::DW_TAG_union_type {
                Ok(Some(0))
            } else {
                Ok(None)
            }
        }
    }
}

/// Parse only constant member-offset expressions. Complex runtime expressions (e.g., virtual
/// base `DW_OP_deref` / vtable arithmetic) return `Ok(None)` instead of silently returning `0`.
pub(super) fn parse_data_member_expr<R: gimli::Reader>(
    mut ops: gimli::OperationIter<R>,
) -> Result<Option<u64>> {
    let Some(first) = ops.next()? else {
        return Ok(None);
    };
    match first {
        gimli::Operation::PlusConstant { value } => {
            if ops.next()?.is_some() {
                return Ok(None);
            }
            Ok(Some(value))
        }
        gimli::Operation::UnsignedConstant { value } => match ops.next()? {
            None => Ok(Some(value)),
            Some(gimli::Operation::Plus) if ops.next()?.is_none() => Ok(Some(value)),
            Some(_) => Ok(None),
        },
        _ => Ok(None),
    }
}

pub(super) fn attr_to_string(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    attr: AttributeValue<EndianSlice<RunTimeEndian>>,
) -> Option<String> {
    dwarf
        .attr_string(unit, attr)
        .ok()
        .map(|s| s.to_string_lossy().into_owned())
}
