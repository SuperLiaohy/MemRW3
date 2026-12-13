use super::*;
use probe_rs_debug::{DebugError, VariableValue};

pub(super) type LocalResult = Result<LocalValueOverride, VariableAvailability>;
pub(super) type LocalValues = HashMap<(usize, i64), LocalResult>;

#[derive(Debug, Clone)]
pub(super) struct LocalValueOverride {
    pub(super) display: String,
    pub(super) editable: Option<String>,
}

pub(super) fn flatten_variables(
    cache: &VariableCache,
    frame_index: usize,
    value_overrides: &LocalValues,
) -> Vec<VariableView> {
    fn visit(
        cache: &VariableCache,
        frame_index: usize,
        value_overrides: &LocalValues,
        parent: ObjectRef,
        display_parent: i64,
        out: &mut Vec<VariableView>,
    ) {
        let children: Vec<_> = cache.get_children(parent).cloned().collect();
        for variable in children {
            let reference = i64::from(variable.variable_key());
            let has_children =
                cache.has_children(&variable) || variable.variable_node_type.is_deferred();
            let type_name = variable.type_name();
            let override_value = value_overrides.get(&(frame_index, reference));
            let availability = variable_availability(&variable, has_children, override_value);
            let writable = is_variable_writable(&variable, has_children, override_value);
            let (value, editable_value) = if availability != VariableAvailability::Available {
                (String::new(), None)
            } else if let Some(Ok(override_entry)) = override_value {
                (
                    override_entry.display.clone(),
                    writable.then(|| override_entry.editable.clone()).flatten(),
                )
            } else if !variable.has_value() && has_children {
                // Children have individual availability. Do not embed their diagnostics in the parent.
                (format!("<{type_name}>"), None)
            } else {
                let display = variable.to_string(cache);
                let editable = writable.then(|| default_editable_value(&display));
                (display, editable)
            };
            out.push(VariableView {
                reference,
                parent_reference: display_parent,
                name: variable.name.to_string(),
                type_name,
                availability,
                value,
                editable_value,
                has_children,
                writable,
            });
            visit(
                cache,
                frame_index,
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
        frame_index,
        value_overrides,
        cache.root_variable().variable_key(),
        0,
        &mut variables,
    );
    variables
}

fn variable_availability(
    variable: &Variable,
    has_children: bool,
    result: Option<&LocalResult>,
) -> VariableAvailability {
    use VariableAvailability as A;
    if let Some(result) = result {
        return result
            .as_ref()
            .map_or_else(|status| *status, |_| A::Available);
    }
    match variable.value() {
        VariableValue::OptimizedOut => A::OptimizedOut,
        VariableValue::ReadError(_) => A::ReadError,
        VariableValue::Unsupported(_) => A::Unsupported,
        _ if matches!(variable.memory_location, VariableLocation::Unsupported(_)) => A::Unsupported,
        VariableValue::Error(_) => A::Unavailable,
        VariableValue::Valid(_) => A::Available,
        VariableValue::Empty => match variable.memory_location {
            VariableLocation::Unknown
            | VariableLocation::Unavailable
            | VariableLocation::Error(_) => A::Unavailable,
            _ if has_children => A::Available,
            _ => A::Unsupported,
        },
    }
}

pub(super) fn is_variable_writable(
    variable: &Variable,
    has_children: bool,
    result: Option<&LocalResult>,
) -> bool {
    !has_children
        && variable_availability(variable, has_children, result) == VariableAvailability::Available
        && (!variable.is_cpp() || matches!(result, Some(Ok(_))))
        && !variable.read_only
        && variable.byte_size.is_some_and(|n| (1..=16).contains(&n))
        && !has_const_modifier(&variable.type_name)
        && matches!(variable.memory_location, VariableLocation::Address(_))
        && matches!(
            variable.type_name.inner(),
            VariableType::Base(_) | VariableType::Bitfield(_, _)
        )
}

fn has_const_modifier(variable_type: &VariableType) -> bool {
    match variable_type {
        VariableType::Modified(Modifier::Const, _) => true,
        VariableType::Modified(_, inner) => has_const_modifier(inner),
        VariableType::Bitfield(_, inner) => has_const_modifier(inner),
        _ => false,
    }
}

fn default_editable_value(display: &str) -> String {
    let single = display.split_whitespace().collect::<Vec<_>>().join(" ");
    single
        .split_once(" (")
        .map(|(plain, _)| plain)
        .unwrap_or(&single)
        .trim()
        .to_owned()
}

pub(super) fn refresh_cpp_values(
    cache: &VariableCache,
    frame_index: usize,
    memory: &mut super::inspect_memory::Inspection<'_, impl MemoryInterface>,
    overrides: &mut LocalValues,
) {
    overrides.retain(|(index, _), _| *index != frame_index);
    let mut pending = vec![cache.root_variable().variable_key()];
    while let Some(key) = pending.pop() {
        for variable in cache.get_children(key) {
            pending.push(variable.variable_key());
            if let Some(value) = read_cpp_variable_value(memory, variable, variable.endian) {
                overrides.insert((frame_index, i64::from(variable.variable_key())), value);
            }
        }
    }
}

/// Keep the original spelling for display, but use the same DWARF encoding
/// for both the formatter and the write parser.
pub(super) fn cpp_scalar_type(variable: &Variable) -> std::borrow::Cow<'_, VariableType> {
    use std::borrow::Cow;
    let ty = variable.type_name.inner();
    let Some(signed) = variable.integer_signedness() else {
        return Cow::Borrowed(ty);
    };
    if matches!(ty, VariableType::Base(name) if matches!(name.as_str(), "char" | "bool" | "_Bool"))
    {
        return Cow::Borrowed(ty);
    }
    let int = VariableType::Base(if signed { "int" } else { "unsigned int" }.into());
    Cow::Owned(match ty {
        VariableType::Bitfield(field, _) => VariableType::Bitfield(*field, Box::new(int)),
        _ => int,
    })
}

pub(super) fn read_cpp_variable_value(
    memory: &mut impl MemoryInterface,
    variable: &Variable,
    endian: gimli::RunTimeEndian,
) -> Option<LocalResult> {
    // Preserve symbolic enums, constants, pointer addresses and diagnostics.
    if !variable.is_cpp()
        || !variable.is_valid()
        || variable.has_value()
        || !matches!(
            variable.type_name.inner(),
            VariableType::Base(_) | VariableType::Bitfield(..)
        )
    {
        return None;
    }
    if !matches!(
        variable.memory_location,
        VariableLocation::Address(_)
            | VariableLocation::RegisterValue(_)
            | VariableLocation::Pieces { .. }
    ) {
        return None;
    }
    let size = usize::try_from(variable.byte_size?).ok()?;
    let raw = match variable.memory_location.read_raw(memory, size, endian) {
        Ok(raw) => raw,
        Err(DebugError::Probe(_)) => return Some(Err(VariableAvailability::ReadError)),
        Err(_) => return Some(Err(VariableAvailability::Unsupported)),
    };
    Some(
        format_cpp_raw_value(&cpp_scalar_type(variable), size, raw)
            .ok_or(VariableAvailability::Unsupported),
    )
}

pub(super) fn format_cpp_raw_value(
    ty: &VariableType,
    size: usize,
    raw: u128,
) -> Option<LocalValueOverride> {
    match ty {
        VariableType::Base(name) if name == "float" && size == 4 => {
            let text = f32::from_bits(raw as u32).to_string();
            Some(LocalValueOverride {
                editable: Some(text.clone()),
                display: text,
            })
        }
        VariableType::Base(name) if name == "double" && size == 8 => {
            let text = f64::from_bits(raw as u64).to_string();
            Some(LocalValueOverride {
                editable: Some(text.clone()),
                display: text,
            })
        }
        VariableType::Base(name) if name == "bool" || name == "_Bool" => {
            let text = (raw != 0).to_string();
            Some(LocalValueOverride {
                editable: Some(text.clone()),
                display: text,
            })
        }
        VariableType::Base(name) if name == "char" => {
            let byte = raw as u8;
            let display = if byte.is_ascii_graphic() || byte == b' ' {
                format!("'{}' ({byte})", char::from(byte))
            } else {
                format!("'\\x{byte:02X}' ({byte})")
            };
            Some(LocalValueOverride {
                display,
                editable: Some(byte.to_string()),
            })
        }
        VariableType::Base(name) if is_signed_cpp_integer(name) => {
            let text = sign_extend(raw, size).to_string();
            Some(LocalValueOverride {
                editable: Some(text.clone()),
                display: text,
            })
        }
        VariableType::Base(name) if is_unsigned_cpp_integer(name) => Some(LocalValueOverride {
            display: format_unsigned(raw, size),
            editable: Some(raw.to_string()),
        }),
        VariableType::Base(_) => None,
        VariableType::Bitfield(bitfield, inner) => {
            let total_bits = (size as u64).checked_mul(8)?;
            let offset = match bitfield.offset {
                BitOffset::FromLsb(offset) => offset,
                BitOffset::FromMsb(offset) => total_bits
                    .checked_sub(offset)?
                    .checked_sub(bitfield.length)?,
            };
            if bitfield.length == 0
                || offset >= 128
                || offset.saturating_add(bitfield.length) > total_bits
            {
                return None;
            }
            let mask = if bitfield.length >= 128 {
                u128::MAX
            } else {
                (1u128 << bitfield.length) - 1
            };
            let value = (raw >> offset) & mask;
            if matches!(inner.inner(), VariableType::Base(name) if is_signed_cpp_integer(name)) {
                let text = sign_extend_bits(value, bitfield.length).to_string();
                Some(LocalValueOverride {
                    editable: Some(text.clone()),
                    display: text,
                })
            } else {
                Some(LocalValueOverride {
                    display: format!("{value} (0x{value:X})"),
                    editable: Some(value.to_string()),
                })
            }
        }
        _ => None,
    }
}

/// Directly encode a C++ scalar or bitfield local variable into target-endian
/// memory bytes without masquerading as `DW_LANG_C`.
pub(super) fn encode_cpp_scalar_write(
    ty: &VariableType,
    size: usize,
    input: &str,
    existing_raw: Option<u128>,
    endian: gimli::RunTimeEndian,
) -> Result<Vec<u8>, String> {
    if size == 0 || size > 16 {
        return Err(format!("不支持 {size} 字节的 C++ 局部变量写入"));
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请输入要写入的值".to_owned());
    }
    let raw: u128 = match ty {
        VariableType::Base(name) if name == "float" && size == 4 => {
            let value = trimmed
                .parse::<f32>()
                .map_err(|_| format!("无法将 \"{trimmed}\" 解析为 float"))?;
            u128::from(value.to_bits())
        }
        VariableType::Base(name) if name == "double" && size == 8 => {
            let value = trimmed
                .parse::<f64>()
                .map_err(|_| format!("无法将 \"{trimmed}\" 解析为 double"))?;
            u128::from(value.to_bits())
        }
        VariableType::Base(name) if name == "bool" || name == "_Bool" => match trimmed {
            "true" | "TRUE" | "True" | "1" => 1,
            "false" | "FALSE" | "False" | "0" => 0,
            _ => {
                return Err(format!(
                    "无法将 \"{trimmed}\" 解析为 bool（支持 true/false/0/1）"
                ));
            }
        },
        VariableType::Base(name) if name == "char" && size == 1 => {
            let bytes = trimmed.as_bytes();
            if bytes.len() == 3 && bytes[0] == b'\'' && bytes[2] == b'\'' {
                u128::from(bytes[1])
            } else if let Ok(v) = parse_signed_i128(trimmed)
                && (i128::from(i8::MIN)..=i128::from(u8::MAX)).contains(&v)
            {
                u128::from(v as u8)
            } else {
                return Err(format!("无法将 \"{trimmed}\" 解析为 char"));
            }
        }
        VariableType::Base(name) if is_signed_cpp_integer(name) => {
            let value = parse_signed_i128(trimmed)
                .map_err(|_| format!("无法将 \"{trimmed}\" 解析为有符号整数"))?;
            let bits = (size * 8) as u32;
            let (min, max) = signed_range(bits);
            if value < min || value > max {
                return Err(format!(
                    "值 {value} 超出 {size} 字节有符号范围 [{min}, {max}]"
                ));
            }
            mask_to_bits(value as u128, bits)
        }
        VariableType::Base(name) if is_unsigned_cpp_integer(name) => {
            let value = parse_unsigned_u128(trimmed)
                .map_err(|_| format!("无法将 \"{trimmed}\" 解析为无符号整数"))?;
            let bits = (size * 8) as u32;
            let max = unsigned_max(bits);
            if value > max {
                return Err(format!("值 {value} 超出 {size} 字节无符号范围 [0, {max}]"));
            }
            value
        }
        VariableType::Bitfield(bitfield, inner) => {
            let total_bits = (size as u64)
                .checked_mul(8)
                .ok_or_else(|| "位域字节数溢出".to_owned())?;
            let offset = match bitfield.offset {
                BitOffset::FromLsb(offset) => offset,
                BitOffset::FromMsb(offset) => total_bits
                    .checked_sub(offset)
                    .and_then(|v| v.checked_sub(bitfield.length))
                    .ok_or_else(|| "位域偏移越界".to_owned())?,
            };
            if bitfield.length == 0
                || offset >= 128
                || offset.saturating_add(bitfield.length) > total_bits
            {
                return Err("位域元数据越界，拒绝写入".to_owned());
            }
            let bits = bitfield.length as u32;
            let field_bits: u128 = if matches!(inner.inner(), VariableType::Base(name) if is_signed_cpp_integer(name))
            {
                let value = parse_signed_i128(trimmed)
                    .map_err(|_| format!("无法将 \"{trimmed}\" 解析为有符号位域整数"))?;
                let (min, max) = signed_range(bits);
                if value < min || value > max {
                    return Err(format!(
                        "值 {value} 超出 {bits} bit 有符号范围 [{min}, {max}]"
                    ));
                }
                mask_to_bits(value as u128, bits)
            } else {
                let value = parse_unsigned_u128(trimmed)
                    .map_err(|_| format!("无法将 \"{trimmed}\" 解析为无符号位域整数"))?;
                let max = unsigned_max(bits);
                if value > max {
                    return Err(format!("值 {value} 超出 {bits} bit 无符号范围 [0, {max}]"));
                }
                value
            };
            let existing = existing_raw.ok_or_else(|| "写入位域前未能读取原容器内存".to_owned())?;
            let field_mask = mask_to_bits(u128::MAX, bits) << offset;
            (existing & !field_mask) | ((field_bits << offset) & field_mask)
        }
        other => {
            return Err(format!("暂不支持直接写入 C++ 类型 {}", other.c_type_name()));
        }
    };

    let mut bytes = raw.to_le_bytes()[..size].to_vec();
    if endian == gimli::RunTimeEndian::Big {
        bytes.reverse();
    }
    Ok(bytes)
}

fn parse_signed_i128(text: &str) -> Result<i128, ()> {
    if let Some(rest) = text
        .strip_prefix("-0x")
        .or_else(|| text.strip_prefix("-0X"))
    {
        let mag = u128::from_str_radix(rest, 16).map_err(|_| ())?;
        if mag == (1u128 << 127) {
            return Ok(i128::MIN);
        }
        i128::try_from(mag)
            .map_err(|_| ())
            .and_then(|v| v.checked_neg().ok_or(()))
    } else if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        let val = u128::from_str_radix(rest, 16).map_err(|_| ())?;
        i128::try_from(val).map_err(|_| ())
    } else {
        text.parse::<i128>().map_err(|_| ())
    }
}

