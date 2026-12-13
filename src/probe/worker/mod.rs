mod automation;
mod breakpoints;
use crate::automation::{Controller, Job, Work};
mod code;
mod debug;
mod handle;
mod scheduler;
use scheduler::{Scheduler, Selection};
mod inspect_memory;
pub use handle::ProbeWorkerHandle;
mod snapshot;
mod source_index;
mod source_step;
mod unwind;
mod variables;

use breakpoints::HwBreakpointTable;
use code::ProgramCode;
use debug::DebugOwner;
use source_index::SourceIndex;
use variables::LocalValues;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use object::{Object, ObjectSection};
use probe_rs::{
    BreakpointCause, CoreStatus, HaltReason, InstructionSet, MemoryInterface, RegisterId,
    RegisterValue, Session,
};
use probe_rs_debug::{
    BitOffset, DebugInfo, DebugRegisters, Modifier, ObjectRef, StackFrame, Variable, VariableCache,
    VariableLocation, VariableType, stack_frame::StackFrameInfo,
};

use crate::model::{
    Acquisition, BreakpointRelocation, BreakpointSpec, BreakpointStatus, BreakpointView,
    CodeLocation, DebugCommand, DebugMode, DebugSettings, DebugSnapshot, DebugStartMode,
    HaltReason as ModelHaltReason, InlineDisassemblyResponse, InstructionView, ProbeDescriptor,
    ProbeSettings, RegisterReadRequest, RegisterView, SourceLocationView, StackFrameView,
    StackMemoryWord, StepExecutionMethod, StepKind, TargetIsa, TargetState, TransactionId,
    VariableAvailability, VariableView, canonical_source_path,
};

use super::{AcqPlan, FirmwareImageKind, ProbeSession};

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
/// decrements that exact counter on dispatch or cancellation (even if the command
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
        ProbeCommand::Reset(_) => Some(StepInterruptKind::Reset),
        ProbeCommand::Disconnect(_) | ProbeCommand::StopAcquisition { .. } => {
            Some(StepInterruptKind::Stop)
        }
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

enum ProbeCommand {
    StartAcquisition {
        id: TransactionId,
        plan: AcqPlan,
        reset_timer: bool,
    },
    StopAcquisition {
        id: TransactionId,
        observer: Option<std::sync::Weak<Controller>>,
    },
    Automate(Job, Box<Work>),
    ListProbes,
    Connect(ProbeSettings, TransactionId),
    Disconnect(TransactionId),
    Reset(TransactionId),
    Flash {
        id: TransactionId,
        path: PathBuf,
    },
    ConfigureSlots(AcqPlan),
    ResetTimer,
    WriteValue {
        owner: usize,
        request_id: u64,
        address: u64,
        size: u32,
        value: u64,
        kind: WriteKind,
    },
    ReadRegisters {
        owner: usize,
        results: Vec<(u64, Result<u64, String>)>,
        request_id: u64,
        requests: Vec<RegisterReadRequest>,
    },
    SetProgram {
        path: Option<PathBuf>,
        generation: u64,
        reset_debug: bool,
        retire_plan: bool,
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
    WorkerUnavailable,
    ReturnCleanupFailed(u64),
    DebugCancelled(u64),
    AcquisitionStarted(TransactionId, Result<(), String>),
    AcquisitionStopped {
        id: TransactionId,
        revision: u64,
        result: Result<Option<String>, String>,
    },
    ImageChanged {
        generation: u64,
        path: String,
        model: Option<Box<crate::dwarf::model::DwarfModel>>,
    },
    ProbesListed(Vec<ProbeDescriptor>),
    ConnectFinished {
        id: TransactionId,
        settings: ProbeSettings,
        result: Result<crate::model::TargetMemory, String>,
    },
    Disconnected(TransactionId),
    ResetFinished(TransactionId, Result<(), String>),
    FlashFinished(TransactionId, Result<(), String>),
    WriteFinished {
        request_id: u64,
        kind: WriteKind,
        result: Result<(), String>,
    },
    RegistersRead {
        request_id: u64,
        results: Vec<(u64, Result<u64, String>)>,
    },
    LinkLost(u64, String),
    ProgramLoaded {
        generation: u64,
        result: Result<(), String>,
    },
    DebugUpdated {
        request_id: Option<u64>,
        snapshot: Box<DebugSnapshot>,
    },
}

struct ProbeWorkerIo {
    command_receiver: Receiver<ProbeCommand>,
    event_sender: Sender<ProbeEvent>,
    notify: Box<dyn Fn() + Send>,
    step_interrupt: Arc<StepInterruptState>,
}

enum ConnectedExit {
    Automate(Job, Box<Work>),
    ReacquireCore,
    Disconnect,
    Reconnect(ProbeSettings),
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
    transaction: TransactionId,
    observer: std::sync::Weak<Controller>,
    deployed_image: Option<(crate::dwarf::model::DwarfModel, Vec<std::ops::Range<u64>>)>,
    verified_digest: Option<String>,
    probe: ProbeSession,
    acquisition: Arc<Acquisition>,
    command_receiver: Scheduler,
    event_sender: Sender<ProbeEvent>,
    notify: Box<dyn Fn() + Send>,
    step_interrupt: Arc<StepInterruptState>,
    last_link_check: Instant,
    link_failures: u8,
    debug_info: Option<DebugInfo>,
    program_generation: u64,
    program_path: Option<String>,
    source_index: SourceIndex,
    target_state: TargetState,
    debug: debug::DebugSession,
    debug_settings: DebugSettings,
    instruction_set: Option<TargetIsa>,
    debug_revision: u64,
    last_handled_request_id: Option<u64>,
    stop_id: u64,
    last_status_poll: Instant,
    breakpoints: BTreeMap<u64, BreakpointView>,
    hw_breakpoints: HwBreakpointTable,
    stack: unwind::StackTrace,
    selected_frame: usize,
    latest_pc: Option<u64>,
    last_step_method: Option<StepExecutionMethod>,
    latest_registers: Vec<RegisterView>,
    latest_instructions: Vec<InstructionView>,
    latest_inline_disassembly: Option<InlineDisassemblyResponse>,
    latest_stack_memory: Vec<StackMemoryWord>,
    latest_debug_warnings: Vec<String>,
    last_latest_acquisition: Instant,
    temporary_breakpoint: Option<u64>,
    local_value_overrides: LocalValues,
    program_code: Option<ProgramCode>,
}

impl ProbeWorker {
    const LINK_CHECK_INTERVAL: Duration = Duration::from_millis(500);
    const IDLE_WAIT: Duration = Duration::from_millis(20);
    const FAILURE_LIMIT: u8 = 3;

