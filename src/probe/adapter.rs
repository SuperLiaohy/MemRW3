//! All conversions between probe-rs and the application's hardware-independent model.
use crate::model::{ChipEntry, HaltReason, ProbeSelector, TargetIsa, WireProtocol};

pub(crate) fn available_chips() -> Vec<ChipEntry> {
    let mut chips: Vec<String> = probe_rs::config::Registry::from_builtin_families()
        .families()
        .iter()
        .flat_map(|f| f.variants.iter().map(|v| v.name.clone()))
        .collect();
    chips.sort();
    chips.into_iter().map(ChipEntry::new).collect()
}

pub(super) fn target_memory(target: &probe_rs::config::Target) -> crate::model::TargetMemory {
    let Some(core) = target.cores.first() else {
        return Default::default();
    };
    let mut memory = crate::model::TargetMemory::default();
    for region in &target.memory_map {
        if let Some(r) = region.as_ram_region()
            && r.accessible_by(&core.name)
            && r.is_readable()
        {
            memory.ram.push(r.range.clone());
        }
        if let Some(r) = region.as_nvm_region()
            && !r.is_alias
            && r.accessible_by(&core.name)
            && r.is_executable()
            && r.is_readable()
            && target.flash_algorithms.iter().any(|a| {
                let range = &a.flash_properties.address_range;
                range.start <= r.range.start && r.range.end <= range.end
            })
        {
            memory.flash.push(r.range.clone());
        }
    }
    memory
}

#[test]
fn h723_uses_application_flash_and_distinct_ram_banks_without_a_probe() {
    let target = probe_rs::config::Registry::from_builtin_families()
        .get_target_by_name("STM32H723VG")
        .unwrap();
    let memory = target_memory(&target);
    assert_eq!(memory.flash.len(), 1);
    assert_eq!(memory.flash[0], 0x08000000..0x08100000);
    assert!(memory.ram.contains(&(0x20000000..0x20020000)));
    assert!(memory.ram.contains(&(0x24000000..0x24050000)));
    assert!(
        !memory
            .ram
            .iter()
            .any(|r| r.contains(&0x23000000) || r.contains(&0x40000000))
    );
}

impl From<WireProtocol> for probe_rs::probe::WireProtocol {
    fn from(protocol: WireProtocol) -> Self {
        match protocol {
            WireProtocol::Swd => Self::Swd,
            WireProtocol::Jtag => Self::Jtag,
        }
    }
}

impl From<&probe_rs::probe::DebugProbeInfo> for ProbeSelector {
    fn from(info: &probe_rs::probe::DebugProbeInfo) -> Self {
        Self {
            vid: info.vendor_id,
            pid: info.product_id,
            serial_number: info.serial_number.clone(),
            interface: info.interface,
            identifier: info.identifier.clone(),
        }
    }
}

impl From<probe_rs::HaltReason> for HaltReason {
    fn from(reason: probe_rs::HaltReason) -> Self {
        match reason {
            probe_rs::HaltReason::Request => Self::Request,
            probe_rs::HaltReason::Step => Self::Step,
            probe_rs::HaltReason::Exception => Self::Exception,
            probe_rs::HaltReason::Watchpoint => Self::Watchpoint,
            probe_rs::HaltReason::Breakpoint(cause) => match cause {
                probe_rs::BreakpointCause::Hardware => Self::HardwareBreakpoint,
                probe_rs::BreakpointCause::Software => Self::SoftwareBreakpoint,
                probe_rs::BreakpointCause::Semihosting(_) => Self::Semihosting,
                probe_rs::BreakpointCause::Unknown => Self::Unknown,
            },
            probe_rs::HaltReason::External => Self::External,
            probe_rs::HaltReason::Multiple => Self::Multiple,
            probe_rs::HaltReason::Unknown => Self::Unknown,
        }
    }
}

impl From<probe_rs::InstructionSet> for TargetIsa {
    fn from(isa: probe_rs::InstructionSet) -> Self {
        match isa {
            probe_rs::InstructionSet::Thumb2 => Self::Thumb2,
            probe_rs::InstructionSet::A32 => Self::Arm32,
            probe_rs::InstructionSet::A64 => Self::A64,
            probe_rs::InstructionSet::RV32 => Self::Rv32,
            probe_rs::InstructionSet::RV32C => Self::Rv32C,
            probe_rs::InstructionSet::Xtensa => Self::Xtensa,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_wire_protocols() {
        use probe_rs::probe::WireProtocol as Backend;
        assert_eq!(Backend::from(WireProtocol::Jtag), Backend::Jtag);
        assert_eq!(Backend::from(WireProtocol::Swd), Backend::Swd);
    }

    #[test]
    fn halt_reason_maps_probe_rs_variants() {
        assert_eq!(
            HaltReason::from(probe_rs::HaltReason::Breakpoint(
                probe_rs::BreakpointCause::Hardware
            )),
            HaltReason::HardwareBreakpoint
        );
        assert_eq!(
            HaltReason::from(probe_rs::HaltReason::Step),
            HaltReason::Step
        );
    }
}
