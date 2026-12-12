//! Exclusive work runs in the existing worker, outside the borrowed Core loop.
//! The HTTP task cannot issue raw probe commands or consume GUI events.
use super::*;
use crate::automation::{
    Result as Outcome,
    artifact::{self, Image},
    capture,
};
use crate::dwarf::model::ResolvedTarget;
use serde_json::{Value, json};
use source_step::target_state;
use std::ops::Range;

fn covers(outer: &Range<u64>, inner: &Range<u64>) -> bool {
    inner.start < inner.end && outer.start <= inner.start && inner.end <= outer.end
}

// Check every possible algorithm's touched sectors and pages. Gaps and
// unsupported geometry fail closed, even for a one-byte load segment.
fn footprint(base: u64, limit: u64, size: u64, part: &Range<u64>, allowed: &Range<u64>) -> bool {
    if size == 0 || part.start < base || part.end > limit || part.is_empty() {
        return false;
    }
    let aligned = base + (part.start - base) / size * size;
    let Some(end) = ((part.end - base).div_ceil(size))
        .checked_mul(size)
        .and_then(|v| v.checked_add(base))
    else {
        return false;
    };
    end <= limit && covers(allowed, &(aligned..end))
}

fn validate_flash(
    session: &Session,
    loader: &probe_rs::flashing::FlashLoader,
    banks: &[Range<u64>],
    address: u64,
) -> Outcome<()> {
    let target = session.target();
    if !loader.has_data_for_address(address) || !loader.has_data_for_address(address + 1) {
        return Err("checkpoint_outside_image");
    }
    for (start, bytes) in loader.data() {
        let end = start
            .checked_add(bytes.len() as u64)
            .ok_or("outside_flash")?;
        let span = start..end;
        let allowed = banks
            .iter()
            .find(|bank| covers(bank, &span))
            .ok_or("outside_flash")?;
        let mut found = false;
        for algo in &target.flash_algorithms {
            let p = &algo.flash_properties;
            let r = &p.address_range;
            if !covers(r, &span) {
                continue;
            }
            found = true;
            if !footprint(r.start, r.end, p.page_size.into(), &span, allowed) {
                return Err("page_outside_flash");
            }
            let mut pos = start;
            while pos < end {
                let sector = p
                    .sectors
                    .iter()
                    .filter(|s| s.address <= pos - r.start)
                    .max_by_key(|s| s.address)
                    .ok_or("invalid_geometry")?;
                let stop = p
                    .sectors
                    .iter()
                    .filter(|s| s.address > sector.address)
                    .map(|s| s.address)
                    .min()
                    .map_or(r.end, |v| r.start.saturating_add(v));
                let next = stop.min(end);
                if !footprint(
                    r.start + sector.address,
                    stop,
                    sector.size,
                    &(pos..next),
                    allowed,
                ) {
                    return Err("sector_outside_flash");
                }
                pos = next;
            }
        }
        if !found {
            return Err("no_flash_algorithm");
        }
    }
    Ok(())
}

// Cortex-M DFSR identifies a breakpoint but cannot identify its kind. Require
// a matching enabled FPB comparator and unchanged non-BKPT Thumb instruction.
// A generic Unknown halt, a watchpoint or a software trap never qualifies.
fn checkpoint_state(
    core: &mut probe_rs::Core<'_>,
    status: CoreStatus,
    address: u64,
    expected: u16,
) -> TargetState {
    if matches!(
        status,
        CoreStatus::Halted(HaltReason::Breakpoint(
            BreakpointCause::Hardware | BreakpointCause::Unknown
        ))
    ) {
        let installed =
            probe_rs::CoreInterface::hw_breakpoints(core).is_ok_and(|v| v.contains(&Some(address)));
        let actual = core
            .read_word_32(address & !3)
            .ok()
            .map(|v| (v >> ((address & 2) * 8)) as u16);
        if installed && actual == Some(expected) && expected & 0xff00 != 0xbe00 {
            return TargetState::Halted {
                reason: ModelHaltReason::HardwareBreakpoint,
            };
        }
        return TargetState::Halted {
            reason: ModelHaltReason::Unknown,
        };
    }
    target_state(status)
}

