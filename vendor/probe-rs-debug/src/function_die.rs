use gimli::UnitOffset;
use std::ops::Range;

use crate::{MemoryInterface, stack_frame::StackFrameInfo};

use super::{
    ColumnType, DebugError, DebugInfo, SourceLocation, VariableLocation, debug_info, extract_file,
    unit_info::{ExpressionResult, UnitInfo},
};

pub(crate) type Die<'abbrev, 'unit> =
    gimli::DebuggingInformationEntry<'abbrev, 'unit, debug_info::GimliReader, usize>;

/// Reference to a DIE for a function
#[derive(Clone)]
pub(crate) struct FunctionDie<'data> {
    /// A reference to the compilation unit this function belongs to.
    pub(crate) unit_info: &'data UnitInfo,
    /// The DIE (Debugging Information Entry) for the function.
    pub(crate) function_die: Die<'data, 'data>,
    /// Attribute sources for out-of-line definitions, inline instances and
    /// optimizer clones. Indexed attributes belong to the unit that defined them.
    inherited: Vec<(&'data UnitInfo, Die<'data, 'data>)>,
    /// The address ranges for which this function is valid.
    pub(crate) ranges: Vec<Range<u64>>,
}

impl<'a> FunctionDie<'a> {
    /// Create a new function DIE reference.
    /// We only return DIE's that are functions, with valid address ranges that represent machine code
    /// relevant to the address/program counter specified.
    /// Other DIE's will return None, and should be ignored.
    pub(crate) fn new(
        function_die: Die<'a, 'a>,
        unit_info: &'a UnitInfo,
        debug_info: &'a DebugInfo,
        address: u64,
    ) -> Result<Option<Self>, DebugError> {
        if !matches!(
            function_die.tag(),
            gimli::DW_TAG_subprogram | gimli::DW_TAG_inlined_subroutine
        ) {
            return Ok(None);
        }

        let mut gimli_ranges = debug_info
            .dwarf
            .die_ranges(&unit_info.unit, &function_die)?;
        let mut die_ranges = Vec::new();
        while let Ok(Some(gimli_range)) = gimli_ranges.next() {
            if gimli_range.begin == 0 {
                //TODO: The DW_AT_subprograms with low_pc == 0 cause overlapping ranges with other 'valid' function dies, and obscures the correct function die.
                // We need to understand what those mean, and how to handle them correctly.
                return Ok(None);
            }
            die_ranges.push(gimli_range.begin..gimli_range.end);
        }
        if !die_ranges.iter().any(|range| range.contains(&address)) {
            return Ok(None);
        }

        // Follow only descriptive attributes. Locations and PC ranges must
        // always come from the concrete instance, even for GCC IPA clones.
        const MAX_SOURCES: usize = 8;
        let mut inherited: Vec<(&UnitInfo, Die<'_, '_>)> = Vec::new();
        for index in 0..MAX_SOURCES {
            let (unit, die) = if index == 0 {
                (unit_info, function_die.clone())
            } else if let Some(source) = inherited.get(index - 1) {
                source.clone()
            } else {
                break;
            };
            for attr_name in [gimli::DW_AT_abstract_origin, gimli::DW_AT_specification] {
                let Some(attr) = die.attr(attr_name)? else {
                    continue;
                };
                let Ok((owner, source)) = debug_info.resolve_die_reference_with_unit(&attr, unit)
                else {
                    continue;
                };
                if source.tag() != gimli::DW_TAG_subprogram
                    || (std::ptr::eq(owner, unit_info) && source.offset() == function_die.offset())
                    || inherited
                        .iter()
                        .any(|(u, d)| std::ptr::eq(*u, owner) && d.offset() == source.offset())
                {
                    continue;
                }
                inherited.push((owner, source));
                if inherited.len() == MAX_SOURCES {
                    break;
                }
            }
            if inherited.len() == MAX_SOURCES {
                break;
            }
        }
        Ok(Some(Self {
            unit_info,
            function_die,
            inherited,
            ranges: die_ranges,
        }))
    }

