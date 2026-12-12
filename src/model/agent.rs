//! Public UI projection of a shared session. No token, raw arguments or probe handles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BearerMode {
    #[default]
    Fixed,
    PerApp,
    PerServer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    Preparing,
    Ready,
    Working,
    Returning,
    Manual,
    Fault,
    Disconnected,
}

impl AgentState {
    pub fn owns_target(self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::Ready | Self::Working | Self::Returning
        )
    }
}

pub struct AgentStatus {
    pub state: AgentState,
    pub contacted: bool,
    pub phase: Option<String>,
    pub flash_count: u32,
    pub csv_count: usize,
    pub log: AgentLog,
}

pub type AgentLog = std::sync::Arc<std::collections::VecDeque<std::sync::Arc<AgentEntry>>>;

#[derive(Debug)]
pub struct AgentEntry {
    pub sequence: u64,
    pub elapsed: std::time::Duration,
    pub operation: Option<String>,
    pub event: AgentEvent,
}

#[derive(Debug)]
pub enum AgentEvent {
    Started,
    Stopped,
    TakeOver,
    ControlReady,
    ControlFailed,
    Disconnected,
    Queued {
        recording: bool,
        file: String,
    },
    Phase(&'static str),
    Tool {
        name: &'static str,
        outcome: String,
        failed: bool,
    },
    Finished {
        status: String,
        error: Option<String>,
        observation: Option<(String, String, String)>,
        rows: Option<u64>,
    },
}
