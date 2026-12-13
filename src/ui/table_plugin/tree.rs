use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

use crate::model::{BindingId, LatestSample, SamplingDemand};
use crate::tr;
use crate::ui::plugin::{RestoreBindings, Samples, VariableBinder, VariableCandidate};
use std::num::NonZeroU32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    None,
    Partial,
    All,
    Unavailable,
}

pub struct TableLeaf {
    pub variable_id: usize,
    pub binding_id: BindingId,
    pub enabled: bool,
    pub current_value: String,
    pub edit_buffer: String,
    pub sample_hz: u32,
    pub last_sample_at: Option<Instant>,
    pub measured_hz: Option<f64>,
    rate_window: Option<(u64, Instant)>,
    last_seen_version: u64,
}

pub const MAX_SAMPLE_HZ: u32 = 60;

pub fn sample_rate(hz: u32) -> NonZeroU32 {
    NonZeroU32::new(hz.clamp(1, MAX_SAMPLE_HZ)).unwrap()
}

impl TableLeaf {
    pub fn reset_rate(&mut self) {
        self.rate_window = None;
        self.measured_hz = None;
        self.last_sample_at = None;
    }

    // Version counts all deliveries, even when egui skips frames.
    fn observe(&mut self, sample: LatestSample) {
        self.last_seen_version = sample.version;
        self.last_sample_at = Some(sample.sampled_at);
        if let Some((version, start)) = self.rate_window {
            let elapsed = sample.sampled_at.saturating_duration_since(start);
            if elapsed < Duration::from_secs(1) {
                return;
            }
            self.measured_hz = Some((sample.version - version) as f64 / elapsed.as_secs_f64());
        }
        self.rate_window = Some((sample.version, sample.sampled_at));
    }
}

pub struct TableNode {
    pub id: u64,
    pub label: String,
    pub source_name: String,
    pub source_address: u64,
    pub expanded: bool,
    pub leaf: Option<TableLeaf>,
    pub children: Vec<TableNode>,
}

impl TableNode {
    pub fn from_candidate(
        candidate: &VariableCandidate,
        root_label: String,
        pool: &mut dyn VariableBinder,
        next_id: &mut u64,
    ) -> Result<Self, String> {
        let mut root = Self::build(candidate, pool, next_id);
        if root.leaf_count() == 0 {
            return Err(tr!(
                "{} 中没有可读取的标量字段",
                "{} has no readable scalar fields.",
                candidate.name
            ));
        }
        root.label = root_label;
        Ok(root)
    }

    fn build(
        candidate: &VariableCandidate,
        pool: &mut dyn VariableBinder,
        next_id: &mut u64,
    ) -> Self {
        let id = *next_id;
        *next_id = next_id.saturating_add(1);

        let leaf = candidate.is_readable().then(|| {
            let (variable_id, binding_id) = pool.bind_candidate(
                candidate,
                SamplingDemand::Periodic(sample_rate(default_sample_hz())),
            );
            TableLeaf {
                variable_id,
                binding_id,
                enabled: true,
                current_value: "--".to_owned(),
                edit_buffer: String::new(),
                sample_hz: default_sample_hz(),
                last_sample_at: None,
                measured_hz: None,
                rate_window: None,
                last_seen_version: 0,
            }
        });
        let children = candidate
            .children
            .iter()
            .map(|child| Self::build(child, pool, next_id))
            .collect();

        Self {
            id,
            label: candidate.label.clone(),
            source_name: candidate.name.clone(),
            source_address: candidate.address,
            expanded: !candidate.children.is_empty(),
            leaf,
            children,
        }
    }

