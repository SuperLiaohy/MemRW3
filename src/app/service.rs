//! Single writer of application transitions. Contains no UI or probe types.
use crate::model::{ConnectionState as Phase, TransactionId};
use crate::tr;

#[derive(Default)]
pub(super) struct SessionService {
    phase: Phase,
    current: TransactionId,
    local_stopped: bool,
    pending_cleanup: bool,
    cleanup_error: bool,
    stop_receipt: Option<Result<Option<String>, String>>,
}

impl SessionService {
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn ready(&self) -> bool {
        self.phase == Phase::Connected
    }

    pub fn gui_available(&self, controller_busy: bool) -> bool {
        !controller_busy && !self.phase.is_busy()
    }

    pub fn claim_cleanup(&mut self) -> bool {
        !std::mem::replace(&mut self.local_stopped, true)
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
        self.stop_receipt = None;
        self.cleanup_error = false;
        if matches!(
            next,
            Phase::Connecting | Phase::Starting | Phase::StoppingAcquisition
        ) {
            self.local_stopped = false;
        }
        self.current = id;
        self.phase = next;
        Ok(receipt)
    }

    fn pending(&self, id: TransactionId, phase: Phase) -> bool {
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

    pub fn cleanup(&mut self, pending: bool, failed: bool) {
        self.pending_cleanup = pending;
        if self.phase == Phase::StoppingAcquisition {
            self.cleanup_error |= failed;
        }
    }
    pub fn cleanup_pending(&self) -> bool {
        self.pending_cleanup
    }

    pub fn acknowledge_stop(
        &mut self,
        id: TransactionId,
        revision: u64,
        applied: u64,
        debug_active: bool,
        result: Result<Option<String>, String>,
    ) {
        if !self.pending(id, Phase::StoppingAcquisition) || self.stop_receipt.is_some() {
            return;
        }
        self.stop_receipt = Some(result.and_then(|digest| {
            if revision != applied || debug_active {
                Err(tr!(
                    "停止回执与调试状态不一致",
                    "Stop acknowledgement does not match debugger state"
                )
                .into())
            } else {
                Ok(digest)
            }
        }));
    }

    /// Only a matching hardware receipt commits the transition. A resource
    /// failure cancels the transfer while leaving clean hardware usable.
    pub fn finish_stop(&mut self) -> Option<Result<Option<String>, String>> {
        if self.phase != Phase::StoppingAcquisition || self.pending_cleanup {
            return None;
        }
        let result = self.stop_receipt.take()?;
        self.stopped(self.current, result.is_ok());
        Some(result.and_then(|digest| {
            if self.cleanup_error {
                Err(tr!(
                    "资源收尾失败，未移交控制权。",
                    "Resource cleanup failed. Control was not transferred."
                )
                .into())
            } else {
                Ok(digest)
            }
        }))
    }

    fn stopped(&mut self, id: TransactionId, clean: bool) -> bool {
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
        let Phase::Flashing {
            file_name,
            rebuild_slots,
        } = &mut self.phase
        else {
            return None;
        };
        let receipt = (std::mem::take(file_name), *rebuild_slots);
        self.phase = Phase::Connected;
        Some(receipt)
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

    pub fn return_cleanup_failed(&mut self, epoch: u64) {
        if self.current.epoch == epoch && self.ready() {
            self.phase = Phase::CleanupFailed;
        }
    }

    pub fn worker_unavailable(&mut self) {
        self.stop_receipt = None;
        self.phase = Phase::Disconnected;
    }
    pub fn lost(&mut self, epoch: u64) -> bool {
        if self.current.epoch != epoch || self.phase == Phase::Disconnected {
            return false;
        }
        self.stop_receipt = None;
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
    fn flash_completion_requires_the_current_connection_and_operation() {
        let mut s = SessionService::default();
        let begin = |s: &mut SessionService| {
            let id = s.submit(Phase::Connecting, Ok).unwrap();
            assert!(s.connected(id, true));
            s.submit(
                Phase::Flashing {
                    file_name: "app.axf".into(),
                    rebuild_slots: false,
                },
                Ok,
            )
            .unwrap()
        };
        let stale = begin(&mut s);
        assert!(s.lost(stale.epoch));
        assert_eq!(s.flashed(stale), None);
        assert!(!s.phase().is_connected());
        let id = begin(&mut s);
        assert!(s.defer_plan());
        assert_eq!(s.flashed(stale), None);
        assert!(s.phase().is_busy());
        assert_eq!(s.flashed(id), Some(("app.axf".into(), true)));
        assert!(s.ready());
        assert_eq!(s.flashed(id), None);
    }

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
    fn stop_needs_both_receipts_and_disk_failure_does_not_poison_the_probe() {
        for failed in [true, false] {
            let mut s = SessionService::default();
            s.set_for_test(Phase::Connected);
            let id = s.submit(Phase::StoppingAcquisition, Ok).unwrap();
            s.cleanup(true, false);
            s.acknowledge_stop(id, 7, 7, false, Ok(Some("image".into())));
            assert!(s.finish_stop().is_none());
            assert!(!s.ready());
            s.acknowledge_stop(id, 8, 7, false, Err("duplicate".into()));
            s.cleanup(false, failed);
            let outcome = s.finish_stop().unwrap();
            assert_eq!(outcome.is_err(), failed);
            assert!(s.ready());
            assert!(s.finish_stop().is_none());
        }
    }

    #[test]
    fn loss_while_waiting_for_cleanup_retires_the_hardware_receipt() {
        let mut s = SessionService::default();
        s.set_for_test(Phase::Connected);
        let id = s.submit(Phase::StoppingAcquisition, Ok).unwrap();
        s.cleanup(true, false);
        s.acknowledge_stop(id, 7, 7, false, Ok(None));
        assert!(s.lost(id.epoch));
        s.cleanup(false, false);
        assert!(s.finish_stop().is_none());
        assert_eq!(s.phase(), &Phase::Disconnected);
    }

    #[test]
    fn a_failed_return_blocks_new_work_on_its_connection_only() {
        let mut s = SessionService::default();
        let id = s.submit(Phase::Connecting, Ok).unwrap();
        assert!(s.connected(id, true));
        s.return_cleanup_failed(id.epoch - 1);
        assert!(s.ready());
        s.return_cleanup_failed(id.epoch);
        assert!(s.recovery());
        assert!(!s.gui_available(false));
        assert!(!s.permits(&Phase::Starting));
        assert!(s.permits(&Phase::StoppingAcquisition));
        assert!(s.permits(&Phase::Disconnecting));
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
