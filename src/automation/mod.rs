//! Shared-session coordinator. One active operation per connected target. Hardware work
//! is transferred by ownership to the GUI's worker, never polled from egui.
pub mod artifact;
pub mod capture;
mod files;
mod inspect;
mod log;
#[cfg(test)]
mod tests;
use crate::model::{
    Acquisition, AgentEvent, AgentState, AgentStatus, DebugMode, DebugSnapshot, TargetMemory,
    TargetState,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
pub type Result<T> = std::result::Result<T, &'static str>;

pub fn nonce() -> String {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).expect("OS random source");
    key.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Target {
    pub chip: String,
    pub memory: TargetMemory,
}

pub enum Work {
    Check(Box<artifact::Image>),
    Capture(capture::Request),
}
type Prepare = Box<dyn FnOnce(&Target) -> Result<Work> + Send>;
pub type Dispatch = Box<dyn Fn(Job, Work) + Send + Sync>;
const RECORD_LIMIT: usize = 512;
struct Record {
    tool: &'static str,
    args: Value,
    result: Value,
    started: u64,
}
#[derive(PartialEq, Eq)]
enum Control {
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
                    s.control = Control::Fault;
                    s.history.push(None, AgentEvent::ControlFailed);
                } else {
                    s.last_agent_revision = snapshot.revision;
                    s.snapshot = snapshot;
                    s.digest = digest;
                    s.control = Control::Agent;
                    s.token = nonce();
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
                s.control = Control::Fault;
                s.history.push(None, AgentEvent::ControlFailed);
                drop(s);
                (c.wake)();
            }
        }
    }
}

struct State {
    history: log::History,
    control: Control,
    token: String,
    flash_count: u32,
    contacted: bool,
    active: Option<String>,
    audit: VecDeque<String>,
    records: HashMap<String, Record>,
    csv_count: usize,
    // The GUI consumes ImageChanged and DebugUpdated on the same FIFO. Releasing
    // control must not enable sampling against addresses from the previous image.
    last_agent_revision: u64,
    snapshot: DebugSnapshot,
    digest: Option<String>,
}
impl State {
    // Revocation denies new work immediately. A cancelled job can still publish
    // its last stop before the worker has a safe opportunity to detach.
    fn return_pending(&self) -> bool {
        matches!(self.control, Control::Manual | Control::Fault)
            && self.snapshot.mode == DebugMode::Agent
    }
}

pub struct Controller {
    id: String,
    pub target: Target,
    acquisition: Arc<Acquisition>,
    state: Mutex<State>,
    changed: Condvar,
    cancel: AtomicBool,
    dispatch: Dispatch,
    wake: Box<dyn Fn() + Send + Sync>,
}
pub struct Job {
    pub owner: Arc<Controller>,
    id: String,
    done: bool,
}
impl Job {
    pub fn check(&self) -> Result<()> {
        if self.owner.cancel.load(Ordering::Acquire) {
            Err("cancelled")
        } else if self.owner.acquisition.is_requested() {
            Err("acquisition_active")
        } else {
            Ok(())
        }
    }
    pub fn phase(&self, phase: &'static str) {
        let mut s = self.owner.state.lock().unwrap();
        s.records.get_mut(&self.id).unwrap().result["phase"] = json!(phase);
        s.history.push(Some(&self.id), AgentEvent::Phase(phase));
        (self.owner.wake)();
    }
    pub fn begin_flash(&self) -> Result<()> {
        let mut s = self.owner.state.lock().unwrap();
        self.check()?;
        s.flash_count += 1;
        s.digest = None;
        s.snapshot = Default::default();
        let v = &mut s.records.get_mut(&self.id).unwrap().result;
        v["phase"] = json!("program");
        v["flash"] = json!("in_progress");
        s.history.push(Some(&self.id), AgentEvent::Phase("program"));
        (self.owner.wake)();
        Ok(())
    }
    pub fn verified(&self, digest: &str, generation: u64) {
        let mut s = self.owner.state.lock().unwrap();
        s.digest = Some(digest.into());
        let v = &mut s.records.get_mut(&self.id).unwrap().result;
        v["flash"] = json!("verified");
        v["generation"] = json!(generation.to_string());
        v["artifact_sha256"] = json!(digest);
        s.history
            .push(Some(&self.id), AgentEvent::Phase("verified"));
        (self.owner.wake)();
    }
    pub fn identity(&self) -> Result<(String, u64)> {
        let s = self.owner.state.lock().unwrap();
        Ok((
            s.digest.clone().ok_or("unverified_image")?,
            s.snapshot.program_generation,
        ))
    }
    pub fn stop_ref(&self) -> Option<String> {
        let s = self.owner.state.lock().unwrap();
        self.owner.stop_ref(&s)
    }
    pub fn finish(mut self, outcome: Result<Value>) {
        self.complete(outcome)
    }
    fn complete(&mut self, outcome: Result<Value>) {
        let mut s = self.owner.state.lock().unwrap();
        let v = &mut s.records.get_mut(&self.id).unwrap().result;
        match outcome {
            Ok(extra) => {
                for (k, x) in extra.as_object().unwrap() {
                    v[k] = x.clone()
                }
            }
            Err(code) => {
                v["status"] = json!(if code == "cancelled" {
                    "cancelled"
                } else {
                    "error"
                });
                v["error_code"] = json!(code);
            }
        }
        let fault = if v["flash"] == "in_progress" {
            v["flash"] = json!("unknown");
            true
        } else {
            v["flash"] == "verified" && v["status"] == "error"
                || matches!(
                    v["error_code"].as_str(),
                    Some("breakpoint_cleanup_failed" | "worker_stopped")
                )
        };
        if fault && s.control != Control::Disconnected {
            s.control = Control::Fault;
        }
        if s.records[&self.id].result["csv"].is_object() {
            s.csv_count += 1;
        }
        let event = log::finished(&s.records[&self.id].result);
        s.history.push(Some(&self.id), event);
        self.done = true;
        s.active = None;
        s.token = nonce();
        drop(s);
        self.owner.changed.notify_all();
        (self.owner.wake)();
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if !self.done {
            self.complete(Err("worker_stopped"))
        }
    }
}