    /// Test whether the given address is contained in the address ranges of this function.
    /// Use this, instead of checking for values between `low_pc()` and `high_pc()`, because
    /// the address ranges can be disjointed.
    pub(crate) fn range_contains(&self, address: u64) -> bool {
        self.ranges.iter().any(|range| range.contains(&address))
    }

    /// Returns the lowest valid address for which this function DIE is valid.
    /// Please use `range_contains()` to check whether an address is contained in the range.
    pub(crate) fn low_pc(&self) -> Option<u64> {
        self.ranges.first().map(|range| range.start)
    }

    /// Returns the highest valid address for which this function DIE is valid.
    /// Please use `range_contains()` to check whether an address is contained in the range.
    pub(crate) fn high_pc(&self) -> Option<u64> {
        self.ranges.last().map(|range| range.end)
    }

    /// Returns whether this is an inlined function DIE reference.
    pub(crate) fn is_inline(&self) -> bool {
        self.function_die.tag() == gimli::DW_TAG_inlined_subroutine
    }

    /// Returns the function name described by the die.
    pub(crate) fn function_name(&self, debug_info: &super::DebugInfo) -> Option<String> {
        let Some((owner, fn_name_attr)) = self.attribute(gimli::DW_AT_name) else {
            tracing::debug!("DW_AT_name attribute not found, unable to retrieve function name");
            return None;
        };
        match debug_info
            .dwarf
            .attr_string(&owner.unit, fn_name_attr.value())
        {
            Ok(fn_name_raw) => {
                let function_name = String::from_utf8_lossy(&fn_name_raw);

                let language = crate::language::from_dwarf(self.unit_info.get_language());
                Some(language.format_function_name(function_name.as_ref(), self, debug_info))
            }
            Err(error) => {
                tracing::debug!("No value for DW_AT_name: {:?}: error", error);

                None
            }
        }
    }

    /// Get the call site of an inlined function.
    ///
    /// If this function is not inlined (`is_inline()` returns false),
    /// this function returns `None`.
    pub(crate) fn inline_call_location(
        &self,
        debug_info: &super::DebugInfo,
    ) -> Option<SourceLocation> {
        if !self.is_inline() {
            return None;
        }

        let (owner, file_name_attr) = self.attribute(gimli::DW_AT_call_file)?;

        let path = extract_file(debug_info, &owner.unit, file_name_attr.value())?;
        let line = self
            .attribute(gimli::DW_AT_call_line)
            .and_then(|(_, line)| line.udata_value());

        let column = self.attribute(gimli::DW_AT_call_column).map(|(_, column)| {
            match column.udata_value() {
                None => ColumnType::LeftEdge,
                Some(c) => ColumnType::Column(c),
            }
        });

        let address = self.low_pc();

        Some(SourceLocation {
            line,
            column,
            path,
            address,
        })
    }

    pub(crate) fn attribute(
        &self,
        name: gimli::DwAt,
    ) -> Option<(&'a UnitInfo, debug_info::GimliAttribute)> {
        std::iter::once((self.unit_info, &self.function_die))
            .chain(self.inherited.iter().map(|(unit, die)| (*unit, die)))
            .find_map(|(unit, die)| Some((unit, die.attr(name).ok()??)))
    }

    /// Try to retrieve the frame base for this function
    pub fn frame_base(
        &self,
        debug_info: &super::DebugInfo,
        memory: &mut dyn MemoryInterface,
        frame_info: StackFrameInfo,
    ) -> Result<Option<u64>, DebugError> {
        match self.unit_info.extract_location(
            debug_info,
            &self.function_die,
            &VariableLocation::Unknown,
            memory,
            frame_info,
        )? {
            ExpressionResult::Location(VariableLocation::Address(address)) => Ok(Some(address)),
            ExpressionResult::Location(VariableLocation::RegisterValue(value)) => {
                Ok(value.try_into().ok())
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn parent_offset(&self) -> Option<(&'a UnitInfo, UnitOffset)> {
        let (unit, die) = self
            .inherited
            .last()
            .map(|(unit, die)| (*unit, die))
            .unwrap_or((self.unit_info, &self.function_die));
        Some((unit, unit.parent_offset(die.offset())?))
    }
}
