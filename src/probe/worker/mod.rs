mod breakpoints;
mod code;
mod debug;
mod snapshot;
mod source_step;
mod variables;

use code::ProgramCode;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui;
use object::{Object, ObjectSection};
use probe_rs::{
    BreakpointCause, CoreStatus, HaltReason, InstructionSet, MemoryInterface, RegisterId,
    RegisterValue,
};
use probe_rs_debug::{
    BitOffset, DebugInfo, DebugRegisters, Modifier, ObjectRef, StackFrame, Variable, VariableCache,
    VariableLocation, VariableType, VariableValue, exception_handler_for_core,
    stack_frame::StackFrameInfo,
};

use crate::dwarf::extract::SourceLineRecord;
use crate::model::{
    BreakpointRelocation, BreakpointSpec, BreakpointStatus, BreakpointView, CodeLocation,
    DebugCommand, DebugSettings, DebugSnapshot, DebugStartMode, HaltReason as ModelHaltReason,
    InstructionView, ProbeSelector, RegisterReadRequest, RegisterView, RingBuffer,
    SourceLocationView, StackFrameView, StackMemoryWord, StepExecutionMethod, StepKind, TargetIsa,
    TargetState, VariableView, WireProtocol,
};

use super::{AcqSlot, ProbeSession, VarSlotMapping};

const STEP_INTERRUPT_NONE: u8 = 0;
const STEP_INTERRUPT_HALT: u8 = 1;
const STEP_INTERRUPT_STOP: u8 = 2;
const STEP_INTERRUPT_RESET: u8 = 3;
const STEP_INTERRUPT_SHUTDOWN: u8 = 4;

const SOURCE_STEP_INSTRUCTION_LIMIT: usize = 16_384;
const SOURCE_STEP_TIME_LIMIT: Duration = Duration::from_secs(10);

pub enum ProbeCommand {
    Connect {
        chip_name: String,
        protocol: WireProtocol,
        speed_khz: u32,
        selected_probe: Option<ProbeSelector>,
    },
    Disconnect,
    Reset,
    Flash {
        path: PathBuf,
    },
    ConfigureSlots {
        slots: Vec<AcqSlot>,
        mappings: Vec<VarSlotMapping>,
    },
    ResetTimer,
    WriteValue {
        request_id: u64,
        address: u64,
        size: u32,
        value: u64,
        kind: WriteKind,
    },
    ReadRegisters {
        request_id: u64,
        requests: Vec<RegisterReadRequest>,
    },
    LoadProgram {
        path: PathBuf,
        generation: u64,
    },
    Debug {
        request_id: u64,
        command: DebugCommand,
    },
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    Variable,
    Register,
}

pub enum ProbeEvent {
    ConnectFinished {
        connected: bool,
        chip_name: String,
        speed_khz: u32,
        protocol: WireProtocol,
        selected_probe: Option<ProbeSelector>,
        error: Option<String>,
    },
    Disconnected,
    ResetFinished(Result<(), String>),
    FlashFinished(Result<(), String>),
    WriteFinished {
        request_id: u64,
        kind: WriteKind,
        result: Result<(), String>,
    },
    RegistersRead {
        request_id: u64,
        results: Vec<(u64, Result<u64, String>)>,
    },
    LinkLost(String),
    ProgramLoaded {
        generation: u64,
        result: Result<(), String>,
    },
    DebugUpdated {
        request_id: Option<u64>,
        snapshot: Box<DebugSnapshot>,
    },
}

pub struct ProbeWorkerHandle {
    pub command_sender: Sender<ProbeCommand>,
    pub event_receiver: Receiver<ProbeEvent>,
    step_interrupt: Arc<AtomicU8>,
    join_handle: Option<JoinHandle<()>>,
}

impl ProbeWorkerHandle {
    pub fn spawn(
        acquisition_requested: Arc<AtomicBool>,
        running: Arc<AtomicBool>,
        delay_us: Arc<AtomicU64>,
        cycle_count: Arc<AtomicU64>,
        repaint_ctx: egui::Context,
    ) -> Self {
        let (command_sender, command_receiver) = std::sync::mpsc::channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let step_interrupt = Arc::new(AtomicU8::new(STEP_INTERRUPT_NONE));
        let worker_interrupt = Arc::clone(&step_interrupt);
        let join_handle = thread::spawn(move || {
            ProbeWorker::new(
                running,
                acquisition_requested,
                delay_us,
                cycle_count,
                ProbeWorkerIo {
                    command_receiver,
                    event_sender,
                    repaint_ctx,
                    step_interrupt: worker_interrupt,
                },
            )
            .run();
        });
        Self {
            command_sender,
            event_receiver,
            step_interrupt,
            join_handle: Some(join_handle),
        }
    }