impl Controller {
    pub fn new(
        target: Target,
        acquisition: Arc<Acquisition>,
        snapshot: DebugSnapshot,
        dispatch: Dispatch,
        wake: Box<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        let state = State {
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
        };
        Arc::new(Self {
            id: nonce(),
            target,
            acquisition,
            state: Mutex::new(state),
            changed: Condvar::new(),
            cancel: AtomicBool::new(false),
            dispatch,
            wake,
        })
    }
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
        s.control = Control::Preparing(ticket.clone());
        s.token = nonce();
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
    pub fn revoke(&self) {
        let mut s = self.state.lock().unwrap();
        if matches!(s.control, Control::Preparing(_) | Control::Agent) {
            s.history.push(None, AgentEvent::TakeOver);
            s.control = Control::Manual;
            s.token = nonce();
        }
        self.cancel.store(true, Ordering::Release);
        drop(s);
        (self.wake)();
    }
    pub fn disconnected(&self) {
        let mut s = self.state.lock().unwrap();
        if s.control == Control::Disconnected {
            return;
        }
        self.cancel.store(true, Ordering::Release);
        s.control = Control::Disconnected;
        s.last_agent_revision = 0;
        s.history.push(None, AgentEvent::Disconnected);
        s.token = nonce();
        s.snapshot = Default::default();
        s.digest = None;
        drop(s);
        self.changed.notify_all();
        (self.wake)();
    }
    pub fn observe(&self, snapshot: DebugSnapshot) {
        let mut s = self.state.lock().unwrap();
        if s.control == Control::Disconnected || snapshot.revision < s.snapshot.revision {
            return;
        }
        let returning = s.return_pending();
        if returning || s.active.is_some() || s.control == Control::Agent {
            s.last_agent_revision = snapshot.revision;
        }
        if snapshot.program_generation != s.snapshot.program_generation {
            if s.active.is_none() {
                s.digest = None
            }
            s.token = nonce();
        } else if snapshot.stop_id != s.snapshot.stop_id
            || snapshot.target_state != s.snapshot.target_state
            || snapshot.mode != s.snapshot.mode
            || snapshot.selected_frame != s.snapshot.selected_frame
        {
            s.token = nonce()
        }
        s.snapshot = snapshot;
        if returning && !s.return_pending() {
            if s.snapshot.last_error.is_some() {
                s.control = Control::Fault;
                s.history.push(None, AgentEvent::ControlFailed);
            }
            self.changed.notify_all();
        }
    }
    fn stop_ref(&self, s: &State) -> Option<String> {
        let snap = &s.snapshot;
        (!matches!(s.control, Control::Disconnected | Control::Preparing(_))
            && !s.return_pending()
            && snap.target_state.is_halted()
            && snap.pc.is_some())
        .then(|| {
            format!(
                "{}-{}-{}-{}",
                &self.id[..16],
                snap.program_generation,
                snap.stop_id,
                snap.selected_frame
            )
        })
    }
    pub fn status(&self) -> AgentStatus {
        let s = self.state.lock().unwrap();
        let state = match (&s.control, s.active.is_some()) {
            (Control::Agent, true) => AgentState::Working,
            (_, true) => AgentState::Returning,
            _ if s.return_pending() => AgentState::Returning,
            (Control::Preparing(_), false) => AgentState::Preparing,
            (Control::Disconnected, false) => AgentState::Disconnected,
            (Control::Fault, false) => AgentState::Fault,
            (Control::Manual, false) => AgentState::Manual,
            (Control::Agent, false) => AgentState::Ready,
        };
        AgentStatus {
            state,
            log: s.history.snapshot(),
            contacted: s.contacted,
            flash_count: s.flash_count,
            csv_count: s.csv_count,
            phase: s
                .active
                .as_ref()
                .and_then(|id| s.records[id].result["phase"].as_str())
                .map(str::to_owned),
        }
    }
    pub fn describe(&self) -> Value {
        let s = self.state.lock().unwrap();
        let active = s.active.as_ref().map(|id| &s.records[id].result);
        let control = s.control == Control::Agent;
        let (requested, running) = self.acquisition.requested_and_running();
        let target = match s.snapshot.target_state {
            TargetState::Halted { .. } => "halted",
            TargetState::Running => "running",
            TargetState::Sleeping => "sleeping",
            TargetState::LockedUp => "locked_up",
            _ => "unknown",
        };
        let audit: Vec<_> = s
            .audit
            .iter()
            .rev()
            .take(16)
            .rev()
            .map(|id| {
                let record = &s.records[id];
                let r = &record.result;
                json!({
                    "operation_id":id,"started_unix":record.started,"client":"local",
                    "phase":r["phase"],"status":r["status"],"artifact_sha256":r["artifact_sha256"]
                })
            })
            .collect();
        json!({
            "session_id":self.id,"state_token":s.token,"connected":s.control != Control::Disconnected,
            "target":self.target.chip,"core":0,"target_state":target,
            "acquisition_requested":requested,
            "acquisition_running":running,"debug_active":s.snapshot.is_active(),
            "generation":s.snapshot.program_generation.to_string(),
            "artifact_sha256":s.digest,"stop_ref":self.stop_ref(&s),
            "control":control,"flash_count":s.flash_count,"csv_count":s.csv_count,"audit":audit,
            "operation":active,"takeover_pending":!control && (s.active.is_some() || s.return_pending()),
            "preparing":matches!(s.control,Control::Preparing(_)),
            "requires_restart":matches!(s.control,Control::Disconnected | Control::Fault)
        })
    }
    fn call_inner(self: &Arc<Self>, name: &'static str, args: Value) -> Result<Value> {
        if !args.is_object() {
            return Err("invalid_argument");
        }
        if name == "memrw_session" {
            keys(&args, &[])?;
            return Ok(self.describe());
        }
        if name == "memrw_csv_read" {
            return self.read_csv(&args);
        }
        if args["session_id"] != self.id {
            return Err("stale_session");
        }
        if name == "memrw_inspect" {
            let s = self.state.lock().unwrap();
            if s.active.is_some() || self.stop_ref(&s).is_none_or(|r| args["stop_ref"] != r) {
                return Err("stale_stop");
            }
            return inspect::page(&s.snapshot, &args);
        }
        if name == "memrw_release" {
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
            s.control = Control::Manual;
            s.token = nonce();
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
            return Ok(json!({"released":true}));
        }
        let id = args["operation_id"]
            .as_str()
            .ok_or("invalid_argument")?
            .to_owned();
        if id.is_empty()
            || id.len() > 96
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("invalid_operation_id");
        }
        match name {
            "memrw_run_check" | "memrw_csv_start" => {
                let outcome = self.submit(&id, name, args);
                Ok(match outcome {
                    Ok(()) => json!({"accepted":true,"operation_id":id}),
                    Err(e) => json!({"accepted":false,"operation_id":id,"error_code":e}),
                })
            }
            "memrw_result" => {
                keys(&args, &["session_id", "operation_id", "wait_ms"])?;
                let ms = uint(&args, "wait_ms", 0, 5000)?;
                let s = self.state.lock().unwrap();
                let (s, _) = self
                    .changed
                    .wait_timeout_while(s, Duration::from_millis(ms), |s| {
                        s.active.as_ref() == Some(&id)
                    })
                    .unwrap();
                Ok(s.records.get(&id).map(|r|r.result.clone()).unwrap_or_else(||json!({"operation_id":id,"status":"error","phase":"lookup","flash":"unknown","error_code":"unknown_operation"})))
            }
            "memrw_cancel" => {
                keys(&args, &["session_id", "operation_id"])?;
                let s = self.state.lock().unwrap();
                let v = &s.records.get(&id).ok_or("unknown_operation")?.result;
                let status = if s.active.as_ref() != Some(&id) {
                    "already_finished"
                } else {
                    self.cancel.store(true, Ordering::Release);
                    if v["flash"] == "in_progress" {
                        "deferred"
                    } else {
                        "requested"
                    }
                };
                Ok(json!({"operation_id":id,"status":status}))
            }
            _ => Err("invalid_argument"),
        }
    }
    fn submit(self: &Arc<Self>, id: &str, name: &'static str, args: Value) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        let check = name == "memrw_run_check";
        if let Some(prev) = s.records.get(id) {
            if prev.tool != name || prev.args != args {
                return Err("operation_id_conflict");
            }
            s.history.push(
                Some(id),
                AgentEvent::Tool {
                    name,
                    outcome: "duplicate".into(),
                    failed: false,
                },
            );
            return Ok(());
        }
        match s.control {
            Control::Agent => {}
            Control::Disconnected => return Err("disconnected"),
            Control::Preparing(_) => return Err("preparing"),
            _ => return Err("not_authorized"),
        }
        if s.active.is_some() {
            return Err("busy");
        }
        if self.acquisition.is_requested() {
            return Err("acquisition_active");
        }
        if args["state_token"] != s.token {
            return Err("stale_state");
        }
        let mut result =
            json!({"operation_id":id,"status":"pending","phase":"preflight","flash":"not_started"});
        let prepare: Prepare = if check {
            let req: artifact::Check =
                serde_json::from_value(args.clone()).map_err(|_| "invalid_argument")?;
            if req.operation_id != id || req.state_token != s.token || req.session_id != self.id {
                return Err("stale_state");
            }
            req.validate()?;
            result["artifact_sha256"] = json!(req.artifact.sha256);
            Box::new(move |target| {
                artifact::load(req, target).map(|image| Work::Check(Box::new(image)))
            })
        } else {
            if s.digest.is_none() {
                return Err("unverified_image");
            }
            if args.get("stop_ref").is_some_and(Value::is_null) {
                return Err("invalid_argument");
            }
            let req: capture::Request =
                serde_json::from_value(args.clone()).map_err(|_| "invalid_argument")?;
            if req.operation_id != id || req.state_token != s.token || req.session_id != self.id {
                return Err("stale_state");
            }
            req.validate(self.stop_ref(&s))?;
            result["generation"] = json!(s.snapshot.program_generation.to_string());
            result["artifact_sha256"] = json!(s.digest);
            Box::new(move |_| Ok(Work::Capture(req)))
        };
        self.cancel.store(false, Ordering::Release);
        s.active = Some(id.to_owned());
        s.token = nonce();
        // Only evict terminal jobs. Expired requests still carry a stale token,
        // so replaying the original request cannot flash the board again.
        if s.audit.len() == RECORD_LIMIT {
            let old = s.audit.pop_front().unwrap();
            s.records.remove(&old);
        }
        s.audit.push_back(id.to_owned());
        let file = if check {
            &args["artifact"]["path"]
        } else {
            &args["output_path"]
        };
        s.history.push(
            Some(id),
            AgentEvent::Queued {
                recording: !check,
                file: crate::model::short_path(file.as_str().unwrap_or_default()).to_owned(),
            },
        );
        s.records.insert(
            id.to_owned(),
            Record {
                tool: name,
                args,
                result,
                started: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            },
        );
        drop(s);
        let job = Job {
            owner: self.clone(),
            id: id.to_owned(),
            done: false,
        };
        (self.wake)();
        std::thread::Builder::new()
            .name("mcp-preflight".into())
            .spawn(move || {
                let owner = job.owner.clone();
                match job
                    .check()
                    .and_then(|_| prepare(&owner.target))
                    .and_then(|w| job.check().map(|_| w))
                {
                    Err(e) => job.finish(Err(e)),
                    Ok(work) => (owner.dispatch)(job, work),
                }
            })
            .map_err(|_| "busy")?;
        Ok(())
    }
}
fn keys(v: &Value, allowed: &[&str]) -> Result<()> {
    if v.as_object()
        .is_none_or(|o| o.keys().any(|k| !allowed.contains(&k.as_str())))
    {
        Err("invalid_argument")
    } else {
        Ok(())
    }
}
fn uint(v: &Value, key: &str, default: u64, max: u64) -> Result<u64> {
    v.get(key)
        .map_or(Some(default), Value::as_u64)
        .filter(|n| *n <= max)
        .ok_or("invalid_argument")
}