fn parse_unsigned_u128(text: &str) -> Result<u128, ()> {
    if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u128::from_str_radix(rest, 16).map_err(|_| ())
    } else {
        text.parse::<u128>().map_err(|_| ())
    }
}

fn signed_range(bits: u32) -> (i128, i128) {
    if bits >= 128 {
        (i128::MIN, i128::MAX)
    } else {
        let min = -(1i128 << (bits - 1));
        let max = (1i128 << (bits - 1)) - 1;
        (min, max)
    }
}

fn unsigned_max(bits: u32) -> u128 {
    if bits >= 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    }
}

fn mask_to_bits(value: u128, bits: u32) -> u128 {
    if bits >= 128 {
        value
    } else {
        value & ((1u128 << bits) - 1)
    }
}

pub(super) fn is_signed_cpp_integer(name: &str) -> bool {
    !name.contains("unsigned")
        && matches!(
            name,
            "signed"
                | "signed char"
                | "short"
                | "signed short"
                | "short int"
                | "signed short int"
                | "short signed int"
                | "int"
                | "signed int"
                | "long"
                | "signed long"
                | "long int"
                | "signed long int"
                | "long signed int"
                | "long long"
                | "signed long long"
                | "long long int"
                | "signed long long int"
                | "long long signed int"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "isize"
        )
}

pub(super) fn is_unsigned_cpp_integer(name: &str) -> bool {
    name.contains("unsigned")
        || matches!(
            name,
            "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "usize"
                | "size_t"
                | "char8_t"
                | "char16_t"
                | "char32_t"
                | "wchar_t"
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
        // An empty descending stack may point one word past the last
        // readable word. This is a valid SP, not a readable address.
        if ram_ranges.iter().any(|range| range.end == stack_pointer) {
            return Ok(Vec::new());
        }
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
        let Some(offset) = (index as u64).checked_mul(4) else {
            break;
        };
        let Some(address) = start.checked_add(offset) else {
            break;
        };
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
