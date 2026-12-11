mod breakpoints;
mod code;
mod debug;
mod snapshot;
mod source_step;
mod variables;

use breakpoints::HwBreakpointTable;
use code::ProgramCode;
use variables::LocalValueOverride;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui;
use object::{Object, ObjectSection};
use probe_rs::{
    BreakpointCause, CoreStatus, HaltReason, InstructionSet, MemoryInterface, RegisterId,
    RegisterValue, Session,
};
use probe_rs_debug::{
    BitOffset, DebugInfo, DebugRegisters, Modifier, ObjectRef, StackFrame, Variable, VariableCache,
    VariableLocation, VariableType, exception_handler_for_core, stack_frame::StackFrameInfo,
};

use crate::dwarf::extract::SourceLineRecord;
use crate::model::{
    BreakpointRelocation, BreakpointSpec, BreakpointStatus, BreakpointView, CodeLocation,
    DebugCommand, DebugSettings, DebugSnapshot, DebugStartMode, HaltReason as ModelHaltReason,
    InstructionView, ProbeDescriptor, ProbeSelector, RegisterReadRequest, RegisterView, RingBuffer,
    SourceLocationView, StackFrameView, StackMemoryWord, StepExecutionMethod, StepKind, TargetIsa,
    TargetState, VariableView, WireProtocol,
};

use super::{AcqPlan, AcqSlot, FirmwareImageKind, ProbeSession, VarSlotMapping};

const SOURCE_STEP_INSTRUCTION_LIMIT: usize = 16_384;
const SOURCE_STEP_TIME_LIMIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StepInterruptKind {
    Halt,
    Stop,
    Reset,
    Shutdown,
}

/// Per-priority pending interrupt counters shared between `ProbeWorkerHandle`
/// and `ProbeWorker`.
///
/// Each queued interrupting command increments its own counter on send and
/// decrements that exact counter immediately on dequeue (even if the command
/// is later rejected). That prevents rejected commands from leaving interrupts
/// permanently stuck and prevents an earlier `Interrupt` from wiping a higher-
/// priority `Reset` or `Shutdown` already queued behind it.
#[derive(Default)]
pub(super) struct StepInterruptState {
    halt: AtomicUsize,
    stop: AtomicUsize,
    reset: AtomicUsize,
    shutdown: AtomicUsize,
}

impl StepInterruptState {
    fn counter(&self, kind: StepInterruptKind) -> &AtomicUsize {
        match kind {
            StepInterruptKind::Halt => &self.halt,
            StepInterruptKind::Stop => &self.stop,
            StepInterruptKind::Reset => &self.reset,
            StepInterruptKind::Shutdown => &self.shutdown,
        }
    }

