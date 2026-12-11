use super::*;

pub(super) fn flatten_variables(
    cache: &VariableCache,
    value_overrides: &std::collections::HashMap<i64, String>,
) -> Vec<VariableView> {
    fn visit(
        cache: &VariableCache,
        value_overrides: &std::collections::HashMap<i64, String>,
        parent: ObjectRef,
        display_parent: i64,
        out: &mut Vec<VariableView>,
    ) {
        let children: Vec<_> = cache.get_children(parent).cloned().collect();
        for variable in children {
            let reference = i64::from(variable.variable_key());
            let has_children =
                cache.has_children(&variable) || variable.variable_node_type.is_deferred();
            let mut value = value_overrides
                .get(&reference)
                .cloned()
                .unwrap_or_else(|| variable.to_string(cache));
            if is_cpp_language(variable.language)
                && value.contains("Reading variables for language")
            {
                value = if has_children {
                    format!("<{}>", variable.type_name())
                } else {
                    "<当前值不可用>".to_owned()
                };
            }
            let writable = !has_children
                && matches!(variable.memory_location, VariableLocation::Address(_))
                && matches!(
                    variable.type_name.inner(),
                    VariableType::Base(_) | VariableType::Bitfield(_, _)
                );
            let editable_value = writable.then(|| {
                let single = value.split_whitespace().collect::<Vec<_>>().join(" ");
                single
                    .split_once(" (")
                    .map(|(plain, _)| plain)
                    .unwrap_or(&single)
                    .trim()
                    .to_owned()
            });
            out.push(VariableView {
                reference,
                parent_reference: display_parent,
                name: variable.name.to_string(),
                type_name: if is_cpp_language(variable.language) {
                    cpp_type_name(&variable.type_name)
                } else {
                    variable.type_name()
                },
                value,
                editable_value,
                has_children,
                writable,
            });
            visit(
                cache,
                value_overrides,
                variable.variable_key(),
                reference,
                out,
            );
        }
    }

    let mut variables = Vec::new();
    visit(
        cache,
        value_overrides,
        cache.root_variable().variable_key(),
        0,
        &mut variables,
    );
    variables
}

pub(super) fn all_cached_variables(cache: &VariableCache) -> Vec<Variable> {
    fn visit(cache: &VariableCache, parent: ObjectRef, out: &mut Vec<Variable>) {
        let children: Vec<_> = cache.get_children(parent).cloned().collect();
        for variable in children {
            visit(cache, variable.variable_key(), out);
            out.push(variable);
        }
    }

    let mut variables = Vec::new();
    visit(cache, cache.root_variable().variable_key(), &mut variables);
    variables
}

pub(super) fn is_cpp_language(language: gimli::DwLang) -> bool {
    matches!(
        language,
        gimli::DW_LANG_C_plus_plus
            | gimli::DW_LANG_C_plus_plus_03
            | gimli::DW_LANG_C_plus_plus_11
            | gimli::DW_LANG_C_plus_plus_14
            | gimli::DW_LANG_C_plus_plus_17
            | gimli::DW_LANG_C_plus_plus_20
    )
}

pub(super) fn cpp_type_name(variable_type: &VariableType) -> String {
    match variable_type {
        VariableType::Base(name)
        | VariableType::Struct(name)
        | VariableType::Enum(name)
        | VariableType::Other(name) => name.clone(),
        VariableType::Namespace => "namespace".to_owned(),
        VariableType::Pointer(pointee) => format!("{}*", pointee.as_deref().unwrap_or("void")),
        VariableType::Array {
            item_type_name,
            count,
        } => format!("{}[{count}]", cpp_type_name(item_type_name)),
        VariableType::Modified(modifier, inner) => match modifier {
            Modifier::Typedef(name) => name.clone(),
            Modifier::Const => format!("const {}", cpp_type_name(inner)),
            Modifier::Volatile => format!("volatile {}", cpp_type_name(inner)),
            Modifier::Restrict => format!("restrict {}", cpp_type_name(inner)),
            Modifier::Atomic => format!("_Atomic {}", cpp_type_name(inner)),
        },
        VariableType::Bitfield(bitfield, inner) => {
            format!("{} {{{} bits}}", cpp_type_name(inner), bitfield.length)
        }
        VariableType::Unknown => "<unknown>".to_owned(),
    }
}

