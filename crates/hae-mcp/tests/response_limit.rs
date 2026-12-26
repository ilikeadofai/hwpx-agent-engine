mod common;
use common::{McpClient, TempDir};
use hae_diag::Limits;
use hae_jsonl::MAX_RESPONSE_BYTES;
use serde_json::{json, Value};
use std::{fs, sync::Arc};

// A double quote is one XML text byte, two bytes in the inner JSON string,
// and four in the JSON-RPC content string. A body-only cap misses the latter.
fn quotes_file(temp: &TempDir, count: usize) -> std::path::PathBuf {
    let (original, mut state, _, _) = hae_package::open(
        include_bytes!("../../../tests/fixtures/adversarial/valid_base.hwpx").to_vec(),
        &Limits::default(),
    )
    .unwrap();
    let old = String::from_utf8(state.get("Contents/section0.xml").unwrap().to_vec()).unwrap();
    state.set(
        "Contents/section0.xml",
        Arc::from(old.replace("안녕 Hello", &"\"".repeat(count)).into_bytes()),
    );
    let bytes = hae_zip::write(
        &original,
        &hae_package::zip_plan(&original, &state).unwrap(),
    )
    .unwrap();
    let path = temp.path().join("quotes.hwpx");
    fs::write(&path, bytes).unwrap();
    path
}
fn check_quote_response(count: usize) {
    let temp = TempDir::new("wire-limit");
    let path = quotes_file(&temp, count);
    let mut c = McpClient::start(temp.path());
    let (open, _) = c.call_tool("document_open", json!({"path":path}));
    assert_eq!(open["ok"], true);
    let doc = open["result"]["documentId"].clone();
    let (query, _) = c.call_tool(
        "element_query",
        json!({"documentId":doc,"kind":"paragraph"}),
    );
    let target = query["result"]["matches"][0]["nodeId"].clone();
    let reply = c.rpc(
        "tools/call",
        json!({"name":"element_get","arguments":{"documentId":doc,"target":target}}),
    );
    assert!(
        serde_json::to_vec(&reply).unwrap().len() <= MAX_RESPONSE_BYTES,
        "final JSON-RPC exceeds wire cap"
    );
    assert_eq!(
        reply["result"]["isError"], true,
        "size-limited tool result must mark isError"
    );
    let envelope: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["diagnostics"][0]["code"], "RESOURCE_LIMIT");
    assert_eq!(c.rpc("ping", json!({}))["result"], json!({}));
    assert_eq!(c.finish().0, 0);
}
#[test]
fn final_jsonrpc_wire_size_includes_nested_json_escaping() {
    check_quote_response(1_100_000);
}
#[test]
fn oversized_inner_response_also_sets_tool_is_error() {
    check_quote_response(2_200_000);
}

#[test]
fn element_query_text_of_an_oversized_paragraph_is_read_in_parts() {
    let temp = TempDir::new("wire-text");
    let path = quotes_file(&temp, 1_100_000);
    let mut c = McpClient::start(temp.path());
    let (open, _) = c.call_tool("document_open", json!({"path":path}));
    assert_eq!(open["ok"], true);
    let mut args = json!({"kind":"paragraph","textContains":"\"","includeText":true});
    let mut read = 0;
    let mut parts = 0;
    loop {
        args["documentId"] = open["result"]["documentId"].clone();
        let reply = c.rpc(
            "tools/call",
            json!({"name":"element_query","arguments":args}),
        );
        assert!(serde_json::to_vec(&reply).unwrap().len() <= MAX_RESPONSE_BYTES);
        let result = &reply["result"]["structuredContent"]["result"];
        let m = &result["matches"][0];
        read += m["text"].as_str().unwrap().matches('"').count();
        parts += 1;
        if m["textTruncated"] == false {
            break;
        }
        assert_eq!(m["textContinuation"]["command"], "element_query");
        args = m["textContinuation"]["params"].clone();
    }
    assert!(read >= 1_100_000 && parts > 1, "{read} in {parts}");
    assert_eq!(c.finish().0, 0);
}

