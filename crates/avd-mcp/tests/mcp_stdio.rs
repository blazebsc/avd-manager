//! Protocol-level test of `avd-mcp` over stdio: initialize, notifications, tools, prompts,
//! resources, batch validation and error handling. Needs no Android SDK or emulator.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Client {
    fn spawn() -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_avd-mcp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn avd-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Client {
            child,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read response");
        assert!(!line.is_empty(), "avd-mcp closed stdout before answering");
        serde_json::from_str(&line).expect("response is JSON")
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let response = self.recv();
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], json!(id));
        response
    }

    fn initialize(&mut self) -> Value {
        let response = self.request(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "mcp-stdio-test", "version": "1.0" }
            }),
        );
        assert!(
            response.get("error").is_none(),
            "initialize failed: {response}"
        );
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        response["result"].clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn initialize_advertises_tools_prompts_and_resources() {
    let mut client = Client::spawn();
    let result = client.initialize();
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["serverInfo"]["name"], "avd-mcp");
    assert!(result["serverInfo"]["version"].is_string());
    assert!(
        result["instructions"]
            .as_str()
            .is_some_and(|s| s.contains("snapshot"))
    );
    assert!(result["capabilities"]["tools"].is_object());
    assert!(result["capabilities"]["prompts"].is_object());
    assert!(result["capabilities"]["resources"].is_object());
}

#[test]
fn notification_before_ping_gets_no_response_of_its_own() {
    let mut client = Client::spawn();
    client.initialize();
    // An unknown notification must be ignored silently; the next line must answer ping.
    client.send(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 99 } }));
    let response = client.request(2, "ping", json!({}));
    assert_eq!(response["result"], json!({}));
}

#[test]
fn tools_list_exposes_the_full_tool_set() {
    let mut client = Client::spawn();
    client.initialize();
    let response = client.request(2, "tools/list", json!({}));
    let tools = response["result"]["tools"].as_array().expect("tools array");
    assert!(
        tools.len() >= 80,
        "expected at least 80 tools, got {}",
        tools.len()
    );
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "avd_list",
        "avd_create",
        "avd_start",
        "avd_stop",
        "avd_delete",
        "avd_wipe",
        "sdk_install",
        "snapshot",
        "tap",
        "type_text",
        "wait_for",
        "expect",
        "batch",
        "screenshot",
        "logcat",
        "fill",
        "scroll_to",
        "drag",
        "double_tap",
        "wait_idle",
        "device_info",
        "device_rotate",
        "device_power",
        "emulator_console",
        "app_state",
        "avd_clone",
        "avd_snapshots",
        "snapshot_save",
        "snapshot_load",
        "snapshot_delete",
        "sdk_uninstall",
        "screen_record",
        "crashes",
        "shell",
        "open_url",
        "app_permission",
        "env_check",
        "sdk_bootstrap",
        "sdk_licenses",
        "quickstart",
        "devices_list",
        "adb_pair",
        "adb_connect",
        "adb_disconnect",
        "adb_restart",
        "device_battery",
        "device_network",
        "device_call",
        "device_end_call",
        "device_sms",
        "files_list",
        "read_file",
        "delete_file",
        "make_dir",
        "apk_info",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert!(
            tool["description"].as_str().is_some_and(|d| d.len() > 20),
            "{name} description too short"
        );
        assert_eq!(tool["inputSchema"]["type"], "object", "{name} schema");
        assert!(
            tool["inputSchema"]["properties"].is_object(),
            "{name} properties"
        );
        assert!(
            tool["inputSchema"]["required"].is_array(),
            "{name} required"
        );
    }
}

#[test]
fn tools_call_handles_success_errors_and_unknown_tools() {
    let mut client = Client::spawn();

    // A harmless tool works without any SDK.
    client.initialize();
    let response = client.request(
        2,
        "tools/call",
        json!({ "name": "wait", "arguments": { "seconds": 0 } }),
    );
    assert_eq!(response["result"]["isError"], false);
    assert_eq!(response["result"]["content"][0]["text"], "Waited 0s");

    // sdk_status always answers, with or without an SDK installed, and returns structured JSON.
    let response = client.request(
        3,
        "tools/call",
        json!({ "name": "sdk_status", "arguments": {} }),
    );
    assert_eq!(response["result"]["isError"], false);
    let structured = &response["result"]["structuredContent"];
    assert_eq!(structured["schema"], 1);
    assert!(structured["found"].is_boolean());
    assert!(structured["host_abi"].is_string());
    let text: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["host_abi"], structured["host_abi"]);

    // Unknown tool: a tool-level error result, not a JSON-RPC error.
    let response = client.request(
        4,
        "tools/call",
        json!({ "name": "no_such_tool", "arguments": {} }),
    );
    assert!(response.get("error").is_none());
    assert_eq!(response["result"]["isError"], true);
    assert!(
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown tool")
    );

    // Missing required argument is reported per-tool.
    let response = client.request(
        5,
        "tools/call",
        json!({ "name": "avd_create", "arguments": {} }),
    );
    assert_eq!(response["result"]["isError"], true);
    let message = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        message.contains("name") || message.contains("image"),
        "{message}"
    );
}

