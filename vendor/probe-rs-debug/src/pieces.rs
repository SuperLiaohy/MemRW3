//! Bounded, read-only reconstruction of byte-aligned DWARF locations.

use crate::{DebugError, DebugRegisters, GimliReader, VariableLocation};
use gimli::{Location, Piece, RunTimeEndian};
use probe_rs::{MemoryInterface, RegisterValue};

pub(super) fn assemble(
    pieces: &[Piece<GimliReader>],
    registers: &DebugRegisters,
    memory: &mut dyn MemoryInterface,
    endian: RunTimeEndian,
) -> Result<VariableLocation, DebugError> {
    let invalid = || DebugError::WarnAndContinue {
        message: "Incomplete or unsupported DWARF piece".into(),
    };
    let mut bytes = Vec::new();
    for piece in pieces {
        let bits = piece.size_in_bits.ok_or_else(invalid)?;
        let offset = piece.bit_offset.unwrap_or(0);
        if bits == 0 || bits % 8 != 0 || offset % 8 != 0 {
            return Err(invalid());
        }
        let len = usize::try_from(bits / 8).map_err(|_| invalid())?;
        let skip = usize::try_from(offset / 8).map_err(|_| invalid())?;
        let end = bytes
            .len()
            .checked_add(len)
            .filter(|&n| n <= 65536)
            .ok_or_else(invalid)?;
        let from = bytes.len();
        bytes.resize(end, 0);
        let dest = &mut bytes[from..];
        match &piece.location {
            Location::Address { address } => {
                let start = address.checked_add(skip as u64).ok_or_else(invalid)?;
                start.checked_add(len as u64 - 1).ok_or_else(invalid)?;
                memory.read(start, dest)?;
            }
            Location::Bytes { value } => {
                dest.copy_from_slice(
                    value
                        .get(skip..)
                        .and_then(|b| b.get(..len))
                        .ok_or_else(invalid)?,
                );
            }
            Location::Register { .. } | Location::Value { .. } => {
                let value = match piece.location {
                    Location::Register { register } => registers
                        .get_register_by_dwarf_id(register.0)
                        .and_then(|r| r.value)
                        .ok_or_else(invalid)?,
                    Location::Value { value } => RegisterValue::U64(value.to_u64(u64::MAX)?),
                    _ => unreachable!(),
                };
                let width = skip.checked_add(len).ok_or_else(invalid)?;
                let raw = VariableLocation::RegisterValue(value).read_raw(memory, width, endian)?;
                dest.copy_from_slice(&raw.to_le_bytes()[skip..width]);
                if endian == RunTimeEndian::Big {
                    dest.reverse();
                }
            }
            // Never fill an optimized-out range with made-up bytes.
            _ => return Err(invalid()),
        }
    }
    Ok(VariableLocation::Pieces {
        bytes: bytes.into(),
        offset: 0,
    })
}