    pub fn from_saved(
        saved: SavedTableNodeV2,
        pool: &mut dyn RestoreBindings,
        next_id: &mut u64,
    ) -> Result<Self, String> {
        let id = *next_id;
        *next_id = next_id.saturating_add(1);
        let mut source_name = saved.source_name;
        let mut source_address = saved.source_address;
        let leaf = match saved.leaf {
            Some(saved_leaf) => {
                let variable_id = pool.id_at_index(saved_leaf.pool_index).ok_or_else(|| {
                    tr!(
                        "表格节点 \"{}\" 引用的变量索引 {} 超出范围",
                        "Table node \"{}\" references out-of-range pool index {}.",
                        saved.label,
                        saved_leaf.pool_index
                    )
                })?;
                if let Some(variable) = pool.get(variable_id) {
                    source_name = variable.name.to_owned();
                    source_address = variable.address;
                }
                let binding_id = pool
                    .bind(
                        variable_id,
                        saved_leaf.enabled,
                        SamplingDemand::Periodic(sample_rate(saved_leaf.sample_hz)),
                    )
                    .ok_or_else(|| {
                        tr!(
                            "表格变量 \"{}\" 绑定失败",
                            "Table variable \"{}\" could not be bound.",
                            saved.label
                        )
                    })?;
                Some(TableLeaf {
                    variable_id,
                    binding_id,
                    enabled: saved_leaf.enabled,
                    current_value: "--".to_owned(),
                    edit_buffer: String::new(),
                    sample_hz: sample_rate(saved_leaf.sample_hz).get(),
                    last_sample_at: None,
                    measured_hz: None,
                    rate_window: None,
                    last_seen_version: 0,
                })
            }
            None => None,
        };
        let children = saved
            .children
            .into_iter()
            .map(|child| Self::from_saved(child, pool, next_id))
            .collect::<Result<Vec<_>, _>>()?;

        Ok(Self {
            id,
            label: saved.label,
            source_name,
            source_address,
            expanded: saved.expanded,
            leaf,
            children,
        })
    }

    pub fn to_saved(&self, pool: &dyn Samples) -> SavedTableNodeV2 {
        let leaf = self.leaf.as_ref().and_then(|leaf| {
            let pool_index = pool.index_of(leaf.variable_id)?;
            Some(SavedTableLeafV2 {
                pool_index,
                enabled: leaf.enabled,
                sample_hz: leaf.sample_hz,
            })
        });
        SavedTableNodeV2 {
            label: self.label.clone(),
            source_name: self.live_name(pool).to_owned(),
            source_address: self.live_address(pool),
            expanded: self.expanded,
            leaf,
            children: self
                .children
                .iter()
                .map(|child| child.to_saved(pool))
                .collect(),
        }
    }

    pub fn leaf_count(&self) -> usize {
        usize::from(self.leaf.is_some()) + self.children.iter().map(Self::leaf_count).sum::<usize>()
    }

    pub fn check_state(&self) -> CheckState {
        let (enabled, total) = self.enabled_counts();
        match (enabled, total) {
            (_, 0) => CheckState::Unavailable,
            (0, _) => CheckState::None,
            (enabled, total) if enabled == total => CheckState::All,
            _ => CheckState::Partial,
        }
    }

    fn enabled_counts(&self) -> (usize, usize) {
        let (mut enabled, mut total) = self
            .leaf
            .as_ref()
            .map(|leaf| (usize::from(leaf.enabled), 1))
            .unwrap_or((0, 0));
        for child in &self.children {
            let (child_enabled, child_total) = child.enabled_counts();
            enabled += child_enabled;
            total += child_total;
        }
        (enabled, total)
    }

    pub fn set_enabled_recursive(&mut self, enabled: bool, changes: &mut Vec<(BindingId, bool)>) {
        if let Some(leaf) = &mut self.leaf
            && leaf.enabled != enabled
        {
            leaf.enabled = enabled;
            changes.push((leaf.binding_id, enabled));
        }
        for child in &mut self.children {
            child.set_enabled_recursive(enabled, changes);
        }
    }

    pub fn collect_removals(&self, removals: &mut Vec<BindingId>) {
        if let Some(leaf) = &self.leaf {
            removals.push(leaf.binding_id);
        }
        for child in &self.children {
            child.collect_removals(removals);
        }
    }

