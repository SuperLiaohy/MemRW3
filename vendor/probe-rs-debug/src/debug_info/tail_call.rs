//! Verify bounded chains of direct tail calls without inventing stack frames.

use super::{DebugError, DebugInfo, FunctionDie};
use gimli::AttributeValue;
use std::collections::{HashSet, VecDeque};

/// Address convention used by a DWARF tail-call record.
#[derive(Clone, Copy, Debug)]
pub enum TailCallSite {
    /// DWARF 5 DW_AT_call_pc points at the branch itself.
    Branch(u64),
    /// GNU DWARF 4 DW_AT_low_pc and DW_AT_call_return_pc point past it.
    AfterBranch(u64),
}

impl DebugInfo {
    /// Match a direct call's destination against the physical function at
    /// `pc`. A tail-call record alone never authorizes stack unwinding.
    pub fn has_tail_call_to(
        &self,
        entry: u64,
        pc: u64,
        verify: impl Fn(TailCallSite, u64) -> bool,
    ) -> Result<bool, DebugError> {
        const MAX_HOPS: usize = 8;
        const MAX_FUNCTIONS: usize = 64;
        let (_, functions) = self.get_function_dies(entry)?;
        let Some(caller) = functions.into_iter().next() else {
            return Ok(false);
        };
        if caller.function_die.tag() != gimli::DW_TAG_subprogram
            || !caller.ranges.iter().any(|range| range.start == entry)
        {
            return Ok(false);
        }
        // Breadth first makes the first visit to an entry its shortest path.
        // The separate node budget bounds branching graphs as well as cycles.
        let mut seen = HashSet::from([entry]);
        let mut queue = VecDeque::from([(caller, 0)]);
        while let Some((caller, depth)) = queue.pop_front() {
            let unit = caller.unit_info;
            let mut tree = unit.unit.entries_tree(Some(caller.function_die.offset()))?;
            let mut children = tree.root()?.children();
            while let Some(child) = children.next()? {
                let call = child.entry();
                let (flag, origin_attr, branch_attr) = match call.tag() {
                    gimli::DW_TAG_call_site => (
                        gimli::DW_AT_call_tail_call,
                        gimli::DW_AT_call_origin,
                        if call.attr(gimli::DW_AT_call_pc)?.is_some() {
                            gimli::DW_AT_call_pc
                        } else {
                            gimli::DW_AT_call_return_pc
                        },
                    ),
                    gimli::DW_TAG_GNU_call_site => (
                        gimli::DW_AT_GNU_tail_call,
                        gimli::DW_AT_abstract_origin,
                        gimli::DW_AT_low_pc,
                    ),
                    _ => continue,
                };
                if !matches!(call.attr_value(flag)?, Some(AttributeValue::Flag(true))) {
                    continue;
                }
                let (Some(origin), Some(location)) =
                    (call.attr(origin_attr)?, call.attr_value(branch_attr)?)
                else {
                    continue;
                };
                let Some(address) = self.dwarf.attr_address(&unit.unit, location)? else {
                    continue;
                };
                let site = if branch_attr == gimli::DW_AT_call_pc && caller.range_contains(address)
                {
                    TailCallSite::Branch(address)
                } else if branch_attr != gimli::DW_AT_call_pc
                    && address
                        .checked_sub(1)
                        .is_some_and(|last| caller.range_contains(last))
                {
                    TailCallSite::AfterBranch(address)
                } else {
                    continue;
                };

                let (target_unit, target) = self.resolve_die_reference_with_unit(&origin, unit)?;
                if target.tag() != gimli::DW_TAG_subprogram {
                    continue;
                }
                let mut ranges = self.dwarf.die_ranges(&target_unit.unit, &target)?;
                while let Some(range) = ranges.next()? {
                    if range.begin == 0 || seen.contains(&range.begin) || !verify(site, range.begin)
                    {
                        continue;
                    }
                    let Some(next) =
                        FunctionDie::new(target.clone(), target_unit, self, range.begin)?
                    else {
                        continue;
                    };
                    if next.range_contains(pc) {
                        return Ok(true);
                    }
                    if depth + 1 < MAX_HOPS && seen.len() < MAX_FUNCTIONS {
                        seen.insert(range.begin);
                        queue.push_back((next, depth + 1));
                    }
                }
            }
        }
        Ok(false)
    }
}
