//! The only UI adapter allowed to see the live variable pool.
use super::super::plugin::*;
use super::FrameData;
use crate::model::{BindingId, LatestSample, SamplingDemand, SamplingRequest, VariablePool};
use std::collections::{HashMap, HashSet};

pub struct Bindings<'a>(pub(super) &'a mut VariablePool);
impl<'a> Bindings<'a> {
    pub fn new(pool: &'a mut VariablePool) -> Self {
        Self(pool)
    }
}

struct Subscription {
    variable: usize,
    selected: bool,
}

#[derive(Default)]
pub(super) struct Subscriptions {
    bindings: HashMap<BindingId, Subscription>,
    variables: HashSet<usize>,
    dirty: bool,
    pub skip: HashMap<usize, usize>,
}

impl Subscriptions {
    #[cfg(test)]
    pub fn binding_ids(&self) -> impl Iterator<Item = BindingId> + '_ {
        self.bindings.keys().copied()
    }
    pub fn pause_changed(&mut self) {
        self.dirty |= !self.bindings.is_empty();
    }
    pub fn select(&mut self, b: BindingId, selected: bool) {
        if let Some(entry) = self.bindings.get_mut(&b)
            && entry.selected != selected
        {
            entry.selected = selected;
            self.dirty = true;
        }
    }
    pub fn flush(&mut self, pool: &mut VariablePool, paused: bool) -> bool {
        if !std::mem::take(&mut self.dirty) {
            return false;
        }
        for (&id, entry) in &self.bindings {
            pool.set_binding_enabled(id, entry.selected && !paused);
        }
        true
    }
    pub fn ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.variables.iter().copied()
    }
    pub fn owns(&self, b: BindingId) -> bool {
        self.bindings.contains_key(&b)
    }
    pub fn remove(&mut self, b: BindingId) {
        if let Some(Subscription { variable: v, .. }) = self.bindings.remove(&b) {
            if !self.bindings.values().any(|entry| entry.variable == v) {
                self.variables.remove(&v);
                self.skip.remove(&v);
            }
            self.dirty = true;
        }
    }
    fn insert(&mut self, b: BindingId, id: usize, selected: bool) {
        self.bindings.insert(
            b,
            Subscription {
                variable: id,
                selected,
            },
        );
        self.variables.insert(id);
        self.dirty = true;
    }
    pub fn reader<'a>(&'a self, pool: &'a VariablePool) -> Reader<'a> {
        Reader { pool, subs: self }
    }
    pub fn frames<'a>(&'a self, frames: &'a FrameData) -> impl Frames + 'a {
        struct View<'a>(&'a Subscriptions, &'a FrameData);
        impl Frames for View<'_> {
            fn get(&self, id: &usize) -> Option<&[(f64, [u8; 8])]> {
                if !self.0.variables.contains(id) {
                    return None;
                }
                let values = self.1.get(id)?;
                Some(&values[self.0.skip.get(id).copied().unwrap_or(0).min(values.len())..])
            }
        }
        View(self, frames)
    }
    pub fn edit(
        &mut self,
        pool: &mut VariablePool,
        add: impl FnOnce(&mut dyn VariableBinder) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let mut scoped = Writer {
            pool,
            subs: self,
            added: Vec::new(),
        };
        let result = add(&mut scoped);
        if !matches!(result, Ok(true)) {
            for binding in scoped.added {
                scoped.subs.remove(binding);
                scoped.pool.unbind(binding);
            }
        }
        result
    }
    pub fn restore<'a>(&'a mut self, pool: &'a mut VariablePool) -> impl RestoreBindings + 'a {
        Writer {
            pool,
            subs: self,
            added: Vec::new(),
        }
    }
}

fn request(demand: SamplingDemand) -> SamplingRequest {
    match demand {
        SamplingDemand::FullSpeed => SamplingRequest::FULL_SPEED_STREAM,
        SamplingDemand::Periodic(hz) => SamplingRequest::periodic_latest(hz),
    }
}

