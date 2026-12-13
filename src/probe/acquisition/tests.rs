use super::*;
use crate::model::{BindingId, SamplingRequest, ScalarType, VariableSpec};

fn signal(address: u64) -> VariableSpec {
    VariableSpec {
        name: format!("signal_{address}"),
        address,
        scalar_type: ScalarType::U32,
        size: 4,
    }
}

fn periodic(hz: u32) -> SamplingRequest {
    SamplingRequest::periodic_latest(hz.try_into().unwrap())
}

fn deliveries(pool: &VariablePool, binding: BindingId) -> u64 {
    let var = pool.get(pool.binding_var_id(binding).unwrap()).unwrap();
    var.latest(binding).unwrap().load().map_or(0, |s| s.version)
}

/// Advance a virtual clock without sleeping or touching hardware. Record every probe read.
fn tick(plan: &mut AcqPlan, start: Instant, ms: u64, running: bool) -> Vec<u64> {
    let mut reads = Vec::new();
    let elapsed = Duration::from_millis(ms);
    let acquired = plan
        .acquire_at(
            start + elapsed,
            elapsed.as_secs_f64(),
            running,
            || true,
            |address| {
                reads.push(address);
                Ok(ms as u32)
            },
        )
        .unwrap();
    assert_eq!(acquired, !reads.is_empty());
    reads
}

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
fn invalid_width_and_address_overflow_cannot_publish_a_partial_plan() {
    for (address, size) in [(0, 0), (0, 9), (u64::MAX - 2, 4)] {
        let mut pool = VariablePool::default();
        pool.intern_and_bind(
            &VariableSpec {
                size,
                ..signal(address)
            },
            true,
            periodic(10),
        );
        assert!(AcqPlan::from_pool(&pool).is_err());
    }
}

#[test]
fn table_only_reads_at_each_requested_frequency_even_at_60_hz() {
    let mut pool = VariablePool::default();
    let rates = [1, 7, 10, 60];
    let bindings = rates.map(|hz| {
        pool.intern_and_bind(&signal(u64::from(hz) * 4), true, periodic(hz))
            .1
    });
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    assert!(!plan.has_full_speed());
    let start = Instant::now();
    let mut reads = 0;
    for ms in 0..1000 {
        reads += tick(&mut plan, start, ms, true).len();
        assert!(plan.next_periodic().unwrap() > start + Duration::from_millis(ms));
    }
    assert_eq!(reads, 78);
    for (binding, rate) in bindings.into_iter().zip(rates) {
        assert_eq!(deliveries(&pool, binding), u64::from(rate));
    }
    for var in pool.iter() {
        assert!(var.stream_buffer().is_none());
    }
}

