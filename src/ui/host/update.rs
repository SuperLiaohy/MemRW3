use super::{FrameData, PluginHost, Slot, VariablePool};
use crate::model::StreamBuffer;
use std::collections::HashMap;
use std::sync::Arc;

/// The sole frame consumer. A panel can move its own read boundary without
/// removing data owed to other panels sharing the same underlying stream.
#[derive(Default)]
pub struct UpdateHandler {
    data: FrameData,
    pending: HashMap<usize, Arc<StreamBuffer>>,
}

impl UpdateHandler {
    pub fn data(&self) -> &FrameData {
        &self.data
    }
    pub fn reset(&mut self, host: &mut PluginHost) {
        self.pending.clear();
        self.data.clear();
        for slot in host.iter_mut() {
            slot.subscriptions.skip.clear();
        }
    }

    pub fn clear_for(&mut self, slot: &mut Slot, pool: &VariablePool) {
        for id in slot.subscriptions.ids().collect::<Vec<_>>() {
            let Some(buffer) = pool.get(id).and_then(|v| v.stream_buffer()) else {
                continue;
            };
            let samples = self.data.entry(id).or_default();
            if self
                .pending
                .get(&id)
                .is_none_or(|p| !Arc::ptr_eq(buffer, p))
            {
                samples.clear();
                self.pending.insert(id, buffer.clone());
            }
            buffer.append_into(samples);
            slot.subscriptions.skip.insert(id, samples.len());
        }
    }

    pub fn collect(&mut self, host: &mut PluginHost, pool: &VariablePool, running: bool) -> bool {
        if !running {
            // Retain a cut prefix while halted, but never redeliver the previous frame.
            self.data.retain(|id, _| self.pending.contains_key(id));
            return false;
        }
        self.data
            .retain(|id, _| pool.get(*id).is_some_and(|v| v.stream_buffer().is_some()));
        for slot in host.iter_mut() {
            slot.subscriptions.skip.retain(|id, _| {
                self.pending.get(id).is_some_and(|prior| {
                    pool.get(*id)
                        .and_then(|v| v.stream_buffer())
                        .is_some_and(|live| Arc::ptr_eq(live, prior))
                })
            });
        }
        let mut streaming = false;
        for var in pool.iter() {
            if let Some(buffer) = var.stream_buffer() {
                streaming = true;
                let samples = self.data.entry(var.id).or_default();
                if self
                    .pending
                    .get(&var.id)
                    .is_some_and(|p| Arc::ptr_eq(p, buffer))
                {
                    buffer.append_into(samples);
                } else {
                    buffer.drain_into(samples);
                }
            }
        }
        self.pending.clear();
        streaming
    }
}
