use std::collections::HashMap;

use super::RegisterWidth;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisterReadRequest {
    pub id: u64,
    pub address: u64,
    pub width: RegisterWidth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterReadResult {
    pub sequence: u64,
    pub value: Result<u64, String>,
}

#[derive(Debug, Default)]
pub struct RegisterData {
    results: HashMap<u64, RegisterReadResult>,
    last_completed_request_id: Option<u64>,
}

impl RegisterData {
    pub fn get(&self, id: &u64) -> Option<&RegisterReadResult> {
        self.results.get(id)
    }

    pub fn last_completed_request_id(&self) -> Option<u64> {
        self.last_completed_request_id
    }

    pub fn record_batch(
        &mut self,
        request_id: u64,
        sequence: u64,
        results: impl IntoIterator<Item = (u64, Result<u64, String>)>,
    ) {
        for (id, value) in results {
            self.results
                .insert(id, RegisterReadResult { sequence, value });
        }
        self.last_completed_request_id = Some(request_id);
    }

    pub fn mark_completed(&mut self, request_id: u64) {
        self.last_completed_request_id = Some(request_id);
    }

    pub fn clear_results(&mut self) {
        self.results.clear();
        self.last_completed_request_id = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisterWriteRequest {
    pub address: u64,
    pub width: RegisterWidth,
    pub value: u64,
}
