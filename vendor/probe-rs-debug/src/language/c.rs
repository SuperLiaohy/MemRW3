use probe_rs::MemoryInterface;

use crate::{
    Bitfield, DebugError, Variable, VariableCache, VariableLocation, VariableName, VariableType,
    VariableValue,
    language::{
        ProgrammingLanguage,
        value::{Value, format_float},
    },
};
use std::fmt::{Display, Write};

mod declarator;

#[derive(Debug, Clone)]
pub struct C;

impl ProgrammingLanguage for C {
    fn read_variable_value(
        &self,
        variable: &Variable,
        memory: &mut dyn MemoryInterface,
        variable_cache: &VariableCache,
    ) -> VariableValue {
        let (base, field) = scalar_parts(variable);
        match base {
            Some("char") if field.is_none() => {
                CChar::get_value(variable, memory, variable_cache).into()
            }
            Some("float") if variable.byte_size == Some(4) => variable
                .memory_location
                .read_raw(memory, 4, variable.endian)
                .map(|raw| format_float(f32::from_bits(raw as u32) as f64))
                .into(),
            Some("double") if variable.byte_size == Some(8) => variable
                .memory_location
                .read_raw(memory, 8, variable.endian)
                .map(|raw| format_float(f64::from_bits(raw as u64)))
                .into(),
            _ => match variable.integer_signedness() {
                Some(true) => SignedInt::get_value(variable, field, memory, variable_cache).into(),
                Some(false) => {
                    UnsignedInt::get_value(variable, field, memory, variable_cache).into()
                }
                None => VariableValue::Empty,
            },
        }
    }

    fn update_variable(
        &self,
        variable: &Variable,
        memory: &mut dyn MemoryInterface,
        new_value: &str,
    ) -> Result<(), DebugError> {
        let (base, field) = scalar_parts(variable);
        match base {
            Some("char") if field.is_none() => CChar::update_value(variable, memory, new_value),
            Some("float") if variable.byte_size == Some(4) => write_unsigned_bytes(
                variable,
                None,
                memory,
                new_value
                    .parse::<f32>()
                    .map_err(|e| DebugError::Other(e.to_string()))?
                    .to_bits()
                    .into(),
            ),
            Some("double") if variable.byte_size == Some(8) => write_unsigned_bytes(
                variable,
                None,
                memory,
                new_value
                    .parse::<f64>()
                    .map_err(|e| DebugError::Other(e.to_string()))?
                    .to_bits()
                    .into(),
            ),
            _ => match variable.integer_signedness() {
                Some(true) => SignedInt::update_value(variable, field, memory, new_value),
                Some(false) => UnsignedInt::update_value(variable, field, memory, new_value),
                None => Err(DebugError::WarnAndContinue {
                    message: format!("Cannot update {}", variable.type_name()),
                }),
            },
        }
    }

    fn format_array_type(&self, item_type: &str, length: usize) -> String {
        format!("{item_type}[{length}]")
    }

    fn format_enum_value(&self, _type_name: &VariableType, value: &VariableName) -> VariableValue {
        VariableValue::Valid(value.to_string())
    }

    fn format_pointer_type(&self, pointee: Option<&str>) -> String {
        format!("{}*", pointee.unwrap_or("void"))
    }

    fn process_tag_with_no_type(&self, variable: &Variable, tag: gimli::DwTag) -> VariableValue {
        match tag {
            gimli::DW_TAG_const_type => VariableValue::Valid("const void".to_string()),
            gimli::DW_TAG_pointer_type => {
                let name = if let VariableLocation::Address(addr) = variable.memory_location {
                    format!("void* @ {addr:X}")
                } else {
                    "void*".to_string()
                };

                VariableValue::Valid(name)
            }
            _ => VariableValue::Error(format!("Error: Failed to decode {tag} type reference")),
        }
    }
}

fn scalar_parts(variable: &Variable) -> (Option<&str>, Option<Bitfield>) {
    let (base, field) = match variable.type_name.inner() {
        VariableType::Bitfield(field, ty) => (ty.inner(), Some(*field)),
        ty => (ty, None),
    };
    (
        if let VariableType::Base(name) = base {
            Some(name.as_str())
        } else {
            None
        },
        field,
    )
}

struct CChar(u8);

impl Display for CChar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = self.0;
        if c.is_ascii() {
            f.write_char(c as char)
        } else {
            f.write_fmt(format_args!("\\x{c:02x}"))
        }
    }
}

impl Value for CChar {
    fn get_value(
        variable: &Variable,
        memory: &mut dyn MemoryInterface,
        _variable_cache: &VariableCache,
    ) -> Result<Self, DebugError>
    where
        Self: Sized,
    {
        let buff = variable
            .memory_location
            .read_raw(memory, 1, variable.endian)? as u8;

        Ok(Self(buff))
    }

    fn update_value(
        variable: &Variable,
        memory: &mut dyn MemoryInterface,
        new_value: &str,
    ) -> Result<(), DebugError> {
        fn input_error(value: &str) -> DebugError {
            DebugError::WarnAndContinue {
                message: format!(
                    "Invalid value for char: {value}. Please provide a single character."
                ),
            }
        }

        // TODO: what do we want to support here exactly? This is now symmetrical with get_value
        // but we could be somewhat smarter, too.
        let new_value = if new_value.len() == 1 && new_value.is_ascii() {
            new_value.as_bytes()[0]
        } else if new_value.starts_with("\\x") && [3, 4].contains(&new_value.len()) {
            u8::from_str_radix(&new_value[2..], 16).map_err(|_| input_error(new_value))?
        } else {
            return Err(input_error(new_value));
        };

        memory.write_word_8(variable.memory_location.memory_address()?, new_value)?;

        Ok(())
    }
}