    pub fn live_name<'a>(&'a self, pool: &'a dyn Samples) -> &'a str {
        if let Some(leaf) = &self.leaf
            && let Some(variable) = pool.get(leaf.variable_id)
        {
            return variable.name;
        }
        self.source_name.as_str()
    }

    pub fn live_address(&self, pool: &dyn Samples) -> u64 {
        if let Some(leaf) = &self.leaf
            && let Some(variable) = pool.get(leaf.variable_id)
        {
            return variable.address;
        }
        self.source_address
    }

    pub fn update_values(&mut self, pool: &dyn Samples) {
        if let Some(leaf) = &mut self.leaf {
            if !leaf.enabled {
                leaf.reset_rate();
            } else if let Some(variable) = pool.get(leaf.variable_id)
                && let Some(sample) = pool.latest(leaf.binding_id)
                && sample.version > leaf.last_seen_version
            {
                leaf.observe(sample);
                variable
                    .ext_type
                    .format_le_into(&sample.bytes, &mut leaf.current_value);
            }
        }
        for child in &mut self.children {
            child.update_values(pool);
        }
    }

    pub fn reset_values(&mut self) {
        if let Some(leaf) = &mut self.leaf {
            leaf.current_value.clear();
            leaf.current_value.push_str("--");
            leaf.reset_rate();
            // Preserve `last_seen_version` so already-consumed seqlock snapshots
            // cannot resurrect on the next update frame before a fresh write arrives.
        }
        for child in &mut self.children {
            child.reset_values();
        }
    }

    pub fn matches_root(&self, candidate: &VariableCandidate, pool: &dyn Samples) -> bool {
        self.live_name(pool) == candidate.name && self.live_address(pool) == candidate.address
    }
}

