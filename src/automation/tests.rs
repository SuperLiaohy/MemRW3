use super::*;
use crate::model::{HaltReason, ScalarType};
use std::sync::mpsc::channel;

fn target() -> Target {
    Target {
        chip: "test".into(),
        memory: TargetMemory {
            flash: std::iter::once(0x08000000..0x08100000).collect(),
            ram: std::iter::once(0x20000000..0x20010000).collect(),
        },
    }
}
fn check(c: &Controller, id: &str, path: &std::path::Path) -> Value {
    json!({"session_id":c.id,"state_token":c.describe()["state_token"],"operation_id":id,
        "artifact":{"path":path,"sha256":"0".repeat(64)},"expect":{"symbol":"result","equals":"42"},
        "checkpoint":{"path":"main.c","line":4},"run_timeout_ms":50})
}
fn lookup(c: &Arc<Controller>, id: &str) -> Value {
    c.call(
        "memrw_result",
        json!({"session_id":c.id,"operation_id":id,"wait_ms":5000}),
    )
    .unwrap()
}
fn activate(c: &Arc<Controller>) {
    let (snapshot, digest) = {
        let state = c.state.lock().unwrap();
        (state.snapshot.clone(), state.digest.clone())
    };
    c.prepare_control().unwrap().complete(snapshot, digest);
    assert_eq!(c.status().state, AgentState::Ready);
}

