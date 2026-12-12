use super::*;
use crate::automation::Target;
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

fn http(s: &Server, token: &str, origin: &str, body: Value) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body = body.to_string();
    write!(stream,"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n{}Accept: application/json, text/event-stream\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",s.port,token,origin,body.len(),body).unwrap();
    let mut buf = String::new();
    stream.read_to_string(&mut buf).unwrap();
    let (head, text) = buf.split_once("\r\n\r\n").unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        text.to_string(),
    )
}
pub(crate) fn rpc(s: &Server, method: &str, params: Value) -> Value {
    let (status, body) = http(
        s,
        &s.token,
        "",
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
    );
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap_or_else(|_| panic!("expected JSON {body}"));
    assert!(v.get("error").is_none(), "{v}");
    v["result"].clone()
}
#[test]
fn real_http_requires_bearer_and_accepts_absolute_paths() {
    let c = Controller::new(
        Target {
            chip: "test".into(),
            memory: Default::default(),
        },
        Default::default(),
        Default::default(),
        Box::new(|_, _| panic!("no dispatch")),
        Box::new(|| {}),
    );
    let transfer = c.prepare_control().unwrap();
    let token = crate::automation::nonce();
    let s = Server::start(0, c.clone(), token.clone()).unwrap();
    assert_eq!(s.token, token);
    assert_eq!(http(&s, "memrw3-local-fixed", "", json!({})).0, 401);
    assert!(Server::start(s.port, c, crate::automation::nonce()).is_err());
    assert_eq!(http(&s, "invalid", "", json!({})).0, 401);
    assert_eq!(
        http(&s, &s.token, "Origin: https://example.org\r\n", json!({})).0,
        403
    );
    let init = rpc(
        &s,
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    assert!(init["capabilities"]["tools"].is_object(), "{init}");
    let list = rpc(&s, "tools/list", json!({}));
    assert_eq!(list["tools"].as_array().unwrap().len(), 8);
    let call =
        |name: &str, args: Value| rpc(&s, "tools/call", json!({"name":name,"arguments":args}));
    let pending = call("memrw_session", json!({}));
    assert_eq!(pending["structuredContent"]["preparing"], true);
    assert_eq!(pending["structuredContent"]["control"], false);
    transfer.complete(Default::default(), None);
    let session = call("memrw_session", json!({}));
    let view = &session["structuredContent"];
    assert_eq!(view["connected"], true, "{session}");
    assert_eq!(view["control"], true);
    assert_eq!(view["acquisition_running"], false);
    assert!(view.get("running").is_none());
    let inputs = |name: &str| {
        &list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()["inputSchema"]
    };
    for (tool, field) in [
        ("memrw_csv_start", "output_path"),
        ("memrw_csv_read", "path"),
    ] {
        assert!(
            inputs(tool)["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == field)
        );
        assert!(
            inputs(tool)["properties"][field]["description"]
                .as_str()
                .unwrap()
                .contains("Absolute")
        );
    }
    assert!(!session.to_string().contains(&s.token));
    let path = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("{}.csv", crate::automation::nonce()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "timestamp,x\n1.000,3\n1.002,5\n").unwrap();
    let read = |p: &std::path::Path| {
        call(
            "memrw_csv_read",
            json!({"path":p,"mode":"summary","start_ms":0,"end_ms":5}),
        )
    };
    let result = read(&path);
    assert_eq!(
        result["structuredContent"]["stats"][0]["mean"], 4.0,
        "{result}"
    );
    assert_eq!(result["structuredContent"]["quality"], "unverified");
    std::fs::remove_file(&path).unwrap();
    let bad = read(std::path::Path::new("relative.csv"));
    assert_eq!(bad["isError"], true);
    assert_eq!(
        bad["structuredContent"]["error_code"],
        "invalid_absolute_path"
    );
    let check = call(
        "memrw_run_check",
        json!({
            "session_id":view["session_id"],"state_token":view["state_token"],"operation_id":"missing",
            "artifact":{"path":path.with_extension("elf"),"sha256":"0".repeat(64)},
            "checkpoint":{"path":"src/main.c","line":1},"expect":{"symbol":"x","equals":"0"},"run_timeout_ms":1
        }),
    );
    assert_eq!(check["structuredContent"]["accepted"], true);
    let result = call(
        "memrw_result",
        json!({"session_id":view["session_id"],"operation_id":"missing","wait_ms":5000}),
    );
    assert_eq!(
        result["structuredContent"]["error_code"],
        "artifact_unavailable"
    );
    assert_eq!(result["structuredContent"]["flash"], "not_started");
    let view = &call("memrw_session", json!({}))["structuredContent"];
    let release = call(
        "memrw_release",
        json!({"session_id":view["session_id"],"state_token":view["state_token"]}),
    );
    assert_eq!(release["structuredContent"]["released"], true);
    let port = s.port;
    drop(s);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}
