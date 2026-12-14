use std::collections::HashSet;

use anyhow::Result;
use gimli::{Dwarf, EndianSlice, RunTimeEndian};

use super::fields::{attr_to_string, attr_value_to_u64, is_declaration, location_address};
use super::resolve::resolve_type;
use super::variables::build_node_in_arena;
use super::{DieKey, DwarfContext, TypeDefInfo, TypeDefTag};
use crate::dwarf::model::{DwarfModel, DwarfNode, ModelCuInfo, NodeLocation};

#[derive(Debug, Clone)]
enum ScopeSegment {
    Namespace(String),
    Type(String),
    Subprogram(String),
}

impl ScopeSegment {
    fn as_str(&self) -> &str {
        match self {
            Self::Namespace(s) | Self::Type(s) | Self::Subprogram(s) => s.as_str(),
        }
    }
}

fn format_scope(stack: &[(isize, ScopeSegment)]) -> String {
    let mut out = String::new();
    for (_, seg) in stack {
        if !out.is_empty() {
            out.push_str("::");
        }
        out.push_str(seg.as_str());
    }
    out
}

/// Pass 1: index all complete struct/union/class/enum definitions with their qualified scopes,
/// and record the scopes of forward declarations & specification/abstract-origin DIEs.
pub(super) fn index_types_and_scopes(ctx: &mut DwarfContext<'_>) -> Result<()> {
    let unit_count = ctx.units.len();
    for idx in 0..unit_count {
        let uho = ctx.units[idx].header_offset;
        let mut scope_stack: Vec<(isize, ScopeSegment)> = Vec::new();
        let mut current_depth: isize = 0;

        // Collect findings locally while borrowing `ctx.units[idx].unit`.
        let mut indexed_defs: Vec<(String, TypeDefTag, String, TypeDefInfo)> = Vec::new();
        let mut indexed_scopes: Vec<(DieKey, String)> = Vec::new();
        {
            let unit = &ctx.units[idx].unit;
            let mut entries = unit.entries();
            while let Some((delta_depth, entry)) = entries.next_dfs()? {
                current_depth += delta_depth;
                // Unconditionally pop any scope at or deeper than `current_depth` so empty
                // namespaces/types (where next sibling has `delta_depth == 0`) never leak.
                while scope_stack
                    .last()
                    .is_some_and(|(depth, _)| *depth >= current_depth)
                {
                    scope_stack.pop();
                }

                let tag = entry.tag();
                match tag {
                    gimli::DW_TAG_namespace => {
                        let name = match entry.attr_value(gimli::DW_AT_name)? {
                            Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                            None => None,
                        }
                        .unwrap_or_else(|| "(anonymous)".to_owned());
                        scope_stack.push((current_depth, ScopeSegment::Namespace(name)));
                    }
                    gimli::DW_TAG_structure_type
                    | gimli::DW_TAG_union_type
                    | gimli::DW_TAG_class_type
                    | gimli::DW_TAG_enumeration_type => {
                        let def_tag = TypeDefTag::from_dw_tag(tag).expect("indexed tag");
                        let scope = format_scope(&scope_stack);
                        let name = match entry.attr_value(gimli::DW_AT_name)? {
                            Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                            None => None,
                        };
                        let key = (uho, entry.offset());
                        if is_declaration(entry)? {
                            if !scope.is_empty() {
                                indexed_scopes.push((key, scope));
                            }
                        } else if let Some(ref type_name) = name
                            && let Some(size) = entry
                                .attr_value(gimli::DW_AT_byte_size)?
                                .and_then(attr_value_to_u64)
                        {
                            indexed_defs.push((
                                scope,
                                def_tag,
                                type_name.clone(),
                                TypeDefInfo {
                                    unit_header_offset: uho,
                                    unit_offset: entry.offset(),
                                    byte_size: size,
                                },
                            ));
                        }
                        if let Some(type_name) = name
                            && tag != gimli::DW_TAG_enumeration_type
                        {
                            scope_stack.push((current_depth, ScopeSegment::Type(type_name)));
                        }
                    }
                    gimli::DW_TAG_subprogram => {
                        if let Some(attr) = entry.attr_value(gimli::DW_AT_name)?
                            && let Some(fn_name) = attr_to_string(ctx.dwarf, unit, attr)
                        {
                            scope_stack.push((current_depth, ScopeSegment::Subprogram(fn_name)));
                        }
                    }
                    gimli::DW_TAG_variable | gimli::DW_TAG_member => {
                        let scope = format_scope(&scope_stack);
                        if !scope.is_empty() {
                            indexed_scopes.push(((uho, entry.offset()), scope));
                        }
                    }
                    _ => {}
                }
            }
        }

        for (scope, def_tag, name, info) in indexed_defs {
            ctx.type_defs.insert(scope, def_tag, name, info);
        }
        for (key, scope) in indexed_scopes {
            ctx.die_scopes.insert(key, scope);
        }
    }
    Ok(())
}