#[derive(Serialize, Deserialize)]
pub struct SavedTableNodeV2 {
    pub label: String,
    pub source_name: String,
    #[serde(default)]
    pub source_address: u64,
    #[serde(default = "default_expanded")]
    pub expanded: bool,
    pub leaf: Option<SavedTableLeafV2>,
    #[serde(default)]
    pub children: Vec<SavedTableNodeV2>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedTableLeafV2 {
    pub pool_index: usize,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub sample_hz: u32,
}

fn default_enabled() -> bool {
    true
}

fn default_expanded() -> bool {
    true
}

fn default_sample_hz() -> u32 {
    10
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::model::ScalarType;
    use crate::model::VariablePool;
    use crate::ui::plugin::VariableCandidate;

    use super::{CheckState, TableNode};

    fn leaf(name: &str, address: u64) -> VariableCandidate {
        VariableCandidate {
            label: name.to_owned(),
            name: name.to_owned(),
            address,
            ext_type: ScalarType::U32,
            size: 4,
            children: Vec::new(),
        }
    }

    #[test]
    fn parent_check_state_tracks_individual_children() {
        let candidate = VariableCandidate {
            label: "root".to_owned(),
            name: "root".to_owned(),
            address: 0x2000_0000,
            ext_type: ScalarType::Other,
            size: 8,
            children: vec![leaf("root.a", 0x2000_0000), leaf("root.b", 0x2000_0004)],
        };
        let mut pool = VariablePool::default();
        let mut next_id = 0;
        let mut root =
            TableNode::from_candidate(&candidate, "root".to_owned(), &mut pool, &mut next_id)
                .unwrap();

        assert_eq!(root.check_state(), CheckState::All);
        let mut changes = Vec::new();
        root.children[0].set_enabled_recursive(false, &mut changes);
        assert_eq!(root.check_state(), CheckState::Partial);
        root.set_enabled_recursive(false, &mut changes);
        assert_eq!(root.check_state(), CheckState::None);
        assert_eq!(changes.len(), 2);
    }

    #[test]
    fn retraced_leaf_accepts_the_first_new_sample() {
        let mut pool = VariablePool::default();
        let mut root =
            TableNode::from_candidate(&leaf("v", 0x20000000), "v".into(), &mut pool, &mut 0)
                .unwrap();
        let row = root.leaf.as_ref().unwrap();
        let (id, b) = (row.variable_id, row.binding_id);
        let now = Instant::now();
        let publish = |pool: &VariablePool, byte| {
            pool.get(id)
                .unwrap()
                .latest(b)
                .unwrap()
                .store([byte; 8], now)
        };
        publish(&pool, 1);
        publish(&pool, 2);
        root.update_values(&pool);
        let before = root.leaf.as_ref().unwrap().last_seen_version;
        assert_eq!(before, 2);
        pool.get_mut(id).unwrap().retire_deliveries();
        assert!(pool.get(id).unwrap().latest(b).unwrap().load().is_none());
        publish(&pool, 3);
        root.update_values(&pool);
        let current = root.leaf.as_ref().unwrap();
        assert_eq!(current.last_seen_version, before + 1);
        assert_eq!(current.current_value, "0x03030303 (50529027)");
    }

    #[test]
    fn leaf_only_consumes_its_own_mailbox_when_enabled() {
        let mut pool = VariablePool::default();
        let mut root = TableNode::from_candidate(
            &leaf("value", 0x2000_0000),
            "value".into(),
            &mut pool,
            &mut 0,
        )
        .unwrap();
        let row = root.leaf.as_mut().unwrap();
        pool.bind(
            row.variable_id,
            true,
            crate::model::SamplingRequest::FULL_SPEED_STREAM,
        )
        .unwrap();
        let variable = pool.get(row.variable_id).unwrap();
        let latest = variable.latest(row.binding_id).unwrap();
        variable.stream_buffer().unwrap().push((0.0, [99; 8]));
        root.update_values(&pool);
        assert_eq!(root.leaf.as_ref().unwrap().current_value, "--");
        root.leaf.as_mut().unwrap().enabled = false;
        latest.store(3_u64.to_le_bytes(), Instant::now());
        root.update_values(&pool);
        assert_eq!(root.leaf.as_ref().unwrap().current_value, "--");
        root.leaf.as_mut().unwrap().enabled = true;
        root.update_values(&pool);
        assert_eq!(root.leaf.as_ref().unwrap().current_value, "0x00000003 (3)");
    }

    #[test]
    fn measured_rate_counts_worker_samples_even_when_the_ui_skips_frames() {
        let mut pool = VariablePool::default();
        let mut root = TableNode::from_candidate(
            &leaf("value", 0x2000_0000),
            "value".into(),
            &mut pool,
            &mut 0,
        )
        .unwrap();
        let row = root.leaf.as_ref().unwrap();
        let latest = pool
            .get(row.variable_id)
            .unwrap()
            .latest(row.binding_id)
            .unwrap();
        let now = Instant::now();
        latest.store([1; 8], now);
        root.update_values(&pool);
        for i in 1..=10 {
            latest.store([2; 8], now + Duration::from_millis(i * 100));
        }
        root.update_values(&pool);
        assert_eq!(root.leaf.unwrap().measured_hz, Some(10.0));
    }

    #[test]
    fn restores_individual_enabled_states() {
        let first = leaf("root.a", 0x2000_0000);
        let second = leaf("root.b", 0x2000_0004);
        let candidate = VariableCandidate {
            label: "root".to_owned(),
            name: "root".to_owned(),
            address: 0x2000_0000,
            ext_type: ScalarType::Other,
            size: 8,
            children: vec![first.clone(), second.clone()],
        };
        let mut pool = VariablePool::default();
        let mut next_id = 0;
        let mut root =
            TableNode::from_candidate(&candidate, "root".to_owned(), &mut pool, &mut next_id)
                .unwrap();
        root.children[0].leaf.as_mut().unwrap().enabled = false;
        root.children[0].leaf.as_mut().unwrap().sample_hz = 25;
        let saved = root.to_saved(&pool);

        let mut restored_pool = VariablePool::default();
        restored_pool.add(&first.to_spec());
        restored_pool.add(&second.to_spec());
        let mut restored_id = 0;
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(json["children"][0]["leaf"]["sample_hz"], 25);
        let saved = serde_json::from_value(json).unwrap();
        let restored = TableNode::from_saved(saved, &mut restored_pool, &mut restored_id).unwrap();

        assert_eq!(restored.check_state(), CheckState::Partial);
        assert!(!restored.children[0].leaf.as_ref().unwrap().enabled);
        assert_eq!(restored.children[0].leaf.as_ref().unwrap().sample_hz, 25);
        assert!(restored.children[1].leaf.as_ref().unwrap().enabled);
        assert_eq!(
            restored_pool
                .iter()
                .map(|variable| variable.active_readers())
                .sum::<usize>(),
            1
        );
    }

    #[test]
    fn restored_rate_is_applied_when_a_disabled_binding_is_enabled() {
        let mut pool = VariablePool::default();
        let candidate = leaf("value", 0x2000_0000);
        let root =
            TableNode::from_candidate(&candidate, "value".into(), &mut pool, &mut 0).unwrap();
        let mut saved = root.to_saved(&pool);
        saved.leaf.as_mut().unwrap().sample_hz = 25;
        saved.leaf.as_mut().unwrap().enabled = false;
        let mut restored_pool = VariablePool::default();
        let id = restored_pool.add(&candidate.to_spec());
        let row = TableNode::from_saved(saved, &mut restored_pool, &mut 0)
            .unwrap()
            .leaf
            .unwrap();
        assert_eq!(restored_pool.get(id).unwrap().effective_demand(), None);
        restored_pool.set_binding_enabled(row.binding_id, true);
        assert_eq!(
            restored_pool.get(id).unwrap().effective_demand(),
            Some(crate::model::SamplingDemand::Periodic(super::sample_rate(
                25
            )))
        );
    }

    #[test]
    fn reset_values_does_not_resurrect_stale_latest_value() {
        let candidate = leaf("value", 0x2000_0000);
        let mut pool = VariablePool::default();
        let mut next_id = 0;
        let mut root =
            TableNode::from_candidate(&candidate, "value".to_owned(), &mut pool, &mut next_id)
                .unwrap();
        let variable_id = root.leaf.as_ref().unwrap().variable_id;

        let latest = pool
            .get(variable_id)
            .unwrap()
            .latest(root.leaf.as_ref().unwrap().binding_id)
            .unwrap();
        latest.store(42_u64.to_le_bytes(), Instant::now());
        root.update_values(&pool);
        assert_eq!(root.leaf.as_ref().unwrap().current_value, "0x0000002A (42)");

        // Reset clears display without resetting `last_seen_version`; the old
        // snapshot must NOT reappear until a newer write arrives.
        root.reset_values();
        assert_eq!(root.leaf.as_ref().unwrap().current_value, "--");
        root.update_values(&pool);
        assert_eq!(root.leaf.as_ref().unwrap().current_value, "--");

        latest.store(99_u64.to_le_bytes(), Instant::now());
        root.update_values(&pool);
        assert_eq!(root.leaf.as_ref().unwrap().current_value, "0x00000063 (99)");
    }

    #[test]
    fn live_address_reflects_pool_updates_after_retrace() {
        let candidate = leaf("sensor", 0x2000_0010);
        let mut pool = VariablePool::default();
        let mut next_id = 0;
        let root =
            TableNode::from_candidate(&candidate, "sensor".to_owned(), &mut pool, &mut next_id)
                .unwrap();
        let var_id = root.leaf.as_ref().unwrap().variable_id;
        pool.get_mut(var_id).unwrap().address = 0x2000_0040;

        assert_eq!(root.live_address(&pool), 0x2000_0040);
        assert!(root.matches_root(&leaf("sensor", 0x2000_0040), &pool));
        assert!(!root.matches_root(&leaf("sensor", 0x2000_0010), &pool));
    }
}