#[test]
fn batch_validates_every_step_before_running_any() {
    let mut client = Client::spawn();
    client.initialize();
    let response = client.request(
        2,
        "tools/call",
        json!({
            "name": "batch",
            "arguments": {
                "steps": [
                    { "tool": "wait", "args": { "seconds": 0 } },
                    { "tool": "not_a_tool", "args": {} }
                ]
            }
        }),
    );
    assert_eq!(response["result"]["isError"], true);
    let message = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        message.contains("step 2"),
        "should name the bad step: {message}"
    );
    assert!(message.contains("unknown tool"), "{message}");
    assert!(
        !message.contains("Waited 0s"),
        "no step may run when validation fails: {message}"
    );

    // Nested batches are rejected before running.
    let response = client.request(
        3,
        "tools/call",
        json!({ "name": "batch", "arguments": { "steps": [{ "tool": "batch", "args": { "steps": [] } }] } }),
    );
    assert_eq!(response["result"]["isError"], true);
    assert!(
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("nested")
    );

    // A valid batch runs and reports each step in order.
    let response = client.request(
        4,
        "tools/call",
        json!({
            "name": "batch",
            "arguments": {
                "steps": [
                    { "tool": "wait", "args": { "seconds": 0 } },
                    { "tool": "wait", "args": { "seconds": 0 } }
                ]
            }
        }),
    );
    assert_eq!(response["result"]["isError"], false);
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("[1/2] wait: ok"), "{text}");
    assert!(text.contains("[2/2] wait: ok"), "{text}");
}

#[test]
fn prompts_are_listed_and_rendered_with_arguments() {
    let mut client = Client::spawn();
    client.initialize();
    let list = client.request(2, "prompts/list", json!({}));
    let prompts = list["result"]["prompts"].as_array().expect("prompts");
    let names: Vec<&str> = prompts
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 5);
    for expected in [
        "qa_audit",
        "crash_triage",
        "explore_flow",
        "smoke_test",
        "form_test",
    ] {
        assert!(names.contains(&expected), "missing prompt {expected}");
    }

    let got = client.request(
        3,
        "prompts/get",
        json!({ "name": "crash_triage", "arguments": { "package": "com.example.demo", "avd": "Pixel_Test" } }),
    );
    let message = got["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(message.contains("com.example.demo"));
    assert!(
        message.contains("\"avd\": \"Pixel_Test\""),
        "names the AVD: {message}"
    );
    assert!(message.contains("logcat"), "describes the logcat step");

    // A required prompt argument missing is a JSON-RPC invalid-params error.
    let missing = client.request(
        4,
        "prompts/get",
        json!({ "name": "crash_triage", "arguments": {} }),
    );
    assert_eq!(missing["error"]["code"], -32602);
    let unknown = client.request(5, "prompts/get", json!({ "name": "nope", "arguments": {} }));
    assert_eq!(unknown["error"]["code"], -32602);

    let smoke = client.request(
        6,
        "prompts/get",
        json!({ "name": "smoke_test", "arguments": { "app": "com.example.demo" } }),
    );
    let message = smoke["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(message.contains("com.example.demo"));
    assert!(message.contains("crashes") && message.contains("app_launch"));
    let missing = client.request(
        7,
        "prompts/get",
        json!({ "name": "smoke_test", "arguments": {} }),
    );
    assert_eq!(missing["error"]["code"], -32602);
}

#[test]
fn resources_and_templates_are_exposed_and_unknown_uris_fail_cleanly() {
    let mut client = Client::spawn();
    client.initialize();
    let resources = client.request(2, "resources/list", json!({}));
    let list = resources["result"]["resources"].as_array().unwrap();
    assert!(list.iter().any(|r| r["uri"] == "avd://devices"));

    let templates = client.request(3, "resources/templates/list", json!({}));
    let templates = templates["result"]["resourceTemplates"].as_array().unwrap();
    for expected in [
        "avd://device/{avd}/snapshot",
        "avd://device/{avd}/info",
        "avd://device/{avd}/screenshot",
    ] {
        assert!(
            templates.iter().any(|t| t["uriTemplate"] == expected),
            "missing template {expected}"
        );
    }

    let unknown = client.request(4, "resources/read", json!({ "uri": "avd://nope" }));
    assert_eq!(unknown["error"]["code"], -32002);
}

#[test]
fn protocol_errors_are_json_rpc_shaped() {
    let mut client = Client::spawn();
    client.initialize();
    let unknown = client.request(2, "does/not/exist", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);

    // Malformed JSON gets a -32700 parse error with a null id.
    writeln!(client.stdin, "this is not json").unwrap();
    client.stdin.flush().unwrap();
    let parse_error = client.recv();
    assert_eq!(parse_error["error"]["code"], -32700);
    assert_eq!(parse_error["id"], Value::Null);

    // The server stays usable after the parse error.
    let ping = client.request(3, "ping", json!({}));
    assert_eq!(ping["result"], json!({}));
}