struct DiscoveredVariable {
    full_name: String,
    location: super::fields::StaticLocation,
    symbol: String,
    type_key: DieKey,
}

const MAX_SPEC_CHAIN_DEPTH: usize = 8;

/// Follow `DW_AT_specification` and `DW_AT_abstract_origin` to recover missing `name`, `type`,
/// and enclosing scope (e.g., out-of-line C++ static class member definitions).
#[derive(Default)]
struct VariableSpec {
    name: Option<String>,
    linkage: Option<String>,
    type_key: Option<DieKey>,
    scope: Option<String>,
}

fn resolve_variable_spec(ctx: &DwarfContext<'_>, start_key: DieKey) -> Result<VariableSpec> {
    let mut spec = VariableSpec::default();
    let mut current = Some(start_key);
    let mut hops = 0usize;

    while let Some(key) = current
        && hops < MAX_SPEC_CHAIN_DEPTH
    {
        hops += 1;
        let (uho, offset) = key;
        let Some(unit) = ctx.unit(uho) else {
            break;
        };
        let Ok(entry) = unit.entry(offset) else {
            break;
        };

        if spec.linkage.is_none()
            && let Some(attr) = entry
                .attr_value(gimli::DW_AT_linkage_name)?
                .or(entry.attr_value(gimli::DW_AT_MIPS_linkage_name)?)
        {
            spec.linkage = attr_to_string(ctx.dwarf, unit, attr);
        }
        if spec.name.is_none()
            && let Some(attr) = entry.attr_value(gimli::DW_AT_name)?
        {
            spec.name = attr_to_string(ctx.dwarf, unit, attr);
        }
        if spec.type_key.is_none()
            && let Some(attr) = entry.attr_value(gimli::DW_AT_type)?
        {
            spec.type_key = ctx.follow_die_ref(uho, attr);
        }
        if hops > 1 && spec.scope.is_none() {
            let scope = ctx.die_scope(key);
            if !scope.is_empty() {
                spec.scope = Some(scope.to_owned());
            }
        }
        if spec.name.is_some() && spec.type_key.is_some() && spec.scope.is_some() {
            break;
        }

        let next_attr = entry
            .attr_value(gimli::DW_AT_specification)?
            .or(entry.attr_value(gimli::DW_AT_abstract_origin)?);
        current = next_attr.and_then(|attr| ctx.follow_die_ref(uho, attr));
    }

    Ok(spec)
}

pub(super) fn collect_model(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    storage: &super::storage::Storage,
) -> Result<DwarfModel> {
    let mut ctx = DwarfContext::new(dwarf)?;
    let mut cus = Vec::new();
    let mut nodes: Vec<DwarfNode> = Vec::new();

    let unit_count = ctx.units.len();
    for idx in 0..unit_count {
        let uho = ctx.units[idx].header_offset;
        let (cu_name, discovered) = discover_unit_variables(&ctx, idx, uho)?;
        let mut variables = Vec::with_capacity(discovered.len());
        let mut seen = HashSet::new();
        for var in discovered {
            let resolved = resolve_type(&mut ctx, var.type_key)?;
            let address = var.location.address;
            if !storage.contains(
                var.location.base,
                address,
                resolved.size.unwrap_or(0),
                &var.symbol,
            ) || !seen.insert((address, var.full_name.clone()))
            {
                continue;
            }
            let mut visited = HashSet::new();
            let root_id = build_node_in_arena(
                &mut ctx,
                &mut nodes,
                None,
                var.full_name,
                NodeLocation::Absolute(address),
                &resolved,
                &mut visited,
                0,
            )?;
            variables.push(root_id);
        }

        if !variables.is_empty() {
            cus.push(ModelCuInfo { cu_name, variables });
        }
    }

    Ok(DwarfModel::new(cus, nodes))
}