#[test]
fn shared_chart_and_table_get_independent_deliveries_without_extra_io() {
    let mut pool = VariablePool::default();
    let (id, chart) = pool.intern_and_bind(&signal(4), true, SamplingRequest::FULL_SPEED_STREAM);
    let (_, slow) = pool.intern_and_bind(&signal(4), true, periodic(3));
    let (_, fast) = pool.intern_and_bind(&signal(4), true, periodic(10));
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    assert!(plan.has_full_speed());
    assert!(plan.periodic.is_empty());
    let start = Instant::now();
    for ms in 0..1000 {
        if ms == 77 {
            plan.replace(AcqPlan::from_pool(&pool).unwrap());
        }
        assert_eq!(tick(&mut plan, start, ms, true), [4]);
    }
    let mut history = vec![];
    assert_eq!(
        pool.get(id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .drain_into(&mut history),
        1000
    );
    assert_eq!(deliveries(&pool, fast), 10);
    assert_eq!(deliveries(&pool, slow), 3);
    assert_eq!(
        pool.get(id)
            .unwrap()
            .latest(fast)
            .unwrap()
            .load()
            .unwrap()
            .bytes,
        history[900].1
    );

    pool.set_binding_enabled(chart, false);
    plan.replace(AcqPlan::from_pool(&pool).unwrap());
    assert!(!plan.has_full_speed());
    let reads: usize = (1000..2000)
        .map(|ms| tick(&mut plan, start, ms, true).len())
        .sum();
    assert_eq!(reads, 10);
    assert_eq!(deliveries(&pool, fast), 20);
    assert_eq!(deliveries(&pool, slow), 6);
    assert!(pool.get(id).unwrap().stream_buffer().is_none());

    pool.set_binding_enabled(chart, true);
    plan.replace(AcqPlan::from_pool(&pool).unwrap());
    assert_eq!(tick(&mut plan, start, 2000, true), [4]);
    assert_eq!(tick(&mut plan, start, 2001, true), [4]);
    pool.unbind(chart);
    pool.unbind(fast);
    pool.unbind(slow);
    plan.replace(AcqPlan::from_pool(&pool).unwrap());
    assert_eq!(plan.slot_count(), 0);
    assert!(tick(&mut plan, start, 2002, true).is_empty());
}

#[test]
fn chart_toggles_between_ticks_keep_the_table_deadline() {
    let mut pool = VariablePool::default();
    let (_, table) = pool.intern_and_bind(&signal(4), true, periodic(10));
    let (_, chart) = pool.intern_and_bind(&signal(4), false, SamplingRequest::FULL_SPEED_STREAM);
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    let start = Instant::now();
    assert_eq!(tick(&mut plan, start, 0, true), [4]);
    for ms in [10, 30, 50] {
        pool.set_binding_enabled(chart, true);
        plan.replace(AcqPlan::from_pool(&pool).unwrap());
        assert_eq!(tick(&mut plan, start, ms, true), [4]);
        assert_eq!(deliveries(&pool, table), 1);
        pool.set_binding_enabled(chart, false);
        plan.replace(AcqPlan::from_pool(&pool).unwrap());
        assert!(tick(&mut plan, start, ms + 5, true).is_empty());
    }
    assert_eq!(tick(&mut plan, start, 100, true), [4]);
    assert_eq!(deliveries(&pool, table), 2);
}

#[test]
fn late_ticks_skip_backlog_and_changes_to_other_rates_preserve_deadlines() {
    let mut pool = VariablePool::default();
    let (_, id) = pool.intern_and_bind(&signal(0), true, periodic(10));
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    let start = Instant::now();
    assert_eq!(tick(&mut plan, start, 0, true), [0]);
    assert!(tick(&mut plan, start, 99, true).is_empty());
    assert_eq!(tick(&mut plan, start, 365, true), [0]);
    assert_eq!(
        plan.next_periodic(),
        Some(start + Duration::from_millis(400))
    );
    pool.intern_and_bind(&signal(4), true, periodic(1));
    plan.replace(AcqPlan::from_pool(&pool).unwrap());
    assert_eq!(tick(&mut plan, start, 366, true), [4]);
    assert!(tick(&mut plan, start, 399, true).is_empty());
    assert_eq!(tick(&mut plan, start, 400, true), [0]);
    assert_eq!(deliveries(&pool, id), 3);
    pool.set_periodic_rate(id, 25.try_into().unwrap());
    plan.replace(AcqPlan::from_pool(&pool).unwrap());
    assert_eq!(tick(&mut plan, start, 420, true), [0]);
    assert!(tick(&mut plan, start, 459, true).is_empty());
    assert_eq!(tick(&mut plan, start, 460, true), [0]);
}

#[test]
fn overlapping_words_are_deduplicated_and_halt_never_writes_chart_samples() {
    let mut pool = VariablePool::default();
    let (id, _) = pool.intern_and_bind(&signal(0), true, SamplingRequest::FULL_SPEED_STREAM);
    let (table, binding) = pool.intern_and_bind(
        &VariableSpec {
            size: 2,
            scalar_type: ScalarType::U16,
            ..signal(3)
        },
        true,
        periodic(10),
    );
    pool.intern_and_bind(&signal(8), true, SamplingRequest::FULL_SPEED_STREAM);
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    assert_eq!(plan.slot_count(), 3);
    let start = Instant::now();
    let mut first = tick(&mut plan, start, 0, true);
    first.sort();
    assert_eq!(first, [0, 4, 8]);
    assert_eq!(tick(&mut plan, start, 10, true), [0, 8]);
    assert_eq!(tick(&mut plan, start, 20, false), [0, 4]);
    assert_eq!(deliveries(&pool, binding), 2);
    assert_eq!(
        pool.get(id)
            .unwrap()
            .stream_buffer()
            .unwrap()
            .drain_into(&mut vec![]),
        2
    );
    let latest = pool.get(table).unwrap().latest(binding).unwrap();
    assert_eq!(latest.load().unwrap().bytes[..2], [0, 20]);
    pool.set_binding_enabled(binding, false);
    plan.replace(AcqPlan::from_pool(&pool).unwrap());
    assert!(!plan.has_latest_slots());
}

#[test]
fn failed_second_word_cannot_publish_a_torn_value() {
    let mut pool = VariablePool::default();
    let (id, binding) = pool.intern_and_bind(&signal(3), true, periodic(10));
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    let now = Instant::now();
    assert!(
        plan.acquire_at(
            now,
            0.0,
            true,
            || true,
            |address| if address == 0 {
                Ok(u32::MAX)
            } else {
                Err("offline".into())
            }
        )
        .is_err()
    );
    assert_eq!(deliveries(&pool, binding), 0);
    plan.acquire_at(
        now + Duration::from_millis(100),
        0.1,
        true,
        || true,
        |address| Ok(if address == 0 { 0x11000000 } else { 0x443322 }),
    )
    .unwrap();
    assert_eq!(
        pool.get(id)
            .unwrap()
            .latest(binding)
            .unwrap()
            .load()
            .unwrap()
            .bytes[..4],
        [0x11, 0x22, 0x33, 0x44]
    );
}

#[test]
fn large_table_spreads_independent_reads_across_chart_rounds() {
    let mut pool = VariablePool::default();
    for i in 0..4 {
        pool.intern_and_bind(&signal(i * 4), true, SamplingRequest::FULL_SPEED_STREAM);
    }
    for i in 0..102 {
        pool.intern_and_bind(&signal((i + 2) * 4), true, periodic(10));
    }
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    let start = Instant::now();
    let counts: Vec<_> = (0..1000)
        .map(|ms| tick(&mut plan, start, ms, true).len())
        .collect();
    assert_eq!(counts.iter().sum::<usize>(), 5000);
    assert!(counts.into_iter().max().unwrap() < 20);
}

#[test]
fn stop_during_the_last_word_discards_both_delivery_modes() {
    let mut pool = VariablePool::default();
    let (id, b) = pool.intern_and_bind(&signal(3), true, periodic(10));
    pool.intern_and_bind(&signal(3), true, SamplingRequest::FULL_SPEED_STREAM);
    let mut plan = AcqPlan::from_pool(&pool).unwrap();
    let active = std::cell::Cell::new(true);
    let mut count = 0;
    let published = plan
        .acquire_at(
            Instant::now(),
            0.,
            true,
            || active.get(),
            |_| {
                count += 1;
                if count == 2 {
                    active.set(false);
                }
                Ok(u32::MAX)
            },
        )
        .unwrap();
    assert_eq!(count, 2);
    assert!(!published);
    assert_eq!(deliveries(&pool, b), 0);
    assert_eq!(
        pool.get(id).unwrap().stream_buffer().unwrap().discard_all(),
        0
    );
}

#[test]
fn retracing_detaches_old_plans_before_new_types_can_read_their_samples() {
    let mut pool = VariablePool::default();
    let (id, b) = pool.intern_and_bind(&signal(0), true, periodic(10));
    pool.intern_and_bind(&signal(0), true, SamplingRequest::FULL_SPEED_STREAM);
    let mut old = AcqPlan::from_pool(&pool).unwrap();
    let var = pool.iter_mut().next().unwrap();
    var.retire_deliveries();
    var.address = 8;
    let start = Instant::now();
    assert_eq!(tick(&mut old, start, 0, true), vec![0]);
    assert_eq!(deliveries(&pool, b), 0);
    let queue = pool.get(id).unwrap().stream_buffer().unwrap();
    assert_eq!(queue.discard_all(), 0);
    let mut new = AcqPlan::from_pool(&pool).unwrap();
    assert_eq!(tick(&mut new, start, 1, true), vec![8]);
    assert_eq!(deliveries(&pool, b), 1);
    assert_eq!(queue.discard_all(), 1);
}
