//! Single writer of application transitions. Contains no UI or probe types.
use crate::model::{ConnectionState as Phase, TransactionId};
use crate::tr;

#[derive(Default)]
pub(super) struct SessionService {
    phase: Phase,
    current: TransactionId,
}

impl SessionService {
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn ready(&self) -> bool {
        self.phase == Phase::Connected
    }

    pub fn recovery(&self) -> bool {
        self.phase == Phase::CleanupFailed
    }

    pub fn permits(&self, next: &Phase) -> bool {
        match next {
            Phase::Connecting => self.phase == Phase::Disconnected,
            Phase::StoppingAcquisition | Phase::Disconnecting => self.ready() || self.recovery(),
            Phase::Starting | Phase::Resetting | Phase::Flashing { .. } => self.ready(),
            _ => false,
        }
    }

    /// Commit the pending state only after the message is accepted. The
    /// caller cannot consume events recursively during submission.
    pub fn submit<T>(
        &mut self,
        next: Phase,
        send: impl FnOnce(TransactionId) -> Result<T, String>,
    ) -> Result<T, String> {
        if !self.permits(&next) {
            return Err(tr!("设备未就绪。", "Target is not ready.").into());
        }
        let id = TransactionId {
            epoch: self.current.epoch + u64::from(next == Phase::Connecting),
            sequence: self.current.sequence + 1,
        };
        let receipt = send(id)?;
        self.current = id;
        self.phase = next;
        Ok(receipt)
    }

    pub fn pending(&self, id: TransactionId, phase: Phase) -> bool {
        id == self.current && self.phase == phase
    }

    pub fn connected(&mut self, id: TransactionId, ok: bool) -> bool {
        if !self.pending(id, Phase::Connecting) {
            return false;
        }
        self.phase = if ok {
            Phase::Connected
        } else {
            Phase::Disconnected
        };
        true
    }

    pub fn complete(&mut self, id: TransactionId, phase: Phase) -> bool {
        if !matches!(phase, Phase::Starting | Phase::Resetting) || !self.pending(id, phase) {
            return false;
        }
        self.phase = Phase::Connected;
        true
    }

    pub fn stopped(&mut self, id: TransactionId, clean: bool) -> bool {
        if !self.pending(id, Phase::StoppingAcquisition) {
            return false;
        }
        self.phase = if clean {
            Phase::Connected
        } else {
            Phase::CleanupFailed
        };
        true
    }

    pub fn defer_plan(&mut self) -> bool {
        if let Phase::Flashing { rebuild_slots, .. } = &mut self.phase {
            *rebuild_slots = true;
            return true;
        }
        false
    }

    pub fn flashed(&mut self, id: TransactionId) -> Option<(String, bool)> {
        if id != self.current {
            return None;
        }
        self.phase.finish_flash()
    }

    pub fn disconnected(&mut self, id: TransactionId) -> bool {
        if self.current != id
            || !matches!(
                self.phase,
                Phase::Disconnecting | Phase::StoppingAcquisition
            )
        {
            return false;
        }
        self.lost(id.epoch)
    }

    pub fn worker_unavailable(&mut self) {
        self.phase = Phase::Disconnected;
    }
    pub fn lost(&mut self, epoch: u64) -> bool {
        if self.current.epoch != epoch || self.phase == Phase::Disconnected {
            return false;
        }
        self.phase = Phase::Disconnected;
        true
    }

    #[cfg(test)]
    pub fn set_for_test(&mut self, phase: Phase) {
        self.phase = phase;
    }
    #[cfg(test)]
    pub fn ticket(&self) -> TransactionId {
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_stop_cannot_unlock_another_stop_after_reconnect() {
        let mut s = SessionService::default();
        let connect = s.submit(Phase::Connecting, Ok).unwrap();
        assert!(s.connected(connect, true));
        let stale = s.submit(Phase::StoppingAcquisition, Ok).unwrap();
        assert!(s.lost(stale.epoch));
        let connect = s.submit(Phase::Connecting, Ok).unwrap();
        assert!(s.connected(connect, true));
        let live = s.submit(Phase::StoppingAcquisition, Ok).unwrap();
        assert!(!s.lost(stale.epoch));
        assert!(!s.stopped(stale, true));
        assert!(!s.ready());
        assert!(s.stopped(live, false));
        assert!(!s.permits(&Phase::Starting));
        assert!(s.permits(&Phase::Disconnecting));
        let retry = s.submit(Phase::StoppingAcquisition, Ok).unwrap();
        assert!(!s.stopped(live, true));
        assert!(s.stopped(retry, true));
        assert!(!s.stopped(retry, true));
        assert!(s.ready());
    }

    #[test]
    fn submission_failure_does_not_create_an_unfinishable_operation() {
        let mut s = SessionService::default();
        assert_eq!(
            s.submit::<()>(Phase::Connecting, |_| Err("closed".into())),
            Err("closed".into())
        );
        assert!(s.permits(&Phase::Connecting));
        assert!(s.submit(Phase::Resetting, Ok).is_err());
    }
}
