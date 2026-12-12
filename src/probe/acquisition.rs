use crate::model::{LatestValue, RingBuffer, VariablePool};
use probe_rs::{Core, MemoryInterface};
use std::sync::Arc;
use std::time::Instant;

/// A single 32-bit aligned probe read slot.
/// Deduplicated: multiple variables may share the same address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcqSlot {
    pub address: u64,
    pub needed_for_latest: bool,
}

/// Maps one PooledVariable to its set of AcqSlots.
pub struct VarSlotMapping {
    pub slot_indices: Vec<usize>,
    pub size: u32,
    /// Byte offset of the variable's address within the first 32-bit slot.
    pub byte_offset: usize,
    pub incoming: Arc<RingBuffer<(f64, [u8; 8])>>,
    pub latest: Arc<LatestValue>,
    pub stream_enabled: bool,
    pub latest_enabled: bool,
}

/// Validated acquisition schedule pairing deduplicated 32-bit read slots with
/// per-variable assembly mappings.
#[derive(Default)]
pub(super) struct AcqPlan {
    slots: Vec<AcqSlot>,
    slot_values: Vec<[u8; 4]>,
    var_mappings: Vec<VarSlotMapping>,
    has_latest_slots: bool,
}

impl AcqPlan {
    pub fn new(slots: Vec<AcqSlot>, var_mappings: Vec<VarSlotMapping>) -> Result<Self, String> {
        for mapping in &var_mappings {
            if mapping.byte_offset > 3 {
                return Err(format!("非法采集字节偏移: {}", mapping.byte_offset));
            }
            for &slot_index in &mapping.slot_indices {
                let Some(slot) = slots.get(slot_index) else {
                    return Err(format!(
                        "采集槽位索引 {slot_index} 越界（共 {} 个槽位）",
                        slots.len()
                    ));
                };
                if mapping.latest_enabled && !slot.needed_for_latest {
                    return Err(format!(
                        "Latest 映射引用的槽位 {slot_index} 未标记 needed_for_latest"
                    ));
                }
            }
        }
        let has_latest_slots = slots.iter().any(|slot| slot.needed_for_latest);
        let slot_values = vec![[0; 4]; slots.len()];
        Ok(Self {
            slots,
            slot_values,
            var_mappings,
            has_latest_slots,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn has_latest_slots(&self) -> bool {
        self.has_latest_slots
    }

    /// Two-phase acquisition using a live borrowed `Core`:
    /// 1. Read all required 32-bit slots into the reusable `slot_values` array.
    /// 2. Assemble per-variable values from slots and push to stream / latest sinks.
    ///
    /// Returns `Ok(true)` only when at least one probe read actually succeeded,
    /// and `Ok(false)` when no probe I/O was needed (e.g. halted target with
    /// stream-only slots).
    pub fn acquire(
        &mut self,
        core: &mut Core<'_>,
        timer: &Instant,
        publish_stream: bool,
    ) -> Result<bool, String> {
        if self.slots.is_empty() || (!publish_stream && !self.has_latest_slots) {
            return Ok(false);
        }
        let ts = timer.elapsed().as_secs_f64();
        let mut performed_read = false;
        for (index, slot) in self.slots.iter().enumerate() {
            if !publish_stream && !slot.needed_for_latest {
                continue;
            }
            match core.read_word_32(slot.address) {
                Ok(value) => {
                    self.slot_values[index] = value.to_le_bytes();
                    performed_read = true;
                }
                Err(error) => {
                    return Err(format!("读取 {:#010x} 失败: {error}", slot.address));
                }
            }
        }
        if !performed_read {
            return Ok(false);
        }

        for mapping in &self.var_mappings {
            if !(mapping.latest_enabled || (publish_stream && mapping.stream_enabled)) {
                continue;
            }
            let mut val = [0u8; 8];
            let mut pos: usize = 0;
            let size = (mapping.size as usize).min(8);
            for (i, &slot_index) in mapping.slot_indices.iter().enumerate() {
                let sv = &self.slot_values[slot_index];
                if i == 0 {
                    let start = mapping.byte_offset.min(3);
                    let copy_len = (4 - start).min(size - pos);
                    val[pos..pos + copy_len].copy_from_slice(&sv[start..start + copy_len]);
                    pos += copy_len;
                } else {
                    let copy_len = 4.min(size - pos);
                    val[pos..pos + copy_len].copy_from_slice(&sv[..copy_len]);
                    pos += copy_len;
                }
                if pos >= size {
                    break;
                }
            }
            if publish_stream && mapping.stream_enabled {
                let _ = mapping.incoming.push((ts, val));
            }
            if mapping.latest_enabled {
                mapping.latest.store(val);
            }
        }
        Ok(true)
    }
}

impl AcqPlan {
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn from_pool(pool: &VariablePool) -> Result<Self, String> {
        let mut slot_map: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
        let mut slots: Vec<AcqSlot> = Vec::new();
        let mut mappings: Vec<VarSlotMapping> = Vec::new();

        for var in pool.iter() {
            if var.active_readers() == 0 {
                continue;
            }
            let addrs = Self::slot_addresses(var.address, var.size);
            let byte_offset = (var.address & 3) as usize;
            let mut slot_indices: Vec<usize> = Vec::with_capacity(addrs.len());
            for addr in addrs {
                let slot_index = if let Some(&index) = slot_map.get(&addr) {
                    index
                } else {
                    let index = slots.len();
                    slots.push(AcqSlot {
                        address: addr,
                        needed_for_latest: var.latest_readers() > 0,
                    });
                    slot_map.insert(addr, index);
                    index
                };
                if var.latest_readers() > 0 {
                    slots[slot_index].needed_for_latest = true;
                }
                slot_indices.push(slot_index);
            }
            mappings.push(VarSlotMapping {
                slot_indices,
                size: var.size,
                byte_offset,
                incoming: var.incoming.clone(),
                latest: var.latest.clone(),
                stream_enabled: var.stream_readers() > 0,
                latest_enabled: var.latest_readers() > 0,
            });
        }

        Self::new(slots, mappings)
    }

    /// Calculate the set of 32-bit aligned addresses covering `[address, address + size)`.
    /// Size is capped at 8 bytes (the maximum pooled scalar width).
    pub fn slot_addresses(address: u64, size: u32) -> Vec<u64> {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slot_addresses_handles_zero_size_and_high_addresses_without_wrapping() {
        assert!(AcqPlan::slot_addresses(0x2000_0001, 0).is_empty());
        assert_eq!(
            AcqPlan::slot_addresses(0x2000_0003, 4),
            vec![0x2000_0000, 0x2000_0004]
        );
        assert_eq!(AcqPlan::slot_addresses(u64::MAX - 2, 4), vec![u64::MAX - 3]);
    }

    #[test]
    fn acq_plan_validates_slot_indices_and_latest_flags() {
        let valid_mapping = || VarSlotMapping {
            slot_indices: vec![0],
            size: 4,
            byte_offset: 0,
            incoming: Arc::new(RingBuffer::new()),
            latest: Arc::new(LatestValue::default()),
            stream_enabled: true,
            latest_enabled: true,
        };

        assert!(AcqPlan::new(Vec::new(), vec![valid_mapping()]).is_err());
        assert!(
            AcqPlan::new(
                vec![AcqSlot {
                    address: 0x2000_0000,
                    needed_for_latest: false,
                }],
                vec![valid_mapping()],
            )
            .is_err()
        );
        let plan = AcqPlan::new(
            vec![AcqSlot {
                address: 0x2000_0000,
                needed_for_latest: true,
            }],
            vec![valid_mapping()],
        )
        .expect("valid acquisition plan");
        assert!(plan.has_latest_slots());
        assert!(!plan.is_empty());
    }
}