#[test]
fn text_continuation_works_as_sent_in_the_stateless_protocol() {
    let temp = TempDir::new("wire-continue");
    let path = quotes_file(&temp, 1_100_000);
    let mut c = McpClient::start(temp.path());
    let mut call = |name: &Value, args: &Value| {
        let reply = c.rpc(
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}}}),
        );
        assert!(serde_json::to_vec(&reply).unwrap().len() <= MAX_RESPONSE_BYTES);
        let r = reply["result"]["structuredContent"].clone();
        assert_eq!(r["ok"], true, "{reply}");
        r["result"].clone()
    };
    let open = call(&json!("document_open"), &json!({"path":path}));
    let mut name = json!("element_query");
    let mut args = json!({"documentId":open["documentId"],"kind":"paragraph",
        "textContains":"\"","includeText":true});
    let mut read = 0;
    let mut parts = 0;
    loop {
        let result = call(&name, &args);
        let m = &result["matches"][0];
        read += m["text"].as_str().unwrap().matches('"').count();
        parts += 1;
        if m["textTruncated"] == false {
            break;
        }
        // Exactly as returned: a tool name and its complete arguments.
        name = m["textContinuation"]["command"].clone();
        args = m["textContinuation"]["params"].clone();
    }
    assert!(read >= 1_100_000 && parts > 1, "{read} in {parts}");
    assert_eq!(c.finish().0, 0);
}

/// An edit whose report does not fit is done: the reply must say so and give
/// the version the next request needs.
#[test]
fn an_edit_with_an_oversized_report_is_reported_as_committed() {
    let temp = TempDir::new("wire-edit");
    let mut c = McpClient::start(temp.path());
    let path = temp.path().join("new.hwpx");
    let (r, _) = c.call_tool(
        "document_create",
        json!({"path":path,"paragraphs":["first"]}),
    );
    assert_eq!(r["ok"], true, "{r}");
    let (open, _) = c.call_tool("document_open", json!({"path":path}));
    let doc = open["result"]["documentId"].clone();
    let (q, _) = c.call_tool(
        "element_query",
        json!({"documentId":doc,"kind":"paragraph"}),
    );
    let (r, _) = c.call_tool(
        "table_insert",
        json!({"documentId":doc,"expectedVersion":0,"target":q["result"]["matches"][0]["nodeId"],
            "position":"after","rows":1,"columns":64,"width":64000,"rowHeight":1000}),
    );
    assert_eq!(r["ok"], true, "{r}");
    let (q, _) = c.call_tool("element_query", json!({"documentId":doc,"kind":"table"}));
    let table = q["result"]["matches"][0]["nodeId"].clone();
    let args = |version: u64, dry: bool| {
        json!({"documentId":doc,"expectedVersion":version,"target":table,"index":1,
            "count":220,"dryRun":dry})
    };
    let (r, error) = c.call_tool("table_insert_row", args(1, false));
    assert!(!error);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["result"],
        json!({"outcome":"applied","beforeVersion":1,"afterVersion":2,
            "historyEvicted":false,"reportOmitted":true})
    );
    let d = &r["diagnostics"][0];
    assert_eq!(d["severity"], "warning");
    assert_eq!(d["reason"], "response_too_large");
    assert_eq!(d["detail"]["committed"], true);
    // The version is the one to go on with, and the edit is there to undo.
    let (undo, _) = c.call_tool(
        "history_undo",
        json!({"documentId":doc,"expectedVersion":2}),
    );
    assert_eq!(undo["ok"], true, "{undo}");
    assert_eq!(undo["result"]["afterVersion"], 3);
    let (q, _) = c.call_tool("element_query", json!({"documentId":doc,"kind":"table"}));
    assert_eq!(q["result"]["matches"][0]["rows"], 1);
    assert_eq!(c.finish().0, 0);
}
