use super::*;

use super::super::svd::SvdRegister;

pub(super) fn register_runtimes(tree: &SvdTree) -> HashMap<(usize, usize), RegisterRuntime> {
    tree.peripherals
        .iter()
        .enumerate()
        .flat_map(|(peripheral_index, peripheral)| {
            peripheral
                .registers
                .iter()
                .enumerate()
                .map(move |(register_index, _)| {
                    (
                        (peripheral_index, register_index),
                        RegisterRuntime::default(),
                    )
                })
        })
        .collect()
}

pub(super) fn apply_saved_settings(
    tree: &SvdTree,
    runtimes: &mut HashMap<(usize, usize), RegisterRuntime>,
    settings: &[SavedSvdRegister],
) {
    for setting in settings {
        let Some((peripheral_index, peripheral)) = tree
            .peripherals
            .iter()
            .enumerate()
            .find(|(_, peripheral)| peripheral.name == setting.peripheral_name)
        else {
            continue;
        };
        let Some((register_index, register)) =
            peripheral
                .registers
                .iter()
                .enumerate()
                .find(|(_, register)| {
                    register.name == setting.register_name && register.address == setting.address
                })
        else {
            continue;
        };
        if let Some(runtime) = runtimes.get_mut(&(peripheral_index, register_index)) {
            runtime.enabled = setting.enabled && register_is_readable(register);
            runtime.read_hz = setting.read_hz.clamp(MIN_REGISTER_HZ, MAX_REGISTER_HZ);
            runtime.last_request = None;
        }
    }
}

pub(super) fn register_access(register: &SvdRegister) -> String {
    register
        .access
        .as_deref()
        .unwrap_or("read-write")
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(super) fn register_is_readable(register: &SvdRegister) -> bool {
    !matches!(
        register_access(register).as_str(),
        "writeonly" | "writeonce"
    )
}

pub(super) fn register_is_writable(register: &SvdRegister) -> bool {
    register_access(register) != "readonly"
}

pub(super) fn register_size_bytes(size_bits: Option<u32>) -> Result<u8, String> {
    match size_bits.unwrap_or(32) {
        1..=8 => Ok(1),
        9..=16 => Ok(2),
        17..=32 => Ok(4),
        33..=64 => Ok(8),
        bits => Err(tr!(
            "不支持 {} bit 寄存器",
            "{} bit registers are not supported.",
            bits
        )),
    }
}

pub(super) fn register_interval(read_hz: u32) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(read_hz.clamp(MIN_REGISTER_HZ, MAX_REGISTER_HZ)))
}

pub(super) fn min_duration(current: Option<Duration>, candidate: Duration) -> Option<Duration> {
    Some(current.map_or(candidate, |current| current.min(candidate)))
}

pub(super) fn register_value_text(runtime: &RegisterRuntime) -> String {
    match &runtime.value {
        Some(Ok(value)) => format!("= 0x{value:X}"),
        Some(Err(_)) => tr!("= 读取失败", "= read failed").to_owned(),
        None => "= —".to_owned(),
    }
}

pub(super) fn parse_register_value(text: &str, size_bytes: u8) -> Result<u64, String> {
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
    let max = match size_bytes {
        1 => u64::from(u8::MAX),
        2 => u64::from(u16::MAX),
        4 => u64::from(u32::MAX),
        8 => u64::MAX,
        _ => {
            return Err(tr!(
                "不支持 {} 字节寄存器",
                "{} byte registers are not supported.",
                size_bytes
            ));
        }
    };
    if value > max {
        return Err(tr!(
            "值 0x{:X} 超出 {} 字节范围",
            "Value 0x{:X} is out of range for {} bytes.",
            value,
            size_bytes
        ));
    }
    Ok(value)
}