fn verdict(reason: TargetState, pc: Option<u64>, address: u64, timed_out: bool) -> Outcome<()> {
    if timed_out {
        return Err("timeout");
    }
    if !matches!(
        reason,
        TargetState::Halted {
            reason: ModelHaltReason::HardwareBreakpoint
        }
    ) {
        return Err("unexpected_stop");
    }
    if pc.map(|v| v & !1) != Some(address) {
        return Err("wrong_pc");
    }
    Ok(())
}

struct Reads {
    words: Vec<(u64, [u8; 4])>,
    mapping: Vec<(usize, usize, usize)>,
}
impl Reads {
    fn new(signals: &[ResolvedTarget]) -> Self {
        let mut words = Vec::new();
        let mut mapping = Vec::new();
        for v in signals {
            let start = v.address & !3;
            let offset = (v.address & 3) as usize;
            let len = v.size as usize;
            for i in 0..(offset + len).div_ceil(4) {
                words.push((start + 4 * i as u64, [0; 4]));
            }
        }
        words.sort_unstable();
        words.dedup();
        for v in signals {
            let idx = words
                .binary_search_by_key(&(v.address & !3), |x| x.0)
                .unwrap();
            mapping.push((idx, (v.address & 3) as usize, v.size as usize));
        }
        Self { words, mapping }
    }
    fn sample(&mut self, mut read: impl FnMut(u64) -> Outcome<u32>) -> Outcome<Vec<[u8; 8]>> {
        for (addr, bytes) in &mut self.words {
            *bytes = read(*addr)?.to_le_bytes();
        }
        Ok(self
            .mapping
            .iter()
            .map(|&(word, offset, len)| {
                let mut data = [0; 8];
                for (i, b) in data[..len].iter_mut().enumerate() {
                    *b = self.words[word + (offset + i) / 4].1[(offset + i) % 4]
                }
                data
            })
            .collect())
    }
}
impl ProbeWorker {
    pub(super) fn automate(
        &mut self,
        session: &mut Session,
        job: &Job,
        work: Work,
    ) -> Outcome<Value> {
        job.check()?;
        let target = &job.owner.target;
        if !self
            .observer
            .upgrade()
            .is_some_and(|c| Arc::ptr_eq(&c, &job.owner))
            || !session.target().name.eq_ignore_ascii_case(&target.chip)
        {
            return Err("target_changed");
        }
        if self.acquisition.is_requested() {
            return Err("acquisition_active");
        }
        let attached = crate::probe::adapter::target_memory(session.target());
        for (requested, actual) in [
            (&target.memory.ram, &attached.ram),
            (&target.memory.flash, &attached.flash),
        ] {
            if requested.is_empty()
                || requested
                    .iter()
                    .any(|r| !actual.iter().any(|a| covers(a, r)))
            {
                return Err("invalid_memory_map");
            }
        }
        match work {
            Work::Check(image) => self.deploy(session, job, *image),
            Work::Capture(req) => self.record(session, job, req),
        }
    }

