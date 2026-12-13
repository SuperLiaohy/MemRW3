//! The sole owner of control transitions. Hardware cleanup is acknowledged
//! by the worker snapshot before the application may enable GUI access.
use super::*;

#[derive(PartialEq, Eq)]
pub(super) enum Control {
    Manual,
    Preparing(String),
    Agent,
    Fault,
    Disconnected,
}

/// One queue barrier per transfer. A late completion cannot undo a newer
/// GUI takeover. Dropping an undelivered barrier leaves the target locked out.
pub struct Handoff {
    controller: std::sync::Weak<Controller>,
    ticket: String,
}

impl Handoff {
    pub(crate) fn observer(&self) -> std::sync::Weak<Controller> {
        self.controller.clone()
    }

    pub fn complete(
        mut self,
        snapshot: DebugSnapshot,
        digest: Option<String>,
    ) -> std::sync::Weak<Controller> {
        let observer = std::mem::take(&mut self.controller);
        if let Some(c) = observer.upgrade() {
            let mut s = c.state.lock().unwrap();
            if matches!(&s.control, Control::Preparing(ticket) if ticket == &self.ticket) {
                if c.acquisition.is_requested() || snapshot.is_active() {
                    s.fail_control();
                } else {
                    s.last_agent_revision = snapshot.revision;
                    s.snapshot = snapshot;
                    s.digest = digest;
                    s.transition(Control::Agent);
                    s.history.push(None, AgentEvent::ControlReady);
                }
                drop(s);
                (c.wake)();
            }
        }
        observer
    }

    pub fn disconnected(self) {
        if let Some(c) = self.controller.upgrade() {
            c.disconnected();
        }
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        if let Some(c) = self.controller.upgrade() {
            let mut s = c.state.lock().unwrap();
            if matches!(&s.control, Control::Preparing(ticket) if ticket == &self.ticket) {
                s.fail_control();
                drop(s);
                (c.wake)();
            }
        }
    }
}

pub(super) struct State {
    pub(super) history: log::History,
    control: Control,
    pub(super) token: String,
    pub(super) flash_count: u32,
    pub(super) contacted: bool,
    pub(super) active: Option<String>,
    pub(super) audit: VecDeque<String>,
    pub(super) records: HashMap<String, Record>,
    pub(super) csv_count: usize,
    // The GUI consumes ImageChanged and DebugUpdated on the same FIFO. Releasing
    // control must not enable sampling against addresses from the previous image.
    pub(super) last_agent_revision: u64,
    pub(super) snapshot: DebugSnapshot,
    pub(super) digest: Option<String>,
}
impl State {
    pub(super) fn new(snapshot: DebugSnapshot) -> Self {
        Self {
            history: log::History::new(),
            control: Control::Manual,
            token: nonce(),
            flash_count: 0,
            contacted: false,
            active: None,
            audit: VecDeque::new(),
            records: HashMap::new(),
            csv_count: 0,
            last_agent_revision: 0,
            snapshot,
            digest: None,
        }
    }

    pub(super) fn control(&self) -> &Control {
        &self.control
    }

    fn transition(&mut self, next: Control) {
        self.control = next;
        self.token = nonce();
    }

    pub(super) fn fail_control(&mut self) {
        if !matches!(self.control, Control::Disconnected | Control::Fault) {
            self.transition(Control::Fault);
            self.history.push(None, AgentEvent::ControlFailed);
        }
    }

    // Revocation denies new work immediately. A cancelled job can still publish
    // its last stop before the worker has a safe opportunity to detach.
    pub(super) fn return_pending(&self) -> bool {
        matches!(self.control, Control::Manual | Control::Fault)
            && self.snapshot.mode == DebugMode::Agent
    }
}

impl Controller {
    pub fn return_pending(&self) -> bool {
        self.state.lock().unwrap().return_pending()
    }

    pub fn blocks_gui(&self, applied_revision: u64) -> bool {
        let s = self.state.lock().unwrap();
        s.active.is_some()
            || matches!(s.control, Control::Preparing(_) | Control::Agent)
            || s.return_pending()
            || applied_revision < s.last_agent_revision
    }

    /// Reserve the GUI before stopping its acquisition. Only the probe worker
    /// can complete this transfer, after preceding commands have drained.
    pub fn prepare_control(self: &Arc<Self>) -> Result<Handoff> {
        let mut s = self.state.lock().unwrap();
        if s.control != Control::Manual || s.active.is_some() || s.return_pending() {
            return Err("cannot_resume");
        }
        let ticket = nonce();
        s.transition(Control::Preparing(ticket.clone()));
        Ok(Handoff {
            controller: Arc::downgrade(self),
            ticket,
        })
    }
    pub fn invalidate_image(&self) {
        let mut s = self.state.lock().unwrap();
        s.digest = None;
        s.token = nonce();
    }
    fn return_control(&self, s: &mut State) {
        self.cancel.store(true, Ordering::Release);
        s.transition(Control::Manual);
    }

    pub fn revoke(&self) {
        let mut s = self.state.lock().unwrap();
        if !matches!(s.control, Control::Preparing(_) | Control::Agent) {
            return;
        }
        s.history.push(None, AgentEvent::TakeOver);
        self.return_control(&mut s);
        drop(s);
        (self.wake)();
    }
    pub fn disconnected(&self) {
        let mut s = self.state.lock().unwrap();
        if s.control == Control::Disconnected {
            return;
        }
        self.cancel.store(true, Ordering::Release);
        s.transition(Control::Disconnected);
        s.last_agent_revision = 0;
        s.history.push(None, AgentEvent::Disconnected);
        s.snapshot = Default::default();
        s.digest = None;
        drop(s);
        self.changed.notify_all();
        (self.wake)();
    }
    pub(super) fn release(&self, args: &Value) -> Result<Value> {
        let mut s = self.state.lock().unwrap();
        if args.as_object().unwrap().len() != 2 || args["state_token"] != s.token {
            return Err("stale_state");
        }
        if s.active.is_some() {
            return Err("busy");
        }
        if s.control != Control::Agent {
            return Err("not_authorized");
        }
        self.return_control(&mut s);
        (self.wake)();
        // The HTTP thread can wait for the probe. The GUI never waits here.
        let (s, _) = self
            .changed
            .wait_timeout_while(s, Duration::from_secs(2), |s| s.return_pending())
            .unwrap();
        if s.return_pending() {
            return Err("cleanup_pending");
        }
        match s.control {
            Control::Disconnected => return Err("disconnected"),
            Control::Fault => return Err("breakpoint_cleanup_failed"),
            _ => {}
        }
        Ok(json!({"released":true}))
    }
}
