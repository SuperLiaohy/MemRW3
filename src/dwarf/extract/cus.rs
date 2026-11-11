use super::*;

use super::fields::*;
use super::resolve::*;
use super::variables::*;
pub(super) fn collect_cus(dwarf: &Dwarf<EndianSlice<RunTimeEndian>>) -> Result<Vec<CuInfo>> {
    let mut type_defs: HashMap<String, TypeDefInfo> = HashMap::new();
    let mut units2 = dwarf.units();
    while let Some(header2) = units2.next()? {
        let unit2 = dwarf.unit(header2)?;
        let mut entries = unit2.entries();
        while let Some((_, entry)) = entries.next_dfs()? {
            match entry.tag() {
                gimli::DW_TAG_class_type
                | gimli::DW_TAG_structure_type
                | gimli::DW_TAG_union_type => {
                    if matches!(
                        entry.attr_value(gimli::DW_AT_declaration)?,
                        Some(AttributeValue::Flag(true))
                    ) {
                        continue;
                    }
                    let name = match entry.attr_value(gimli::DW_AT_name)? {
                        Some(attr) => attr_to_string(dwarf, &unit2, attr)?,
                        None => None,
                    };
                    let size = match entry.attr_value(gimli::DW_AT_byte_size)? {
                        Some(attr) => attr_value_to_u64(attr),
                        None => None,
                    };
                    if let (Some(name), Some(size)) = (name, size) {
                        type_defs.insert(
                            name,
                            TypeDefInfo {
                                unit_header_offset: header2.offset(),
                                unit_offset: entry.offset(),
                                byte_size: size,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
    }

    let mut cus = Vec::new();
    let mut next_id: usize = 0;
    let mut units = dwarf.units();
    while let Some(unit_header) = units.next()? {
        let unit = dwarf.unit(unit_header)?;
        let cu_name = {
            let mut tree = unit.entries_tree(None)?;
            let root = tree.root()?;
            let root_entry = root.entry();
            match root_entry.attr_value(gimli::DW_AT_name)? {
                Some(attr) => attr_to_string(dwarf, &unit, attr)?
                    .unwrap_or_else(|| "<unnamed-cu>".to_string()),
                None => "<unnamed-cu>".to_string(),
            }
        };

        next_id += 1;
        let dir_id = next_id;

        let mut variables = Vec::new();
        let mut entries = unit.entries();
        let mut namespace_stack: Vec<(isize, String)> = Vec::new();
        let mut current_depth: isize = 0;
        while let Some((delta_depth, entry)) = entries.next_dfs()? {
            current_depth += delta_depth;
            if delta_depth < 0 {
                while namespace_stack
                    .last()
                    .is_some_and(|(depth, _)| *depth >= current_depth)
                {
                    namespace_stack.pop();
                }
            }

            if entry.tag() == gimli::DW_TAG_namespace {
                let name = match entry.attr_value(gimli::DW_AT_name)? {
                    Some(attr) => attr_to_string(dwarf, &unit, attr)?,
                    None => None,
                };
                if let Some(name) = name {
                    namespace_stack.push((current_depth, name));
                }
            }
            if entry.tag() == gimli::DW_TAG_variable {
                if is_declaration(entry)? {
                    continue;
                }
                let Some(address) = location_address(dwarf, &unit, entry)? else {
                    continue;
                };
                let name = match entry.attr_value(gimli::DW_AT_name)? {
                    Some(attr) => attr_to_string(dwarf, &unit, attr)?,
                    None => None,
                }
                .unwrap_or_else(|| "<unnamed>".to_string());
                let full_name = if namespace_stack.is_empty() {
                    name.clone()
                } else {
                    let namespace = namespace_stack
                        .iter()
                        .map(|(_, name)| name.as_str())
                        .collect::<Vec<_>>()
                        .join("::");
                    format!("{}::{}", namespace, name)
                };

                let Some(type_attr) = entry.attr_value(gimli::DW_AT_type)? else {
                    continue;
                };
                let type_ref = match type_attr {
                    AttributeValue::UnitRef(unit_offset) => {
                        resolve_type(dwarf, &unit, unit_offset, unit.header.offset(), &type_defs)?
                    }
                    AttributeValue::DebugInfoRef(di_offset) => {
                        match find_unit_for_debug_info_ref(dwarf, di_offset)? {
                            Some((target_unit, uo)) => resolve_type(
                                dwarf,
                                &target_unit,
                                uo,
                                target_unit.header.offset(),
                                &type_defs,
                            )
                            .unwrap_or_else(|_| TypeRef {
                                name: None,
                                size: None,
                                kind: TypeKind::Other,
                                unit_offset: uo,
                                unit_header_offset: target_unit.header.offset(),
                                element_type: None,
                            }),
                            None => continue,
                        }
                    }
                    _ => continue,
                };
                let node = build_variable_node(
                    dwarf,
                    &unit,
                    &full_name,
                    &type_ref,
                    address,
                    &type_defs,
                    &mut next_id,
                )?;
                variables.push(node);
            }
        }

        if !variables.is_empty() {
            cus.push(CuInfo {
                cu_name,
                variables,
                dir_id,
            });
        }
    }

    Ok(cus)
}

pub(super) fn find_unit_for_debug_info_ref<'a>(
    dwarf: &'a Dwarf<EndianSlice<'a, RunTimeEndian>>,
    di_offset: DebugInfoOffset<usize>,
) -> Result<Option<(Unit<EndianSlice<'a, RunTimeEndian>>, UnitOffset)>> {
    let target = di_offset.0;
    let mut scan = dwarf.units();
    while let Some(header) = scan.next()? {
        let hdr_start: usize = match header.offset() {
            UnitSectionOffset::DebugInfoOffset(di) => di.0,
            UnitSectionOffset::DebugTypesOffset(dt) => dt.0,
        };
        if target >= hdr_start && target < hdr_start + header.length_including_self() {
            let unit = dwarf.unit(header)?;
            // UnitOffset is relative to the CU header start, not entries_buf.
            // gimli internally subtracts header_size() when accessing entries_buf.
            let uo = target.saturating_sub(hdr_start);
            return Ok(Some((unit, UnitOffset(uo))));
        }
    }
    Ok(None)
}

/// Helper for resolve_type_impl: resolve a DW_AT_type attribute, handling
/// both intra-unit (UnitRef) and cross-unit (DebugInfoRef) references.
/// For cross-unit refs, restarts resolution with the target unit.
pub(super) fn follow_type_attr_or_resolve(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    _unit: &Unit<EndianSlice<RunTimeEndian>>,
    unit_header_offset: UnitSectionOffset,
    attr: AttributeValue<EndianSlice<RunTimeEndian>>,
    _outer_name: Option<String>,
    type_defs: &HashMap<String, TypeDefInfo>,
) -> Result<Option<(UnitOffset, UnitSectionOffset, Option<TypeRef>)>> {
    match attr {
        AttributeValue::UnitRef(offset) => Ok(Some((offset, unit_header_offset, None))),
        AttributeValue::DebugInfoRef(di_offset) => {
            match find_unit_for_debug_info_ref(dwarf, di_offset)? {
                Some((target_unit, uo)) => {
                    let uho = target_unit.header.offset();
                    // restart resolution with target unit
                    let typeref = resolve_type(dwarf, &target_unit, uo, uho, type_defs)?;
                    Ok(Some((uo, uho, Some(typeref))))
                }
                None => Ok(None),
            }
        }
        _ => Ok(None),
    }
}