    pub(super) fn push(&self, kind: StepInterruptKind) {
        self.counter(kind).fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn ack(&self, kind: StepInterruptKind) {
        let counter = self.counter(kind);
        let mut current = counter.load(Ordering::Acquire);
        while current > 0 {
            match counter.compare_exchange_weak(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
    }

    pub(super) fn highest_pending(&self) -> Option<StepInterruptKind> {
        if self.shutdown.load(Ordering::Acquire) > 0 {
            Some(StepInterruptKind::Shutdown)
        } else if self.reset.load(Ordering::Acquire) > 0 {
            Some(StepInterruptKind::Reset)
        } else if self.stop.load(Ordering::Acquire) > 0 {
            Some(StepInterruptKind::Stop)
        } else if self.halt.load(Ordering::Acquire) > 0 {
            Some(StepInterruptKind::Halt)
        } else {
            None
        }
    }
}

fn interrupt_kind_for_command(command: &ProbeCommand) -> Option<StepInterruptKind> {
    match command {
        ProbeCommand::Reset => Some(StepInterruptKind::Reset),
        ProbeCommand::Disconnect | ProbeCommand::Flash { .. } => Some(StepInterruptKind::Stop),
        ProbeCommand::Debug {
            command: DebugCommand::Interrupt | DebugCommand::Halt,
            ..
        } => Some(StepInterruptKind::Halt),
        ProbeCommand::Debug {
            command: DebugCommand::Stop,
            ..
        } => Some(StepInterruptKind::Stop),
        ProbeCommand::Shutdown => Some(StepInterruptKind::Shutdown),
        _ => None,
    }
}

pub enum ProbeCommand {
    ListProbes,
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
    ClearProgram {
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
    ProbesListed(Vec<ProbeDescriptor>),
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
    command_sender: Sender<ProbeCommand>,
    pub event_receiver: Receiver<ProbeEvent>,
    step_interrupt: Arc<StepInterruptState>,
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
        let step_interrupt = Arc::new(StepInterruptState::default());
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
        let interrupt = interrupt_kind_for_command(&command);
        if let Some(kind) = interrupt {
            self.step_interrupt.push(kind);
        }
        if self.command_sender.send(command).is_err() {
            if let Some(kind) = interrupt {
                self.step_interrupt.ack(kind);
            }
            Err("Probe worker 已停止".to_owned())
        } else {
            Ok(())
        }
    }

    pub fn shutdown(&mut self) {
        let _ = self.send(ProbeCommand::Shutdown);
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
    step_interrupt: Arc<StepInterruptState>,
}

struct ConnectRequest {
    chip_name: String,
    protocol: WireProtocol,
    speed_khz: u32,
    selected_probe: Option<ProbeSelector>,
}

enum ConnectedExit {
    ReacquireCore,
    Disconnect,
    Reconnect(ConnectRequest),
    Flash { path: PathBuf },
    LinkLost(String),
    Shutdown,
}

enum ConnectedCommandControl {
    Continue,
    Exit(ConnectedExit),
}

enum DisconnectedExit {
    Connected,
    Shutdown,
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
    step_interrupt: Arc<StepInterruptState>,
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
    hw_breakpoints: HwBreakpointTable,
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
    local_value_overrides: HashMap<(usize, i64), LocalValueOverride>,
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
            hw_breakpoints: HwBreakpointTable::default(),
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
            local_value_overrides: HashMap::new(),
            program_code: None,
        }
    }

    fn run(mut self) {
        let mut session: Option<Session> = None;
        loop {
            if session.is_some() {
                enum CoreLoopOutcome {
                    Exit(ConnectedExit),
                    OpenCoreFailed(String),
                }
                let outcome = {
                    let active_session = session.as_mut().expect("checked session is Some");
                    match active_session.core(0) {
                        Ok(mut core) => {
                            self.instruction_set =
                                core.instruction_set().ok().map(TargetIsa::from_probe_rs);
                            let exit = self.run_connected(&mut core);
                            match exit {
                                ConnectedExit::Disconnect
                                | ConnectedExit::Reconnect(_)
                                | ConnectedExit::Shutdown => {
                                    self.cleanup_before_disconnect(Some(&mut core));
                                }
                                ConnectedExit::ReacquireCore
                                | ConnectedExit::Flash { .. }
                                | ConnectedExit::LinkLost(_) => {}
                            }
                            CoreLoopOutcome::Exit(exit)
                        }
                        Err(error) => {
                            CoreLoopOutcome::OpenCoreFailed(format!("获取核心失败: {error}"))
                        }
                    }
                };
                match outcome {
                    CoreLoopOutcome::Exit(ConnectedExit::ReacquireCore) => continue,
                    CoreLoopOutcome::Exit(ConnectedExit::Disconnect) => {
                        session = None;
                        self.finish_disconnect();
                    }
                    CoreLoopOutcome::Exit(ConnectedExit::Reconnect(request)) => {
                        session = None;
                        self.handle_connect(&mut session, request);
                    }
                    CoreLoopOutcome::Exit(ConnectedExit::Flash { path }) => {
                        if let Some(active_session) = session.as_mut() {
                            self.handle_flash(active_session, &path);
                        }
                    }
                    CoreLoopOutcome::Exit(ConnectedExit::LinkLost(error)) => {
                        session = None;
                        self.finish_link_lost(error);
                    }
                    CoreLoopOutcome::Exit(ConnectedExit::Shutdown) => {
                        self.running.store(false, Ordering::Release);
                        return;
                    }
                    CoreLoopOutcome::OpenCoreFailed(message) => {
                        if self.record_link_failure(&message) {
                            session = None;
                            self.finish_link_lost(message);
                        } else {
                            thread::sleep(Self::IDLE_WAIT);
                        }
                    }
                }
            } else {
                match self.run_disconnected(&mut session) {
                    DisconnectedExit::Connected => {}
                    DisconnectedExit::Shutdown => {
                        self.running.store(false, Ordering::Release);
                        return;
                    }
                }
            }
        }
    }

    fn run_disconnected(&mut self, session: &mut Option<Session>) -> DisconnectedExit {
        loop {
            for _ in 0..64 {
                match self.command_receiver.try_recv() {
                    Ok(command) => {
                        if let Some(exit) = self.handle_disconnected_command(session, command) {
                            return exit;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return DisconnectedExit::Shutdown,
                }
            }
            match self.command_receiver.recv_timeout(Self::IDLE_WAIT) {
                Ok(command) => {
                    if let Some(exit) = self.handle_disconnected_command(session, command) {
                        return exit;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return DisconnectedExit::Shutdown,
            }
        }
    }

    fn handle_disconnected_command(
        &mut self,
        session: &mut Option<Session>,
        command: ProbeCommand,
    ) -> Option<DisconnectedExit> {
        if let Some(kind) = interrupt_kind_for_command(&command) {
            self.step_interrupt.ack(kind);
        }
        match command {
            ProbeCommand::ListProbes => {
                self.emit(ProbeEvent::ProbesListed(ProbeSession::list_probes()));
            }
            ProbeCommand::Connect {
                chip_name,
                protocol,
                speed_khz,
                selected_probe,
            } => {
                if self.handle_connect(
                    session,
                    ConnectRequest {
                        chip_name,
                        protocol,
                        speed_khz,
                        selected_probe,
                    },
                ) {
                    return Some(DisconnectedExit::Connected);
                }
            }
            ProbeCommand::Disconnect => {
                self.finish_disconnect();
            }
            ProbeCommand::Reset => {
                self.emit(ProbeEvent::ResetFinished(
                    Err("请先连接目标设备".to_owned()),
                ));
            }
            ProbeCommand::Flash { .. } => {
                self.emit(ProbeEvent::FlashFinished(
                    Err("请先连接目标设备".to_owned()),
                ));
            }
            ProbeCommand::ConfigureSlots { slots, mappings } => {
                self.configure_slots(slots, mappings);
            }
            ProbeCommand::ResetTimer => {
                self.probe.timer = Instant::now();
            }
            ProbeCommand::WriteValue {
                request_id, kind, ..
            } => {
                self.emit(ProbeEvent::WriteFinished {
                    request_id,
                    kind,
                    result: Err("请先连接目标设备".to_owned()),
                });
            }
            ProbeCommand::ReadRegisters {
                request_id,
                requests,
            } => {
                let results = requests
                    .into_iter()
                    .map(|request| (request.id, Err("请先连接目标设备".to_owned())))
                    .collect();
                self.emit(ProbeEvent::RegistersRead {
                    request_id,
                    results,
                });
            }
            ProbeCommand::LoadProgram { path, generation } => {
                self.handle_load_program(&path, generation, None);
            }
            ProbeCommand::ClearProgram { generation } => {
                self.handle_clear_program(generation, None);
            }
            ProbeCommand::Debug {
                request_id,
                command,
            } => {
                self.handle_debug_command(request_id, command, None);
            }
            ProbeCommand::Shutdown => {
                return Some(DisconnectedExit::Shutdown);
            }
        }
        None
    }

    fn run_connected(&mut self, core: &mut probe_rs::Core<'_>) -> ConnectedExit {
        loop {
            for _ in 0..64 {
                match self.command_receiver.try_recv() {
                    Ok(command) => match self.handle_connected_command(core, command) {
                        ConnectedCommandControl::Continue => {}
                        ConnectedCommandControl::Exit(exit) => return exit,
                    },
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return ConnectedExit::Shutdown,
                }
            }

            if self.debug_active && self.last_status_poll.elapsed() >= Duration::from_millis(50) {
                self.last_status_poll = Instant::now();
                if let Err(error) = self.poll_target_status(core) {
                    if self.record_link_failure(&error) {
                        return ConnectedExit::LinkLost(error);
                    }
                    return ConnectedExit::ReacquireCore;
                }
            }

            let acquisition_running = self.running.load(Ordering::Acquire)
                && matches!(
                    self.target_state,
                    TargetState::Running | TargetState::Sleeping | TargetState::Unknown
                );
            let slots_empty = self.probe.slots_empty();
            let acquisition_result = if acquisition_running && !slots_empty {
                Some(self.probe.acquire_from_slots(core))
            } else if self.target_state.is_halted()
                && self.probe.has_latest_slots()
                && self.last_latest_acquisition.elapsed() >= Duration::from_secs(1)
            {
                self.last_latest_acquisition = Instant::now();
                Some(self.probe.acquire_latest_from_slots(core))
            } else {
                None
            };

            let performed_io_ok = matches!(acquisition_result, Some(Ok(true)));
            let acquisition_failed = matches!(acquisition_result, Some(Err(_)));

            if performed_io_ok {
                if acquisition_running {
                    self.cycle_count.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.repaint_ctx.request_repaint();
                }
                self.link_failures = 0;
            }

            if acquisition_failed {
                // Re-acquire Core on the next loop iteration after observing health.
                let health = ProbeSession::check_link(core);
                self.last_link_check = Instant::now();
                if let Err(error) = health {
                    if self.record_link_failure(&error) {
                        return ConnectedExit::LinkLost(error);
                    }
                }
                return ConnectedExit::ReacquireCore;
            }

            let health_check_due = self.last_link_check.elapsed() >= Self::LINK_CHECK_INTERVAL;
            if health_check_due && (!acquisition_running || slots_empty) {
                self.last_link_check = Instant::now();
                match ProbeSession::check_link(core) {
                    Ok(()) => self.link_failures = 0,
                    Err(error) => {
                        if self.record_link_failure(&error) {
                            return ConnectedExit::LinkLost(error);
                        }
                        return ConnectedExit::ReacquireCore;
                    }
                }
            }

            if acquisition_running && !slots_empty && performed_io_ok {
                let delay = self.delay_us.load(Ordering::Acquire);
                if delay > 0 {
                    // Interruptible wait so Disconnect/Halt/Shutdown react immediately.
                    match self
                        .command_receiver
                        .recv_timeout(Duration::from_micros(delay))
                    {
                        Ok(command) => match self.handle_connected_command(core, command) {
                            ConnectedCommandControl::Continue => {}
                            ConnectedCommandControl::Exit(exit) => return exit,
                        },
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return ConnectedExit::Shutdown,
                    }
                }
            } else {
                match self.command_receiver.recv_timeout(Self::IDLE_WAIT) {
                    Ok(command) => match self.handle_connected_command(core, command) {
                        ConnectedCommandControl::Continue => {}
                        ConnectedCommandControl::Exit(exit) => return exit,
                    },
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return ConnectedExit::Shutdown,
                }
            }
        }
    }

    fn handle_connected_command(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        command: ProbeCommand,
    ) -> ConnectedCommandControl {
        if let Some(kind) = interrupt_kind_for_command(&command) {
            self.step_interrupt.ack(kind);
        }
        match command {
            ProbeCommand::ListProbes => {
                self.emit(ProbeEvent::ProbesListed(ProbeSession::list_probes()));
            }
            ProbeCommand::Connect {
                chip_name,
                protocol,
                speed_khz,
                selected_probe,
            } => {
                return ConnectedCommandControl::Exit(ConnectedExit::Reconnect(ConnectRequest {
                    chip_name,
                    protocol,
                    speed_khz,
                    selected_probe,
                }));
            }
            ProbeCommand::Disconnect => {
                return ConnectedCommandControl::Exit(ConnectedExit::Disconnect);
            }
            ProbeCommand::Reset => {
                self.last_step_method = None;
                self.clear_temporary_breakpoint(Some(core));
                let result = core.reset().map_err(|error| format!("复位失败: {error}"));
                if result.is_ok() {
                    self.target_state = TargetState::Unknown;
                    self.invalidate_halted_data();
                    if self.debug_active {
                        self.reconcile_breakpoints(Some(core));
                    }
                    if self.acquisition_requested.load(Ordering::Acquire) {
                        self.running.store(true, Ordering::Release);
                    }
                    self.publish_debug(None);
                }
                self.emit(ProbeEvent::ResetFinished(result));
            }
            ProbeCommand::Flash { path } => {
                // Validate image extension before dropping Core or invalidating state.
                if let Err(error) = FirmwareImageKind::from_path(&path) {
                    self.emit(ProbeEvent::FlashFinished(Err(error)));
                    return ConnectedCommandControl::Continue;
                }
                self.clear_temporary_breakpoint(Some(core));
                return ConnectedCommandControl::Exit(ConnectedExit::Flash { path });
            }
            ProbeCommand::ConfigureSlots { slots, mappings } => {
                self.configure_slots(slots, mappings);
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
                let result = ProbeSession::write_value(core, address, size, value)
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
                let results = ProbeSession::read_registers(core, &requests);
                self.emit(ProbeEvent::RegistersRead {
                    request_id,
                    results,
                });
            }
            ProbeCommand::LoadProgram { path, generation } => {
                self.handle_load_program(&path, generation, Some(core));
            }
            ProbeCommand::ClearProgram { generation } => {
                self.handle_clear_program(generation, Some(core));
            }
            ProbeCommand::Debug {
                request_id,
                command,
            } => {
                self.handle_debug_command(request_id, command, Some(core));
            }
            ProbeCommand::Shutdown => {
                return ConnectedCommandControl::Exit(ConnectedExit::Shutdown);
            }
        }
        ConnectedCommandControl::Continue
    }

    fn handle_connect(&mut self, session: &mut Option<Session>, request: ConnectRequest) -> bool {
        self.last_step_method = None;
        self.debug_active = false;
        self.instruction_set = None;
        self.breakpoint_capacity = None;
        self.temporary_breakpoint = None;
        self.hw_breakpoints.clear_offline();
        self.invalidate_halted_data();

        self.probe.chip_name = request.chip_name;
        self.probe.protocol = request.protocol;
        self.probe.speed_khz = request.speed_khz;
        self.probe.selected_probe = request.selected_probe;

        let (connected, error) = match self.probe.connect() {
            Ok(mut new_session) => {
                self.instruction_set = new_session
                    .core(0)
                    .ok()
                    .and_then(|mut core| core.instruction_set().ok())
                    .map(TargetIsa::from_probe_rs);
                *session = Some(new_session);
                (true, None)
            }
            Err(error) => {
                *session = None;
                (false, Some(error))
            }
        };
        self.link_failures = 0;
        self.last_link_check = Instant::now();
        self.target_state = if connected {
            TargetState::Unknown
        } else {
            TargetState::Disconnected
        };
        if connected {
            self.reconcile_breakpoints(None);
        }
        self.publish_debug(None);
        self.emit(ProbeEvent::ConnectFinished {
            connected,
            chip_name: self.probe.chip_name.clone(),
            speed_khz: self.probe.speed_khz,
            protocol: self.probe.protocol,
            selected_probe: self.probe.selected_probe.clone(),
            error,
        });
        connected
    }

    fn handle_flash(&mut self, session: &mut Session, path: &std::path::Path) {
        self.last_step_method = None;
        self.hw_breakpoints.clear_offline();
        let result = ProbeSession::flash_firmware(session, path);
        self.target_state = TargetState::Unknown;
        self.invalidate_halted_data();
        if self.debug_active {
            if let Ok(mut core) = session.core(0) {
                self.reconcile_breakpoints(Some(&mut core));
            }
        }
        self.publish_debug(None);
        self.emit(ProbeEvent::FlashFinished(result));
    }

    fn cleanup_before_disconnect(&mut self, mut core: Option<&mut probe_rs::Core<'_>>) {
        self.clear_temporary_breakpoint(core.as_deref_mut());
        self.clear_installed_breakpoints(core.as_deref_mut());
        if let Some(active_core) = core {
            self.hw_breakpoints.release_all_best_effort(active_core);
        }
    }

    fn finish_disconnect(&mut self) {
        self.last_step_method = None;
        self.running.store(false, Ordering::Release);
        self.acquisition_requested.store(false, Ordering::Release);
        self.temporary_breakpoint = None;
        self.hw_breakpoints.clear_offline();
        self.debug_active = false;
        self.instruction_set = None;
        self.target_state = TargetState::Disconnected;
        self.invalidate_halted_data();
        self.breakpoint_capacity = None;
        for breakpoint in self.breakpoints.values_mut() {
            breakpoint.verified = false;
            breakpoint.status = if breakpoint.enabled {
                BreakpointStatus::PendingConnect
            } else {
                BreakpointStatus::Disabled
            };
        }
        self.publish_debug(None);
        self.emit(ProbeEvent::Disconnected);
    }

    fn finish_link_lost(&mut self, error: String) {
        self.last_step_method = None;
        self.running.store(false, Ordering::Release);
        self.acquisition_requested.store(false, Ordering::Release);
        self.temporary_breakpoint = None;
        self.hw_breakpoints.clear_offline();
        self.debug_active = false;
        self.instruction_set = None;
        self.target_state = TargetState::Disconnected;
        self.invalidate_halted_data();
        self.breakpoint_capacity = None;
        for breakpoint in self.breakpoints.values_mut() {
            breakpoint.verified = false;
            breakpoint.status = if breakpoint.enabled {
                BreakpointStatus::PendingConnect
            } else {
                BreakpointStatus::Disabled
            };
        }
        self.publish_debug(None);
        self.emit(ProbeEvent::LinkLost(error));
    }

    fn record_link_failure(&mut self, _error: &str) -> bool {
        self.link_failures = self.link_failures.saturating_add(1);
        self.link_failures >= Self::FAILURE_LIMIT
    }

    fn configure_slots(&mut self, slots: Vec<AcqSlot>, mappings: Vec<VarSlotMapping>) {
        match AcqPlan::new(slots, mappings) {
            Ok(plan) => self.probe.set_acq_plan(plan),
            Err(error) => {
                self.latest_debug_warnings
                    .push(format!("无效采集槽位配置，已忽略: {error}"));
            }
        }
    }

    fn handle_load_program(
        &mut self,
        path: &std::path::Path,
        generation: u64,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) {
        self.last_step_method = None;
        self.clear_temporary_breakpoint(core.as_deref_mut());
        self.clear_installed_breakpoints(core.as_deref_mut());

        let mut warnings = Vec::new();
        let source_index =
            match crate::dwarf::extract::load_source_index(path.to_string_lossy().as_ref()) {
                Ok(index) => index,
                Err(error) => {
                    warnings.push(format!("读取源码行索引失败: {error}"));
                    Default::default()
                }
            };
        let program_code = match ProgramCode::load(path) {
            Ok(code) => Some(code),
            Err(error) => {
                warnings.push(format!("离线代码段加载失败: {error}"));
                None
            }
        };
        let runtime_isa = core
            .as_deref_mut()
            .and_then(|active_core| active_core.instruction_set().ok());

        let result = match DebugInfo::from_file(path) {
            Ok(debug_info) => {
                self.debug_info = Some(debug_info);
                self.program_generation = generation;
                self.program_path = Some(path.display().to_string());
                self.source_files = source_index.files;
                self.source_lines = source_index.executable_lines.into();
                self.program_code = program_code;
                self.stop_id = self.stop_id.wrapping_add(1);
                self.invalidate_halted_data();
                self.latest_debug_warnings = warnings;
                self.latest_instructions = self
                    .program_code
                    .as_ref()
                    .and_then(|code| {
                        code.disassemble(
                            self.source_lines.first().map(|line| line.address),
                            self.debug_info.as_ref(),
                            runtime_isa,
                        )
                        .ok()
                    })
                    .unwrap_or_default();
                self.reconcile_breakpoints(core);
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
                self.stop_id = self.stop_id.wrapping_add(1);
                self.invalidate_halted_data();
                Err(format!("加载调试信息失败: {error}"))
            }
        };
        self.publish_debug(None);
        self.emit(ProbeEvent::ProgramLoaded { generation, result });
    }

    fn handle_clear_program(&mut self, generation: u64, mut core: Option<&mut probe_rs::Core<'_>>) {
        self.last_step_method = None;
        self.clear_temporary_breakpoint(core.as_deref_mut());
        self.clear_installed_breakpoints(core.as_deref_mut());
        self.debug_info = None;
        self.program_generation = generation;
        self.program_path = None;
        self.source_files.clear();
        self.source_lines = Arc::from([]);
        self.program_code = None;
        self.latest_instructions.clear();
        self.stop_id = self.stop_id.wrapping_add(1);
        self.invalidate_halted_data();
        self.reconcile_breakpoints(core);
        self.publish_debug(None);
        self.emit(ProbeEvent::ProgramLoaded {
            generation,
            result: Ok(()),
        });
    }
}
