//! Compile the pool once per configuration change. The worker owns all clocks
//! and reuses the slot storage and work list across sampling rounds.
use probe_rs::{Core, MemoryInterface};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::model::{LatestValue, SamplingDemand, StreamBuffer, VariablePool};

#[derive(Default)]
struct AcqSlot {
    address: u64,
    bytes: [u8; 4],
    read_round: u64,
}

/// Retain phase even if a slow probe or a debug command missed several ticks.
/// Skip elapsed ticks in constant time instead of generating catch-up samples.
fn next_tick(due: Instant, period: Duration, now: Instant) -> Instant {
    let late = now.saturating_duration_since(due);
    if late < period {
        due + period
    } else {
        let remainder = late.as_nanos() % period.as_nanos();
        now + (period - Duration::from_nanos(remainder as u64))
    }
}

struct Output<T> {
    sink: Arc<T>,
    // The fastest consumer already follows the physical read schedule.
    slower_period: Option<Duration>,
    next: Option<Instant>,
}

impl<T> Output<T> {
    fn new(sink: &Arc<T>, demand: SamplingDemand, effective: SamplingDemand) -> Self {
        Self {
            sink: sink.clone(),
            slower_period: if demand < effective {
                demand.period()
            } else {
                None
            },
            next: None,
        }
    }

    fn due(&mut self, now: Instant) -> bool {
        let Some(period) = self.slower_period else {
            return true;
        };
        let due = self.next.unwrap_or(now);
        if now < due {
            return false;
        }
        self.next = Some(next_tick(due, period, now));
        true
    }
}

struct VarSlotMapping {
    slot_indices: Vec<usize>,
    size: usize,
    byte_offset: usize,
    stream: Option<Output<StreamBuffer>>,
    latest: Vec<Output<LatestValue>>,
}

impl VarSlotMapping {
    fn assemble(&self, slots: &[AcqSlot]) -> [u8; 8] {
        let mut value = [0; 8];
        let mut written = 0;
        for (i, &index) in self.slot_indices.iter().enumerate() {
            let offset = if i == 0 { self.byte_offset } else { 0 };
            let count = (4 - offset).min(self.size - written);
            value[written..written + count]
                .copy_from_slice(&slots[index].bytes[offset..offset + count]);
            written += count;
        }
        value
    }
}

#[derive(Default)]
struct PeriodicGroup {
    mappings: Vec<usize>,
    next: Option<Instant>,
}

#[derive(Default)]
pub(super) struct AcqPlan {
    slots: Vec<AcqSlot>,
    mappings: Vec<VarSlotMapping>,
    full_speed: Vec<usize>,
    // (period, phase offset). A group is visited only when a deadline expires.
    periodic: BTreeMap<(Duration, Duration), PeriodicGroup>,
    next_periodic: Option<Instant>,
    halted: Vec<usize>,
    selected: Vec<usize>,
    round: u64,
}

