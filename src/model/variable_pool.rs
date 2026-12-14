use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};

use super::{RingBuffer, ScalarType, VariableSpec};

/// Ordered by required bandwidth. No active binding means no acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SamplingDemand {
    Periodic(NonZeroU32),
    FullSpeed,
}

impl SamplingDemand {
    pub fn period(self) -> Option<Duration> {
        match self {
            Self::FullSpeed => None,
            Self::Periodic(hz) => Some(Duration::from_nanos(
                (1_000_000_000 / u64::from(hz.get())).max(1),
            )),
        }
    }
}

/// Stream bindings share the variable's history queue. Each Latest subscriber
/// has its own mailbox so a faster consumer cannot overwrite its cadence.
pub enum DeliveryMode {
    Stream,
    Latest(Arc<LatestValue>),
}

pub struct SamplingRequest {
    pub demand: SamplingDemand,
    pub delivery: DeliveryMode,
}

impl SamplingRequest {
    pub const FULL_SPEED_STREAM: Self = Self {
        demand: SamplingDemand::FullSpeed,
        delivery: DeliveryMode::Stream,
    };

    pub fn periodic_latest(hz: NonZeroU32) -> Self {
        Self {
            demand: SamplingDemand::Periodic(hz),
            delivery: DeliveryMode::Latest(Arc::default()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BindingId(u64);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatestSample {
    pub version: u64,
    pub bytes: [u8; 8],
    pub sampled_at: Instant,
}

/// Lock-free single-writer seqlock storing the latest 8-byte sample for a
/// pooled variable, paired with a monotonic clear watermark for UI resets.
pub struct LatestValue {
    value: AtomicU64,
    origin: Instant,
    sampled_ns: AtomicU64,
    /// Even = quiescent (`version = sequence >> 1`); odd = writer in progress.
    /// `0` means no value has ever been written.
    sequence: AtomicU64,
    /// Samples with `version <= cleared_before` are hidden from `load()`.
    cleared_before: AtomicU64,
}

impl Default for LatestValue {
    fn default() -> Self {
        Self {
            value: AtomicU64::new(0),
            origin: Instant::now(),
            sampled_ns: AtomicU64::new(0),
            sequence: AtomicU64::new(0),
            cleared_before: AtomicU64::new(0),
        }
    }
}

impl LatestValue {
    /// Publish a new 8-byte value. Must only be called by the single producer
    /// (`ProbeWorker`).
    pub fn store(&self, bytes: [u8; 8], sampled_at: Instant) {
        let seq = self.sequence.load(Ordering::Relaxed);
        // Enter write section (even -> odd). The release fence prevents the
        // value store from reordering ahead of the odd sequence write.
        self.sequence.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.value
            .store(u64::from_le_bytes(bytes), Ordering::Relaxed);
        self.sampled_ns.store(
            sampled_at.saturating_duration_since(self.origin).as_nanos() as u64,
            Ordering::Relaxed,
        );
        // Commit write section (odd -> next even).
        self.sequence.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Read consistent version, data and monotonic time if a value newer than the
    /// last `clear()` has been published.
    pub fn load(&self) -> Option<LatestSample> {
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
            let nanos = self.sampled_ns.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            let seq2 = self.sequence.load(Ordering::Relaxed);
            if seq1 == seq2 {
                let version = seq1 >> 1;
                if version <= self.cleared_before.load(Ordering::Acquire) {
                    return None;
                }
                return Some(LatestSample {
                    version,
                    bytes: bits.to_le_bytes(),
                    sampled_at: self.origin + Duration::from_nanos(nanos),
                });
            }
            std::hint::spin_loop();
        }
    }

    /// Replacing a producer must not reset the consumer's version clock.
    /// An odd sequence still denotes the previous completed publication.
    fn replacement(&self) -> Self {
        let published = self.sequence.load(Ordering::Acquire) >> 1;
        Self {
            sequence: AtomicU64::new(published << 1),
            cleared_before: AtomicU64::new(published),
            ..Default::default()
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

pub type StreamBuffer = RingBuffer<(f64, [u8; 8])>;

pub struct PooledVariable {
    unresolved: bool,
    pub id: usize,
    pub name: String,
    pub address: u64,
    pub ext_type: ScalarType,
    pub size: u32,
    incoming: Option<Arc<StreamBuffer>>,
    bindings: Vec<BindingEntry>,
}

struct BindingEntry {
    id: BindingId,
    enabled: bool,
    request: SamplingRequest,
}

impl PooledVariable {
    #[cfg(test)]
    pub fn binding_count(&self) -> usize {
        self.bindings.len()
    }

    fn binding_mut(&mut self, id: BindingId) -> Option<&mut BindingEntry> {
        self.bindings.iter_mut().find(|b| b.id == id)
    }

    fn active(&self) -> impl Iterator<Item = &SamplingRequest> {
        self.bindings
            .iter()
            .filter(|b| b.enabled)
            .map(|b| &b.request)
    }

    pub fn is_resolved(&self) -> bool {
        !self.unresolved
    }

    /// Change the binding and retire every delivery handle owned by the previous image.
    pub fn rebind(&mut self, target: Option<(u64, ScalarType)>) {
        if let Some((address, ty)) = target
            && let Some(size) = ty.byte_size()
        {
            self.address = address;
            self.ext_type = ty;
            self.size = size;
            self.unresolved = false;
        } else {
            self.unresolved = true;
        }
        self.retire_deliveries();
    }

    pub fn effective_demand(&self) -> Option<SamplingDemand> {
        if self.unresolved {
            return None;
        }
        self.active().map(|request| request.demand).max()
    }

    pub fn stream_buffer(&self) -> Option<&Arc<StreamBuffer>> {
        self.incoming.as_ref()
    }

    /// Existing plans retain their old delivery handles. A sample that was
    /// already being read can never appear under the replacement address/type.
    pub fn retire_deliveries(&mut self) {
        self.incoming = None;
        self.sync_stream_buffer();
        for b in &mut self.bindings {
            if let DeliveryMode::Latest(value) = &mut b.request.delivery {
                *value = Arc::new(value.replacement());
            }
        }
    }

    pub fn discard_stream(&self) {
        if let Some(buffer) = self.stream_buffer() {
            buffer.discard_all();
        }
    }

    /// Table-only variables need no history allocation. Detaching on downgrade
    /// also isolates the next Chart binding from a still-in-flight old plan.
    fn sync_stream_buffer(&mut self) {
        if self.is_resolved() && self.stream_demand().is_some() {
            self.incoming.get_or_insert_with(Arc::default);
        } else {
            self.incoming = None;
        }
    }

    pub fn stream_demand(&self) -> Option<SamplingDemand> {
        self.active()
            .filter(|r| matches!(r.delivery, DeliveryMode::Stream))
            .map(|r| r.demand)
            .max()
    }

    pub fn latest_subscribers(&self) -> impl Iterator<Item = (SamplingDemand, &Arc<LatestValue>)> {
        self.active().filter_map(|r| match &r.delivery {
            DeliveryMode::Latest(value) => Some((r.demand, value)),
            DeliveryMode::Stream => None,
        })
    }

    pub fn latest(&self, id: BindingId) -> Option<&LatestValue> {
        let binding = self.bindings.iter().find(|b| b.id == id)?;
        match &binding.request.delivery {
            DeliveryMode::Latest(value) => Some(value),
            DeliveryMode::Stream => None,
        }
    }

    pub fn clear_latest(&self) {
        for binding in &self.bindings {
            if let DeliveryMode::Latest(value) = &binding.request.delivery {
                value.clear();
            }
        }
    }

    #[cfg(test)]
    pub fn active_readers(&self) -> usize {
        self.active().count()
    }

    #[cfg(test)]
    pub fn stream_readers(&self) -> usize {
        self.active()
            .filter(|r| matches!(r.delivery, DeliveryMode::Stream))
            .count()
    }

    #[cfg(test)]
    pub fn latest_readers(&self) -> usize {
        self.latest_subscribers().count()
    }
}

#[derive(Default)]
pub struct VariablePool {
    variables: Vec<PooledVariable>,
    id_index: HashMap<usize, usize>,
    binding_vars: HashMap<BindingId, usize>,
    next_id: usize,
    next_binding_id: u64,
}

impl VariablePool {
    pub fn add(&mut self, spec: &VariableSpec) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let idx = self.variables.len();
        self.variables.push(PooledVariable {
            unresolved: false,
            id,
            name: spec.name.clone(),
            address: spec.address,
            ext_type: spec.scalar_type,
            size: spec.size,
            incoming: None,
            bindings: Vec::new(),
        });
        self.id_index.insert(id, idx);
        id
    }

    /// Called only after all plugins have restored their bindings by saved index.
    pub fn remove_unbound(&mut self) {
        let unused: Vec<_> = self
            .variables
            .iter()
            .filter(|v| v.bindings.is_empty())
            .map(|v| v.id)
            .collect();
        for id in unused {
            self.remove(id);
        }
    }

    pub fn remove(&mut self, id: usize) {
        if let Some(&idx) = self.id_index.get(&id) {
            for binding in &self.variables[idx].bindings {
                self.binding_vars.remove(&binding.id);
            }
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
            !variable.unresolved
                && variable.name == name
                && variable.address == address
                && &variable.ext_type == ext_type
                && variable.size == size
        })
    }

    pub fn intern_and_bind(
        &mut self,
        spec: &VariableSpec,
        enabled: bool,
        request: SamplingRequest,
    ) -> (usize, BindingId) {
        let var_id = self
            .find_compatible(&spec.name, spec.address, &spec.scalar_type, spec.size)
            .map(|variable| variable.id)
            .unwrap_or_else(|| self.add(spec));
        let binding_id = self
            .bind(var_id, enabled, request)
            .expect("variable was just interned into pool");
        (var_id, binding_id)
    }

    pub fn bind(
        &mut self,
        id: usize,
        enabled: bool,
        request: SamplingRequest,
    ) -> Option<BindingId> {
        let binding_id = BindingId(self.next_binding_id);
        let variable = self.get_mut(id)?;
        variable.bindings.push(BindingEntry {
            id: binding_id,
            enabled,
            request,
        });
        variable.sync_stream_buffer();
        self.next_binding_id += 1;
        self.binding_vars.insert(binding_id, id);
        Some(binding_id)
    }

    pub fn binding_var_id(&self, binding_id: BindingId) -> Option<usize> {
        self.binding_vars.get(&binding_id).copied()
    }

    pub fn set_binding_enabled(&mut self, id: BindingId, enabled: bool) -> bool {
        let Some(variable) = self.binding_var_id(id).and_then(|var| self.get_mut(var)) else {
            return false;
        };
        let Some(binding) = variable.binding_mut(id) else {
            return false;
        };
        if binding.enabled == enabled {
            return false;
        }
        binding.enabled = enabled;
        if enabled && let DeliveryMode::Latest(value) = &binding.request.delivery {
            value.clear();
        }
        variable.sync_stream_buffer();
        true
    }

    /// Keep edits to disabled bindings, but only active changes require a new plan.
    pub fn set_periodic_rate(&mut self, id: BindingId, hz: NonZeroU32) -> bool {
        let Some(variable) = self.binding_var_id(id).and_then(|var| self.get_mut(var)) else {
            return false;
        };
        let Some(binding) = variable.binding_mut(id) else {
            return false;
        };
        let SamplingDemand::Periodic(rate) = &mut binding.request.demand else {
            return false;
        };
        if *rate == hz {
            return false;
        }
        *rate = hz;
        binding.enabled
    }

    pub fn unbind(&mut self, binding_id: BindingId) -> bool {
        let Some(var_id) = self.binding_vars.remove(&binding_id) else {
            return false;
        };
        let Some(variable) = self.get_mut(var_id) else {
            return false;
        };
        variable.bindings.retain(|binding| binding.id != binding_id);
        if variable.bindings.is_empty() {
            self.remove(var_id);
        } else {
            variable.sync_stream_buffer();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    fn spec() -> VariableSpec {
        VariableSpec {
            name: "shared".to_owned(),
            address: 0x2000_0000,
            scalar_type: ScalarType::U32,
            size: 4,
        }
    }

    #[test]
    fn effective_demand_follows_all_enabled_bindings_in_both_directions() {
        let mut pool = VariablePool::default();
        let hz = |rate| NonZeroU32::new(rate).unwrap();
        let periodic = |rate| SamplingRequest::periodic_latest(hz(rate));
        let (id, slow) = pool.intern_and_bind(&spec(), true, periodic(10));
        let (same, fast) = pool.intern_and_bind(&spec(), true, periodic(30));
        assert_eq!(id, same);
        let demand = |pool: &VariablePool| pool.get(id).unwrap().effective_demand();
        assert_eq!(demand(&pool), Some(SamplingDemand::Periodic(hz(30))));
        let (same, chart) = pool.intern_and_bind(&spec(), true, SamplingRequest::FULL_SPEED_STREAM);
        assert_eq!(id, same);
        assert_eq!(demand(&pool), Some(SamplingDemand::FullSpeed));
        assert!(!pool.set_periodic_rate(chart, hz(1)));
        assert!(pool.set_periodic_rate(slow, hz(40)));
        assert_eq!(demand(&pool), Some(SamplingDemand::FullSpeed));
        pool.set_binding_enabled(chart, false);
        assert_eq!(demand(&pool), Some(SamplingDemand::Periodic(hz(40))));
        pool.set_binding_enabled(slow, false);
        assert!(!pool.set_periodic_rate(slow, hz(5)));
        assert_eq!(demand(&pool), Some(SamplingDemand::Periodic(hz(30))));
        pool.set_binding_enabled(chart, true);
        assert_eq!(demand(&pool), Some(SamplingDemand::FullSpeed));
        pool.unbind(chart);
        pool.unbind(fast);
        assert_eq!(demand(&pool), None);
        pool.set_binding_enabled(slow, true);
        assert_eq!(demand(&pool), Some(SamplingDemand::Periodic(hz(5))));
    }

    #[test]
    fn tracks_bindings_and_active_readers_independently() {
        let mut pool = VariablePool::default();
        let id = pool.add(&spec());
        let stream_binding = pool
            .bind(id, true, SamplingRequest::FULL_SPEED_STREAM)
            .unwrap();
        let latest_binding = pool
            .bind(
                id,
                true,
                SamplingRequest::periodic_latest(10.try_into().unwrap()),
            )
            .unwrap();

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
        assert!(pool.get(id).is_some());
        assert_eq!(
            pool.get(id).map(|variable| variable.active_readers()),
            Some(1)
        );

        assert!(pool.unbind(stream_binding));
        assert!(pool.get(id).is_none());
    }

    #[test]
    fn stream_lifetime_tracks_the_last_enabled_chart_binding() {
        let mut pool = VariablePool::default();
        let (id, _) = pool.intern_and_bind(
            &spec(),
            true,
            SamplingRequest::periodic_latest(10.try_into().unwrap()),
        );
        let first = pool
            .bind(id, true, SamplingRequest::FULL_SPEED_STREAM)
            .unwrap();
        let old_queue = pool.get(id).unwrap().stream_buffer().unwrap().clone();
        let second = pool
            .bind(id, true, SamplingRequest::FULL_SPEED_STREAM)
            .unwrap();
        pool.unbind(first);
        assert!(Arc::ptr_eq(
            &old_queue,
            pool.get(id).unwrap().stream_buffer().unwrap()
        ));
        pool.set_binding_enabled(second, false);
        assert!(pool.get(id).unwrap().stream_buffer().is_none());
        old_queue.push((0.0, [42; 8]));
        pool.set_binding_enabled(second, true);
        let new_queue = pool.get(id).unwrap().stream_buffer().unwrap();
        assert_eq!(new_queue.drain_into(&mut Vec::new()), 0);
    }

    #[test]
    fn latest_value_keeps_table_data_out_of_the_stream_queue_and_respects_clear() {
        let mut pool = VariablePool::default();
        let id = pool.add(&spec());
        let binding = pool
            .bind(
                id,
                true,
                SamplingRequest::periodic_latest(10.try_into().unwrap()),
            )
            .unwrap();
        let variable = pool.get(id).unwrap();
        let latest = variable.latest(binding).unwrap();
        let now = Instant::now();
        latest.store(42_u64.to_le_bytes(), now);
        assert_eq!(
            latest.load(),
            Some(LatestSample {
                version: 1,
                bytes: 42_u64.to_le_bytes(),
                sampled_at: now
            })
        );
        latest.clear();
        assert_eq!(latest.load(), None);
        latest.store(99_u64.to_le_bytes(), now);
        assert_eq!(latest.load().unwrap().version, 2);

        assert!(variable.stream_buffer().is_none());
    }

    #[test]
    fn latest_value_seqlock_never_returns_mismatched_sequence_and_payload() {
        const ITERATIONS: u64 = 50_000;
        let latest = Arc::new(LatestValue::default());
        let writer_latest = Arc::clone(&latest);
        let start = Instant::now();
        let writer = thread::spawn(move || {
            for seq in 1..=ITERATIONS {
                writer_latest.store(seq.to_le_bytes(), start + Duration::from_nanos(seq));
            }
        });

        let mut last_seen = 0u64;
        loop {
            if let Some(LatestSample {
                version,
                bytes,
                sampled_at,
            }) = latest.load()
            {
                assert_eq!(sampled_at, start + Duration::from_nanos(version));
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