    fn new(acquisition: Arc<Acquisition>, io: ProbeWorkerIo) -> Self {
        let ProbeWorkerIo {
            command_receiver,
            event_sender,
            notify,
            step_interrupt,
        } = io;
        Self {
            transaction: Default::default(),
            observer: Default::default(),
            deployed_image: None,
            verified_digest: None,
            probe: ProbeSession::default(),
            acquisition,
            command_receiver: Scheduler::new(command_receiver),
            event_sender,
            notify,
            step_interrupt,
            last_link_check: Instant::now(),
            link_failures: 0,
            debug_info: None,
            program_generation: 0,
            program_path: None,
            source_index: SourceIndex::default(),
            target_state: TargetState::Disconnected,
            debug: Default::default(),
            debug_settings: DebugSettings::default(),
            instruction_set: None,
            debug_revision: 0,
            last_handled_request_id: None,
            stop_id: 0,
            last_status_poll: Instant::now(),
            breakpoints: BTreeMap::new(),
            hw_breakpoints: HwBreakpointTable::default(),
            stack: Default::default(),
            selected_frame: 0,
            latest_pc: None,
            last_step_method: None,
            latest_registers: Vec::new(),
            latest_instructions: Vec::new(),
            latest_inline_disassembly: None,
            latest_stack_memory: Vec::new(),
            latest_debug_warnings: Vec::new(),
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
                            self.instruction_set = core.instruction_set().ok().map(TargetIsa::from);
                            let exit = self.run_connected(&mut core);
                            match exit {
                                ConnectedExit::Disconnect
                                | ConnectedExit::Reconnect(_)
                                | ConnectedExit::Shutdown => {
                                    self.cleanup_before_disconnect(&mut core);
                                }
                                ConnectedExit::ReacquireCore
                                | ConnectedExit::Automate(..)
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
                        self.clear_connection();
                        self.handle_connect(&mut session, request);
                    }
                    CoreLoopOutcome::Exit(ConnectedExit::Automate(job, work)) => {
                        if let Some(session) = session.as_mut() {
                            let outcome = self.automate(session, &job, *work);
                            job.finish(outcome);
                        }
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
                        self.release_connection();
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
                        self.release_connection();
                        return;
                    }
                }
            }
        }
    }

    fn cancel(&mut self, command: ProbeCommand) {
        if let Some(kind) = interrupt_kind_for_command(&command) {
            self.step_interrupt.ack(kind);
        }
        match command {
            ProbeCommand::Debug { request_id, .. } => {
                self.emit(ProbeEvent::DebugCancelled(request_id))
            }
            ProbeCommand::WriteValue {
                request_id, kind, ..
            } => self.emit(ProbeEvent::WriteFinished {
                request_id,
                kind,
                result: Err("Write cancelled before execution".into()),
            }),
            ProbeCommand::ReadRegisters { request_id, .. } => {
                self.emit(ProbeEvent::RegistersRead {
                    request_id,
                    results: Vec::new(),
                })
            }
            ProbeCommand::ListProbes => self.emit(ProbeEvent::ProbesListed(vec![])),
            ProbeCommand::ConfigureSlots(_) => {}
            _ => unreachable!("a transaction fence cannot be cancelled"),
        }
    }

    fn run_disconnected(&mut self, session: &mut Option<Session>) -> DisconnectedExit {
        loop {
            match self.command_receiver.next(true) {
                Ok(Selection::Cancel(c)) => self.cancel(c),
                Ok(Selection::Run(c)) => {
                    if let Some(exit) = self.handle_disconnected_command(session, c) {
                        return exit;
                    }
                }
                Err(TryRecvError::Disconnected) => return DisconnectedExit::Shutdown,
                Err(TryRecvError::Empty) => {
                    if let Err(RecvTimeoutError::Disconnected) =
                        self.command_receiver.wait(Self::IDLE_WAIT)
                    {
                        return DisconnectedExit::Shutdown;
                    }
                }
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
            ProbeCommand::StopAcquisition { id, observer } => {
                if let Some(c) = observer.and_then(|weak| weak.upgrade()) {
                    c.disconnected();
                }
                self.emit(ProbeEvent::Disconnected(id));
            }
            ProbeCommand::StartAcquisition { id, .. } => {
                self.emit(ProbeEvent::AcquisitionStarted(id, Err("设备未连接".into())));
            }
            ProbeCommand::Automate(job, _) => job.finish(Err("disconnected")),
            ProbeCommand::ListProbes => {
                self.emit(ProbeEvent::ProbesListed(ProbeSession::list_probes()));
            }
            ProbeCommand::Connect(settings, id) => {
                self.transaction = id;
                if self.handle_connect(session, settings) {
                    return Some(DisconnectedExit::Connected);
                }
            }
            ProbeCommand::Disconnect(id) => {
                self.transaction = id;
                self.finish_disconnect();
            }
            ProbeCommand::Reset(id) => {
                self.emit(ProbeEvent::ResetFinished(
                    id,
                    Err("请先连接目标设备".to_owned()),
                ));
            }
            ProbeCommand::Flash { id, .. } => {
                self.emit(ProbeEvent::FlashFinished(
                    id,
                    Err("请先连接目标设备".to_owned()),
                ));
            }
            ProbeCommand::ConfigureSlots(plan) => self.probe.set_acq_plan(plan),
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
                ..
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
            ProbeCommand::SetProgram {
                path,
                generation,
                reset_debug,
                retire_plan,
            } => {
                if retire_plan {
                    self.probe.set_acq_plan(AcqPlan::default());
                }
                self.handle_set_program(path.as_deref(), generation, reset_debug, None);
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
        let mut sampled_turn = false;
        loop {
            // One ordinary operation between sampling turns. Recheck ready Debug
            // work after each operation, including a wakeup or a partial SVD read.
            let poll_due = self.debug.mode() != DebugMode::Off
                && self.last_status_poll.elapsed() >= Duration::from_millis(50);
            match self.command_receiver.next(!sampled_turn && !poll_due) {
                Ok(Selection::Cancel(c)) => {
                    self.cancel(c);
                    continue;
                }
                Ok(Selection::Run(c)) => {
                    sampled_turn |= matches!(
                        c,
                        ProbeCommand::ReadRegisters { .. }
                            | ProbeCommand::WriteValue { .. }
                            | ProbeCommand::ConfigureSlots(_)
                            | ProbeCommand::ListProbes
                    );
                    match self.handle_connected_command(core, c) {
                        ConnectedCommandControl::Continue => continue,
                        ConnectedCommandControl::Exit(exit) => return exit,
                    }
                }
                Err(TryRecvError::Disconnected) => return ConnectedExit::Shutdown,
                Err(TryRecvError::Empty) => {}
            }
            self.finish_returned_debug(Some(core));
            if self.debug.mode() != DebugMode::Off
                && self.last_status_poll.elapsed() >= Duration::from_millis(50)
            {
                self.last_status_poll = Instant::now();
                if let Err(error) = self.poll_target_status(core) {
                    if self.record_link_failure(&error) {
                        return ConnectedExit::LinkLost(error);
                    }
                    return ConnectedExit::ReacquireCore;
                }
            }

            if poll_due {
                continue;
            }
            sampled_turn = false;
            let acquisition_running = self.acquisition.is_running()
                && matches!(
                    self.target_state,
                    TargetState::Running | TargetState::Sleeping | TargetState::Unknown
                );
            let full_speed = acquisition_running && self.probe.has_full_speed();
            let sampling_halted = self.acquisition.is_requested()
                && self.target_state.is_halted()
                && self.probe.has_latest_slots();
            let acquisition_result = if acquisition_running {
                Some(
                    self.probe
                        .acquire_from_slots(core, true, || self.acquisition.is_running()),
                )
            } else if sampling_halted
                && self.last_latest_acquisition.elapsed() >= Duration::from_secs(1)
            {
                self.last_latest_acquisition = Instant::now();
                Some(
                    self.probe
                        .acquire_from_slots(core, false, || self.acquisition.is_requested()),
                )
            } else {
                None
            };

            let performed_io_ok = matches!(acquisition_result, Some(Ok(true)));
            let acquisition_failed = matches!(acquisition_result, Some(Err(_)));

            if performed_io_ok {
                if acquisition_running {
                    self.acquisition.record_cycle();
                }
                if !full_speed {
                    (self.notify)();
                }
                self.last_link_check = Instant::now();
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
            if health_check_due && !performed_io_ok {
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

            // With Table alone sleep until the next deadline, not a fixed 20 ms
            // poll. Commands (including reconfiguration) always interrupt this wait.
            let now = Instant::now();
            let mut wait = if full_speed {
                Duration::from_micros(self.acquisition.delay_us())
            } else if acquisition_running {
                self.probe
                    .next_periodic()
                    .map_or(Self::IDLE_WAIT, |due| due.saturating_duration_since(now))
            } else if sampling_halted {
                Duration::from_secs(1).saturating_sub(self.last_latest_acquisition.elapsed())
            } else {
                Self::IDLE_WAIT
            };
            if wait.is_zero() {
                continue;
            }
            if self.debug.mode() != DebugMode::Off {
                wait = wait
                    .min(Duration::from_millis(50).saturating_sub(self.last_status_poll.elapsed()));
            }
            wait =
                wait.min(Self::LINK_CHECK_INTERVAL.saturating_sub(self.last_link_check.elapsed()));
            if let Err(RecvTimeoutError::Disconnected) = self.command_receiver.wait(wait) {
                return ConnectedExit::Shutdown;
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
            ProbeCommand::StartAcquisition {
                id,
                plan,
                reset_timer,
            } => {
                self.probe.set_acq_plan(plan);
                if reset_timer {
                    self.probe.timer = Instant::now();
                }
                self.acquisition.start(self.target_state.is_halted());
                self.sync_acquisition_with_target();
                self.emit(ProbeEvent::AcquisitionStarted(id, Ok(())));
            }
            ProbeCommand::StopAcquisition { id, observer } => {
                if let Some(observer) = observer {
                    self.observer = observer;
                }
                let result = self
                    .end_sampling(Some(core))
                    .map(|()| self.verified_digest.clone());
                self.emit(ProbeEvent::AcquisitionStopped {
                    id,
                    revision: self.debug_revision,
                    result,
                });
            }
            ProbeCommand::Automate(job, work) => {
                return ConnectedCommandControl::Exit(ConnectedExit::Automate(job, work));
            }
            ProbeCommand::ListProbes => {
                self.emit(ProbeEvent::ProbesListed(ProbeSession::list_probes()));
            }
            ProbeCommand::Connect(settings, id) => {
                self.transaction = id;
                return ConnectedCommandControl::Exit(ConnectedExit::Reconnect(settings));
            }
            ProbeCommand::Disconnect(id) => {
                self.transaction = id;
                return ConnectedCommandControl::Exit(ConnectedExit::Disconnect);
            }
            ProbeCommand::Reset(id) => {
                self.last_step_method = None;
                let result = self
                    .disarm_breakpoints(Some(core))
                    .and_then(|()| core.reset().map_err(|error| format!("复位失败: {error}")));
                if result.is_ok() {
                    self.target_state = TargetState::Unknown;
                    self.invalidate_halted_data();
                    self.acquisition.resume();
                }
                self.reconcile_breakpoints(Some(core));
                self.publish_debug(None);
                self.emit(ProbeEvent::ResetFinished(id, result));
            }
            ProbeCommand::Flash { id, path } => {
                self.transaction = id;
                if self.acquisition.is_requested() {
                    self.emit(ProbeEvent::FlashFinished(
                        id,
                        Err("烧录固件前请先停止采集".into()),
                    ));
                    return ConnectedCommandControl::Continue;
                }
                // Validate image extension before dropping Core or invalidating state.
                if let Err(error) = FirmwareImageKind::from_path(&path) {
                    self.emit(ProbeEvent::FlashFinished(id, Err(error)));
                    return ConnectedCommandControl::Continue;
                }
                if let Err(error) = self.debug_stop(Some(core)) {
                    self.publish_debug(None);
                    self.emit(ProbeEvent::FlashFinished(id, Err(error)));
                    return ConnectedCommandControl::Continue;
                }
                return ConnectedCommandControl::Exit(ConnectedExit::Flash { path });
            }
            ProbeCommand::ConfigureSlots(plan) => self.probe.set_acq_plan(plan),
            ProbeCommand::ResetTimer => {
                self.probe.timer = Instant::now();
            }
            ProbeCommand::WriteValue {
                request_id,
                address,
                size,
                value,
                kind,
                ..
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
                owner,
                request_id,
                requests,
                mut results,
            } => {
                const BATCH: usize = 16;
                // Each register produces exactly one result, including failures.
                // Keep the original batch in place across scheduling turns.
                let start = results.len();
                let end = requests.len().min(start + BATCH);
                results.extend(ProbeSession::read_registers(core, &requests[start..end]));
                if end < requests.len() {
                    self.command_receiver.resume_read(
                        owner,
                        ProbeCommand::ReadRegisters {
                            owner,
                            request_id,
                            requests,
                            results,
                        },
                    );
                    return ConnectedCommandControl::Continue;
                }
                self.emit(ProbeEvent::RegistersRead {
                    request_id,
                    results,
                });
            }
            ProbeCommand::SetProgram {
                path,
                generation,
                reset_debug,
                retire_plan,
            } => {
                if retire_plan {
                    self.probe.set_acq_plan(AcqPlan::default());
                }
                self.handle_set_program(path.as_deref(), generation, reset_debug, Some(core));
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

    fn handle_connect(&mut self, session: &mut Option<Session>, request: ProbeSettings) -> bool {
        self.disconnect_debug();

        let result = match ProbeSession::connect(&request) {
            Ok(mut new_session) => {
                self.instruction_set = new_session
                    .core(0)
                    .ok()
                    .and_then(|mut core| core.instruction_set().ok())
                    .map(TargetIsa::from);
                let memory = super::adapter::target_memory(new_session.target());
                *session = Some(new_session);
                Ok(memory)
            }
            Err(error) => {
                *session = None;
                Err(error)
            }
        };
        let connected = result.is_ok();
        self.link_failures = 0;
        self.last_link_check = Instant::now();
        self.target_state = if connected {
            TargetState::Unknown
        } else {
            TargetState::Disconnected
        };
        if connected {
            // Keep the offline display until a new target actually connects.
            self.forget_deployed_image();
            self.reconcile_breakpoints(None);
        }
        self.publish_debug(None);
        self.emit(ProbeEvent::ConnectFinished {
            id: self.transaction,
            settings: request,
            result,
        });
        connected
    }

    fn handle_flash(&mut self, session: &mut Session, path: &std::path::Path) {
        self.last_step_method = None;
        self.forget_deployed_image();
        let result = ProbeSession::flash_firmware(session, path);
        self.target_state = TargetState::Unknown;
        self.invalidate_halted_data();
        self.publish_debug(None);
        self.emit(ProbeEvent::FlashFinished(self.transaction, result));
    }

    fn cleanup_before_disconnect(&mut self, core: &mut probe_rs::Core<'_>) {
        if let Err(error) = self.debug_stop(Some(core)) {
            self.publish_debug_error(None, error);
        }
    }

    fn forget_deployed_image(&mut self) {
        if let Some(c) = self.observer.upgrade() {
            c.invalidate_image();
        }
        if self.deployed_image.is_some() {
            let generation = self.begin_image_change();
            self.emit(ProbeEvent::ImageChanged {
                generation,
                path: String::new(),
                model: None,
            });
        }
    }

    fn begin_image_change(&mut self) -> u64 {
        self.probe.set_acq_plan(AcqPlan::default());
        debug_assert_eq!(self.debug.mode(), DebugMode::Off);
        self.target_state = TargetState::Unknown;
        let generation = self.program_generation.wrapping_add(1).max(1);
        self.clear_program_data(generation);
        generation
    }

    fn clear_program_data(&mut self, generation: u64) {
        self.last_step_method = None;
        self.verified_digest = None;
        self.deployed_image = None;
        self.debug_info = None;
        self.program_generation = generation;
        self.program_path = None;
        self.source_index = SourceIndex::default();
        self.program_code = None;
        self.latest_instructions.clear();
        self.stop_id = self.stop_id.wrapping_add(1);
        self.invalidate_halted_data();
    }

    fn finish_disconnect(&mut self) {
        self.clear_connection();
        self.emit(ProbeEvent::Disconnected(self.transaction));
    }

    fn clear_connection(&mut self) {
        self.release_connection();
        self.publish_debug(None);
    }

    /// Shutdown uses the same teardown without notifying a closing UI.
    fn release_connection(&mut self) {
        if let Some(c) = std::mem::take(&mut self.observer).upgrade() {
            c.disconnected();
        }
        self.acquisition.stop();
        self.verified_digest = None;
        self.disconnect_debug();
        for breakpoint in self.breakpoints.values_mut() {
            breakpoint.verified = false;
            breakpoint.status = if breakpoint.enabled {
                BreakpointStatus::PendingConnect
            } else {
                BreakpointStatus::Disabled
            };
        }
    }

    fn finish_link_lost(&mut self, error: String) {
        self.clear_connection();
        self.emit(ProbeEvent::LinkLost(self.transaction.epoch, error));
    }

    fn record_link_failure(&mut self, _error: &str) -> bool {
        self.link_failures = self.link_failures.saturating_add(1);
        self.link_failures >= Self::FAILURE_LIMIT
    }

    fn handle_set_program(
        &mut self,
        path: Option<&std::path::Path>,
        generation: u64,
        reset_debug: bool,
        mut core: Option<&mut probe_rs::Core<'_>>,
    ) {
        let cleanup = if self.debug.mode() == DebugMode::Agent {
            self.debug_stop(core.as_deref_mut())
        } else {
            self.disarm_breakpoints(core.as_deref_mut())
        };
        self.clear_program_data(generation);
        if let Some(c) = self.observer.upgrade() {
            c.invalidate_image();
        }
        if let Err(error) = cleanup {
            self.finish_debug_stop(self.target_state);
            self.publish_debug(None);
            self.emit(ProbeEvent::ProgramLoaded {
                generation,
                result: Err(error),
            });
            return;
        }
        if reset_debug {
            self.last_handled_request_id = None;
            self.debug_settings = DebugSettings::default();
            self.breakpoints.clear();
        }
        let result = match path {
            Some(path) => self.load_program(path, core.as_deref_mut()),
            None => Ok(()),
        };
        self.reconcile_breakpoints(core);
        self.publish_debug(None);
        self.emit(ProbeEvent::ProgramLoaded { generation, result });
    }

    fn load_program(
        &mut self,
        path: &std::path::Path,
        core: Option<&mut probe_rs::Core<'_>>,
    ) -> Result<(), String> {
        self.program_path = Some(path.display().to_string());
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
        let runtime_isa = core.and_then(|active_core| active_core.instruction_set().ok());

        match DebugInfo::from_file(path) {
            Ok(debug_info) => {
                self.debug_info = Some(debug_info);
                self.source_index = SourceIndex::from_debug_index(source_index);
                self.program_code = program_code;
                self.latest_debug_warnings = warnings;
                self.latest_instructions = self
                    .program_code
                    .as_ref()
                    .and_then(|code| {
                        code.disassemble(
                            self.source_index.first_executable_address(),
                            self.debug_info.as_ref(),
                            runtime_isa,
                        )
                        .ok()
                    })
                    .unwrap_or_default();
                Ok(())
            }
            Err(error) => Err(format!("加载调试信息失败: {error}")),
        }
    }
}
