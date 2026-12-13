//! Opt-in bench test. Never run as part of the normal test suite. Uses the
//! same MemRW3App instance, HTTP service and probe thread across both images.
use super::MemRW3App;
use crate::{
    automation::{Target, artifact},
    mcp::tests::rpc,
    model::{ConnectionState, DebugCommand, DebugStartMode, TargetState},
    probe::ProbeEvent,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

fn call(app: &MemRW3App, name: &str, args: Value) -> Value {
    rpc(
        app.server.as_ref().unwrap(),
        "tools/call",
        json!({"name":name,"arguments":args}),
    )["structuredContent"]
        .clone()
}
fn wait(app: &MemRW3App, id: &str, s: &Value) -> Value {
    let start = Instant::now();
    loop {
        let result = call(
            app,
            "memrw_result",
            json!({"session_id":s["session_id"],"operation_id":id,"wait_ms":2000}),
        );
        if result["status"] != "pending" {
            return result;
        }
        assert!(start.elapsed() < Duration::from_secs(90), "worker stalled");
    }
}
fn update(app: &mut MemRW3App, ready: impl Fn(&MemRW3App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll_probe_events();
        if ready(app) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "GUI event timeout"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "destructive STM32H723VG bench test, requires explicit authorization and both test builds"]
fn authorized_mcp_board_loop() {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(crate::automation::nonce());
    fs::create_dir_all(&root).unwrap();
    let path = root.join("firmware.elf");
    let inputs = ["MEMRW3_MCP_FIRST", "MEMRW3_MCP_ORIGINAL"].map(|key| {
        fs::read(PathBuf::from(
            std::env::var_os(key).expect("test image path required"),
        ))
        .unwrap()
    });
    let target = Target {
        chip: "STM32H723VG".into(),
        memory: crate::model::TargetMemory {
            ram: std::iter::once(0x20000000..0x20020000).collect(),
            flash: std::iter::once(0x08000000..0x08020000).collect(),
        },
    };
    let mut requests = vec![];
    for (i, bytes) in inputs.iter().enumerate() {
        let hash = format!("{:x}", Sha256::digest(bytes));
        fs::write(&path, bytes).unwrap();
        let req = json!({"session_id":"preflight","state_token":"preflight","operation_id":format!("check{i}"),"artifact":{"path":path,"sha256":hash},"checkpoint":{"path":"Core/Src/main.c","line":101},"expect":{"symbol":"s_abc.a","equals":"1"},"run_timeout_ms":5000});
        let image = artifact::load(serde_json::from_value(req.clone()).unwrap(), &target).unwrap();
        eprintln!(
            "Preflight {i} sha256={hash} checkpoint={:#x} signal={:#x}",
            image.address, image.signal.address
        );
        assert_eq!(image.signal.address, 0x20000010);
        assert_eq!(image.address, 0x08000f76);
        requests.push(req);
    }
    if std::env::var("MEMRW3_MCP_BENCH").as_deref() != Ok("FLASH_STM32H723VG_SECTOR0") {
        eprintln!("Preflight only");
        return;
    }
    let mut app = MemRW3App::new_for_test();
    app.probe_worker.list_probes().unwrap();
    let start = Instant::now();
    let probes = loop {
        if let Some(ProbeEvent::ProbesListed(p)) = app.probe_worker.try_event() {
            break p;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(probes.len(), 1, "require exactly one connected probe");
    let probe = probes.into_iter().next().unwrap().selector;
    assert!(
        probe.identifier.to_ascii_lowercase().contains("cmsis-dap"),
        "expected CMSIS-DAP"
    );
    app.session.probe.selected_probe = Some(probe);
    app.session.probe.speed_khz = 4000;
    app.session.probe.chip_name = target.chip.clone();
    app.set_connected(true);
    update(&mut app, |a| {
        a.session.connection != ConnectionState::Connecting
    });
    assert_eq!(app.session.connection, ConnectionState::Connected);
    app.mcp.port_text = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    // This opt-in bench fixture is intentionally narrower than the chip map.
    app.target_memory = target.memory.clone();
    // The unattended hardware test should only accept its own client.
    app.mcp.bearer_token = crate::automation::nonce();
    app.start_mcp(&Default::default()).unwrap();
    update(&mut app, |a| {
        a.server.as_ref().unwrap().controller.describe()["control"] == true
    });
    let _ = rpc(
        app.server.as_ref().unwrap(),
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"bench","version":"1"}}),
    );
    let mut verified = vec![];
    let mut captures = vec![];
    let mut consistency = vec![];
    for (i, mut req) in requests.into_iter().enumerate() {
        if i == 0 && std::env::var("MEMRW3_MCP_RESTORE_ONLY").as_deref() == Ok("1") {
            continue;
        }
        fs::write(&path, &inputs[i]).unwrap();
        let s = call(&app, "memrw_session", json!({}));
        req["session_id"] = s["session_id"].clone();
        req["state_token"] = s["state_token"].clone();
        let accepted = call(&app, "memrw_run_check", req.clone());
        assert_eq!(accepted["accepted"], true, "{accepted}");
        assert_eq!(call(&app, "memrw_run_check", req), accepted);
        // No GUI polling while the operation is running.
        let result = wait(&app, &format!("check{i}"), &s);
        eprintln!("Check {i}: {result}");
        assert_eq!(
            result["flash"], "verified",
            "inspect unknown hardware state before any retry"
        );
        verified.push(result["status"].as_str().unwrap().to_string());
        app.poll_probe_events();
        let s = call(&app, "memrw_session", json!({}));
        if s["stop_ref"].is_string() {
            let inspect = call(
                &app,
                "memrw_inspect",
                json!({"session_id":s["session_id"],"stop_ref":s["stop_ref"],"sections":["pc","frames","variables"],"limit":100}),
            );
            let snap = &app.debug_snapshot;
            let same = s["target_state"] == "halted"
                && s["acquisition_running"] == false
                && inspect["unwind_incomplete"] == snap.unwind_incomplete
                && inspect["pc"]
                    == snap
                        .pc
                        .map(|p| json!(format!("{p:#x}")))
                        .unwrap_or_default()
                && inspect["frames"].as_array().is_some_and(|v| {
                    v.len() == snap.frames.len()
                        && v.iter().zip(&snap.frames).all(|(a, b)| {
                            a["function"] == b.function && !b.function.contains(" : ERROR")
                        })
                })
                && inspect["variables"].as_array().is_some_and(|v| {
                    v.len() == snap.variables.len()
                        && v.iter()
                            .zip(&snap.variables)
                            .all(|(a, b)| a["name"] == b.name && a["value"] == b.value)
                });
            eprintln!(
                "GUI agreement={same}, frames={}, variables={}",
                snap.frames.len(),
                snap.variables.len()
            );
            consistency.push(same);
            let id = format!("capture{i}");
            let capture = call(
                &app,
                "memrw_csv_start",
                json!({"operation_id":id,"session_id":s["session_id"],"state_token":s["state_token"],"stop_ref":s["stop_ref"],"start_mode":"resume","duration_ms":500,"interval_us":20000,"symbols":["s_abc.a","s_abc.b"],"output_path":root.join(format!("round{i}.csv"))}),
            );
            let finished = if capture["accepted"] == true {
                wait(&app, &id, &s)
            } else {
                capture
            };
            eprintln!("Capture {i}: {finished}");
            if let Some(file) = finished["csv"]["path"].as_str() {
                let read = |mode: &str| {
                    call(
                        &app,
                        "memrw_csv_read",
                        json!({"path":file,"mode":mode,"start_ms":0,"end_ms":500}),
                    )
                };
                let summary = read("summary");
                let rows = read("rows");
                eprintln!("Window {i}: {summary}");
                captures.push(
                    summary["artifact_sha256"] == result["artifact_sha256"]
                        && summary["window_rows"].as_u64().is_some_and(|n| n >= 2)
                        && summary["window_rows"] == rows["window_rows"]
                        && summary["stats"][0]["min"] != summary["stats"][0]["max"],
                );
            }
            app.poll_probe_events();
        }
    }
    let s = call(&app, "memrw_session", json!({}));
    let released = call(
        &app,
        "memrw_release",
        json!({"session_id":s["session_id"],"state_token":s["state_token"]}),
    );
    assert_eq!(released["released"], true);
    update(&mut app, |a| !a.mcp_blocks_gui());
    let session = call(&app, "memrw_session", json!({}));
    assert_eq!(session["debug_active"], false);
    assert_eq!(session["acquisition_requested"], false);
    assert!(session["stop_ref"].is_null());
    assert!(!app.debug_snapshot.is_active());
    if app.debug_snapshot.target_state.is_halted() {
        app.start_acquisition();
        for (id, command) in [
            (5001, DebugCommand::Start(DebugStartMode::Attach)),
            (5002, DebugCommand::Continue),
        ] {
            app.probe_worker.debug(id, command).unwrap();
            update(&mut app, |a| {
                a.debug_snapshot.last_handled_request_id == Some(id)
            });
            assert!(app.debug_snapshot.last_error.is_none());
        }
        app.stop_acquisition(None).unwrap();
        update(&mut app, |a| {
            a.session.connection == ConnectionState::Connected
        });
        assert!(!app.debug_snapshot.is_active());
    }
    let state = app.debug_snapshot.target_state;
    eprintln!("Original image final state {state:?}");
    assert!(matches!(
        state,
        TargetState::Running | TargetState::Sleeping
    ));
    app.set_connected(false);
    update(&mut app, |a| {
        a.session.connection == ConnectionState::Disconnected
    });
    if verified.len() == 2 {
        assert_eq!(verified, ["failed", "passed"])
    } else {
        assert_eq!(verified, ["passed"])
    }
    assert_eq!(consistency, vec![true; verified.len()]);
    assert_eq!(captures, vec![true; verified.len()]);
}