impl AcqPlan {
    pub fn from_pool(pool: &VariablePool) -> Result<Self, String> {
        let mut plan = Self::default();
        let mut slot_map = HashMap::new();
        let mut by_period = BTreeMap::<Duration, Vec<usize>>::new();
        for var in pool.iter() {
            let Some(demand) = var.effective_demand() else {
                continue;
            };
            if !(1..=8).contains(&var.size)
                || var.address.checked_add(u64::from(var.size - 1)).is_none()
            {
                return Err(format!("变量 {} 的采集范围无效", var.name));
            }
            let mut slot_indices = Vec::new();
            for address in Self::slot_addresses(var.address, var.size) {
                let index = *slot_map.entry(address).or_insert_with(|| {
                    let index = plan.slots.len();
                    plan.slots.push(AcqSlot {
                        address,
                        ..Default::default()
                    });
                    index
                });
                slot_indices.push(index);
            }
            let index = plan.mappings.len();
            let latest: Vec<_> = var
                .latest_subscribers()
                .map(|(rate, sink)| Output::new(sink, rate, demand))
                .collect();
            if !latest.is_empty() {
                plan.halted.push(index);
            }
            plan.mappings.push(VarSlotMapping {
                slot_indices,
                size: var.size as usize,
                byte_offset: (var.address & 3) as usize,
                stream: var
                    .stream_demand()
                    .zip(var.stream_buffer())
                    .map(|(rate, buffer)| Output::new(buffer, rate, demand)),
                latest,
            });
            match demand.period() {
                Some(period) => by_period.entry(period).or_default().push(index),
                None => plan.full_speed.push(index),
            }
        }

        for (period, indices) in by_period {
            // Spread large independent tables over multiple Chart rounds. With
            // Table alone, coalesce wakeups. Adjacent fields sharing a word
            // retain the same phase.
            let phases = if plan.full_speed.is_empty() {
                1
            } else {
                (indices.len() / 8).clamp(1, 16)
            };
            for index in indices {
                let word = plan.mappings[index].slot_indices[0];
                let phase = (period / phases as u32) * (word % phases) as u32;
                plan.periodic
                    .entry((period, phase))
                    .or_default()
                    .mappings
                    .push(index);
            }
        }
        plan.selected.reserve(plan.mappings.len());
        Ok(plan)
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Calculate the set of 32-bit aligned addresses covering `[address, address + size)`.
    /// Size is capped at 8 bytes (the maximum pooled scalar width).
    fn slot_addresses(address: u64, size: u32) -> Vec<u64> {
        let clamped_size = u64::from(size.min(8));
        if clamped_size == 0 {
            return Vec::new();
        }
        let end = address.saturating_add(clamped_size);
        let mut addrs = Vec::new();
        let mut current = address & !3;
        while current < end {
            addrs.push(current);
            match current.checked_add(4) {
                Some(next) => current = next,
                None => break,
            }
        }
        addrs
    }

    pub fn has_full_speed(&self) -> bool {
        !self.full_speed.is_empty()
    }

    pub fn has_latest_slots(&self) -> bool {
        !self.halted.is_empty()
    }

    pub fn next_periodic(&self) -> Option<Instant> {
        self.next_periodic
    }

    /// Editing one leaf should not force every other frequency to sample again.
    pub fn replace(&mut self, mut plan: Self) {
        // Slower subscribers sharing a faster read have independent deadlines.
        // Match by mailbox identity, which survives pool edits and swap_remove.
        let mut deadlines: HashMap<_, _> = self
            .mappings
            .iter()
            .flat_map(|mapping| &mapping.latest)
            .filter_map(|output| {
                Some((
                    (Arc::as_ptr(&output.sink), output.slower_period?),
                    output.next?,
                ))
            })
            .collect();
        // A Table binding can move between owning the physical clock and
        // following Chart. Transfer its deadline in both directions.
        for (&(period, _), group) in &self.periodic {
            if let Some(next) = group.next {
                for &id in &group.mappings {
                    for output in &self.mappings[id].latest {
                        if output.slower_period.is_none() {
                            deadlines.insert((Arc::as_ptr(&output.sink), period), next);
                        }
                    }
                }
            }
        }
        for (&key, group) in &mut plan.periodic {
            let (period, _) = key;
            group.next = self
                .periodic
                .get(&key)
                .and_then(|old| old.next)
                .or_else(|| {
                    group
                        .mappings
                        .iter()
                        .flat_map(|&id| &plan.mappings[id].latest)
                        .filter(|output| output.slower_period.is_none())
                        .filter_map(|output| deadlines.get(&(Arc::as_ptr(&output.sink), period)))
                        .copied()
                        .min()
                });
        }
        for output in plan
            .mappings
            .iter_mut()
            .flat_map(|mapping| &mut mapping.latest)
        {
            if let Some(period) = output.slower_period {
                output.next = deadlines.get(&(Arc::as_ptr(&output.sink), period)).copied();
            }
        }
        *self = plan;
    }

    fn select(&mut self, now: Instant, running: bool) {
        self.selected.clear();
        if !running {
            self.selected.extend_from_slice(&self.halted);
            return;
        }
        self.selected.extend_from_slice(&self.full_speed);
        if self.periodic.is_empty() || self.next_periodic.is_some_and(|next| now < next) {
            return;
        }
        self.next_periodic = None;
        for (&(period, phase), group) in &mut self.periodic {
            let next = group.next.get_or_insert_with(|| now + phase);
            if now >= *next {
                self.selected.extend_from_slice(&group.mappings);
                *next = next_tick(*next, period, now);
            }
            self.next_periodic = Some(self.next_periodic.map_or(*next, |old| old.min(*next)));
        }
    }

    pub(super) fn acquire(
        &mut self,
        core: &mut Core<'_>,
        timer: &Instant,
        running: bool,
        active: impl Fn() -> bool,
    ) -> Result<bool, String> {
        let now = Instant::now();
        self.acquire_at(
            now,
            now.saturating_duration_since(*timer).as_secs_f64(),
            running,
            active,
            |address| {
                core.read_word_32(address)
                    .map_err(|error| format!("读取 {address:#010x} 失败: {error}"))
            },
        )
    }

    /// Resolve the union of due slots once. No value is published until every
    /// word of this round is available, including unaligned multi-word values.
    fn acquire_at(
        &mut self,
        now: Instant,
        timestamp: f64,
        running: bool,
        active: impl Fn() -> bool,
        mut read: impl FnMut(u64) -> Result<u32, String>,
    ) -> Result<bool, String> {
        self.select(now, running);
        if self.selected.is_empty() {
            return Ok(false);
        }
        self.round = self.round.wrapping_add(1);
        for &id in &self.selected {
            for &slot_id in &self.mappings[id].slot_indices {
                let slot = &mut self.slots[slot_id];
                if slot.read_round != self.round {
                    if !active() {
                        return Ok(false);
                    }
                    slot.bytes = read(slot.address)?.to_le_bytes();
                    slot.read_round = self.round;
                }
            }
        }
        // This is the commit point. Never publish a prefix of a cancelled round.
        if !active() {
            return Ok(false);
        }
        for &id in &self.selected {
            let mapping = &mut self.mappings[id];
            let bytes = mapping.assemble(&self.slots);
            if running
                && let Some(stream) = &mut mapping.stream
                && stream.due(now)
            {
                stream.sink.push((timestamp, bytes));
            }
            for latest in &mut mapping.latest {
                if !running || latest.due(now) {
                    latest.sink.store(bytes, now);
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