fn discover_unit_variables(
    ctx: &DwarfContext<'_>,
    unit_idx: usize,
    uho: gimli::UnitSectionOffset,
) -> Result<(String, Vec<DiscoveredVariable>)> {
    let unit = &ctx.units[unit_idx].unit;
    let cu_name = {
        let mut tree = unit.entries_tree(None)?;
        let root = tree.root()?;
        match root.entry().attr_value(gimli::DW_AT_name)? {
            Some(attr) => {
                attr_to_string(ctx.dwarf, unit, attr).unwrap_or_else(|| "<unnamed-cu>".to_owned())
            }
            None => "<unnamed-cu>".to_owned(),
        }
    };

    let mut discovered = Vec::new();
    let mut entries = unit.entries();
    let mut scope_stack: Vec<(isize, ScopeSegment)> = Vec::new();
    let mut inlined_depth: Option<isize> = None;
    let mut current_depth: isize = 0;

    while let Some((delta_depth, entry)) = entries.next_dfs()? {
        current_depth += delta_depth;
        // Pop any finished scopes (including empty namespaces where `delta_depth == 0`).
        while scope_stack
            .last()
            .is_some_and(|(depth, _)| *depth >= current_depth)
        {
            scope_stack.pop();
        }
        if let Some(id) = inlined_depth
            && current_depth <= id
        {
            inlined_depth = None;
        }

        match entry.tag() {
            gimli::DW_TAG_inlined_subroutine => {
                if inlined_depth.is_none() {
                    inlined_depth = Some(current_depth);
                }
            }
            gimli::DW_TAG_namespace => {
                let name = match entry.attr_value(gimli::DW_AT_name)? {
                    Some(attr) => attr_to_string(ctx.dwarf, unit, attr),
                    None => None,
                }
                .unwrap_or_else(|| "(anonymous)".to_owned());
                scope_stack.push((current_depth, ScopeSegment::Namespace(name)));
            }
            gimli::DW_TAG_structure_type | gimli::DW_TAG_union_type | gimli::DW_TAG_class_type => {
                if let Some(attr) = entry.attr_value(gimli::DW_AT_name)?
                    && let Some(type_name) = attr_to_string(ctx.dwarf, unit, attr)
                {
                    scope_stack.push((current_depth, ScopeSegment::Type(type_name)));
                }
            }
            gimli::DW_TAG_subprogram => {
                if let Some(attr) = entry.attr_value(gimli::DW_AT_name)?
                    && let Some(fn_name) = attr_to_string(ctx.dwarf, unit, attr)
                {
                    scope_stack.push((current_depth, ScopeSegment::Subprogram(fn_name)));
                }
            }
            gimli::DW_TAG_variable => {
                if inlined_depth.is_some() || is_declaration(entry)? {
                    continue;
                }
                let Some(location) = location_address(ctx.dwarf, unit, entry)? else {
                    continue;
                };
                let spec = resolve_variable_spec(ctx, (uho, entry.offset()))?;
                let Some(type_key) = spec.type_key else {
                    continue;
                };
                let base_name = spec.name.unwrap_or_else(|| "<unnamed>".to_owned());
                let symbol = spec.linkage.unwrap_or_else(|| base_name.clone());
                let active_scope = format_scope(&scope_stack);
                // Clang emits the definition in the enclosing namespace. Its
                // declaration owns the full class-qualified name.
                let scope = spec.scope.as_deref().unwrap_or(&active_scope);
                let full_name = if scope.is_empty() {
                    base_name
                } else {
                    format!("{scope}::{base_name}")
                };
                discovered.push(DiscoveredVariable {
                    full_name,
                    location,
                    symbol,
                    type_key,
                });
            }
            _ => {}
        }
    }

    Ok((cu_name, discovered))
}