struct UnsignedInt(u128);

impl Display for UnsignedInt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!("{}", self.0))
    }
}

impl UnsignedInt {
    fn get_value(
        variable: &Variable,
        bitfield: Option<Bitfield>,
        memory: &mut dyn MemoryInterface,
        _variable_cache: &VariableCache,
    ) -> Result<Self, DebugError>
    where
        Self: Sized,
    {
        let bytes = variable.byte_size.unwrap_or(0) as usize;
        let value = variable
            .memory_location
            .read_raw(memory, bytes, variable.endian)?;

        // Extract bitfield bits
        let value = match bitfield {
            Some(bitfield) => bitfield.extract(value),
            None => value,
        };

        Ok(Self(value))
    }

    fn update_value(
        variable: &Variable,
        bitfield: Option<Bitfield>,
        memory: &mut dyn MemoryInterface,
        new_value: &str,
    ) -> Result<(), DebugError> {
        match parse_int::parse::<u128>(new_value) {
            Ok(value) if value <= (u128::MAX >> (128 - integer_width(variable, bitfield)?)) => {
                write_unsigned_bytes(variable, bitfield, memory, value)
            }
            Ok(_) => Err(DebugError::Other("Unsigned integer out of range".into())),
            Err(e) => Err(DebugError::WarnAndContinue {
                message: format!("Invalid data conversion from value: {new_value:?}. {e:?}"),
            }),
        }
    }
}

fn write_unsigned_bytes(
    variable: &Variable,
    bitfield: Option<Bitfield>,
    memory: &mut dyn MemoryInterface,
    unsigned: u128,
) -> Result<(), DebugError> {
    let size = integer_width(variable, None)? as usize / 8;
    let value = if let Some(bitfield) = bitfield {
        let current = variable
            .memory_location
            .read_raw(memory, size, variable.endian)?;
        bitfield.insert(current, unsigned)
    } else {
        unsigned
    };
    let mut bytes = value.to_le_bytes();
    if variable.endian == gimli::RunTimeEndian::Big {
        bytes[..size].reverse();
    }
    memory.write_8(variable.memory_location.memory_address()?, &bytes[..size])?;
    Ok(())
}

fn integer_width(variable: &Variable, field: Option<Bitfield>) -> Result<u64, DebugError> {
    let size = variable
        .byte_size
        .filter(|n| (1..=16).contains(n))
        .ok_or_else(|| DebugError::Other("Invalid scalar width".into()))?;
    let bits = size * 8;
    match field {
        None => Ok(bits),
        Some(Bitfield {
            offset: crate::BitOffset::FromLsb(offset),
            length,
        }) if length > 0 && offset.saturating_add(length) <= bits => Ok(length),
        _ => Err(DebugError::Other("Invalid bitfield width".into())),
    }
}

struct SignedInt(i128);

impl Display for SignedInt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!("{}", self.0))
    }
}

impl SignedInt {
    fn get_value(
        variable: &Variable,
        bitfield: Option<Bitfield>,
        memory: &mut dyn MemoryInterface,
        variable_cache: &VariableCache,
    ) -> Result<Self, DebugError>
    where
        Self: Sized,
    {
        // We read the number as Unsigned first, to avoid duplicating the bitfield handling.
        let unsigned = UnsignedInt::get_value(variable, bitfield, memory, variable_cache)?.0;
        let bytes = variable.byte_size.unwrap_or(1).min(16) as usize;

        // Sign extend
        let sign_bit_shift = match bitfield {
            Some(bitfield) => bitfield.length() as usize - 1,
            None => (bytes * 8) - 1,
        };

        let negative = unsigned & (1 << sign_bit_shift) != 0;
        let value = if negative {
            (unsigned | (!0 << sign_bit_shift)) as i128
        } else {
            unsigned as i128
        };

        Ok(Self(value))
    }

    fn update_value(
        variable: &Variable,
        bitfield: Option<Bitfield>,
        memory: &mut dyn MemoryInterface,
        new_value: &str,
    ) -> Result<(), DebugError> {
        match parse_int::parse::<i128>(new_value) {
            Ok(value) => {
                let shift = 128 - integer_width(variable, bitfield)?;
                if (value << shift) >> shift != value {
                    return Err(DebugError::Other("Signed integer out of range".into()));
                }
                write_unsigned_bytes(variable, bitfield, memory, value as u128)
            }
            Err(e) => Err(DebugError::WarnAndContinue {
                message: format!("Invalid data conversion from value: {new_value:?}. {e:?}"),
            }),
        }
    }
}

impl From<Result<UnsignedInt, DebugError>> for VariableValue {
    fn from(val: Result<UnsignedInt, DebugError>) -> Self {
        val.map_or_else(
            |err| VariableValue::Error(format!("{err:?}")),
            |value| VariableValue::Valid(value.to_string()),
        )
    }
}

impl From<Result<SignedInt, DebugError>> for VariableValue {
    fn from(val: Result<SignedInt, DebugError>) -> Self {
        val.map_or_else(
            |err| VariableValue::Error(format!("{err:?}")),
            |value| VariableValue::Valid(value.to_string()),
        )
    }
}
