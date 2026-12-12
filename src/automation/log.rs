//! The GUI only receives allowlisted events. Never log request bodies, credentials,
//! complete filesystem paths, register dumps or CSV contents.
use super::{AgentEvent, Arc, Controller, Result, Value};
use crate::model::{AgentEntry, AgentLog};
use std::time::Instant;

const MAX_ENTRIES: usize = 1024;
pub(super) struct History {
    started: Instant,
    sequence: u64,
    entries: AgentLog,
}

impl History {
    pub(super) fn new() -> Self {
        let mut log = Self {
            started: Instant::now(),
            sequence: 0,
            entries: Default::default(),
        };
        log.push(None, AgentEvent::Started);
        log
    }

    pub(super) fn snapshot(&self) -> AgentLog {
        self.entries.clone()
    }

    pub(super) fn push(&mut self, id: Option<&str>, event: AgentEvent) {
        self.sequence += 1;
        let log = Arc::make_mut(&mut self.entries);
        if log.len() >= MAX_ENTRIES {
            log.pop_front();
        }
        log.push_back(Arc::new(AgentEntry {
            sequence: self.sequence,
            elapsed: self.started.elapsed(),
            operation: id.map(str::to_owned),
            event,
        }));
    }
}

pub(super) fn finished(result: &Value) -> AgentEvent {
    let obs = &result["observation"];
    AgentEvent::Finished {
        status: result["status"].as_str().unwrap_or_default().into(),
        error: result["error_code"].as_str().map(str::to_owned),
        observation: obs["actual"].as_str().map(|actual| {
            (
                obs["symbol"].as_str().unwrap_or_default().into(),
                actual.into(),
                obs["expected"].as_str().unwrap_or_default().into(),
            )
        }),
        rows: result["csv"]["rows"].as_u64(),
    }
}

impl Controller {
    pub fn call(self: &Arc<Self>, name: &str, args: Value) -> Result<Value> {
        // Keep tool names static, even if a caller bypasses the HTTP registry.
        let name = [
            "memrw_session",
            "memrw_inspect",
            "memrw_result",
            "memrw_release",
            "memrw_cancel",
            "memrw_run_check",
            "memrw_csv_start",
            "memrw_csv_read",
        ]
        .into_iter()
        .find(|n| *n == name)
        .ok_or("invalid_argument")?;
        let id = args["operation_id"]
            .as_str()
            .filter(|id| id.len() <= 96)
            .map(str::to_owned);
        let result = self.call_inner(name, args);
        let mut state = self.state.lock().unwrap();
        state.contacted = true;
        // Accepted jobs are logged under the submit lock before dispatch.
        if !matches!(&result, Ok(reply) if reply["accepted"] == true) {
            let (code, failed) = match &result {
                Err(code) => (*code, true),
                Ok(reply) => match reply["error_code"].as_str() {
                    Some(code) => (code, true),
                    None => (reply["status"].as_str().unwrap_or("ok"), false),
                },
            };
            let known = id.as_deref().filter(|id| state.records.contains_key(*id));
            state.history.push(
                known,
                AgentEvent::Tool {
                    name,
                    outcome: code.into(),
                    failed,
                },
            );
        }
        drop(state);
        (self.wake)();
        result
    }

    pub fn stop_log(&self) -> AgentLog {
        let mut state = self.state.lock().unwrap();
        state.history.push(None, AgentEvent::Stopped);
        state.history.snapshot()
    }
}

#[test]
fn history_retains_order_when_full_and_does_not_mutate_published_snapshots() {
    let mut history = History::new();
    let initial = history.snapshot();
    for _ in 0..MAX_ENTRIES + 7 {
        history.push(None, AgentEvent::TakeOver);
    }
    let latest = history.snapshot();
    assert_eq!(initial.len(), 1);
    assert_eq!(latest.len(), MAX_ENTRIES);
    assert_eq!(latest.front().unwrap().sequence, 9);
    assert_eq!(latest.back().unwrap().sequence, MAX_ENTRIES as u64 + 8);
}
