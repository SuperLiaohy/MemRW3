//! Validate DWARF static storage against the linked image, before projecting
//! a member or array index. A target RAM map alone cannot prove liveness.
use object::{Object, ObjectSection, ObjectSymbol, SectionFlags, SymbolKind, elf};
use std::ops::Range;

pub(super) struct Storage {
    sections: Vec<Range<u64>>,
    zero_symbols: Vec<(String, u64)>,
    max_address: u64,
}

impl Storage {
    pub(super) fn from_elf(file: &object::File<'_>) -> Self {
        let mut sections = Vec::new();
        let mut zero_sections = std::collections::HashMap::new();
        for section in file.sections() {
            let SectionFlags::Elf { sh_flags } = section.flags() else {
                continue;
            };
            if sh_flags & u64::from(elf::SHF_ALLOC) == 0
                || sh_flags & u64::from(elf::SHF_TLS) != 0
                || section.size() == 0
            {
                continue;
            }
            let start = section.address();
            let Some(end) = start.checked_add(section.size()) else {
                continue;
            };
            // Use VMAs and section sizes, including SHT_NOBITS (.bss).
            sections.push(start..end);
            if start == 0 {
                zero_sections.insert(section.index(), end);
            }
        }
        let mut zero_symbols = Vec::new();
        if !zero_sections.is_empty() {
            for sym in file.symbols() {
                if sym.address() == 0
                    && sym.kind() == SymbolKind::Data
                    && let Some(section_end) =
                        sym.section_index().and_then(|id| zero_sections.get(&id))
                    && let Ok(name) = sym.name()
                    && !name.is_empty()
                {
                    let limit = if sym.size() == 0 {
                        *section_end
                    } else {
                        sym.size().min(*section_end)
                    };
                    zero_symbols.push((name.to_owned(), limit));
                }
            }
        }
        Self {
            sections,
            zero_symbols,
            max_address: if file.is_64() {
                u64::MAX
            } else {
                u32::MAX.into()
            },
        }
    }

    pub(super) fn contains(&self, base: u64, address: u64, size: u64, symbol: &str) -> bool {
        let Some(end) = address.checked_add(size.max(1)) else {
            return false;
        };
        if base > address
            || address >= self.max_address
            || end - 1 > self.max_address
            || !self
                .sections
                .iter()
                .any(|s| s.start <= base && end <= s.end)
        {
            return false;
        }
        // Zero may be real ITCM, or a relocation left behind by --gc-sections.
        // Require the matching object, not just unrelated storage at zero.
        base != 0
            || self
                .zero_symbols
                .iter()
                .any(|(name, len)| name == symbol && end <= *len)
    }

    #[cfg(test)]
    pub(super) fn synthetic_ram() -> Self {
        Self {
            sections: std::iter::once(0x2000_0000..0x2002_0000).collect(),
            zero_symbols: vec![],
            max_address: u32::MAX.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::{
        Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolScope, write,
    };

    #[test]
    fn address_zero_requires_a_matching_live_object_even_in_allocated_bss() {
        let mut file = write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let bss = file.add_section(vec![], b".bss".to_vec(), SectionKind::UninitializedData);
        file.append_section_bss(bss, 16, 4);
        let debug = file.add_section(vec![], b".debug_info".to_vec(), SectionKind::Debug);
        file.append_section_data(debug, &[0; 64], 1);
        file.add_symbol(write::Symbol {
            name: b"live".to_vec(),
            value: 0,
            size: 12,
            kind: SymbolKind::Data,
            scope: SymbolScope::Linkage,
            weak: false,
            section: write::SymbolSection::Section(bss),
            flags: SymbolFlags::None,
        });
        let data = file.write().unwrap();
        let storage = Storage::from_elf(&object::File::parse(&data[..]).unwrap());
        assert!(storage.contains(0, 0, 12, "live"));
        assert!(storage.contains(0, 10, 2, "live"));
        assert!(!storage.contains(0, 0, 12, "discarded"));
        assert!(!storage.contains(0, 10, 2, "discarded"));
        assert!(!storage.contains(0, 0, 14, "live"));
        assert!(storage.contains(12, 12, 4, "other"));
        assert!(!storage.contains(12, 12, 5, "other"));
        assert!(!storage.contains(12, 12, u64::MAX, "other"));
    }
}
