//! JSON-lines envelope fields frozen by docs/compatibility.md. A missing or
//! renamed field breaks clients; a new one is additive and must be added here
//! on purpose.

use hae_exec::{RequestEnvelope, SessionExecutor};
use hae_jsonl::{encode_response, handle_line, hello_line};
use serde_json::{json, Value};

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

fn executor() -> SessionExecutor {
    let root = hae_exec::default_root();
    SessionExecutor::new(&root, &root, hae_diag::Limits::default()).unwrap()
}

fn send(exec: &mut SessionExecutor, request: Value) -> Value {
    let response = handle_line(exec, request.to_string().as_bytes());
    serde_json::from_str(&encode_response(&response)).unwrap()
}

#[test]
fn hello_line_fields() {
    let hello: Value = serde_json::from_str(&hello_line("ses-1", "wrt-1")).unwrap();
    assert_eq!(
        hello,
        json!({"type":"hello","schemaVersion":1,"sessionId":"ses-1","writerId":"wrt-1"})
    );
}

#[test]
fn request_envelope_fields() {
    let full = json!({
        "schemaVersion": 1, "sessionId": "s", "writerId": "w", "requestSequence": 1,
        "requestId": "r", "documentId": "d", "expectedVersion": 0, "command": "command.list",
        "dryRun": false, "params": {},
    });
    let parsed: RequestEnvelope = serde_json::from_value(full.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), full);
    // Only these two are needed to parse; everything else may be left out.
    let least = json!({"schemaVersion":1,"command":"command.list"});
    assert!(serde_json::from_value::<RequestEnvelope>(least).is_ok());
    for name in ["schemaVersion", "command"] {
        let mut partial = full.clone();
        partial.as_object_mut().unwrap().remove(name);
        assert!(serde_json::from_value::<RequestEnvelope>(partial).is_err());
    }
    let mut unknown = full;
    unknown["extra"] = json!(1);
    assert!(serde_json::from_value::<RequestEnvelope>(unknown).is_err());
}

#[test]
fn response_envelope_and_diagnostic_fields() {
    let mut exec = executor();
    let session = exec.session_id().to_owned();
    let ok = send(
        &mut exec,
        json!({"schemaVersion":1,"sessionId":session,"requestId":"r1","command":"command.describe","params":{"command":"command.list"}}),
    );
    assert_eq!(
        keys(&ok),
        [
            "command",
            "ok",
            "replayed",
            "requestId",
            "result",
            "schemaVersion",
            "sessionId"
        ]
    );
    assert_eq!(
        (&ok["schemaVersion"], &ok["ok"], &ok["replayed"]),
        (&json!(1), &json!(true), &json!(false))
    );

    // A failure has diagnostics and no result; without requestId there is none.
    let outside = std::env::temp_dir().join("..").join("x.hwpx");
    let failed = send(
        &mut exec,
        json!({"schemaVersion":1,"sessionId":session,"command":"document.open","params":{"path":outside}}),
    );
    assert_eq!(
        keys(&failed),
        [
            "command",
            "diagnostics",
            "ok",
            "replayed",
            "schemaVersion",
            "sessionId"
        ]
    );
    let diagnostic = &failed["diagnostics"][0];
    assert_eq!(
        keys(diagnostic),
        ["code", "detail", "message", "severity", "stage"]
    );
    assert_eq!(diagnostic["code"], "PATH_NOT_ALLOWED");
    assert_eq!(diagnostic["severity"], "error");
    assert_eq!(diagnostic["stage"], "open");
    assert_eq!(keys(&diagnostic["detail"]), ["inputRoot", "outputRoot"]);

    let malformed = handle_line(&mut exec, b"{");
    let malformed = serde_json::to_value(malformed).unwrap();
    assert_eq!(
        keys(&malformed["diagnostics"][0]),
        ["code", "message", "reason", "severity", "stage"]
    );
    assert_eq!(malformed["diagnostics"][0]["reason"], "malformed_json");
}
