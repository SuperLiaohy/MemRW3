use serde::{Deserialize, Serialize};

use crate::tr;

/// Structured reason for a halted target core, replacing raw debug/Chinese strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HaltReason {
    Request,
    Step,
    SourceStep,
    UserBreakpoint,
    HardwareBreakpoint,
    SoftwareBreakpoint,
    Semihosting,
    Watchpoint,
    Exception,
    External,
    UserInterrupt,
    Multiple,
    Unknown,
}

impl HaltReason {
    pub fn from_probe_rs(reason: probe_rs::HaltReason) -> Self {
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

    pub fn label(self) -> &'static str {
        match self {
            Self::Request => tr!("调试器暂停请求", "Debug halt request"),
            Self::Step => tr!("指令步进", "Instruction step"),
            Self::SourceStep => tr!("源码步进", "Source step"),
            Self::UserBreakpoint => tr!("用户断点", "User breakpoint"),
            Self::HardwareBreakpoint => tr!("硬件断点", "Hardware breakpoint"),
            Self::SoftwareBreakpoint => tr!("软件断点", "Software breakpoint"),
            Self::Semihosting => tr!("Semihosting", "Semihosting"),
            Self::Watchpoint => tr!("数据观察点", "Watchpoint"),
            Self::Exception => tr!("异常/故障", "Exception / Fault"),
            Self::External => tr!("外部暂停", "External halt"),
            Self::UserInterrupt => tr!("用户打断步进", "User interrupted step"),
            Self::Multiple => tr!("多重停机原因", "Multiple halt reasons"),
            Self::Unknown => tr!("未知停机原因", "Unknown halt reason"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetState {
    Disconnected,
    #[default]
    Unknown,
    Running,
    Sleeping,
    Halted {
        reason: HaltReason,
    },
    LockedUp,
}

impl TargetState {
    pub fn is_halted(&self) -> bool {
        matches!(self, Self::Halted { .. })
    }
}

/// Target instruction set reported by the worker for architecture-aware
/// address normalization (e.g. clearing Thumb bit 0 only on ARM/Thumb).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetIsa {
    Thumb2,
    Arm32,
    A64,
    Rv32,
    Rv32C,
    Xtensa,
}

impl TargetIsa {
    pub fn from_probe_rs(isa: probe_rs::InstructionSet) -> Self {
        match isa {
            probe_rs::InstructionSet::Thumb2 => Self::Thumb2,
            probe_rs::InstructionSet::A32 => Self::Arm32,
            probe_rs::InstructionSet::A64 => Self::A64,
            probe_rs::InstructionSet::RV32 => Self::Rv32,
            probe_rs::InstructionSet::RV32C => Self::Rv32C,
            probe_rs::InstructionSet::Xtensa => Self::Xtensa,
        }
    }

    #[allow(dead_code)] // Used by Phase 2/4 architecture-aware address normalization.
    pub const fn normalize_code_address(self, address: u64) -> u64 {
        match self {
            Self::Thumb2 | Self::Arm32 => address & !1,
            Self::A64 | Self::Rv32 | Self::Rv32C | Self::Xtensa => address,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DebugStartMode {
    #[default]
    Attach,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepKind {
    Instruction,
    Into,
    Over,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepExecutionMethod {
    SingleStep,
    HardwareBreakpoint,
}

/// Persistent worker-side debug preferences configured from the Debug UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DebugSettings {
    /// When enabled on Cortex-M targets, source stepping masks `PRIMASK` bit 0
    /// via safe read-modify-write in addition to `probe-rs`'s `DHCSR.C_MASKINTS`.
    #[serde(default)]
    pub force_mask_primask: bool,
}

/// Prefix mapping rule translating DWARF build-machine paths to host local paths.
#[allow(dead_code)] // Wired in Phase 4 source path mapping UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePathMappingRule {
    pub dwarf_prefix: String,
    pub local_dir: String,
}

/// Target code location for non-breakpoint operations (`RunTo`, `Disassemble`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeLocation {
    Source {
        path: String,
        line: u64,
        column: Option<u64>,
    },
    Instruction {
        address: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BreakpointSpec {
    Source {
        path: String,
        line: u64,
        column: Option<u64>,
    },
    Instruction {
        address: u64,
    },
}

impl From<&BreakpointSpec> for CodeLocation {
    fn from(spec: &BreakpointSpec) -> Self {
        match spec {
            BreakpointSpec::Source { path, line, column } => Self::Source {
                path: path.clone(),
                line: *line,
                column: *column,
            },
            BreakpointSpec::Instruction { address } => Self::Instruction { address: *address },
        }
    }
}

impl From<BreakpointSpec> for CodeLocation {
    fn from(spec: BreakpointSpec) -> Self {
        match spec {
            BreakpointSpec::Source { path, line, column } => Self::Source { path, line, column },
            BreakpointSpec::Instruction { address } => Self::Instruction { address },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalBreakpoint {
    pub id: u64,
    pub spec: BreakpointSpec,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointRelocation {
    pub requested_path: String,
    pub requested_line: u64,
    pub resolved_path: String,
    pub resolved_line: u64,
    pub address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BreakpointStatus {
    #[default]
    Pending,
    PendingDebugStart,
    PendingConnect,
    Disabled,
    Installed,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointView {
    pub id: u64,
    pub spec: BreakpointSpec,
    pub address: Option<u64>,
    pub enabled: bool,
    pub verified: bool,
    pub status: BreakpointStatus,
    pub relocation: Option<BreakpointRelocation>,
    pub resolved_source: Option<SourceLocationView>,
}

impl BreakpointView {
    pub fn display_message(&self) -> Option<String> {
        let relocation = self.relocation.as_ref().map(|info| {
            tr!(
                "请求 {}:{}，实际解析到 {}:{} @ 0x{:08X}",
                "Requested {}:{}, resolved to {}:{} @ 0x{:08X}",
                info.requested_path,
                info.requested_line,
                info.resolved_path,
                info.resolved_line,
                info.address
            )
        });
        match &self.status {
            BreakpointStatus::Pending
            | BreakpointStatus::Disabled
            | BreakpointStatus::Installed => relocation,
            BreakpointStatus::PendingDebugStart => Some(match relocation {
                Some(reloc) => tr!(
                    "{}；启动调试后安装",
                    "{}; installs when debugging starts",
                    reloc
                ),
                None => tr!(
                    "已解析；启动调试后安装",
                    "Resolved; installs when debugging starts"
                )
                .to_owned(),
            }),
            BreakpointStatus::PendingConnect => Some(match relocation {
                Some(reloc) => tr!(
                    "{}；连接目标后安装",
                    "{}; installs when target connects",
                    reloc
                ),
                None => tr!(
                    "已解析；连接目标后安装",
                    "Resolved; installs when target connects"
                )
                .to_owned(),
            }),
            BreakpointStatus::Error(error) => Some(error.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugCommand {
    Start(DebugStartMode),
    Stop,
    Interrupt,
    Halt,
    Continue,
    RunTo(CodeLocation),
    Disassemble(CodeLocation),
    Step(StepKind),
    #[allow(dead_code)] // Dispatched from Debug settings UI in Phase 4.
    UpdateSettings(DebugSettings),
    SetBreakpoint(LogicalBreakpoint),
    RemoveBreakpoint(u64),
    SetBreakpointEnabled {
        id: u64,
        enabled: bool,
    },
    ReplaceBreakpoints(Vec<LogicalBreakpoint>),
    SelectFrame {
        stop_id: u64,
        frame_index: usize,
    },
    ExpandVariable {
        stop_id: u64,
        frame_index: usize,
        variable_ref: i64,
    },
    WriteVariable {
        stop_id: u64,
        frame_index: usize,
        variable_ref: i64,
        value: String,
    },
    Refresh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterView {
    pub name: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocationView {
    pub path: String,
    pub line: Option<u64>,
    pub column: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableLineView {
    pub path: String,
    pub line: u64,
    pub address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrameView {
    pub index: usize,
    pub function: String,
    pub pc: u64,
    pub source: Option<SourceLocationView>,
    pub is_inline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableView {
    pub reference: i64,
    pub parent_reference: i64,
    pub name: String,
    pub type_name: String,
    pub value: String,
    pub editable_value: Option<String>,
    pub has_children: bool,
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionView {
    pub address: u64,
    pub bytes: String,
    pub instruction: String,
    pub source: Option<SourceLocationView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackMemoryWord {
    pub address: u64,
    pub value: u32,
}

#[derive(Debug, Clone, Default)]
pub struct DebugSnapshot {
    pub revision: u64,
    #[allow(dead_code)] // Read by DebugPlugin command_pending tracking in Phase 4.
    pub last_handled_request_id: Option<u64>,
    pub program_generation: u64,
    pub stop_id: u64,
    pub target_state: TargetState,
    pub active: bool,
    #[allow(dead_code)] // Used by architecture-aware Debug UI address normalization in Phase 4.
    pub instruction_set: Option<TargetIsa>,
    pub pc: Option<u64>,
    pub last_step_method: Option<StepExecutionMethod>,
    pub registers: Vec<RegisterView>,
    pub frames: Vec<StackFrameView>,
    pub selected_frame: usize,
    pub variables: Vec<VariableView>,
    pub instructions: Vec<InstructionView>,
    pub stack_memory: Vec<StackMemoryWord>,
    pub breakpoints: Vec<BreakpointView>,
    pub last_error: Option<String>,
    pub warnings: Vec<String>,
    pub breakpoint_capacity: Option<u32>,
    pub program_path: Option<String>,
    pub source_files: Vec<String>,
    pub executable_lines: std::sync::Arc<[ExecutableLineView]>,
}

#[cfg(test)]
mod tests {
    use super::{HaltReason, TargetIsa};

    #[test]
    fn target_isa_clears_thumb_bit_only_for_arm_architectures() {
        assert_eq!(
            TargetIsa::Thumb2.normalize_code_address(0x0800_0101),
            0x0800_0100
        );
        assert_eq!(
            TargetIsa::Arm32.normalize_code_address(0x0800_0101),
            0x0800_0100
        );
        assert_eq!(
            TargetIsa::Xtensa.normalize_code_address(0x4000_0003),
            0x4000_0003
        );
        assert_eq!(
            TargetIsa::Rv32C.normalize_code_address(0x0000_1002),
            0x0000_1002
        );
        assert_eq!(
            TargetIsa::A64.normalize_code_address(0x0000_1004),
            0x0000_1004
        );
    }

    #[test]
    fn halt_reason_maps_probe_rs_variants() {
        assert_eq!(
            HaltReason::from_probe_rs(probe_rs::HaltReason::Breakpoint(
                probe_rs::BreakpointCause::Hardware
            )),
            HaltReason::HardwareBreakpoint
        );
        assert_eq!(
            HaltReason::from_probe_rs(probe_rs::HaltReason::Step),
            HaltReason::Step
        );
    }
}