pub(super) fn read_cpp_variable_value(
    core: &mut probe_rs::Core<'_>,
    variable: &Variable,
    endian: gimli::RunTimeEndian,
) -> Option<String> {
    let size = usize::try_from(variable.byte_size?).ok()?;
    if size == 0 || size > 16 {
        return None;
    }
    let (mut bytes, from_register) = match variable.memory_location {
        VariableLocation::Address(address) => {
            let mut bytes = vec![0u8; size];
            core.read(address, &mut bytes).ok()?;
            (bytes, false)
        }
        VariableLocation::RegisterValue(value) => {
            let mut bytes = match value {
                RegisterValue::U32(value) => value.to_le_bytes().to_vec(),
                RegisterValue::U64(value) => value.to_le_bytes().to_vec(),
                RegisterValue::U128(value) => value.to_le_bytes().to_vec(),
            };
            bytes.resize(size, 0);
            bytes.truncate(size);
            (bytes, true)
        }
        _ => return None,
    };
    if !from_register && endian == gimli::RunTimeEndian::Big {
        bytes.reverse();
    }
    let raw = bytes
        .iter()
        .enumerate()
        .fold(0u128, |value, (index, byte)| {
            value | (u128::from(*byte) << (index * 8))
        });
    let ty = variable.type_name.inner();
    match ty {
        VariableType::Base(name) if name == "float" && size == 4 => {
            Some(f32::from_bits(raw as u32).to_string())
        }
        VariableType::Base(name) if name == "double" && size == 8 => {
            Some(f64::from_bits(raw as u64).to_string())
        }
        VariableType::Base(name) if name == "bool" || name == "_Bool" => {
            Some((raw != 0).to_string())
        }
        VariableType::Base(name) if name == "char" => {
            let byte = raw as u8;
            Some(if byte.is_ascii_graphic() || byte == b' ' {
                format!("'{}' ({byte})", char::from(byte))
            } else {
                format!("'\\x{byte:02X}' ({byte})")
            })
        }
        VariableType::Base(name) if is_signed_cpp_integer(name) => {
            Some(sign_extend(raw, size).to_string())
        }
        VariableType::Base(_) => Some(format_unsigned(raw, size)),
        VariableType::Enum(_) => Some(format!("{raw} (0x{raw:X})")),
        VariableType::Pointer(_) => Some(format!("0x{raw:0width$X}", width = size * 2)),
        VariableType::Bitfield(bitfield, inner) => {
            let offset = match bitfield.offset {
                BitOffset::FromLsb(offset) => offset,
                BitOffset::FromMsb(offset) => size as u64 * 8 - offset - bitfield.length,
            };
            let mask = if bitfield.length >= 128 {
                u128::MAX
            } else {
                (1u128 << bitfield.length) - 1
            };
            let value = (raw >> offset) & mask;
            if matches!(inner.inner(), VariableType::Base(name) if is_signed_cpp_integer(name)) {
                Some(sign_extend_bits(value, bitfield.length).to_string())
            } else {
                Some(format!("{value} (0x{value:X})"))
            }
        }
        _ => None,
    }
}

pub(super) fn is_signed_cpp_integer(name: &str) -> bool {
    !name.contains("unsigned")
        && matches!(
            name,
            "signed char"
                | "short"
                | "short int"
                | "short signed int"
                | "int"
                | "signed int"
                | "long"
                | "long int"
                | "long signed int"
                | "long long"
                | "long long int"
                | "long long signed int"
        )
}

pub(super) fn sign_extend(raw: u128, size: usize) -> i128 {
    sign_extend_bits(raw, (size * 8) as u64)
}

pub(super) fn sign_extend_bits(raw: u128, bits: u64) -> i128 {
    if bits == 0 {
        return 0;
    }
    if bits >= 128 {
        return raw as i128;
    }
    let shift = 128 - bits;
    ((raw << shift) as i128) >> shift
}

pub(super) fn format_unsigned(raw: u128, size: usize) -> String {
    format!("{raw} (0x{raw:0width$X})", width = size * 2)
}

pub(super) fn read_stack_memory(
    core: &mut probe_rs::Core<'_>,
    stack_pointer: u64,
) -> Result<Vec<StackMemoryWord>, String> {
    let start = stack_pointer & !3;
    let ram_ranges = core
        .memory_regions()
        .filter(|region| region.is_ram())
        .map(|region| region.address_range())
        .collect::<Vec<_>>();
    let ram_range = ram_ranges.iter().find(|range| range.contains(&start));
    if !ram_ranges.is_empty() && ram_range.is_none() {
        return Err(format!(
            "栈指针 0x{stack_pointer:08X} 不在目标描述的 RAM 区域内"
        ));
    }
    let word_limit = ram_range
        .map(|range| ((range.end.saturating_sub(start)) / 4).min(32) as usize)
        .unwrap_or(32);
    if word_limit == 0 {
        return Ok(Vec::new());
    }

    let mut words = Vec::with_capacity(word_limit);
    for index in 0..word_limit {
        let address = start + index as u64 * 4;
        match core.read_word_32(address) {
            Ok(value) => words.push(StackMemoryWord { address, value }),
            Err(error) if words.is_empty() => {
                return Err(format!(
                    "栈指针 0x{stack_pointer:08X} 所在内存不可读: {error}"
                ));
            }
            Err(_) => break,
        }
    }
    Ok(words)
}
