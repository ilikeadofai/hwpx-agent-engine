//! MCP-side fields frozen by docs/compatibility.md, over a real process. Tool
//! names and the parameters added to each tool are pinned in `mcp_stdio.rs`;
//! the registry schemas in `hae-exec/tests/contract/v1.json`.

mod common;
#[path = "../../hae-exec/tests/contract/validate.rs"]
mod validate;

use common::{McpClient, TempDir};
use serde_json::{json, Value};

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

fn meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{}})
}

#[test]
fn legacy_and_modern_replies_have_the_documented_members() {
    let t = TempDir::new("contract-shape");
    let mut legacy = McpClient::start_raw(t.path());
    let init = legacy.rpc(
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{}}),
    );
    assert_eq!(
        keys(&init["result"]),
        [
            "capabilities",
            "instructions",
            "protocolVersion",
            "serverInfo"
        ]
    );
    assert_eq!(keys(&init["result"]["serverInfo"]), ["name", "version"]);
    legacy.notify("notifications/initialized", json!({}));
    let list = legacy.rpc("tools/list", json!({}));
    assert_eq!(keys(&list["result"]), ["tools"]);
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(
            keys(tool),
            [
                "annotations",
                "description",
                "inputSchema",
                "name",
                "outputSchema"
            ]
        );
    }
    let call = legacy.rpc("tools/call", json!({"name":"command_list","arguments":{}}));
    assert_eq!(
        keys(&call["result"]),
        ["content", "isError", "structuredContent"]
    );
    assert_eq!(legacy.finish().0, 0);

    let mut modern = McpClient::start_raw(t.path());
    let discover = modern.rpc("server/discover", json!({"_meta":meta()}));
    assert_eq!(
        keys(&discover["result"]),
        [
            "_meta",
            "cacheScope",
            "capabilities",
            "instructions",
            "resultType",
            "supportedVersions",
            "ttlMs"
        ]
    );
    let list = modern.rpc("tools/list", json!({"_meta":meta()}));
    assert_eq!(
        keys(&list["result"]),
        ["_meta", "cacheScope", "resultType", "tools", "ttlMs"]
    );
    let call = modern.rpc(
        "tools/call",
        json!({"_meta":meta(),"name":"command_list","arguments":{}}),
    );
    assert_eq!(
        keys(&call["result"]),
        [
            "_meta",
            "content",
            "isError",
            "resultType",
            "structuredContent"
        ]
    );
    for reply in [&discover, &list, &call] {
        let meta = &reply["result"]["_meta"];
        assert_eq!(keys(meta), ["io.modelcontextprotocol/serverInfo"]);
        let info = &meta["io.modelcontextprotocol/serverInfo"];
        assert_eq!(keys(info), ["name", "version"]);
        assert_eq!(info["name"], "hae-mcp");
    }
    assert_eq!(modern.finish().0, 0);
}

/// The agent learns where it may read and write before its first call. The
/// folders are this server's own configuration, so the reply is not public.
#[test]
fn instructions_state_the_configured_folders() {
    let t = TempDir::new("contract-roots");
    let root = t.path().to_str().unwrap();
    let mut c = McpClient::start_raw(t.path());
    let discover = c.rpc("server/discover", json!({"_meta":meta()}));
    assert_eq!(discover["result"]["cacheScope"], "private");
    let init = c.rpc(
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{}}),
    );
    for reply in [discover, init] {
        let text = reply["result"]["instructions"].as_str().unwrap();
        assert_eq!(text.matches(&format!("`{root}`")).count(), 2, "{text}");
        assert!(text.contains("Input root") && text.contains("Output root"));
        assert!(
            text.contains("document_open"),
            "the workflow is still there"
        );
    }
    assert_eq!(c.finish().0, 0);
}

/// Every client downloads the whole list when a session starts. 0.7.0 sent
/// 335 KB. Raise the budget only for new tools, not for longer schemas.
#[test]
fn tools_list_stays_small_and_keeps_every_result_field() {
    let t = TempDir::new("contract-size");
    let mut c = McpClient::start(t.path());
    let list = c.rpc("tools/list", json!({}));
    let bytes = list.to_string().len();
    assert!(bytes < 360_000, "tools/list is {bytes} bytes");
    let tools = list["result"]["tools"].as_array().unwrap();
    for d in hae_exec::command_list() {
        let tool = tools.iter().find(|t| t["name"] == d.mcp_tool_name).unwrap();
        let sent = &tool["outputSchema"]["properties"]["result"];
        let full = &d.output_schema;
        assert_eq!(sent["required"], full["required"], "{}", d.name);
        if full["properties"].is_object() {
            let (sent, full) = (&sent["properties"], &full["properties"]);
            assert_eq!(keys(sent), keys(full), "{}", d.name);
        }
    }
    assert_eq!(c.finish().0, 0);
}

/// Clients validate `structuredContent` against `outputSchema`: successes,
/// refusals and an edit whose report was omitted all have to pass.
#[test]
fn replies_validate_against_the_advertised_output_schemas() {
    let t = TempDir::new("contract-output");
    let path = t.with_corpus("ilban-gian.hwpx");
    let mut c = McpClient::start(t.path());
    let list = c.rpc("tools/list", json!({}));
    let schema = |tool: &str| {
        let tools = list["result"]["tools"].as_array().unwrap();
        tools.iter().find(|t| t["name"] == tool).unwrap()["outputSchema"].clone()
    };
    let mut call = |tool: &str, arguments: Value| {
        let (envelope, _) = c.call_tool(tool, arguments);
        let bad = validate::violations(&schema(tool), &envelope, true);
        assert!(bad.is_empty(), "{tool}: {bad:?}");
        envelope
    };
    call("command_list", json!({}));
    call("document_open", json!({"path":"relative.hwpx"}));
    call("document_open", json!({ "path": path }));
    let found = call(
        "element_query",
        json!({"kind":"paragraph","includeText":true,"limit":5}),
    );
    let target = found["result"]["matches"][1]["nodeId"].clone();
    let insert = json!({"target":target,"position":"after","text":"x","expectedVersion":0});
    let edit = call("paragraph_insert", insert);
    assert_eq!(edit["ok"], true, "{edit}");
    call(
        "paragraph_insert",
        json!({"target":target,"position":"after","expectedVersion":0}),
    );
    call("history_undo", json!({"expectedVersion":1}));

    let mut big = edit;
    big["result"]["changedIds"] = json!(["x".repeat(hae_jsonl::MAX_RESPONSE_BYTES)]);
    let big = serde_json::from_value(big).unwrap();
    let small = hae_jsonl::response_too_large(&big, usize::MAX);
    let small = serde_json::to_value(small).unwrap();
    assert_eq!(small["result"]["reportOmitted"], true);
    assert_eq!(
        validate::violations(&schema("paragraph_insert"), &small, true),
        [""; 0]
    );
    assert_eq!(c.finish().0, 0);
}
