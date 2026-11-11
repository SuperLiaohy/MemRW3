use super::*;

use super::cus::*;
use super::resolve::*;
pub(super) fn attr_value_to_u64(attr: AttributeValue<EndianSlice<RunTimeEndian>>) -> Option<u64> {
    match attr {
        AttributeValue::Udata(v) => Some(v),
        AttributeValue::Data1(v) => Some(v as u64),
        AttributeValue::Data2(v) => Some(v as u64),
        AttributeValue::Data4(v) => Some(v as u64),
        AttributeValue::Data8(v) => Some(v),
        _ => None,
    }
}

pub(super) fn location_address(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
) -> Result<Option<u64>> {
    let Some(attr) = entry.attr_value(gimli::DW_AT_location)? else {
        return Ok(None);
    };
    let expr = match attr {
        AttributeValue::Exprloc(expr) => expr,
        AttributeValue::LocationListsRef(offset) => {
            let mut locs = dwarf.locations(unit, offset)?;
            match locs.next()? {
                Some(loc) => loc.data,
                None => return Ok(None),
            }
        }
        _ => return Ok(None),
    };

    let mut ops = expr.operations(unit.encoding());
    let Some(op) = ops.next()? else {
        return Ok(None);
    };
    let address = match op {
        gimli::Operation::Address { address } => Some(address),
        gimli::Operation::AddressIndex { index } => dwarf
            .debug_addr
            .get_address(unit.encoding().address_size, unit.addr_base, index)
            .ok(),
        _ => None,
    };

    if ops.next()?.is_some() {
        return Ok(None);
    }

    Ok(address)
}

pub(super) fn is_declaration(
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
) -> Result<bool> {
    match entry.attr_value(gimli::DW_AT_declaration)? {
        Some(AttributeValue::Flag(true)) => Ok(true),
        _ => Ok(false),
    }
}

pub(super) fn struct_fields(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    type_ref: &TypeRef,
    type_defs: &HashMap<String, TypeDefInfo>,
) -> Result<Vec<FieldInfo>> {
    let mut units = dwarf.units();
    while let Some(unit_header) = units.next()? {
        let unit = dwarf.unit(unit_header)?;
        if unit.header.offset() != type_ref.unit_header_offset {
            continue;
        }
        let mut tree = unit.entries_tree(Some(type_ref.unit_offset))?;
        let root = tree.root()?;
        return collect_fields(dwarf, &unit, root, type_defs);
    }
    Ok(Vec::new())
}

pub(super) fn collect_fields(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    node: EntriesTreeNode<EndianSlice<RunTimeEndian>>,
    type_defs: &HashMap<String, TypeDefInfo>,
) -> Result<Vec<FieldInfo>> {
    let mut fields = Vec::new();
    let mut children = node.children();
    while let Some(child) = children.next()? {
        let entry = child.entry();
        match entry.tag() {
            gimli::DW_TAG_member => {
                let name = match entry.attr_value(gimli::DW_AT_name)? {
                    Some(attr) => attr_to_string(dwarf, unit, attr)?,
                    None => None,
                };
                let offset = member_offset(unit, entry)?;
                let type_ref = if let Some(attr) = entry.attr_value(gimli::DW_AT_type)? {
                    match attr {
                        AttributeValue::UnitRef(unit_offset) => {
                            resolve_type(dwarf, unit, unit_offset, unit.header.offset(), type_defs)?
                        }
                        AttributeValue::DebugInfoRef(di_offset) => {
                            match find_unit_for_debug_info_ref(dwarf, di_offset)? {
                                Some((target_unit, uo)) => resolve_type(
                                    dwarf,
                                    &target_unit,
                                    uo,
                                    target_unit.header.offset(),
                                    type_defs,
                                )
                                .unwrap_or_else(|_| TypeRef {
                                    name: None,
                                    size: None,
                                    kind: TypeKind::Other,
                                    unit_offset: entry.offset(),
                                    unit_header_offset: unit.header.offset(),
                                    element_type: None,
                                }),
                                None => TypeRef {
                                    name: None,
                                    size: None,
                                    kind: TypeKind::Other,
                                    unit_offset: entry.offset(),
                                    unit_header_offset: unit.header.offset(),
                                    element_type: None,
                                },
                            }
                        }
                        _ => TypeRef {
                            name: None,
                            size: None,
                            kind: TypeKind::Other,
                            unit_offset: entry.offset(),
                            unit_header_offset: unit.header.offset(),
                            element_type: None,
                        },
                    }
                } else {
                    TypeRef {
                        name: None,
                        size: None,
                        kind: TypeKind::Other,
                        unit_offset: entry.offset(),
                        unit_header_offset: unit.header.offset(),
                        element_type: None,
                    }
                };
                fields.push(FieldInfo {
                    name,
                    offset,
                    type_ref,
                });
            }
            gimli::DW_TAG_inheritance => {
                let base_offset = member_offset(unit, entry)?;
                let Some(attr) = entry.attr_value(gimli::DW_AT_type)? else {
                    continue;
                };
                let base_type = match attr {
                    AttributeValue::UnitRef(unit_offset) => {
                        resolve_type(dwarf, unit, unit_offset, unit.header.offset(), type_defs)?
                    }
                    AttributeValue::DebugInfoRef(di_offset) => {
                        match find_unit_for_debug_info_ref(dwarf, di_offset)? {
                            Some((target_unit, uo)) => resolve_type(
                                dwarf,
                                &target_unit,
                                uo,
                                target_unit.header.offset(),
                                type_defs,
                            )?,

                            None => continue,
                        }
                    }
                    _ => continue,
                };

                let mut base_fields = struct_fields(dwarf, &base_type, type_defs)?;

                for field in &mut base_fields {
                    field.offset += base_offset;
                }

                fields.extend(base_fields);
            }
            _ => {}
        }
    }
    fields.sort_by_key(|field| field.offset);
    Ok(fields)
}

