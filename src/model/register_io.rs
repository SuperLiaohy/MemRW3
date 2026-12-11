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

pub type RegisterData = HashMap<u64, RegisterReadResult>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisterWriteRequest {
    pub address: u64,
    pub width: RegisterWidth,
    pub value: u64,
}
