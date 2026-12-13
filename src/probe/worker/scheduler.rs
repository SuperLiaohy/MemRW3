//! Only the worker selects work. Commands after a fence stay in the channel.
//! Waking records readiness and never bypasses the normal selection path.
use super::{
    DebugCommand, Duration, ProbeCommand as Command, Receiver, RecvTimeoutError, TryRecvError,
};
use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound::{Excluded, Unbounded};

pub(super) struct Scheduler {
    rx: Receiver<Command>,
    debug: VecDeque<Command>,
    pool: BTreeMap<usize, VecDeque<Command>>,
    fence: Option<Command>,
    last: usize,
}

pub(super) enum Selection {
    Run(Command),
    Cancel(Command),
}

impl Scheduler {
    pub fn new(rx: Receiver<Command>) -> Self {
        Self {
            rx,
            debug: Default::default(),
            pool: Default::default(),
            fence: None,
            last: usize::MAX,
        }
    }
    fn enqueue(&mut self, c: Command) {
        let owner = match c {
            Command::Debug { .. } => return self.debug.push_back(c),
            Command::WriteValue { owner, .. } | Command::ReadRegisters { owner, .. } => owner,
            Command::ConfigureSlots(_) | Command::ListProbes => 0,
            Command::StartAcquisition { .. }
            | Command::StopAcquisition { .. }
            | Command::Automate(..)
            | Command::Connect(..)
            | Command::Disconnect(_)
            | Command::Reset(_)
            | Command::ResetTimer
            | Command::Flash { .. }
            | Command::SetProgram { .. }
            | Command::Shutdown => {
                self.fence = Some(c);
                return;
            }
        };
        self.pool.entry(owner).or_default().push_back(c);
    }
    pub fn resume_read(&mut self, owner: usize, c: Command) {
        self.pool.entry(owner).or_default().push_front(c);
    }
    fn pop_pool(&mut self) -> Option<Command> {
        let (&owner, _) = self
            .pool
            .range((Excluded(self.last), Unbounded))
            .next()
            .or_else(|| self.pool.first_key_value())?;
        self.last = owner;
        let lane = self.pool.get_mut(&owner)?;
        let next = lane.pop_front();
        if lane.is_empty() {
            self.pool.remove(&owner);
        }
        next
    }
    fn empty(&self) -> bool {
        self.fence.is_none() && self.debug.is_empty() && self.pool.is_empty()
    }
    pub fn wait(&mut self, timeout: Duration) -> Result<(), RecvTimeoutError> {
        if self.empty() {
            let c = self.rx.recv_timeout(timeout)?;
            self.enqueue(c);
        }
        Ok(())
    }
    pub fn next(&mut self, allow_pool: bool) -> Result<Selection, TryRecvError> {
        while self.fence.is_none() {
            match self.rx.try_recv() {
                Ok(c) => self.enqueue(c),
                Err(TryRecvError::Disconnected) if self.empty() => {
                    return Err(TryRecvError::Disconnected);
                }
                Err(_) => break,
            }
        }
        let closing = matches!(
            self.fence,
            Some(Command::StopAcquisition { .. } | Command::Disconnect(_) | Command::Shutdown)
        );
        if let Some(c) = self.debug.pop_front() {
            let superseded = matches!(
                (&c, self.debug.front()),
                (
                    Command::Debug {
                        command: DebugCommand::Refresh,
                        ..
                    },
                    Some(Command::Debug {
                        command: DebugCommand::Refresh,
                        ..
                    })
                )
            );
            return Ok(if closing || superseded {
                Selection::Cancel(c)
            } else {
                Selection::Run(c)
            });
        }
        if closing && let Some(c) = self.pop_pool() {
            return Ok(Selection::Cancel(c));
        }
        if self.pool.is_empty()
            && let Some(c) = self.fence.take()
        {
            self.last = usize::MAX;
            return Ok(Selection::Run(c));
        }
        if allow_pool && let Some(c) = self.pop_pool() {
            return Ok(Selection::Run(c));
        }
        Err(TryRecvError::Empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::worker::WriteKind;
    use std::sync::mpsc::channel;

    fn write(owner: usize, request_id: u64) -> Command {
        Command::WriteValue {
            owner,
            request_id,
            address: 0,
            size: 4,
            value: 10,
            kind: WriteKind::Variable,
        }
    }
    fn halt() -> Command {
        Command::Debug {
            request_id: 7,
            command: DebugCommand::Halt,
        }
    }
    fn ran(q: &mut Scheduler) -> Command {
        let Selection::Run(c) = q.next(true).unwrap() else {
            panic!("unexpected cancellation")
        };
        c
    }

    #[test]
    fn priority_sees_beyond_64_even_when_a_pool_request_woke_the_worker() {
        for wake in [false, true] {
            let (tx, rx) = channel();
            let mut q = Scheduler::new(rx);
            for i in 0..65 {
                tx.send(write(1, i)).unwrap();
            }
            if wake {
                q.wait(Duration::ZERO).unwrap();
            }
            tx.send(halt()).unwrap();
            assert!(matches!(ran(&mut q), Command::Debug { .. }));
            for i in 0..65 {
                assert!(matches!(ran(&mut q),Command::WriteValue{request_id,..} if request_id==i));
            }
        }
    }
    #[test]
    fn each_lane_keeps_fifo_and_rechecks_debug_before_sampling() {
        let (tx, rx) = channel();
        let mut q = Scheduler::new(rx);
        tx.send(write(1, 1)).unwrap();
        tx.send(write(1, 2)).unwrap();
        tx.send(write(2, 3)).unwrap();
        assert!(matches!(
            ran(&mut q),
            Command::WriteValue { request_id: 1, .. }
        ));
        tx.send(halt()).unwrap();
        assert!(matches!(
            q.next(false),
            Ok(Selection::Run(Command::Debug { .. }))
        ));
        assert!(matches!(q.next(false), Err(TryRecvError::Empty)));
        assert!(matches!(
            ran(&mut q),
            Command::WriteValue { request_id: 3, .. }
        ));
        assert!(matches!(
            ran(&mut q),
            Command::WriteValue { request_id: 2, .. }
        ));
    }
    #[test]
    fn no_debug_overtakes_an_image_change_or_a_write_in_the_old_image() {
        let (tx, rx) = channel();
        let mut q = Scheduler::new(rx);
        tx.send(write(1, 1)).unwrap();
        tx.send(Command::SetProgram {
            path: None,
            generation: 5,
            reset_debug: true,
            retire_plan: true,
        })
        .unwrap();
        tx.send(halt()).unwrap();
        assert!(matches!(ran(&mut q), Command::WriteValue { .. }));
        assert!(matches!(ran(&mut q), Command::SetProgram { .. }));
        assert!(matches!(ran(&mut q), Command::Debug { .. }));
    }
    #[test]
    fn stop_cancels_pending_work_only_in_the_current_segment() {
        let (tx, rx) = channel();
        let mut q = Scheduler::new(rx);
        tx.send(write(1, 1)).unwrap();
        tx.send(halt()).unwrap();
        tx.send(Command::StopAcquisition {
            id: Default::default(),
            observer: None,
        })
        .unwrap();
        tx.send(write(1, 2)).unwrap();
        assert!(matches!(
            q.next(false),
            Ok(Selection::Cancel(Command::Debug { .. }))
        ));
        assert!(matches!(
            q.next(false),
            Ok(Selection::Cancel(Command::WriteValue { request_id: 1, .. }))
        ));
        assert!(matches!(ran(&mut q), Command::StopAcquisition { .. }));
        assert!(matches!(
            ran(&mut q),
            Command::WriteValue { request_id: 2, .. }
        ));
    }
    #[test]
    fn consecutive_refreshes_collapse_without_losing_request_ids() {
        let (tx, rx) = channel();
        let mut q = Scheduler::new(rx);
        tx.send(write(1, 1)).unwrap();
        for request_id in 1..=3 {
            tx.send(Command::Debug {
                request_id,
                command: DebugCommand::Refresh,
            })
            .unwrap();
        }
        for i in 1..=2 {
            assert!(
                matches!(q.next(true),Ok(Selection::Cancel(Command::Debug{request_id,..})) if request_id==i)
            );
        }
        assert!(matches!(ran(&mut q), Command::Debug { request_id: 3, .. }));
        assert!(matches!(ran(&mut q), Command::WriteValue { .. }));
    }
}