fn fixture() -> (Arc<Controller>, std::sync::mpsc::Receiver<(Job, Work)>) {
    let (tx, rx) = channel();
    let c = Controller::new(
        target(),
        Default::default(),
        Default::default(),
        Box::new(move |job, work| tx.send((job, work)).unwrap()),
        Box::new(|| {}),
    );
    activate(&c);
    c.state.lock().unwrap().digest = Some("1".repeat(64));
    (c, rx)
}
fn capture(c: &Controller, id: &str) -> Value {
    json!({"session_id":c.id,"state_token":c.describe()["state_token"],"operation_id":id,"output_path":std::env::current_dir().unwrap().join("target/run.csv"),"symbols":["x"],"duration_ms":20,"interval_us":10,"start_mode":"running"})
}
#[test]
fn retries_are_idempotent_and_cancel_is_specific_to_the_job() {
    let (c, rx) = fixture();
    let args = capture(&c, "one");
    let submit = |v| c.call("memrw_csv_start", v).unwrap();
    assert_eq!(submit(args.clone())["accepted"], true);
    let (job, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(submit(args.clone())["accepted"], true);
    assert!(rx.try_recv().is_err());
    assert_eq!(
        submit(capture(&c, "one"))["error_code"],
        "operation_id_conflict"
    );
    assert_eq!(submit(capture(&c, "two"))["error_code"], "busy");
    assert!(
        c.call(
            "memrw_cancel",
            json!({"session_id":c.id,"operation_id":"two"})
        )
        .is_err()
    );
    assert!(job.check().is_ok());
    c.call(
        "memrw_cancel",
        json!({"session_id":c.id,"operation_id":"one"}),
    )
    .unwrap();
    job.finish(Err("cancelled"));
    assert_eq!(lookup(&c, "one")["status"], "cancelled");
    assert_eq!(submit(args)["accepted"], true);
    assert!(rx.try_recv().is_err());
    let stale = capture(&c, "three");
    c.observe(DebugSnapshot {
        stop_id: 8,
        ..Default::default()
    });
    assert_eq!(submit(stale)["error_code"], "stale_state");
    c.acquisition.start(false);
    c.acquisition.suspend();
    assert_eq!(
        submit(capture(&c, "four"))["error_code"],
        "acquisition_active"
    );
    c.revoke();
    assert_eq!(submit(capture(&c, "five"))["error_code"], "not_authorized");
}

#[test]
fn disconnected_or_dropped_worker_cannot_leave_permanent_pending_state() {
    let (c, rx) = fixture();
    c.call("memrw_csv_start", capture(&c, "one")).unwrap();
    let (job, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    c.disconnected();
    assert!(job.check().is_err());
    drop(job);
    assert_eq!(lookup(&c, "one")["error_code"], "worker_stopped");
    assert!(!c.blocks_gui(0));
    assert!(c.describe()["stop_ref"].is_null());
}

#[test]
fn session_distinguishes_target_execution_from_gui_sampling() {
    let (c, _) = fixture();
    c.observe(DebugSnapshot {
        target_state: TargetState::Running,
        mode: DebugMode::Agent,
        ..Default::default()
    });
    let state = c.describe();
    assert_eq!(state["target_state"], "running");
    assert_eq!(state["acquisition_running"], false);
    assert_eq!(state["acquisition_requested"], false);
    assert!(state.get("running").is_none());
    c.revoke();
    assert!(c.blocks_gui(0));
    c.observe(DebugSnapshot {
        revision: 1,
        target_state: TargetState::Running,
        ..Default::default()
    });
    assert!(!c.blocks_gui(1));
    assert_eq!(c.describe()["debug_active"], false);
    c.acquisition.start(false);
    assert_eq!(c.describe()["acquisition_running"], true);
    c.acquisition.suspend();
    let state = c.describe();
    assert_eq!(state["acquisition_requested"], true);
    assert_eq!(state["acquisition_running"], false);
}

#[test]
fn inspect_never_exposes_a_previous_stop_or_an_absolute_path() {
    let (c, _) = fixture();
    let mut snapshot = DebugSnapshot {
        target_state: TargetState::Halted {
            reason: HaltReason::HardwareBreakpoint,
        },
        stop_id: 1,
        mode: DebugMode::Agent,
        pc: Some(4),
        unwind_incomplete: true,
        warnings: vec!["private diagnostic".into()],
        ..Default::default()
    };
    snapshot.frames.push(crate::model::StackFrameView {
        index: 0,
        function: "entry".into(),
        pc: 4,
        is_inline: false,
        source: Some(crate::model::SourceLocationView {
            path: "/private/project/main.c".into(),
            line: Some(9),
            column: None,
        }),
    });
    snapshot.variables.push(crate::model::VariableView {
        reference: 12,
        parent_reference: 11,
        name: "*[0]".into(),
        type_name: "int".into(),
        availability: crate::model::VariableAvailability::Available,
        value: "-111".into(),
        editable_value: None,
        has_children: false,
        writable: false,
    });
    snapshot.variables.push(crate::model::VariableView {
        reference: 13,
        name: "missing".into(),
        availability: crate::model::VariableAvailability::ReadError,
        value: "private diagnostic".into(),
        ..snapshot.variables[0].clone()
    });
    c.observe(snapshot.clone());
    let a = json!({"session_id":c.id,"stop_ref":c.describe()["stop_ref"],"sections":["pc","frames","variables"]});
    let out = c.call("memrw_inspect", a.clone()).unwrap();
    assert_eq!(out["pc"], "0x4");
    assert_eq!(out["unwind_incomplete"], true);
    assert_eq!(out["frames"][0]["function"], "entry");
    assert_eq!(out["variables"][0]["parent_reference"], 11);
    assert_eq!(out["variables"][0]["reference"], 12);
    assert_eq!(out["variables"][0]["value"], "-111");
    assert_eq!(out["variables"][0]["availability"], "available");
    assert_eq!(out["variables"][1]["availability"], "read_error");
    assert_eq!(out["variables"][1]["value"], Value::Null);
    assert!(out["next_cursor"].is_null());
    assert!(!out.to_string().contains("private"));
    let mut pc_only = a.clone();
    pc_only["sections"] = json!(["pc"]);
    assert!(
        c.call("memrw_inspect", pc_only)
            .unwrap()
            .get("unwind_incomplete")
            .is_none()
    );
    snapshot.stop_id += 1;
    c.observe(snapshot);
    assert_eq!(c.call("memrw_inspect", a), Err("stale_stop"));
}
#[test]
fn integer_validation() {
    assert_eq!(
        artifact::integer(ScalarType::I16, [0xfe, 0xff, 0, 0, 0, 0, 0, 0]),
        Some(-2)
    );
    assert_eq!(
        artifact::integer(ScalarType::U64, [0xff; 8]),
        Some(u64::MAX as i128)
    );
    assert_eq!(artifact::integer(ScalarType::Float, [1; 8]), None);
}

#[test]
fn paths_require_absolute_native_file_names_with_the_right_type() {
    use files::Kind::{Csv, Firmware};
    let dir = std::env::current_dir().unwrap().join("工程 with spaces");
    for name in ["firmware.ElF", "固件.AXF"] {
        let path = dir.join(name);
        assert!(Firmware.validate(path.to_str().unwrap()).is_ok());
        assert!(Csv.validate(path.to_str().unwrap()).is_err());
    }
    let valid = dir.join("测试数据.CsV");
    assert!(Csv.validate(valid.to_str().unwrap()).is_ok());
    assert!(Firmware.validate(valid.to_str().unwrap()).is_err());
    for value in ["a.elf", "../a.axf", "a/b.elf", "C:foo.axf"] {
        assert_eq!(Firmware.validate(value), Err("invalid_absolute_path"));
    }
    for name in [
        "ignored.bin",
        "notes.txt",
        "a.elf.csv",
        "a.elf:foo",
        "../b.elf",
        "a\0.elf",
    ] {
        assert!(Firmware.validate(dir.join(name).to_str().unwrap()).is_err());
    }
    #[cfg(windows)]
    for value in [
        r"C:\COM1.csv",
        r"C:/NUL.csv",
        r"C:/a:stream.csv",
        r"\\server\share\a.csv",
        r"\\?\C:\out.csv",
        r"\\.\pipe\log.csv",
        r"\out.csv",
    ] {
        assert_eq!(Csv.validate(value), Err("invalid_absolute_path"), "{value}");
    }
    #[cfg(unix)]
    assert!(Csv.validate("/tmp/测量 1.csv").is_ok());
}

fn scratch() -> std::path::PathBuf {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(nonce());
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn real_csv_writer_never_overwrites_and_reports_partial_captures() {
    let root = scratch();
    let path = root.join("调试 output.CSV");
    let (c, rx) = fixture();
    let mut args = capture(&c, "capture");
    args["output_path"] = json!(path);
    args["symbols"] = json!(["value", "counter"]);
    let read = || {
        c.call(
            "memrw_csv_read",
            json!({
                "mode":"rows","path":path,"start_ms":0,"end_ms":2
            }),
        )
    };
    assert_eq!(c.call("memrw_csv_start", args).unwrap()["accepted"], true);
    let (job, Work::Capture(req)) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!()
    };
    let types = vec![ScalarType::Double, ScalarType::U64];
    let mut w = capture::Writer::open(&req, types.clone()).unwrap();
    assert_eq!(read().unwrap_err(), "recording_active");
    assert_eq!(
        capture::Writer::open(&req, types.clone()).err(),
        Some("file_exists")
    );
    w.push(
        120,
        vec![1.234567890123456_f64.to_le_bytes(), u64::MAX.to_le_bytes()],
    )
    .unwrap();
    w.push(1000, vec![2.0_f64.to_le_bytes(), 0u64.to_le_bytes()])
        .unwrap();
    job.finish(w.finish(2000, 0, None));
    let out = lookup(&c, "capture");
    assert_eq!(out["status"], "recorded");
    assert_eq!(out["csv"]["path"], json!(path));
    assert_eq!(c.describe()["csv_count"], 1);
    let data = read().unwrap();
    assert_eq!(data["quality"], "complete");
    assert_eq!(data["sha256"], out["csv"]["sha256"]);
    assert_eq!(data["artifact_sha256"], "1".repeat(64));
    assert_eq!(data["rows"][0]["t_us"], 120);
    assert_eq!(
        data["rows"][0]["values"],
        json!([1.234567890123456, "18446744073709551615"])
    );
    assert_eq!(data["warnings"], json!([]));
    let original = std::fs::read(&path).unwrap();
    assert_eq!(
        capture::Writer::open(&req, types.clone()).err(),
        Some("file_exists")
    );
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let log = format!("{:?}", c.status().log);
    assert!(
        log.contains("调试 output.CSV")
            && !log.contains(root.file_name().unwrap().to_str().unwrap())
    );
    std::fs::write(&path, b"timestamp,x\n20.01,123\n").unwrap();
    let changed = read().unwrap();
    assert_eq!(changed["quality"], "unverified");
    assert_eq!(changed["rows"][0], json!({"t_us":0, "values":[123]}));
    assert_ne!(changed["sha256"], data["sha256"]);
    assert!(changed.get("artifact_sha256").is_none());
    std::fs::remove_file(&path).unwrap();
    assert_eq!(read().unwrap_err(), "csv_unavailable");

    let mut args = capture(&c, "partial");
    args["output_path"] = json!(path);
    args["symbols"] = json!(req.symbols);
    assert_eq!(c.call("memrw_csv_start", args).unwrap()["accepted"], true);
    let (job, Work::Capture(req)) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!()
    };
    let mut w = capture::Writer::open(&req, types).unwrap();
    w.push(100, vec![f64::NAN.to_le_bytes(), 1u64.to_le_bytes()])
        .unwrap();
    job.finish(w.finish(1000, 1, Some("cancelled")));
    let partial = lookup(&c, "partial");
    assert_eq!(read().unwrap()["quality"], "partial");
    assert_eq!(partial["status"], "cancelled");
    assert_eq!(partial["csv"]["missing_values"], 1);
    assert_eq!(partial["csv"]["missed_intervals"], 1);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn a_missing_parent_is_not_created_and_non_files_are_not_read() {
    let root = scratch();
    let path = root.join("absent").join("out.csv");
    assert_eq!(
        files::create_csv(path.to_str().unwrap()).unwrap_err(),
        "output_directory_not_found"
    );
    assert!(!path.parent().unwrap().exists());
    let dir = root.join("folder.csv");
    std::fs::create_dir(&dir).unwrap();
    assert_eq!(
        files::Kind::Csv.read(dir.to_str().unwrap()),
        Err("not_regular_file")
    );
    std::fs::remove_dir(dir).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn a_long_session_evicts_old_results_without_replaying_old_requests() {
    let (c, rx) = fixture();
    let initial = capture(&c, "first");
    let mut state = c.state.lock().unwrap();
    for i in 0..RECORD_LIMIT {
        let id = if i == 0 {
            "first".to_string()
        } else {
            format!("previous_{i}")
        };
        state.audit.push_back(id.clone());
        state.records.insert(
            id,
            Record {
                tool: "memrw_csv_start",
                args: initial.clone(),
                result: json!({"status":"recorded"}),
                started: 0,
            },
        );
    }
    state.token = nonce();
    drop(state);
    assert_eq!(
        c.call("memrw_csv_start", capture(&c, "next")).unwrap()["accepted"],
        true
    );
    let (job, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    job.finish(Err("cancelled"));
    assert_eq!(lookup(&c, "first")["error_code"], "unknown_operation");
    assert_eq!(
        c.call("memrw_csv_start", initial).unwrap()["error_code"],
        "stale_state"
    );
    assert_eq!(c.state.lock().unwrap().records.len(), RECORD_LIMIT);
    assert!(rx.try_recv().is_err());
}

#[test]
fn invalid_hash_preserves_previous_snapshot_and_flash_count() {
    let root = scratch();
    std::fs::write(root.join("app.axf"), b"not an ELF").unwrap();
    let c = Controller::new(
        target(),
        Default::default(),
        DebugSnapshot {
            program_generation: 9,
            ..Default::default()
        },
        Box::new(|_, _| panic!("invalid job reached worker")),
        Box::new(|| {}),
    );
    activate(&c);
    assert_eq!(
        c.call("memrw_run_check", check(&c, "bad", &root.join("app.axf")))
            .unwrap()["accepted"],
        true
    );
    let outcome = lookup(&c, "bad");
    assert_eq!(outcome["error_code"], "digest_mismatch");
    assert_eq!(outcome["flash"], "not_started");
    assert_eq!(c.describe()["generation"], "9");
    assert_eq!(c.describe()["flash_count"], 0);
    let mut args = check(&c, "malformed", &root.join("app.axf"));
    use sha2::{Digest, Sha256};
    args["artifact"]["sha256"] = json!(format!("{:x}", Sha256::digest(b"not an ELF")));
    assert_eq!(c.call("memrw_run_check", args).unwrap()["accepted"], true);
    let result = lookup(&c, "malformed");
    assert_eq!(result["error_code"], "invalid_elf");
    assert_eq!(result["flash"], "not_started");
    let log = format!("{:?}", c.status().log);
    assert!(log.contains("app.axf") && !log.contains(root.file_name().unwrap().to_str().unwrap()));
    drop(c);
    std::fs::remove_file(root.join("app.axf")).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
#[ignore = "requires arm-none-eabi-gcc, runs without a probe"]
fn two_builds_keep_exact_bytes_and_independent_results() {
    use sha2::{Digest, Sha256};
    let root = scratch();
    let output_dir = scratch();
    let (tx, rx) = channel();
    let c = Controller::new(
        target(),
        Default::default(),
        Default::default(),
        Box::new(move |job, work| tx.send((job, work)).unwrap()),
        Box::new(|| {}),
    );
    activate(&c);
    let mut hashes = Vec::new();
    for (i, actual) in [41, 42].into_iter().enumerate() {
        let id = format!("check{i}");
        let generation = 1 + i as u64;
        let source = format!(
            "volatile int result;\nint main(void) {{\nresult={actual};\n__asm volatile (\"nop\");\nreturn result;\n}}\n"
        );
        std::fs::write(root.join("main.c"), source).unwrap();
        let output = std::process::Command::new("arm-none-eabi-gcc")
            .current_dir(&root)
            .args([
                "-mcpu=cortex-m4",
                "-mthumb",
                "-nostdlib",
                "-gdwarf-4",
                "-O0",
                "-Wl,-e,main",
                "-Wl,-Ttext=0x08000000",
                "-Wl,-Tdata=0x20000000",
                "main.c",
                "-o",
                "app.axf",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let file = root.join("app.axf");
        let hash = format!("{:x}", Sha256::digest(std::fs::read(&file).unwrap()));
        let mut args = check(&c, &id, &file);
        args["artifact"]["sha256"] = json!(hash);
        assert_eq!(
            c.call("memrw_run_check", args.clone()).unwrap()["accepted"],
            true
        );
        assert_eq!(c.call("memrw_run_check", args).unwrap()["accepted"], true);
        let (job, work) = rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| panic!("{}", lookup(&c, &id)));
        let Work::Check(image) = work else { panic!() };
        std::fs::write(&file, b"new file").unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&image.bytes)), hash);
        assert_eq!(image.signal.size, 4);
        assert!(image.address >= 0x08000000);
        assert!(rx.try_recv().is_err());
        job.begin_flash().unwrap();
        job.verified(&hash, generation);
        c.observe(DebugSnapshot {
            program_generation: generation,
            stop_id: generation,
            mode: DebugMode::Agent,
            pc: Some(image.address),
            target_state: TargetState::Halted {
                reason: HaltReason::HardwareBreakpoint,
            },
            ..Default::default()
        });
        let stop = c.describe()["stop_ref"].clone();
        let passed = image.request.expect.equals == actual.to_string();
        job.finish(Ok(json!({"status":if passed{"passed"}else{"failed"},"phase":"evaluate","stop":{"ref":stop,"pc":format!("{:#x}",image.address),"reason":"hardware_breakpoint","checkpoint_hit":true,"path":"main.c","line":4},"observation":{"symbol":"result","type":"i32","actual":actual.to_string(),"expected":"42"}})));
        let result = lookup(&c, &id);
        assert_eq!(result["status"], if i == 0 { "failed" } else { "passed" });
        assert_eq!(result["artifact_sha256"], hash);
        assert_eq!(
            c.call(
                "memrw_inspect",
                json!({"session_id":c.id,"stop_ref":stop,"sections":["pc"]})
            )
            .unwrap()["pc"],
            result["stop"]["pc"]
        );
        let rec = format!("rec{i}");
        let mut a = capture(&c, &rec);
        a["output_path"] = json!(output_dir.join(format!("{rec}.csv")));
        a["symbols"] = json!(["result"]);
        a["start_mode"] = json!("resume");
        a["stop_ref"] = stop;
        assert_eq!(c.call("memrw_csv_start", a).unwrap()["accepted"], true);
        let (job, work) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let Work::Capture(req) = work else { panic!() };
        let mut w = capture::Writer::open(&req, vec![ScalarType::I32]).unwrap();
        for us in (0..20000).step_by(10) {
            w.push(us, vec![(actual as i64).to_le_bytes()]).unwrap();
            if us % 500 == 0 {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        job.finish(w.finish(20000, 0, None));
        let r = lookup(&c, &rec);
        assert_eq!(r["status"], "recorded", "{r}");
        let out = c
            .call(
                "memrw_csv_read",
                json!({"mode":"summary","path":r["csv"]["path"],"start_ms":1,"end_ms":3}),
            )
            .unwrap();
        assert_eq!(out["artifact_sha256"], hash);
        assert_eq!(out["window_rows"], 200);
        assert!((out["stats"][0]["mean"].as_f64().unwrap() - actual as f64).abs() < 1e-9);
        hashes.push(hash);
        std::fs::remove_file(req.output_path).unwrap();
    }
    std::fs::remove_dir(output_dir).unwrap();
    assert_ne!(hashes[0], hashes[1]);
    assert_eq!(c.describe()["flash_count"], 2);
    assert_eq!(lookup(&c, "check0")["status"], "failed");
    drop(c);
    for name in ["app.axf", "main.c"] {
        std::fs::remove_file(root.join(name)).unwrap()
    }
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn cancellation_during_flash_waits_for_the_worker_and_never_claims_verification() {
    let (c, rx) = fixture();
    c.call("memrw_csv_start", capture(&c, "job")).unwrap();
    let (job, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    job.begin_flash().unwrap();
    assert_eq!(
        c.call(
            "memrw_cancel",
            json!({"session_id":c.id,"operation_id":"job"})
        )
        .unwrap()["status"],
        "deferred"
    );
    assert!(job.check().is_err());
    assert_eq!(c.status().state, AgentState::Working);
    assert_eq!(c.describe()["flash_count"], 1);
    c.revoke();
    assert!(c.blocks_gui(0));
    job.finish(Err("flash_unknown"));
    assert_eq!(lookup(&c, "job")["flash"], "unknown");
    assert!(c.prepare_control().is_err());
    assert_eq!(c.status().state, AgentState::Fault);
    assert!(!c.blocks_gui(0));
}
#[test]
fn stale_stop_and_unsafe_recording_names_are_rejected() {
    let (c, _) = fixture();
    for name in ["../out.csv", "out.csv", "dir/out.csv", "x:1.csv", "a.txt"] {
        let mut a = capture(&c, "file");
        a["output_path"] = json!(name);
        assert_eq!(c.call("memrw_csv_start", a).unwrap()["accepted"], false);
    }
    let mut a = capture(&c, "bad-stop");
    a["start_mode"] = json!("resume");
    a["stop_ref"] = json!("old");
    assert_eq!(
        c.call("memrw_csv_start", a).unwrap()["error_code"],
        "stale_stop"
    );
}
#[test]
fn exact_checkpoint_never_moves_to_a_neighbor_or_picks_an_ambiguous_path() {
    use crate::dwarf::extract::{DebugSourceIndex, SourceLineRecord};
    let mut index = DebugSourceIndex::default();
    let point = artifact::Checkpoint {
        path: "src/main.c".into(),
        line: 10,
    };
    let row = |path: &str, line, address| SourceLineRecord {
        path: path.into(),
        line,
        address,
    };
    index.executable_lines.push(row("/a/src/main.c", 11, 22));
    assert_eq!(artifact::exact_line(&index, &point), Err("not_executable"));
    index.executable_lines.push(row("/a/src/main.c", 10, 20));
    assert_eq!(artifact::exact_line(&index, &point), Ok(20));
    index.executable_lines.push(row("/a/src/main.c", 10, 24));
    assert_eq!(artifact::exact_line(&index, &point), Err("ambiguous_line"));
    index.executable_lines.push(row("/b/src/main.c", 10, 26));
    let absolute = artifact::Checkpoint {
        path: "/b/src/main.c".into(),
        line: 10,
    };
    assert_eq!(artifact::exact_line(&index, &absolute), Ok(26));
    index.executable_lines.push(row("C:/code/main.c", 10, 32));
    let windows = artifact::Checkpoint {
        path: r"c:\code\main.c".into(),
        line: 10,
    };
    assert_eq!(artifact::exact_line(&index, &windows), Ok(32));
    assert_eq!(
        artifact::exact_line(&index, &point),
        Err("ambiguous_source")
    );
}

#[test]
fn local_takeover_and_hand_back_preserve_connection_and_invalidate_old_requests() {
    let (c, rx) = fixture();
    let first = c.describe();
    assert_eq!(c.status().state, AgentState::Ready);
    let stale = capture(&c, "before");
    c.revoke();
    assert!(!c.blocks_gui(0));
    assert_eq!(c.status().state, AgentState::Manual);
    assert_eq!(
        c.call("memrw_csv_start", stale.clone()).unwrap()["error_code"],
        "not_authorized"
    );
    activate(&c);
    assert_eq!(c.describe()["session_id"], first["session_id"]);
    assert_eq!(
        c.call("memrw_csv_start", stale).unwrap()["error_code"],
        "stale_state"
    );
    for i in 0..4 {
        let id = format!("job{i}");
        assert_eq!(
            c.call("memrw_csv_start", capture(&c, &id)).unwrap()["accepted"],
            true
        );
        let (job, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(c.status().state, AgentState::Working);
        c.revoke();
        assert_eq!(c.status().state, AgentState::Returning);
        assert!(c.prepare_control().is_err());
        job.finish(Err("cancelled"));
        activate(&c);
    }
    let log = c.status().log;
    assert!(log.len() > 12);
    assert_eq!(
        log.iter()
            .filter(|entry| matches!(entry.event, AgentEvent::Queued { .. }))
            .count(),
        4
    );
    assert_eq!(
        log.iter()
            .filter(|entry| matches!(entry.event, AgentEvent::Finished { .. }))
            .count(),
        4
    );
    assert!(!format!("{log:?}").contains(first["state_token"].as_str().unwrap()));
    c.invalidate_image();
    assert_eq!(
        c.call("memrw_csv_start", capture(&c, "after")).unwrap()["error_code"],
        "unverified_image"
    );
    c.disconnected();
    assert!(c.prepare_control().is_err());
}

#[test]
fn only_the_current_worker_handoff_may_grant_control() {
    let (c, rx) = fixture();
    c.revoke();
    let first = c.prepare_control().unwrap();
    assert!(c.blocks_gui(0));
    assert_eq!(c.status().state, AgentState::Preparing);
    assert_eq!(c.describe()["control"], false);
    assert_eq!(
        c.call("memrw_csv_start", capture(&c, "early")).unwrap()["error_code"],
        "preparing"
    );
    assert!(rx.try_recv().is_err());
    c.revoke();
    let second = c.prepare_control().unwrap();
    first.complete(Default::default(), None);
    assert_eq!(c.status().state, AgentState::Preparing);
    let stale = c.describe()["state_token"].clone();
    second.complete(Default::default(), Some("2".repeat(64)));
    assert_ne!(c.describe()["state_token"], stale);
    assert_eq!(c.describe()["control"], true);
    c.revoke();
    let disconnected = c.prepare_control().unwrap();
    c.disconnected();
    disconnected.complete(Default::default(), None);
    assert_eq!(c.status().state, AgentState::Disconnected);
    assert!(!c.blocks_gui(0));
}

#[test]
fn dropped_handoff_or_unfinished_sampling_never_authorizes_the_agent() {
    for requested in [false, true] {
        let (c, _) = fixture();
        c.revoke();
        let transfer = c.prepare_control().unwrap();
        if requested {
            c.acquisition.start(true);
            transfer.complete(Default::default(), None);
        } else {
            drop(transfer);
        }
        c.revoke();
        assert_eq!(c.status().state, AgentState::Fault);
        assert!(!c.blocks_gui(0));
        assert!(c.prepare_control().is_err());
        assert_eq!(c.describe()["requires_restart"], true);
    }
}

#[test]
fn cleanup_failure_before_flash_requires_a_fresh_handoff() {
    let (c, rx) = fixture();
    c.call("memrw_csv_start", capture(&c, "cleanup")).unwrap();
    let (job, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    job.finish(Err("breakpoint_cleanup_failed"));
    assert_eq!(c.status().state, AgentState::Fault);
    assert!(!c.blocks_gui(0));
}

#[test]
fn gui_must_apply_the_final_worker_snapshot_before_sampling_after_release() {
    let (c, rx) = fixture();
    c.observe(DebugSnapshot {
        revision: 7,
        program_generation: 2,
        ..Default::default()
    });
    c.call(
        "memrw_release",
        json!({"session_id":c.id,"state_token":c.describe()["state_token"]}),
    )
    .unwrap();
    assert!(c.blocks_gui(6));
    assert!(!c.blocks_gui(7));

    // A manual debug poll must not re-lock the GUI.
    c.observe(DebugSnapshot {
        revision: 8,
        program_generation: 2,
        ..Default::default()
    });
    assert!(!c.blocks_gui(7));
    c.state.lock().unwrap().digest = Some("1".repeat(64));
    activate(&c);
    c.call("memrw_csv_start", capture(&c, "late")).unwrap();
    let (job, _) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    c.revoke();
    c.observe(DebugSnapshot {
        revision: 10,
        mode: DebugMode::Agent,
        program_generation: 3,
        ..Default::default()
    });
    assert!(c.blocks_gui(10));
    assert_eq!(job.stop_ref(), Err("cancelled"));
    job.finish(Err("cancelled"));
    assert!(c.blocks_gui(10));
    assert_eq!(c.status().state, AgentState::Returning);
    c.observe(DebugSnapshot {
        revision: 11,
        program_generation: 3,
        ..Default::default()
    });
    assert!(c.blocks_gui(10));
    assert!(!c.blocks_gui(11));
    c.disconnected();
    assert!(!c.blocks_gui(0));
}

#[test]
fn cleanup_errors_and_disconnects_end_the_pending_return() {
    for disconnected in [false, true] {
        let (c, _) = fixture();
        c.observe(DebugSnapshot {
            revision: 3,
            mode: DebugMode::Agent,
            ..Default::default()
        });
        c.revoke();
        assert!(c.return_pending());
        if disconnected {
            c.disconnected();
            assert_eq!(c.status().state, AgentState::Disconnected);
            assert!(!c.blocks_gui(0));
        } else {
            c.observe(DebugSnapshot {
                revision: 4,
                last_error: Some("cleanup failed".into()),
                ..Default::default()
            });
            assert_eq!(c.status().state, AgentState::Fault);
            assert!(c.blocks_gui(3));
            assert!(!c.blocks_gui(4));
        }
        assert!(!c.return_pending());
        assert!(c.prepare_control().is_err());
    }
}

#[test]
fn manual_stops_are_private_after_agent_control_ends() {
    let (c, _) = fixture();
    let mut snapshot = DebugSnapshot {
        revision: 1,
        mode: DebugMode::Agent,
        pc: Some(8),
        target_state: TargetState::Halted {
            reason: HaltReason::HardwareBreakpoint,
        },
        ..Default::default()
    };
    c.observe(snapshot.clone());
    let old_ref = c.describe()["stop_ref"].clone();
    assert!(old_ref.is_string());
    c.revoke();
    c.observe(DebugSnapshot {
        revision: 2,
        ..Default::default()
    });
    // Even the same PC, generation and frame must not expose the GUI session.
    snapshot.revision = 3;
    snapshot.mode = DebugMode::Acquisition;
    c.observe(snapshot);
    assert!(c.describe()["stop_ref"].is_null());
    assert_eq!(
        c.call(
            "memrw_inspect",
            json!({"session_id":c.id,"stop_ref":old_ref,"sections":["pc"]})
        ),
        Err("stale_stop")
    );
}