fn info(pool: &VariablePool, id: usize) -> Option<VariableInfo<'_>> {
    let v = pool.get(id)?;
    Some(VariableInfo {
        name: &v.name,
        address: v.address,
        ext_type: v.ext_type,
        size: v.size,
        demand: v.effective_demand(),
    })
}
fn latest(pool: &VariablePool, id: BindingId) -> Option<LatestSample> {
    pool.get(pool.binding_var_id(id)?)?.latest(id)?.load()
}

pub(super) struct Reader<'a> {
    pool: &'a VariablePool,
    subs: &'a Subscriptions,
}
struct Writer<'a> {
    pool: &'a mut VariablePool,
    subs: &'a mut Subscriptions,
    added: Vec<BindingId>,
}

impl Samples for Reader<'_> {
    fn get(&self, id: usize) -> Option<VariableInfo<'_>> {
        if !self.subs.variables.contains(&id) {
            return None;
        }
        info(self.pool, id)
    }
    fn index_of(&self, id: usize) -> Option<usize> {
        self.subs
            .variables
            .contains(&id)
            .then(|| self.pool.index_of(id))?
    }
    fn latest(&self, id: BindingId) -> Option<LatestSample> {
        self.subs.owns(id).then(|| latest(self.pool, id))?
    }
}
impl Samples for Writer<'_> {
    fn get(&self, id: usize) -> Option<VariableInfo<'_>> {
        if !self.subs.variables.contains(&id) {
            return None;
        }
        info(self.pool, id)
    }
    fn index_of(&self, id: usize) -> Option<usize> {
        self.subs.reader(self.pool).index_of(id)
    }
    fn latest(&self, id: BindingId) -> Option<LatestSample> {
        self.subs.reader(self.pool).latest(id)
    }
}
impl VariableBinder for Writer<'_> {
    fn bind_candidate(
        &mut self,
        candidate: &VariableCandidate,
        demand: SamplingDemand,
    ) -> (usize, BindingId) {
        let (id, b) = self
            .pool
            .intern_and_bind(&candidate.to_spec(), true, request(demand));
        self.subs.insert(b, id, true);
        self.added.push(b);
        (id, b)
    }
}
impl RestoreBindings for Writer<'_> {
    fn id_at_index(&self, index: usize) -> Option<usize> {
        self.pool.id_at_index(index)
    }
    fn get(&self, id: usize) -> Option<VariableInfo<'_>> {
        info(self.pool, id)
    }
    fn bind(&mut self, id: usize, enabled: bool, demand: SamplingDemand) -> Option<BindingId> {
        let b = self.pool.bind(id, enabled, request(demand))?;
        self.subs.insert(b, id, enabled);
        Some(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    impl Frames for FrameData {
        fn get(&self, id: &usize) -> Option<&[(f64, [u8; 8])]> {
            self.get(id).map(Vec::as_slice)
        }
    }
    impl Samples for VariablePool {
        fn get(&self, id: usize) -> Option<VariableInfo<'_>> {
            info(self, id)
        }
        fn index_of(&self, id: usize) -> Option<usize> {
            self.index_of(id)
        }
        fn latest(&self, id: BindingId) -> Option<LatestSample> {
            latest(self, id)
        }
    }
    impl VariableBinder for VariablePool {
        fn bind_candidate(
            &mut self,
            candidate: &VariableCandidate,
            demand: SamplingDemand,
        ) -> (usize, BindingId) {
            self.intern_and_bind(&candidate.to_spec(), true, request(demand))
        }
    }
    impl RestoreBindings for VariablePool {
        fn id_at_index(&self, index: usize) -> Option<usize> {
            self.id_at_index(index)
        }
        fn get(&self, id: usize) -> Option<VariableInfo<'_>> {
            info(self, id)
        }
        fn bind(&mut self, id: usize, enabled: bool, demand: SamplingDemand) -> Option<BindingId> {
            self.bind(id, enabled, request(demand))
        }
    }
}