pub(super) fn member_offset(
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    entry: &DebuggingInformationEntry<EndianSlice<RunTimeEndian>>,
) -> Result<u64> {
    match entry.attr_value(gimli::DW_AT_data_member_location)? {
        Some(AttributeValue::Udata(value)) => Ok(value),
        Some(AttributeValue::Data1(value)) => Ok(value as u64),
        Some(AttributeValue::Data2(value)) => Ok(value as u64),
        Some(AttributeValue::Data4(value)) => Ok(value as u64),
        Some(AttributeValue::Data8(value)) => Ok(value),
        Some(AttributeValue::Exprloc(expr)) => {
            parse_data_member_expr(expr.operations(unit.encoding()))
        }
        Some(AttributeValue::Block(data)) => {
            // DWARF3: DW_FORM_block{1,2,4} with DW_OP_plus_uconst
            let expr = gimli::Expression(data);
            parse_data_member_expr(expr.operations(unit.encoding()))
        }
        _ => Ok(0),
    }
}

pub(super) fn parse_data_member_expr<R: gimli::Reader>(
    mut ops: gimli::OperationIter<R>,
) -> Result<u64> {
    let Some(op) = ops.next()? else {
        return Ok(0);
    };
    match op {
        gimli::Operation::UnsignedConstant { value } => Ok(value),
        gimli::Operation::PlusConstant { value } => Ok(value),
        _ => Ok(0),
    }
}

pub(super) fn type_name_to_basic_type(name: &str, size: u64, kind: TypeKind) -> BasicType {
    // Pointer types have '*' in their name
    if name.contains('*') || name.contains(" *") {
        return BasicType::Pointer(size as u8);
    }

    // Struct/Union/Class types
    if matches!(kind, TypeKind::Struct | TypeKind::Union | TypeKind::Class) {
        return BasicType::Struct(name.to_string());
    }

    let lower = name.to_lowercase();
    match lower.as_str() {
        // Unsigned 8-bit
        "unsigned char" | "u8" | "uint8_t" | "uint8" | "byte" | "unsigned __int8" => BasicType::U8,
        // Unsigned 16-bit
        "unsigned short" | "u16" | "uint16_t" | "uint16" | "short unsigned int"
        | "unsigned short int" => BasicType::U16,
        // Unsigned 32-bit
        "unsigned int" | "u32" | "uint32_t" | "uint32" | "unsigned" | "unsigned long" | "dword" => {
            BasicType::U32
        }
        // Unsigned 64-bit
        "unsigned long long" | "u64" | "uint64_t" | "uint64" | "unsigned __int64" | "qword" => {
            BasicType::U64
        }
        // Signed 8-bit
        "signed char" | "i8" | "int8_t" | "int8" | "__int8" => BasicType::I8,
        // Signed 16-bit
        "short" | "short int" | "i16" | "int16_t" | "int16" | "signed short"
        | "signed short int" => BasicType::I16,
        // Signed 32-bit
        "int" | "signed int" | "i32" | "int32_t" | "int32" | "long" | "signed long" => {
            BasicType::I32
        }
        // Signed 64-bit
        "long long" | "signed long long" | "i64" | "int64_t" | "int64" | "__int64" => {
            BasicType::I64
        }
        // Float
        "float" | "f32" => BasicType::Float,
        // Double
        "double" | "long double" | "f64" => BasicType::Double,
        // Char
        "char" => BasicType::I8,
        // Bool
        "bool" | "_Bool" | "boolean" => BasicType::U8,
        // Fallback by size
        _ => match size {
            1 => BasicType::U8,
            2 => BasicType::U16,
            4 => BasicType::U32,
            8 => BasicType::U64,
            _ => BasicType::Other(name.to_string()),
        },
    }
}

pub(super) fn attr_to_string(
    dwarf: &Dwarf<EndianSlice<RunTimeEndian>>,
    unit: &Unit<EndianSlice<RunTimeEndian>>,
    attr: AttributeValue<EndianSlice<RunTimeEndian>>,
) -> Result<Option<String>> {
    // extract.attr_string() handles all DWARF versions: DW_FORM_strp, DW_FORM_strx*, DW_FORM_string
    match dwarf.attr_string(unit, attr) {
        Ok(s) => {
            let cow = s.to_string_lossy();
            Ok(Some(cow.into_owned()))
        }
        Err(_) => Ok(None),
    }
}
