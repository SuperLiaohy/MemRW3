use std::collections::HashMap;

use super::*;

use super::super::svd::{SvdAccess, SvdRegister};

pub(super) fn register_runtimes(tree: &SvdTree) -> Vec<Vec<RegisterRuntime>> {
    tree.peripherals
        .iter()
        .map(|peripheral| {
            peripheral
                .registers
                .iter()
                .map(|_| RegisterRuntime::default())
                .collect()
        })
        .collect()
}

pub(super) fn rebuild_active_registers(
    tree: &SvdTree,
    runtimes: &[Vec<RegisterRuntime>],
) -> Vec<(usize, usize)> {
    let mut active = Vec::new();
    for (peripheral_index, (peripheral, peripheral_runtimes)) in
        tree.peripherals.iter().zip(runtimes.iter()).enumerate()
    {
        for (register_index, (register, runtime)) in peripheral
            .registers
            .iter()
            .zip(peripheral_runtimes.iter())
            .enumerate()
        {
            if runtime.enabled && register_is_readable(register) {
                active.push((peripheral_index, register_index));
            }
        }
    }
    active
}

pub(super) fn apply_saved_settings(
    tree: &SvdTree,
    runtimes: &mut [Vec<RegisterRuntime>],
    settings: &[SavedSvdRegister],
) -> Vec<(usize, usize)> {
    if settings.is_empty() {
        return rebuild_active_registers(tree, runtimes);
    }
    let mut index_by_key: HashMap<(&str, &str, u64), (usize, usize)> = HashMap::new();
    for (peripheral_index, peripheral) in tree.peripherals.iter().enumerate() {
        for (register_index, register) in peripheral.registers.iter().enumerate() {
            index_by_key.insert(
                (
                    peripheral.name.as_str(),
                    register.name.as_str(),
                    register.address,
                ),
                (peripheral_index, register_index),
            );
        }
    }
    for setting in settings {
        let Some(&(peripheral_index, register_index)) = index_by_key.get(&(
            setting.peripheral_name.as_str(),
            setting.register_name.as_str(),
            setting.address,
        )) else {
            continue;
        };
        let register = &tree.peripherals[peripheral_index].registers[register_index];
        if let Some(runtime) = runtimes
            .get_mut(peripheral_index)
            .and_then(|regs| regs.get_mut(register_index))
        {
            runtime.enabled = setting.enabled && register_is_readable(register);
            runtime.read_hz = setting.read_hz.clamp(MIN_REGISTER_HZ, MAX_REGISTER_HZ);
            runtime.last_request = None;
        }
    }
    rebuild_active_registers(tree, runtimes)
}

pub(super) fn register_is_readable(register: &SvdRegister) -> bool {
    register.access.unwrap_or(SvdAccess::ReadWrite).can_read()
}

pub(super) fn register_is_writable(register: &SvdRegister) -> bool {
    register.access.unwrap_or(SvdAccess::ReadWrite).can_write()
}

use crate::model::RegisterWidth;

pub(super) fn register_width(size_bits: Option<u32>) -> Result<RegisterWidth, String> {
    RegisterWidth::from_bits(size_bits)
}

pub(super) fn register_interval(read_hz: u32) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(read_hz.clamp(MIN_REGISTER_HZ, MAX_REGISTER_HZ)))
}

pub(super) fn min_duration(current: Option<Duration>, candidate: Duration) -> Option<Duration> {
    Some(current.map_or(candidate, |current| current.min(candidate)))
}

pub(super) fn register_value_text(runtime: &RegisterRuntime) -> String {
    match &runtime.value {
        Some(Ok(value)) => format!("0x{value:X}"),
        Some(Err(_)) => tr!("读取失败", "read failed").to_owned(),
        None => "—".to_owned(),
    }
}

pub(super) fn extract_field_value(reg_value: u64, bit_offset: u32, bit_width: u32) -> Option<u64> {
    if bit_width == 0 || bit_offset >= 64 {
        return None;
    }
    let shifted = reg_value >> bit_offset;
    let effective_width = bit_width.min(64 - bit_offset);
    if effective_width >= 64 {
        Some(shifted)
    } else {
        let mask = (1u64 << effective_width) - 1;
        Some(shifted & mask)
    }
}

pub(super) fn parse_register_value(text: &str, width: RegisterWidth) -> Result<u64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(tr!("请输入寄存器值", "Please enter a register value.").to_owned());
    }
    let value = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        text.parse::<u64>()
    }
    .map_err(|_| {
        tr!(
            "无法解析寄存器值: {}",
            "Cannot parse register value: {}",
            text
        )
    })?;
    if value > width.max_value() {
        return Err(tr!(
            "值 0x{:X} 超出 {} 字节范围",
            "Value 0x{:X} is out of range for {} bytes.",
            value,
            width.bytes()
        ));
    }
    Ok(value)
}
