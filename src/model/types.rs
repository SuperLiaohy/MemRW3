use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::tr;

/// Debug probe wire protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum WireProtocol {
    #[default]
    Swd,
    Jtag,
}

impl WireProtocol {
    pub const ALL: [Self; 2] = [Self::Swd, Self::Jtag];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Swd => "SWD",
            Self::Jtag => "JTAG",
        }
    }

    pub const fn as_probe_rs(self) -> probe_rs::probe::WireProtocol {
        match self {
            Self::Swd => probe_rs::probe::WireProtocol::Swd,
            Self::Jtag => probe_rs::probe::WireProtocol::Jtag,
        }
    }
}

impl std::fmt::Display for WireProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Structured probe identity used to select a specific hardware debug probe
/// without relying on formatted display strings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProbeSelector {
    pub vid: u16,
    pub pid: u16,
    pub serial_number: Option<String>,
    pub interface: Option<u8>,
    pub identifier: String,
}

impl ProbeSelector {
    pub fn from_probe_info(info: &probe_rs::probe::DebugProbeInfo) -> Self {
        Self {
            vid: info.vendor_id,
            pid: info.product_id,
            serial_number: info.serial_number.clone(),
            interface: info.interface,
            identifier: info.identifier.clone(),
        }
    }

    pub fn matches_probe_info(&self, info: &probe_rs::probe::DebugProbeInfo) -> bool {
        self.vid == info.vendor_id
            && self.pid == info.product_id
            && self.serial_number == info.serial_number
            && self.interface == info.interface
            && self.identifier == info.identifier
    }

    pub fn display_label(&self) -> String {
        let sn = self.serial_number.as_deref().unwrap_or("N/A");
        match self.interface {
            Some(interface) => format!(
                "{} ({:04X}:{:04X} #{interface}, SN:{sn})",
                self.identifier, self.vid, self.pid
            ),
            None => format!(
                "{} ({:04X}:{:04X}, SN:{sn})",
                self.identifier, self.vid, self.pid
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeDescriptor {
    pub selector: ProbeSelector,
}

impl ProbeDescriptor {
    pub fn from_probe_info(info: &probe_rs::probe::DebugProbeInfo) -> Self {
        Self {
            selector: ProbeSelector::from_probe_info(info),
        }
    }

    pub fn display_label(&self) -> String {
        self.selector.display_label()
    }
}

/// Valid bus access width for peripheral register reads and writes.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RegisterWidth {
    B1 = 1,
    B2 = 2,
    B4 = 4,
    B8 = 8,
}

impl RegisterWidth {
    pub const fn bytes(self) -> u8 {
        self as u8
    }

    pub const fn bytes_u32(self) -> u32 {
        self as u32
    }

    pub const fn max_value(self) -> u64 {
        match self {
            Self::B1 => u8::MAX as u64,
            Self::B2 => u16::MAX as u64,
            Self::B4 => u32::MAX as u64,
            Self::B8 => u64::MAX,
        }
    }

    pub fn from_bits(size_bits: Option<u32>) -> Result<Self, String> {
        match size_bits.unwrap_or(32) {
            1..=8 => Ok(Self::B1),
            9..=16 => Ok(Self::B2),
            17..=32 => Ok(Self::B4),
            33..=64 => Ok(Self::B8),
            bits => Err(tr!(
                "不支持 {} bit 寄存器",
                "{} bit registers are not supported.",
                bits
            )),
        }
    }

    #[allow(dead_code)] // Used by Phase 5 deserialization / validation.
    pub fn from_bytes(bytes: u8) -> Result<Self, String> {
        match bytes {
            1 => Ok(Self::B1),
            2 => Ok(Self::B2),
            4 => Ok(Self::B4),
            8 => Ok(Self::B8),
            other => Err(tr!(
                "不支持 {} 字节寄存器",
                "{} byte registers are not supported.",
                other
            )),
        }
    }
}

/// Scalar acquisition / display representation for a pooled static variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScalarType {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    Float,
    Double,
    Other,
}

impl ScalarType {
    pub const fn label(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::Float => "float",
            Self::Double => "double",
            Self::Other => "other",
        }
    }

    pub const fn byte_size(self) -> Option<u32> {
        match self {
            Self::U8 | Self::I8 => Some(1),
            Self::U16 | Self::I16 => Some(2),
            Self::U32 | Self::I32 | Self::Float => Some(4),
            Self::U64 | Self::I64 | Self::Double => Some(8),
            Self::Other => None,
        }
    }

    pub const fn is_readable(self) -> bool {
        !matches!(self, Self::Other)
    }

    pub fn decode_le_f64(self, raw: &[u8]) -> f64 {
        match self {
            Self::U8 => raw.first().copied().unwrap_or(0) as f64,
            Self::I8 => raw.first().copied().unwrap_or(0) as i8 as f64,
            Self::U16 => read_le_bytes::<2>(raw).map(u16::from_le_bytes).unwrap_or(0) as f64,
            Self::I16 => read_le_bytes::<2>(raw).map(i16::from_le_bytes).unwrap_or(0) as f64,
            Self::U32 => read_le_bytes::<4>(raw).map(u32::from_le_bytes).unwrap_or(0) as f64,
            Self::I32 => read_le_bytes::<4>(raw).map(i32::from_le_bytes).unwrap_or(0) as f64,
            Self::U64 => read_le_bytes::<8>(raw).map(u64::from_le_bytes).unwrap_or(0) as f64,
            Self::I64 => read_le_bytes::<8>(raw).map(i64::from_le_bytes).unwrap_or(0) as f64,
            Self::Float => read_le_bytes::<4>(raw)
                .map(f32::from_le_bytes)
                .unwrap_or(0.0) as f64,
            Self::Double => read_le_bytes::<8>(raw)
                .map(f64::from_le_bytes)
                .unwrap_or(0.0),
            Self::Other => 0.0,
        }
    }

    pub fn format_le_into(self, raw: &[u8], out: &mut String) {
        out.clear();
        let _ = match self {
            Self::U8 => {
                let value = raw.first().copied().unwrap_or(0);
                write!(out, "0x{value:02X} ({value})")
            }
            Self::I8 => {
                let value = raw.first().copied().unwrap_or(0) as i8;
                write!(out, "0x{:02X} ({value})", value as u8)
            }
            Self::U16 => {
                let value = read_le_bytes::<2>(raw).map(u16::from_le_bytes).unwrap_or(0);
                write!(out, "0x{value:04X} ({value})")
            }
            Self::I16 => {
                let value = read_le_bytes::<2>(raw).map(i16::from_le_bytes).unwrap_or(0);
                write!(out, "0x{:04X} ({value})", value as u16)
            }
            Self::U32 => {
                let value = read_le_bytes::<4>(raw).map(u32::from_le_bytes).unwrap_or(0);
                write!(out, "0x{value:08X} ({value})")
            }
            Self::I32 => {
                let value = read_le_bytes::<4>(raw).map(i32::from_le_bytes).unwrap_or(0);
                write!(out, "0x{:08X} ({value})", value as u32)
            }
            Self::U64 => {
                let value = read_le_bytes::<8>(raw).map(u64::from_le_bytes).unwrap_or(0);
                write!(out, "0x{value:016X} ({value})")
            }
            Self::I64 => {
                let value = read_le_bytes::<8>(raw).map(i64::from_le_bytes).unwrap_or(0);
                write!(out, "0x{:016X} ({value})", value as u64)
            }
            Self::Float => {
                let value = read_le_bytes::<4>(raw)
                    .map(f32::from_le_bytes)
                    .unwrap_or(0.0);
                write!(out, "{value:.4}")
            }
            Self::Double => {
                let value = read_le_bytes::<8>(raw)
                    .map(f64::from_le_bytes)
                    .unwrap_or(0.0);
                write!(out, "{value:.6}")
            }
            Self::Other => write!(out, "{raw:02X?}"),
        };
    }
}

fn read_le_bytes<const N: usize>(raw: &[u8]) -> Option<[u8; N]> {
    raw.get(..N)?.try_into().ok()
}

/// Pure domain descriptor for adding or matching a static variable in `VariablePool`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableSpec {
    pub name: String,
    pub address: u64,
    pub scalar_type: ScalarType,
    pub size: u32,
}

