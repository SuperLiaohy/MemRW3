use super::{ProbeSelector, VariablePool, WireProtocol};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::Instant;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct McpSettings {
    pub port: u16,
    pub bearer_token: String,
}

impl McpSettings {
    pub const DEFAULT_PORT: u16 = 8765;
    pub const DEFAULT_TOKEN: &'static str = "memrw3-local-fixed";

    pub fn validate_token(token: &str) -> Result<(), &'static str> {
        // Bearer b64token permits padding only at the end.
        let body = token.trim_end_matches('=');
        if body.is_empty()
            || !body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
        {
            return Err(crate::tr!(
                "请输入有效的 Bearer Token",
                "Enter a valid Bearer token"
            ));
        }
        Ok(())
    }
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            port: Self::DEFAULT_PORT,
            bearer_token: Self::DEFAULT_TOKEN.into(),
        }
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSettings {
    pub chip_name: String,
    pub protocol: WireProtocol,
    pub speed_khz: u32,
    pub selected_probe: Option<ProbeSelector>,
}

impl Default for ProbeSettings {
    fn default() -> Self {
        Self {
            chip_name: String::new(),
            protocol: WireProtocol::Swd,
            speed_khz: 10000,
            selected_probe: None,
        }
    }
}

/// A halted target suspends the stream without cancelling the user's request.
/// A single atomic state prevents a late resume from undoing an explicit stop.
#[derive(Default)]
pub struct Acquisition {
    state: AtomicU8,
    delay_us: AtomicU64,
    cycles: AtomicU64,
}

impl Acquisition {
    const STOPPED: u8 = 0;
    const SUSPENDED: u8 = 1;
    const STREAMING: u8 = 2;
    pub const MAX_DELAY_US: u64 = 10000;

    /// Keep both flags consistent even if sampling changes during a session query.
    pub fn requested_and_running(&self) -> (bool, bool) {
        let state = self.state.load(Ordering::Acquire);
        (state != Self::STOPPED, state == Self::STREAMING)
    }

    pub fn is_requested(&self) -> bool {
        self.requested_and_running().0
    }

    pub fn is_running(&self) -> bool {
        self.requested_and_running().1
    }

    /// Only an explicit user start can leave the stopped state.
    pub fn start(&self, halted: bool) {
        self.state.store(
            if halted {
                Self::SUSPENDED
            } else {
                Self::STREAMING
            },
            Ordering::Release,
        );
    }

    pub fn resume(&self) {
        self.transition(Self::SUSPENDED, Self::STREAMING);
    }

    pub fn suspend(&self) {
        self.transition(Self::STREAMING, Self::SUSPENDED);
    }

    pub fn stop(&self) {
        self.state.store(Self::STOPPED, Ordering::Release);
    }

    fn transition(&self, from: u8, to: u8) {
        let _ = self
            .state
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire);
    }

    pub fn set_delay_us(&self, delay: u64) {
        self.delay_us
            .store(delay.min(Self::MAX_DELAY_US), Ordering::Relaxed);
    }

    pub fn delay_us(&self) -> u64 {
        self.delay_us.load(Ordering::Relaxed)
    }

    pub fn record_cycle(&self) {
        self.cycles.fetch_add(1, Ordering::Relaxed);
    }
}

/// Commands and completions are paired across reconnects and repeated operations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TransactionId {
    pub epoch: u64,
    pub sequence: u64,
}

/// Application-side lifecycle. A pending operation is not a second independent
/// flag, so a lost link cannot leave a "connected + flashing" UI behind.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Starting,
    Resetting,
    CleanupFailed,
    StoppingAcquisition,
    Disconnecting,
    Flashing {
        file_name: String,
        rebuild_slots: bool,
    },
}

impl ConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(
            self,
            Self::Connected
                | Self::Starting
                | Self::Resetting
                | Self::CleanupFailed
                | Self::StoppingAcquisition
                | Self::Disconnecting
                | Self::Flashing { .. }
        )
    }

    pub fn is_busy(&self) -> bool {
        !matches!(self, Self::Disconnected | Self::Connected)
    }

    pub fn is_flashing(&self) -> bool {
        matches!(self, Self::Flashing { .. })
    }

    pub fn finish_flash(&mut self) -> Option<(String, bool)> {
        let Self::Flashing {
            file_name,
            rebuild_slots,
        } = self
        else {
            return None;
        };
        let result = (std::mem::take(file_name), *rebuild_slots);
        *self = Self::Connected;
        Some(result)
    }
}

pub struct AppSession {
    pub acquisition: Arc<Acquisition>,
    pub sampling_hz: f64,
    pub slot_count: usize,
    hz_last_cycles: u64,
    hz_last_time: Instant,
    pub all_chips: Vec<ChipEntry>,
    pub probe: ProbeSettings,
    pub timer_was_started: bool,
    pub pool: VariablePool,
}

impl AppSession {
    pub fn new(all_chips: Vec<ChipEntry>) -> Self {
        Self {
            acquisition: Arc::default(),
            sampling_hz: 0.0,
            slot_count: 0,
            hz_last_cycles: 0,
            hz_last_time: Instant::now(),
            all_chips,
            probe: ProbeSettings::default(),
            timer_was_started: false,
            pool: VariablePool::default(),
        }
    }

    pub fn reset_sampling_rate(&mut self) {
        self.sampling_hz = 0.0;
        self.hz_last_cycles = self.acquisition.cycles.load(Ordering::Relaxed);
        self.hz_last_time = Instant::now();
    }

    pub fn update_sampling_rate(&mut self) {
        if !self.acquisition.is_running() {
            self.reset_sampling_rate();
            return;
        }
        let elapsed = self.hz_last_time.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            let cycles = self.acquisition.cycles.load(Ordering::Relaxed);
            self.sampling_hz = cycles.wrapping_sub(self.hz_last_cycles) as f64 / elapsed;
            self.hz_last_cycles = cycles;
            self.hz_last_time = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Acquisition, ConnectionState};

    #[test]
    fn late_flash_completion_cannot_restore_a_lost_connection() {
        let mut state = ConnectionState::Disconnected;
        assert_eq!(state.finish_flash(), None);
        assert!(!state.is_connected());
        let mut state = ConnectionState::Flashing {
            file_name: "app.axf".into(),
            rebuild_slots: true,
        };
        assert!(state.is_busy());
        assert_eq!(state.finish_flash(), Some(("app.axf".into(), true)));
        assert_eq!(state, ConnectionState::Connected);
        assert_eq!(state.finish_flash(), None);
    }

    #[test]
    fn halted_stream_can_resume_but_stopped_stream_cannot() {
        let acquisition = Acquisition::default();
        acquisition.start(false);
        assert!(acquisition.is_running());
        acquisition.suspend();
        assert!(acquisition.is_requested());
        assert!(!acquisition.is_running());
        acquisition.resume();
        assert!(acquisition.is_running());
        acquisition.stop();
        acquisition.suspend();
        acquisition.resume();
        assert!(!acquisition.is_requested());
        assert!(!acquisition.is_running());
    }
}
