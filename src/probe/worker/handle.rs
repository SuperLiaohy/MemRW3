//! The application-facing probe API. Only this module enqueues worker commands.
use super::{
    AcqPlan, Acquisition, DebugCommand, FirmwareImageKind, ProbeCommand, ProbeEvent, ProbeSettings,
    ProbeWorker, ProbeWorkerIo, RegisterReadRequest, StepInterruptState, WriteKind,
    interrupt_kind_for_command,
};
use crate::model::TransactionId;
use crate::model::{PooledVariable, RegisterWriteRequest, VariablePool};
use std::path::PathBuf;
use std::sync::{
    Arc,
    mpsc::{Receiver, Sender},
};
use std::thread::{self, JoinHandle};

pub struct ProbeWorkerHandle {
    command_sender: Sender<ProbeCommand>,
    event_receiver: Receiver<ProbeEvent>,
    step_interrupt: Arc<StepInterruptState>,
    join_handle: Option<JoinHandle<()>>,
    closed: std::cell::Cell<bool>,
    next_write_id: u64,
}

impl ProbeWorkerHandle {
    pub fn spawn(acquisition: Arc<Acquisition>, notify: Box<dyn Fn() + Send>) -> Self {
        let (command_sender, command_receiver) = std::sync::mpsc::channel();
        let (event_sender, event_receiver) = std::sync::mpsc::channel();
        let step_interrupt = Arc::new(StepInterruptState::default());
        let worker_interrupt = Arc::clone(&step_interrupt);
        let join_handle = thread::spawn(move || {
            ProbeWorker::new(
                acquisition,
                ProbeWorkerIo {
                    command_receiver,
                    event_sender,
                    notify,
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
            closed: Default::default(),
            next_write_id: 1,
        }
    }

    pub fn dispatch(&self) -> crate::automation::Dispatch {
        let tx = self.command_sender.clone();
        Box::new(move |job, work| {
            let _ = tx.send(ProbeCommand::Automate(job, Box::new(work)));
        })
    }
    pub fn start_acquisition(
        &self,
        id: TransactionId,
        pool: &VariablePool,
        reset_timer: bool,
    ) -> Result<usize, String> {
        let plan = AcqPlan::from_pool(pool)?;
        let count = plan.slot_count();
        self.send(ProbeCommand::StartAcquisition {
            id,
            plan,
            reset_timer,
        })?;
        Ok(count)
    }
    pub fn stop_acquisition(
        &self,
        id: TransactionId,
        handoff: Option<&crate::automation::Handoff>,
    ) -> Result<(), String> {
        self.send(ProbeCommand::StopAcquisition {
            id,
            observer: handoff.map(|h| h.observer()),
        })
    }

    pub fn list_probes(&self) -> Result<(), String> {
        self.send(ProbeCommand::ListProbes)
    }

    pub fn connect(&self, id: TransactionId, settings: &ProbeSettings) -> Result<(), String> {
        self.send(ProbeCommand::Connect(settings.clone(), id))
    }

    pub fn disconnect(&self, id: TransactionId) -> Result<(), String> {
        self.send(ProbeCommand::Disconnect(id))
    }

    pub fn reset(&self, id: TransactionId) -> Result<(), String> {
        self.send(ProbeCommand::Reset(id))
    }

    pub fn flash(&self, id: TransactionId, path: PathBuf) -> Result<(), String> {
        // Reject invalid formats before enqueueing work or clearing UI data.
        FirmwareImageKind::from_path(&path)?;
        self.send(ProbeCommand::Flash { id, path })
    }

    pub fn configure_sampling(&self, pool: &VariablePool) -> Result<usize, String> {
        let plan = AcqPlan::from_pool(pool)?;
        let slots = plan.slot_count();
        self.send(ProbeCommand::ConfigureSlots(plan))?;
        Ok(slots)
    }

    pub fn reset_timer(&self) -> Result<(), String> {
        self.send(ProbeCommand::ResetTimer)
    }

    pub fn write_variable(
        &mut self,
        owner: usize,
        variable: &PooledVariable,
        value: u64,
    ) -> Result<u64, String> {
        if variable.unresolved {
            return Err("Unresolved variable".into());
        }
        self.write_value(
            owner,
            variable.address,
            variable.size,
            value,
            WriteKind::Variable,
        )
    }

    pub fn write_register(
        &mut self,
        owner: usize,
        request: RegisterWriteRequest,
    ) -> Result<u64, String> {
        self.write_value(
            owner,
            request.address,
            request.width.bytes_u32(),
            request.value,
            WriteKind::Register,
        )
    }

    fn write_value(
        &mut self,
        owner: usize,
        address: u64,
        size: u32,
        value: u64,
        kind: WriteKind,
    ) -> Result<u64, String> {
        let request_id = self.next_write_id;
        self.send(ProbeCommand::WriteValue {
            owner,
            request_id,
            address,
            size,
            value,
            kind,
        })?;
        self.next_write_id = request_id.wrapping_add(1).max(1);
        Ok(request_id)
    }

    pub fn read_registers(
        &self,
        owner: usize,
        request_id: u64,
        requests: Vec<RegisterReadRequest>,
    ) -> Result<(), String> {
        self.send(ProbeCommand::ReadRegisters {
            owner,
            results: vec![],
            request_id,
            requests,
        })
    }

    pub fn set_program(
        &self,
        path: Option<PathBuf>,
        generation: u64,
        reset_debug: bool,
        retire_plan: bool,
    ) -> Result<(), String> {
        self.send(ProbeCommand::SetProgram {
            path,
            generation,
            reset_debug,
            retire_plan,
        })
    }

    pub fn debug(&self, request_id: u64, command: DebugCommand) -> Result<(), String> {
        self.send(ProbeCommand::Debug {
            request_id,
            command,
        })
    }

    fn send(&self, command: ProbeCommand) -> Result<(), String> {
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

    pub fn try_event(&self) -> Option<ProbeEvent> {
        match self.event_receiver.try_recv() {
            Ok(event) => Some(event),
            Err(std::sync::mpsc::TryRecvError::Disconnected) if !self.closed.replace(true) => {
                Some(ProbeEvent::WorkerUnavailable)
            }
            Err(_) => None,
        }
    }

    fn shutdown(&mut self) {
        if let Some(handle) = self.join_handle.take() {
            let _ = self.send(ProbeCommand::Shutdown);
            let _ = handle.join();
        }
    }
}

impl Drop for ProbeWorkerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RegisterWidth, ScalarType, VariableSpec};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn disconnected_worker_correlates_writes_and_notifies_without_a_gui() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let mut worker = ProbeWorkerHandle::spawn(
            Arc::default(),
            Box::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }),
        );
        let mut pool = VariablePool::default();
        let id = pool.add(&VariableSpec {
            name: "counter".into(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        });
        let first = worker.write_variable(1, pool.get(id).unwrap(), 42).unwrap();
        let second = worker
            .write_register(
                1,
                RegisterWriteRequest {
                    address: 0,
                    width: RegisterWidth::B4,
                    value: 17,
                },
            )
            .unwrap();
        assert_ne!(first, second);
        worker.shutdown();
        for (expected_id, expected_kind) in
            [(first, WriteKind::Variable), (second, WriteKind::Register)]
        {
            let Some(ProbeEvent::WriteFinished {
                request_id,
                kind,
                result,
            }) = worker.try_event()
            else {
                panic!("missing write completion");
            };
            assert_eq!((request_id, kind), (expected_id, expected_kind));
            assert!(result.is_err());
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(worker.reset(Default::default()).is_err());
        assert!(matches!(
            worker.try_event(),
            Some(ProbeEvent::WorkerUnavailable)
        ));
        assert!(worker.try_event().is_none());
    }

    #[test]
    fn restoring_an_empty_project_clears_debug_acknowledgements() {
        let mut worker = ProbeWorkerHandle::spawn(Arc::default(), Box::new(|| {}));
        worker.debug(42, DebugCommand::Halt).unwrap();
        worker.set_program(None, 3, true, true).unwrap();
        worker.shutdown();
        let Some(ProbeEvent::DebugUpdated { snapshot, .. }) = worker.try_event() else {
            panic!("missing debug response")
        };
        assert_eq!(snapshot.last_handled_request_id, Some(42));
        let Some(ProbeEvent::DebugUpdated { snapshot, .. }) = worker.try_event() else {
            panic!("missing new snapshot")
        };
        assert_eq!(snapshot.program_generation, 3);
        assert_eq!(snapshot.last_handled_request_id, None);
        assert!(matches!(
            worker.try_event(),
            Some(ProbeEvent::ProgramLoaded {
                generation: 3,
                result: Ok(())
            })
        ));
    }

    fn assert_send<T: Send>() {}

    #[test]
    fn probe_commands_are_send_to_the_worker_thread() {
        assert_send::<ProbeCommand>();
    }
}