#[cfg(test)]
mod tests {
    use super::{ProbeSelector, RegisterWidth, ScalarType, WireProtocol};

    #[test]
    fn wire_protocol_round_trips_and_maps_to_probe_rs() {
        for protocol in WireProtocol::ALL {
            let json = serde_json::to_string(&protocol).expect("serialize wire protocol");
            let parsed: WireProtocol =
                serde_json::from_str(&json).expect("deserialize wire protocol");
            assert_eq!(parsed, protocol);
        }
        assert_eq!(
            serde_json::to_string(&WireProtocol::Swd).unwrap(),
            "\"SWD\""
        );
        assert_eq!(
            WireProtocol::Jtag.as_probe_rs(),
            probe_rs::probe::WireProtocol::Jtag
        );
    }

    #[test]
    fn probe_selector_distinguishes_probes_without_serial_numbers() {
        let probe_a = ProbeSelector {
            vid: 0x0483,
            pid: 0x3748,
            serial_number: None,
            interface: Some(0),
            identifier: "STLink V2".to_owned(),
        };
        let probe_b = ProbeSelector {
            vid: 0x0483,
            pid: 0x374B,
            serial_number: None,
            interface: Some(1),
            identifier: "STLink V2".to_owned(),
        };
        assert_ne!(probe_a, probe_b);
        assert_ne!(probe_a.display_label(), probe_b.display_label());
    }

    #[test]
    fn register_width_validates_bit_and_byte_sizes() {
        assert_eq!(RegisterWidth::from_bits(Some(1)), Ok(RegisterWidth::B1));
        assert_eq!(RegisterWidth::from_bits(Some(16)), Ok(RegisterWidth::B2));
        assert_eq!(RegisterWidth::from_bits(None), Ok(RegisterWidth::B4));
        assert_eq!(RegisterWidth::from_bits(Some(64)), Ok(RegisterWidth::B8));
        assert!(RegisterWidth::from_bits(Some(0)).is_err());
        assert!(RegisterWidth::from_bits(Some(128)).is_err());
        assert_eq!(RegisterWidth::from_bytes(4), Ok(RegisterWidth::B4));
        assert!(RegisterWidth::from_bytes(3).is_err());
    }

    #[test]
    fn scalar_type_decodes_and_formats_little_endian_values() {
        assert_eq!(
            ScalarType::I16.decode_le_f64(&(-1234i16).to_le_bytes()),
            -1234.0
        );
        assert_eq!(ScalarType::U32.byte_size(), Some(4));
        assert_eq!(ScalarType::Other.byte_size(), None);
        let mut formatted = String::new();
        ScalarType::I8.format_le_into(&(-5i8).to_le_bytes(), &mut formatted);
        assert_eq!(formatted, "0xFB (-5)");
    }
}
