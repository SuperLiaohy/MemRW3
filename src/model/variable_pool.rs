use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering, fence};

use super::{RingBuffer, ScalarType, VariableSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VariableReadClass {
    Stream,
    Latest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BindingId(u64);

/// Lock-free single-writer seqlock storing the latest 8-byte sample for a
/// pooled variable, paired with a monotonic clear watermark for UI resets.
#[derive(Default)]
pub struct LatestValue {
    value: AtomicU64,
    /// Even = quiescent (`version = sequence >> 1`); odd = writer in progress.
    /// `0` means no value has ever been written.
    sequence: AtomicU64,
    /// Samples with `version <= cleared_before` are hidden from `load()`.
    cleared_before: AtomicU64,
}

impl LatestValue {
    /// Publish a new 8-byte value. Must only be called by the single producer
    /// (`ProbeWorker`).
    pub fn store(&self, bytes: [u8; 8]) {
        let seq = self.sequence.load(Ordering::Relaxed);
        // Enter write section (even -> odd). The release fence prevents the
        // value store from reordering ahead of the odd sequence write.
        self.sequence.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.value
            .store(u64::from_le_bytes(bytes), Ordering::Relaxed);
        // Commit write section (odd -> next even).
        self.sequence.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Read a consistent `(version, bytes)` pair if a value newer than the
    /// last `clear()` has been published.
    pub fn load(&self) -> Option<(u64, [u8; 8])> {
        loop {
            let seq1 = self.sequence.load(Ordering::Acquire);
            if seq1 == 0 {
                return None;
            }
            if seq1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let bits = self.value.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            let seq2 = self.sequence.load(Ordering::Relaxed);
            if seq1 == seq2 {
                let version = seq1 >> 1;
                if version <= self.cleared_before.load(Ordering::Acquire) {
                    return None;
                }
                return Some((version, bits.to_le_bytes()));
            }
            std::hint::spin_loop();
        }
    }

    /// Hide all previously published values without racing against the single
    /// producer's seqlock counter. Any sample published after this call remains
    /// visible.
    pub fn clear(&self) {
        let current_version = self.sequence.load(Ordering::Acquire) >> 1;
        if current_version > 0 {
            self.cleared_before
                .fetch_max(current_version, Ordering::Release);
        }
    }
}

pub struct PooledVariable {
    pub id: usize,
    pub name: String,
    pub address: u64,
    pub ext_type: ScalarType,
    pub size: u32,
    pub incoming: Arc<RingBuffer<(f64, [u8; 8])>>,
    pub latest: Arc<LatestValue>,
    plugins_cnt: usize,
    active_readers: usize,
    stream_readers: usize,
    latest_readers: usize,
}

impl PooledVariable {
    #[allow(dead_code)] // Read by tests and diagnostics.
    pub fn binding_count(&self) -> usize {
        self.plugins_cnt
    }

    pub fn active_readers(&self) -> usize {
        self.active_readers
    }

    pub fn stream_readers(&self) -> usize {
        self.stream_readers
    }

    pub fn latest_readers(&self) -> usize {
        self.latest_readers
    }
}

#[derive(Debug, Clone, Copy)]
struct BindingEntry {
    var_id: usize,
    class: VariableReadClass,
    enabled: bool,
}

#[derive(Default)]
pub struct VariablePool {
    variables: Vec<PooledVariable>,
    id_index: HashMap<usize, usize>,
    bindings: HashMap<BindingId, BindingEntry>,
    next_id: usize,
    next_binding_id: u64,
}

impl VariablePool {
    pub fn add(&mut self, spec: &VariableSpec) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let idx = self.variables.len();
        self.variables.push(PooledVariable {
            id,
            name: spec.name.clone(),
            address: spec.address,
            ext_type: spec.scalar_type,
            size: spec.size,
            incoming: Arc::new(RingBuffer::new()),
            latest: Arc::new(LatestValue::default()),
            plugins_cnt: 0,
            active_readers: 0,
            stream_readers: 0,
            latest_readers: 0,
        });
        self.id_index.insert(id, idx);
        id
    }

    pub fn remove(&mut self, id: usize) {
        if let Some(&idx) = self.id_index.get(&id) {
            self.bindings.retain(|_, entry| entry.var_id != id);
            let last = self.variables.len() - 1;
            if idx != last {
                self.variables.swap(idx, last);
                self.id_index.insert(self.variables[idx].id, idx);
            }
            self.variables.pop();
            self.id_index.remove(&id);
        }
    }

    pub fn get(&self, id: usize) -> Option<&PooledVariable> {
        self.id_index.get(&id).and_then(|&i| self.variables.get(i))
    }

    pub fn get_mut(&mut self, id: usize) -> Option<&mut PooledVariable> {
        self.id_index
            .get(&id)
            .and_then(|&i| self.variables.get_mut(i))
    }

    pub fn iter(&self) -> impl Iterator<Item = &PooledVariable> {
        self.variables.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut PooledVariable> {
        self.variables.iter_mut()
    }

    pub fn contains(&self, id: usize) -> bool {
        self.id_index.contains_key(&id)
    }

    pub fn index_of(&self, id: usize) -> Option<usize> {
        self.id_index.get(&id).copied()
    }

    pub fn id_at_index(&self, index: usize) -> Option<usize> {
        self.variables.get(index).map(|variable| variable.id)
    }

    pub fn find_compatible(
        &self,
        name: &str,
        address: u64,
        ext_type: &ScalarType,
        size: u32,
    ) -> Option<&PooledVariable> {
        self.variables.iter().find(|variable| {
            variable.name == name
                && variable.address == address
                && &variable.ext_type == ext_type
                && variable.size == size
        })
    }

    pub fn intern_and_bind(
        &mut self,
        spec: &VariableSpec,
        enabled: bool,
        class: VariableReadClass,
    ) -> (usize, BindingId) {
        let var_id = self
            .find_compatible(&spec.name, spec.address, &spec.scalar_type, spec.size)
            .map(|variable| variable.id)
            .unwrap_or_else(|| self.add(spec));
        let binding_id = self
            .bind(var_id, enabled, class)
            .expect("variable was just interned into pool");
        (var_id, binding_id)
    }

    pub fn bind(
        &mut self,
        id: usize,
        enabled: bool,
        class: VariableReadClass,
    ) -> Option<BindingId> {
        let variable = self.get_mut(id)?;
        variable.plugins_cnt += 1;
        if enabled {
            variable.active_readers += 1;
            match class {
                VariableReadClass::Stream => variable.stream_readers += 1,
                VariableReadClass::Latest => variable.latest_readers += 1,
            }
        }
        debug_assert_eq!(
            variable.active_readers,
            variable.stream_readers + variable.latest_readers
        );
        self.next_binding_id = self.next_binding_id.wrapping_add(1).max(1);
        let binding_id = BindingId(self.next_binding_id);
        self.bindings.insert(
            binding_id,
            BindingEntry {
                var_id: id,
                class,
                enabled,
            },
        );
        Some(binding_id)
    }

    pub fn binding_var_id(&self, binding_id: BindingId) -> Option<usize> {
        self.bindings.get(&binding_id).map(|entry| entry.var_id)
    }

    pub fn set_binding_enabled(&mut self, binding_id: BindingId, enabled: bool) -> bool {
        let Some(entry) = self.bindings.get_mut(&binding_id) else {
            return false;
        };
        if entry.enabled == enabled {
            return false;
        }
        let var_id = entry.var_id;
        let class = entry.class;
        entry.enabled = enabled;

        let Some(variable) = self.get_mut(var_id) else {
            return false;
        };
        if enabled {
            variable.active_readers += 1;
            match class {
                VariableReadClass::Stream => variable.stream_readers += 1,
                VariableReadClass::Latest => variable.latest_readers += 1,
            }
        } else {
            variable.active_readers -= 1;
            match class {
                VariableReadClass::Stream => variable.stream_readers -= 1,
                VariableReadClass::Latest => variable.latest_readers -= 1,
            }
        }
        debug_assert_eq!(
            variable.active_readers,
            variable.stream_readers + variable.latest_readers
        );
        true
    }

    pub fn unbind(&mut self, binding_id: BindingId) -> bool {
        let Some(entry) = self.bindings.remove(&binding_id) else {
            return false;
        };
        let should_remove = {
            let Some(variable) = self.get_mut(entry.var_id) else {
                return false;
            };
            variable.plugins_cnt -= 1;
            if entry.enabled {
                variable.active_readers -= 1;
                match entry.class {
                    VariableReadClass::Stream => variable.stream_readers -= 1,
                    VariableReadClass::Latest => variable.latest_readers -= 1,
                }
            }
            debug_assert_eq!(
                variable.active_readers,
                variable.stream_readers + variable.latest_readers
            );
            variable.plugins_cnt == 0
        };
        if should_remove {
            self.remove(entry.var_id);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::{LatestValue, ScalarType, VariablePool, VariableReadClass, VariableSpec};

    fn spec() -> VariableSpec {
        VariableSpec {
            name: "shared".to_owned(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        }
    }

    #[test]
    fn tracks_bindings_and_active_readers_independently() {
        let mut pool = VariablePool::default();
        let id = pool.add(&spec());
        let stream_binding = pool.bind(id, true, VariableReadClass::Stream).unwrap();
        let latest_binding = pool.bind(id, true, VariableReadClass::Latest).unwrap();

        assert_eq!(
            pool.get(id).map(|variable| variable.stream_readers()),
            Some(1)
        );
        assert_eq!(
            pool.get(id).map(|variable| variable.latest_readers()),
            Some(1)
        );
        assert!(pool.set_binding_enabled(latest_binding, false));
        // Idempotent disable does not corrupt counters.
        assert!(!pool.set_binding_enabled(latest_binding, false));
        assert_eq!(
            pool.get(id).map(|variable| variable.binding_count()),
            Some(2)
        );
        assert_eq!(
            pool.get(id).map(|variable| variable.active_readers()),
            Some(1)
        );
        assert_eq!(
            pool.get(id).map(|variable| variable.latest_readers()),
            Some(0)
        );
        assert_eq!(
            pool.get(id).map(|variable| variable.stream_readers()),
            Some(1)
        );

        assert!(pool.unbind(latest_binding));
        // Double unbind is ignored safely.
        assert!(!pool.unbind(latest_binding));
        assert!(pool.contains(id));
        assert_eq!(
            pool.get(id).map(|variable| variable.active_readers()),
            Some(1)
        );

        assert!(pool.unbind(stream_binding));
        assert!(!pool.contains(id));
    }

    #[test]
    fn latest_value_keeps_table_data_out_of_the_stream_queue_and_respects_clear() {
        let mut pool = VariablePool::default();
        let id = pool.add(&spec());
        let variable = pool.get(id).unwrap();
        variable.latest.store(42_u64.to_le_bytes());

        assert_eq!(variable.latest.load(), Some((1, 42_u64.to_le_bytes())));
        variable.latest.clear();
        assert_eq!(variable.latest.load(), None);

        variable.latest.store(99_u64.to_le_bytes());
        assert_eq!(variable.latest.load(), Some((2, 99_u64.to_le_bytes())));

        let mut samples = Vec::new();
        assert_eq!(variable.incoming.drain_into(&mut samples), 0);
    }

    #[test]
    fn latest_value_seqlock_never_returns_mismatched_sequence_and_payload() {
        const ITERATIONS: u64 = 50_000;
        let latest = Arc::new(LatestValue::default());
        let writer_latest = Arc::clone(&latest);
        let writer = thread::spawn(move || {
            for seq in 1..=ITERATIONS {
                writer_latest.store(seq.to_le_bytes());
            }
        });

        let mut last_seen = 0u64;
        loop {
            if let Some((version, bytes)) = latest.load() {
                let value = u64::from_le_bytes(bytes);
                assert_eq!(version, value, "seqlock version must match stored payload");
                assert!(version >= last_seen);
                last_seen = version;
                if version == ITERATIONS {
                    break;
                }
            } else {
                thread::yield_now();
            }
        }
        writer.join().unwrap();
    }
}