    pub fn send(&self, command: ProbeCommand) -> Result<(), String> {
        let interrupt = match &command {
            ProbeCommand::Reset => STEP_INTERRUPT_RESET,
            ProbeCommand::Disconnect | ProbeCommand::Flash { .. } => STEP_INTERRUPT_STOP,
            ProbeCommand::Debug {
                command: DebugCommand::Interrupt,
                ..
            } => STEP_INTERRUPT_HALT,
            ProbeCommand::Debug {
                command: DebugCommand::Stop,
                ..
            } => STEP_INTERRUPT_STOP,
            ProbeCommand::Shutdown => STEP_INTERRUPT_SHUTDOWN,
            _ => STEP_INTERRUPT_NONE,
        };
        if interrupt != STEP_INTERRUPT_NONE {
            self.step_interrupt.fetch_max(interrupt, Ordering::AcqRel);
        }
        if self.command_sender.send(command).is_err() {
            self.step_interrupt
                .store(STEP_INTERRUPT_NONE, Ordering::Release);
            Err("Probe worker 已停止".to_owned())
        } else {
            Ok(())
        }
    }

    pub fn shutdown(&mut self) {
        self.step_interrupt
            .store(STEP_INTERRUPT_SHUTDOWN, Ordering::Release);
        let _ = self.command_sender.send(ProbeCommand::Shutdown);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ProbeWorkerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ProbeWorkerIo {
    command_receiver: Receiver<ProbeCommand>,
    event_sender: Sender<ProbeEvent>,
    repaint_ctx: egui::Context,
    step_interrupt: Arc<AtomicU8>,
}

struct ProbeWorker {
    probe: ProbeSession,
    acquisition_requested: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    delay_us: Arc<AtomicU64>,
    cycle_count: Arc<AtomicU64>,
    command_receiver: Receiver<ProbeCommand>,
    event_sender: Sender<ProbeEvent>,
    repaint_ctx: egui::Context,
    step_interrupt: Arc<AtomicU8>,
    last_link_check: Instant,
    link_failures: u8,
    debug_info: Option<DebugInfo>,
    program_generation: u64,
    program_path: Option<String>,
    source_files: Vec<String>,
    source_lines: Arc<[SourceLineRecord]>,
    target_state: TargetState,
    debug_active: bool,
    debug_settings: DebugSettings,
    instruction_set: Option<TargetIsa>,
    debug_revision: u64,
    last_handled_request_id: Option<u64>,
    stop_id: u64,
    last_status_poll: Instant,
    breakpoints: BTreeMap<u64, BreakpointView>,
    stack_frames: Vec<StackFrame>,
    selected_frame: usize,
    latest_pc: Option<u64>,
    last_step_method: Option<StepExecutionMethod>,
    latest_registers: Vec<RegisterView>,
    latest_instructions: Vec<InstructionView>,
    latest_stack_memory: Vec<StackMemoryWord>,
    latest_debug_warnings: Vec<String>,
    breakpoint_capacity: Option<u32>,
    last_latest_acquisition: Instant,
    temporary_breakpoint: Option<u64>,
    local_value_overrides: std::collections::HashMap<i64, String>,
    program_code: Option<ProgramCode>,
}

impl ProbeWorker {
    const LINK_CHECK_INTERVAL: Duration = Duration::from_millis(500);
    const IDLE_WAIT: Duration = Duration::from_millis(20);
    const FAILURE_LIMIT: u8 = 3;

    fn new(
        running: Arc<AtomicBool>,
        acquisition_requested: Arc<AtomicBool>,
        delay_us: Arc<AtomicU64>,
        cycle_count: Arc<AtomicU64>,
        io: ProbeWorkerIo,
    ) -> Self {
        let ProbeWorkerIo {
            command_receiver,
            event_sender,
            repaint_ctx,
            step_interrupt,
        } = io;
        Self {
            probe: ProbeSession::default(),
            acquisition_requested,
            running,
            delay_us,
            cycle_count,
            command_receiver,
            event_sender,
            repaint_ctx,
            step_interrupt,
            last_link_check: Instant::now(),
            link_failures: 0,
            debug_info: None,
            program_generation: 0,
            program_path: None,
            source_files: Vec::new(),
            source_lines: Arc::from([]),
            target_state: TargetState::Disconnected,
            debug_active: false,
            debug_settings: DebugSettings::default(),
            instruction_set: None,
            debug_revision: 0,
            last_handled_request_id: None,
            stop_id: 0,
            last_status_poll: Instant::now(),
            breakpoints: BTreeMap::new(),
            stack_frames: Vec::new(),
            selected_frame: 0,
            latest_pc: None,
            last_step_method: None,
            latest_registers: Vec::new(),
            latest_instructions: Vec::new(),
            latest_stack_memory: Vec::new(),
            latest_debug_warnings: Vec::new(),
            breakpoint_capacity: None,
            last_latest_acquisition: Instant::now() - Duration::from_secs(1),
            temporary_breakpoint: None,
            local_value_overrides: std::collections::HashMap::new(),
            program_code: None,
        }
    }

    fn run(mut self) {
        loop {
            match self.drain_commands() {
                WorkerControl::Continue => {}
                WorkerControl::Shutdown => return,
            }

            if !self.probe.connected {
                match self.command_receiver.recv_timeout(Self::IDLE_WAIT) {
                    Ok(command) => {
                        if matches!(self.handle_command(command), WorkerControl::Shutdown) {
                            return;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
                continue;
            }

            if self.debug_active && self.last_status_poll.elapsed() >= Duration::from_millis(50) {
                self.last_status_poll = Instant::now();
                self.poll_target_status();
                if !self.probe.connected {
                    continue;
                }
            }

            let acquisition_running = self.running.load(Ordering::Acquire)
                && matches!(
                    self.target_state,
                    TargetState::Running | TargetState::Sleeping | TargetState::Unknown
                );
            let slots_empty = self.probe.slots.is_empty();
            let acquisition_result = if acquisition_running && !slots_empty {
                Some(self.probe.acquire_from_slots())
            } else if self.target_state.is_halted()
                && !slots_empty
                && self.last_latest_acquisition.elapsed() >= Duration::from_secs(1)
            {
                self.last_latest_acquisition = Instant::now();
                Some(self.probe.acquire_latest_from_slots())
            } else {
                None
            };
            let acquired = matches!(acquisition_result, Some(Ok(())));
            let acquisition_failed = matches!(acquisition_result, Some(Err(_)));

            if acquired {
                self.cycle_count.fetch_add(1, Ordering::Relaxed);
                self.link_failures = 0;
                if !acquisition_running {
                    self.repaint_ctx.request_repaint();
                }
            }

            let health_check_due = self.last_link_check.elapsed() >= Self::LINK_CHECK_INTERVAL;
            if health_check_due && (!acquisition_running || slots_empty || acquisition_failed) {
                self.last_link_check = Instant::now();
                let health = self.probe.check_link();
                self.observe_link_health(health);
            }

            if !self.probe.connected {
                continue;
            }

            if acquisition_running && !slots_empty && acquired {
                let delay = self.delay_us.load(Ordering::Acquire);
                if delay > 0 {
                    thread::sleep(Duration::from_micros(delay));
                }
            } else {
                match self.command_receiver.recv_timeout(Self::IDLE_WAIT) {
                    Ok(command) => {
                        if matches!(self.handle_command(command), WorkerControl::Shutdown) {
                            return;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }

    fn drain_commands(&mut self) -> WorkerControl {
        // Bound command work per turn so a producer cannot starve acquisition forever.
        for _ in 0..64 {
            match self.command_receiver.try_recv() {
                Ok(command) => {
                    if matches!(self.handle_command(command), WorkerControl::Shutdown) {
                        return WorkerControl::Shutdown;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return WorkerControl::Shutdown,
            }
        }
        WorkerControl::Continue
    }

    fn handle_command(&mut self, command: ProbeCommand) -> WorkerControl {
        match command {
            ProbeCommand::Connect {
                chip_name,
                protocol,
                speed_khz,
                selected_probe,
            } => {
                self.step_interrupt
                    .store(STEP_INTERRUPT_NONE, Ordering::Release);
                self.last_step_method = None;
                self.debug_active = false;
                self.instruction_set = None;
                self.breakpoint_capacity = None;
                self.invalidate_halted_data();
                self.probe.chip_name = chip_name;
                self.probe.protocol = protocol;
                self.probe.speed_khz = speed_khz;
                self.probe.selected_probe = selected_probe;
                let connected = self.probe.connect();
                self.link_failures = 0;
                self.last_link_check = Instant::now();
                self.target_state = if connected {
                    TargetState::Unknown
                } else {
                    TargetState::Disconnected
                };
                if connected {
                    self.instruction_set = self
                        .probe
                        .core_mut()
                        .ok()
                        .and_then(|core| core.instruction_set().ok())
                        .map(TargetIsa::from_probe_rs);
                    self.reconcile_breakpoints();
                }
                self.publish_debug(None);
                self.emit(ProbeEvent::ConnectFinished {
                    connected,
                    chip_name: self.probe.chip_name.clone(),
                    speed_khz: self.probe.speed_khz,
                    protocol: self.probe.protocol,
                    selected_probe: self.probe.selected_probe.clone(),
                    error: self.probe.last_error.clone(),
                });
            }
            ProbeCommand::Disconnect => {
                self.step_interrupt
                    .store(STEP_INTERRUPT_NONE, Ordering::Release);
                self.last_step_method = None;
                self.running.store(false, Ordering::Release);
                self.acquisition_requested.store(false, Ordering::Release);
                self.temporary_breakpoint = None;
                self.debug_active = false;
                self.probe.disconnect();
                self.target_state = TargetState::Disconnected;
                self.invalidate_halted_data();
                self.breakpoint_capacity = None;
                self.publish_debug(None);
                self.emit(ProbeEvent::Disconnected);
            }
            ProbeCommand::Reset => {
                self.step_interrupt
                    .store(STEP_INTERRUPT_NONE, Ordering::Release);
                self.last_step_method = None;
                self.clear_temporary_breakpoint();
                let result = self
                    .probe
                    .reset_target_result()
                    .map_err(|error| format!("复位失败: {error}"));
                self.target_state = TargetState::Unknown;
                self.invalidate_halted_data();
                if self.debug_active {
                    self.reconcile_breakpoints();
                }
                if self.acquisition_requested.load(Ordering::Acquire) {
                    self.running.store(true, Ordering::Release);
                }
                self.publish_debug(None);
                self.emit(ProbeEvent::ResetFinished(result));
            }
            ProbeCommand::Flash { path } => {
                self.step_interrupt
                    .store(STEP_INTERRUPT_NONE, Ordering::Release);
                self.last_step_method = None;
                self.clear_temporary_breakpoint();
                let result = self.probe.flash_firmware(&path);
                self.target_state = TargetState::Unknown;
                self.invalidate_halted_data();
                if self.debug_active {
                    self.reconcile_breakpoints();
                }
                self.publish_debug(None);
                self.emit(ProbeEvent::FlashFinished(result));
            }
            ProbeCommand::ConfigureSlots { slots, mappings } => {
                self.probe.slots = slots;
                self.probe
                    .slot_values
                    .resize(self.probe.slots.len(), [0; 4]);
                self.probe.var_mappings = mappings;
            }
            ProbeCommand::ResetTimer => {
                self.probe.timer = Instant::now();
            }
            ProbeCommand::WriteValue {
                request_id,
                address,
                size,
                value,
                kind,
            } => {
                let result = self
                    .probe
                    .write_value_result(address, size, value)
                    .map_err(|error| format!("写入 0x{address:08X} 失败: {error}"));
                self.emit(ProbeEvent::WriteFinished {
                    request_id,
                    kind,
                    result,
                });
            }
            ProbeCommand::ReadRegisters {
                request_id,
                requests,
            } => {
                let results = self.probe.read_registers(&requests);
                self.emit(ProbeEvent::RegistersRead {
                    request_id,
                    results,
                });
            }
            ProbeCommand::LoadProgram { path, generation } => {
                self.last_step_method = None;
                self.clear_temporary_breakpoint();
                self.clear_installed_breakpoints();
                let source_index =
                    crate::dwarf::extract::load_source_index(path.to_string_lossy().as_ref())
                        .unwrap_or_default();
                let program_code = ProgramCode::load(&path).ok();
                let result = match DebugInfo::from_file(&path) {
                    Ok(debug_info) => {
                        self.debug_info = Some(debug_info);
                        self.program_generation = generation;
                        self.program_path = Some(path.display().to_string());
                        self.source_files = source_index.files;
                        self.source_lines = source_index.executable_lines.into();
                        self.program_code = program_code;
                        self.stack_frames.clear();
                        self.selected_frame = 0;
                        self.latest_instructions = self
                            .program_code
                            .as_ref()
                            .and_then(|code| {
                                code.disassemble(
                                    self.source_lines.first().map(|line| line.address),
                                    self.debug_info.as_ref(),
                                )
                                .ok()
                            })
                            .unwrap_or_default();
                        self.reconcile_breakpoints();
                        Ok(())
                    }
                    Err(error) => {
                        self.debug_info = None;
                        self.program_generation = generation;
                        self.program_path = Some(path.display().to_string());
                        self.source_files.clear();
                        self.source_lines = Arc::from([]);
                        self.program_code = None;
                        self.latest_instructions.clear();
                        self.invalidate_halted_data();
                        Err(format!("加载调试信息失败: {error}"))
                    }
                };
                self.publish_debug(None);
                self.emit(ProbeEvent::ProgramLoaded { generation, result });
            }
            ProbeCommand::Debug {
                request_id,
                command,
            } => {
                self.handle_debug_command(request_id, command);
            }
            ProbeCommand::Shutdown => {
                self.running.store(false, Ordering::Release);
                self.probe.disconnect();
                return WorkerControl::Shutdown;
            }
        }
        WorkerControl::Continue
    }
}

enum WorkerControl {
    Continue,
    Shutdown,
}