    fn deploy(&mut self, session: &mut Session, job: &Job, image: Image) -> Outcome<Value> {
        let Image {
            bytes,
            model,
            index,
            address,
            signal,
            request,
        } = image;
        let code = ProgramCode::from_bytes(&bytes).map_err(|_| "invalid_code")?;
        let instruction = code
            .decode_instruction_at(address, Some(InstructionSet::Thumb2))
            .ok_or("invalid_checkpoint")?;
        let opcode = u16::from_le_bytes(
            instruction
                .raw_bytes
                .get(..2)
                .ok_or("invalid_checkpoint")?
                .try_into()
                .unwrap(),
        );
        if opcode & 0xff00 == 0xbe00 {
            return Err("software_breakpoint");
        }
        let debug = DebugInfo::from_raw(&bytes).map_err(|_| "invalid_debug_info")?;
        let index = SourceIndex::from_debug_index(index);
        let mut loader = session.target().flash_loader();
        loader
            .load_image(
                session,
                &mut std::io::Cursor::new(&bytes),
                probe_rs::flashing::Format::Elf(Default::default()),
                None,
            )
            .map_err(|_| "invalid_payload")?;
        validate_flash(session, &loader, &job.owner.target.memory.flash, address)?;
        job.check()?;
        {
            let mut core = session.core(0).map_err(|_| "core_unavailable")?;
            if !matches!(core.instruction_set(), Ok(InstructionSet::Thumb2)) {
                return Err("unsupported_isa");
            }
            if core
                .available_breakpoint_units()
                .map_err(|_| "breakpoint_unavailable")?
                == 0
            {
                return Err("breakpoint_unavailable");
            }
            job.phase("quiesce");
            job.check()?;
            if let Err(error) = self.disarm_breakpoints(Some(&mut core)) {
                self.publish_debug_error(None, error);
                return Err("breakpoint_cleanup_failed");
            }
            if let Err(e) = job.begin_flash() {
                self.reconcile_breakpoints(Some(&mut core));
                self.publish_debug(None);
                return Err(e);
            }
        }
        let generation = self.begin_image_change();
        let mut options = probe_rs::flashing::DownloadOptions::default();
        options.verify = true;
        options.do_chip_erase = false;
        if loader.commit(session, options).is_err() {
            self.emit(ProbeEvent::ImageChanged {
                generation,
                path: String::new(),
                model: None,
            });
            self.publish_debug(None);
            return Err("flash_unknown");
        }
        let path = request.artifact.path.clone();
        job.verified(&request.artifact.sha256, generation);
        self.program_path = Some(path.clone());
        self.debug_info = Some(debug);
        self.source_index = index;
        self.program_code = Some(code);
        self.remote_image = Some((model.clone(), job.owner.target.memory.ram.clone()));
        self.emit(ProbeEvent::ImageChanged {
            generation,
            path,
            model: Some(Box::new(model)),
        });
        self.publish_debug(None);
        job.phase("reset_halt");
        let mut core = session.core(0).map_err(|_| "core_unavailable")?;
        core.reset_and_halt(Duration::from_secs(1))
            .map_err(|_| "reset_failed")?;
        self.target_state = target_state(core.status().map_err(|_| "target_unknown")?);
        if !self.target_state.is_halted() {
            return Err("reset_failed");
        }
        self.verified_digest = Some(request.artifact.sha256.clone());
        self.debug_mode = DebugMode::Independent;
        self.breakpoint_capacity = core.available_breakpoint_units().ok();
        job.phase("arm");
        for view in self.breakpoints.values_mut() {
            if matches!(view.spec, BreakpointSpec::Instruction { .. }) {
                view.enabled = false;
            }
        }
        self.reconcile_breakpoints(Some(&mut core));
        if self.breakpoints.values().any(|v| v.enabled && !v.verified) {
            self.publish_stop(&mut core)?;
            return Err("breakpoint_install_failed");
        }
        if let Err(e) = job.check() {
            self.publish_stop(&mut core)?;
            return Err(e);
        }
        if self.hw_breakpoints.acquire(&mut core, address).is_err() {
            self.publish_stop(&mut core)?;
            return Err("breakpoint_install_failed");
        }
        self.temporary_breakpoint = Some(address);
        let result = self.wait_checkpoint(&mut core, job, &request, address, opcode, signal);
        if self.clear_temporary_breakpoint(&mut core).is_err() {
            job.phase("cleanup");
            self.publish_debug(None);
            return Err("breakpoint_cleanup_failed");
        }
        self.publish_debug(None);
        result
    }
    fn publish_stop(&mut self, core: &mut probe_rs::Core<'_>) -> Outcome<()> {
        self.stop_id = self.stop_id.wrapping_add(1);
        self.invalidate_halted_data();
        let result = self.refresh_halted_data(core);
        self.publish_debug(None);
        result.map_err(|_| "snapshot_failed")
    }
    fn wait_checkpoint(
        &mut self,
        core: &mut probe_rs::Core<'_>,
        job: &Job,
        req: &artifact::Check,
        address: u64,
        opcode: u16,
        signal: ResolvedTarget,
    ) -> Outcome<Value> {
        job.phase("run");
        if let Err(e) = job.check() {
            self.publish_stop(core)?;
            return Err(e);
        }
        let start = Instant::now();
        let timeout = Duration::from_millis(req.run_timeout_ms);
        core.run().map_err(|_| "run_failed")?;
        self.target_state = TargetState::Running;
        self.publish_debug(None);
        let reason = loop {
            let status = core.status().map_err(|_| "target_unknown")?;
            let stop = job
                .check()
                .err()
                .or_else(|| (start.elapsed() >= timeout).then_some("timeout"));
            if let Some(code) = stop {
                if !status.is_halted() {
                    core.halt(Duration::from_millis(500))
                        .map_err(|_| "target_unknown")?;
                }
                self.target_state = target_state(core.status().map_err(|_| "target_unknown")?);
                if !self.target_state.is_halted() {
                    return Err("target_unknown");
                }
                break Some(code);
            }
            self.target_state = checkpoint_state(core, status, address, opcode);
            if self.target_state.is_halted() {
                break None;
            }
            if self.target_state == TargetState::LockedUp {
                return Ok(json!({"status":"inconclusive","error_code":"locked_up"}));
            }
            thread::sleep(Duration::from_millis(1));
        };
        self.publish_stop(core)?;
        let mut stop = json!({"ref":job.stop_ref().ok_or("no_stop")?,"reason":format!("{:?}",self.target_state),"checkpoint_hit":false});
        if let Some(pc) = self.latest_pc {
            stop["pc"] = json!(format!("{pc:#x}"))
        }
        let failed = verdict(
            self.target_state,
            self.latest_pc,
            address,
            reason == Some("timeout"),
        )
        .err();
        if let Some(code) = reason.or(failed) {
            return Ok(
                json!({"status":if code=="cancelled"{"cancelled"}else{"inconclusive"},"error_code":code,"stop":stop}),
            );
        }
        job.phase("evaluate");
        job.check()?;
        let verify = |core: &mut probe_rs::Core<'_>| -> Outcome<()> {
            let pc: u64 = core
                .read_core_reg(core.program_counter().id())
                .and_then(|v: RegisterValue| v.try_into())
                .map_err(|_| "target_unknown")?;
            let status = core.status().map_err(|_| "target_unknown")?;
            verdict(
                checkpoint_state(core, status, address, opcode),
                Some(pc),
                address,
                false,
            )
        };
        verify(core)?;
        let mut reads = Reads::new(std::slice::from_ref(&signal));
        let data = reads.sample(|a| core.read_word_32(a).map_err(|_| "read_failed"))?;
        verify(core)?;
        let actual = artifact::integer(signal.scalar_type, data[0])
            .ok_or("invalid_symbol")?
            .to_string();
        stop["reason"] = json!("hardware_breakpoint");
        stop["checkpoint_hit"] = json!(true);
        stop["path"] = json!(req.checkpoint.path);
        stop["line"] = json!(req.checkpoint.line);
        Ok(json!({
            "phase":"evaluate",
            "status":if actual==req.expect.equals{"passed"}else{"failed"},
            "stop":stop,
            "observation":{
                "symbol":req.expect.symbol,"type":signal.scalar_type.label(),
                "expected":req.expect.equals,"actual":actual
            }
        }))
    }

    fn record(
        &mut self,
        session: &mut Session,
        job: &Job,
        req: capture::Request,
    ) -> Outcome<Value> {
        let (digest, generation) = job.identity()?;
        if self.verified_digest.as_ref() != Some(&digest) || generation != self.program_generation {
            return Err("stale_image");
        }
        let (model, ram) = self.remote_image.as_ref().ok_or("unverified_image")?;
        let banks = &job.owner.target.memory.ram;
        let permitted: Vec<_> = ram
            .iter()
            .flat_map(|original| {
                banks.iter().map(move |current| {
                    original.start.max(current.start)..original.end.min(current.end)
                })
            })
            .filter(|r| !r.is_empty())
            .collect();
        let signals = req
            .symbols
            .iter()
            .map(|n| artifact::signal(model, n, &permitted))
            .collect::<Outcome<Vec<_>>>()?;
        let mut reads = Reads::new(&signals);
        let mut core = session.core(0).map_err(|_| "core_unavailable")?;
        req.validate(job.stop_ref())?;
        let resume = req.start_mode == "resume";
        let status = core.status().map_err(|_| "target_unknown")?;
        if resume {
            let pc: u64 = core
                .read_core_reg(core.program_counter().id())
                .and_then(|v: RegisterValue| v.try_into())
                .map_err(|_| "target_unknown")?;
            if !status.is_halted() || Some(pc) != self.latest_pc {
                return Err("stale_stop");
            }
        } else if !matches!(status, CoreStatus::Running | CoreStatus::Sleeping) {
            return Err("not_running");
        }
        job.phase("capture");
        job.check()?;
        let mut writer =
            capture::Writer::open(&req, signals.iter().map(|v| v.scalar_type).collect())?;
        let interval = req.interval_us;
        let duration = req.duration_ms * 1000;
        let mut next = 0;
        let mut missed = 0;
        let start = Instant::now();
        let outcome = (|| -> Outcome<()> {
            job.check()?;
            if resume {
                core.run().map_err(|_| "run_failed")?;
                self.target_state = TargetState::Running;
                self.invalidate_halted_data();
                self.publish_debug(None);
            }
            loop {
                job.check()?;
                let now = start.elapsed().as_micros() as u64;
                if now >= duration {
                    missed += duration.saturating_sub(next).div_ceil(interval);
                    break;
                }
                if now < next {
                    thread::sleep(Duration::from_micros((next.min(duration) - now).min(2000)));
                    continue;
                }
                if !matches!(
                    core.status(),
                    Ok(CoreStatus::Running | CoreStatus::Sleeping)
                ) {
                    return Err("target_stopped");
                }
                let us = start.elapsed().as_micros() as u64;
                if us >= duration {
                    missed += duration.saturating_sub(next).div_ceil(interval);
                    break;
                }
                let skip = (us - next) / interval;
                missed += skip;
                next += (skip + 1) * interval;
                let data = reads.sample(|a| core.read_word_32(a).map_err(|_| "read_failed"))?;
                writer.push(us, data)?;
            }
            Ok(())
        })();
        let elapsed = start.elapsed().as_micros() as u64;
        let mut reason = outcome.err();
        if self.poll_target_status(&mut core).is_err() {
            reason = Some("target_unknown")
        } else if self.target_state.is_halted() && reason.is_none() {
            reason = Some("target_stopped")
        }
        writer.finish(elapsed, missed, reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_partial_pages_and_sectors_even_for_one_byte() {
        let span = 0x08000000..0x08100000;
        assert!(footprint(
            span.start,
            span.end,
            0x20000,
            &(0x08000003..0x08000004),
            &(0x08000000..0x08020000)
        ));
        assert!(!footprint(
            span.start,
            span.end,
            0x20000,
            &(0x08000003..0x08000004),
            &(0x08000000..0x0801ffff)
        ));
        assert!(!footprint(
            span.start,
            span.end,
            1024,
            &(0x080003ff..0x08000401),
            &(0x08000000..0x08000401)
        ));
        assert!(!footprint(
            0,
            u64::MAX,
            1024,
            &(u64::MAX - 1..u64::MAX),
            &(0..u64::MAX)
        ));
    }
    #[test]
    fn stops_require_new_hardware_hit_matching_normalized_pc_before_timeout() {
        let hit = TargetState::Halted {
            reason: ModelHaltReason::HardwareBreakpoint,
        };
        assert_eq!(verdict(hit, Some(0x101), 0x100, false), Ok(()));
        assert_eq!(verdict(hit, Some(0x100), 0x100, true), Err("timeout"));
        assert_eq!(verdict(hit, Some(0x102), 0x100, false), Err("wrong_pc"));
        for reason in [
            ModelHaltReason::SoftwareBreakpoint,
            ModelHaltReason::Exception,
            ModelHaltReason::Unknown,
            ModelHaltReason::Request,
            ModelHaltReason::Multiple,
        ] {
            assert!(verdict(TargetState::Halted { reason }, Some(0x100), 0x100, false).is_err());
        }
    }
    #[test]
    fn capture_reads_overlapping_slots_only_once_and_never_returns_a_torn_row() {
        use crate::{dwarf::model::NodeId, model::ScalarType};
        let signal = |address, size| ResolvedTarget {
            node_id: NodeId(0),
            canonical_name: String::new(),
            address,
            scalar_type: ScalarType::U32,
            size,
            array_indices: vec![],
        };
        let mut plan = Reads::new(&[signal(3, 8), signal(4, 2)]);
        let mut io = vec![];
        let samples = plan
            .sample(|a| {
                io.push(a);
                Ok(u32::from_le_bytes(std::array::from_fn(|i| {
                    a as u8 + i as u8
                })))
            })
            .unwrap();
        assert_eq!(io, [0, 4, 8]);
        assert_eq!(samples[0], [3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(samples[1], [4, 5, 0, 0, 0, 0, 0, 0]);
        assert!(
            plan.sample(|a| if a == 4 { Err("read_failed") } else { Ok(123) })
                .is_err()
        );
    }
}
