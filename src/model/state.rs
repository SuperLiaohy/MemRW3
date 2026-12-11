use super::{ProbeSelector, VariablePool, WireProtocol};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct ChipEntry {
    pub name: String,
    pub lower: String,
}

impl ChipEntry {
    pub fn new(name: String) -> Self {
        let lower = name.to_ascii_lowercase();
        Self { name, lower }
    }
}

pub struct AppSession {
    pub connected: bool,
    pub acquisition_requested: Arc<AtomicBool>,
    pub running: Arc<AtomicBool>,
    pub sampling_hz: f64,
    pub acq_cycle_count: Arc<AtomicU64>,
    pub slot_count: Arc<AtomicU64>,
    pub hz_last_cycles: u64,
    pub hz_last_time: Instant,
    pub all_chips: Vec<ChipEntry>,
    pub probe_selector: Option<ProbeSelector>,
    pub timer_was_started: bool,
    pub config: Config,
}

impl AppSession {
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn set_running(&self, r: bool) {
        self.running.store(r, Ordering::Release);
    }
}

impl Default for AppSession {
    fn default() -> Self {
        Self {
            connected: false,
            acquisition_requested: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
            sampling_hz: 0.0,
            acq_cycle_count: Arc::new(AtomicU64::new(0)),
            slot_count: Arc::new(AtomicU64::new(0)),
            hz_last_cycles: 0,
            hz_last_time: Instant::now(),
            all_chips: Vec::new(),
            probe_selector: None,
            timer_was_started: false,
            config: Config::default(),
        }
    }
}

pub struct Config {
    pub delay_us: Arc<AtomicU64>,
    pub pool: VariablePool,
    pub probe_chip: String,
    pub probe_protocol: WireProtocol,
    pub probe_speed_khz: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            delay_us: Arc::new(AtomicU64::new(0)),
            pool: VariablePool::default(),
            probe_chip: "STM32F407VG".into(),
            probe_protocol: WireProtocol::Swd,
            probe_speed_khz: 10000,
        }
    }
}
