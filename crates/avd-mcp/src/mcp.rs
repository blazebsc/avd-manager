//! Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0): initialize, tools,
//! prompts and resources.

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

use crate::tools::{self, Host};

const INSTRUCTIONS: &str = "\
AVD Manager controls Android Virtual Devices and drives running emulators through adb.
Read the screen with `snapshot` (elements with stable @eN refs, text, ids and pixel tap points) \
instead of taking screenshots; act with tap/long_press/double_tap/drag/swipe/scroll/type_text/key \
using a ref, id:<resource-id> or visible text, and read the next screen the action returns. \
`fill` types a whole form, `scroll_to` scrolls a target into view, `wait_for`/`expect`/`wait_idle` \
check UI state instead of guessing, and `batch` runs several tools in one call. \
Typical start: avd_list -> avd_start {name, headless:true} -> snapshot -> tap ... \
If no emulator exists yet: system_images -> sdk_install (if needed) -> avd_create -> avd_start. \
Beyond UI: app_install/app_launch/app_state/logcat/crashes, device_info and settings \
(device_rotate, device_ui_mode, device_font_scale, device_animations, device_power, \
device_location), snapshots (avd_snapshots/snapshot_save/snapshot_load/snapshot_delete), \
avd_clone, sdk_list_packages/sdk_install/sdk_uninstall, screen_record, screenshot (inline=true \
returns the image), emulator_console and shell escape hatches. \
The full guide is the skill `avd-emulator` (`avd-mcp skill` prints it).";

type RpcResult = Result<Value, (i64, String)>;

fn call_tool(host: &mut Host, params: &Value) -> RpcResult {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err((-32602, "tools/call requires params.name".into()));
    };
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    if !tools::has_tool(name) {
        return Ok(json!({
            "content": [{ "type": "text", "text": format!("unknown tool \"{name}\"; call tools/list for available tools") }],
            "isError": true
        }));
    }
    Ok(match tools::dispatch(host, name, &args) {
        Ok(outcome) => {
            let mut content = vec![json!({ "type": "text", "text": outcome.text })];
            if let Some((mime, data)) = outcome.image {
                content.push(json!({ "type": "image", "data": data, "mimeType": mime }));
            }
            let mut result = json!({ "content": content, "isError": false });
            if let Some(structured) = outcome.json {
                result["structuredContent"] = structured;
            }
            result
        }
        Err(error) => json!({
            "content": [{ "type": "text", "text": error }],
            "isError": true
        }),
    })
}

fn resources() -> Value {
    json!([
        {
            "uri": "avd://devices",
            "name": "AVD list",
            "description": "All Android Virtual Devices with configuration and running state (JSON).",
            "mimeType": "application/json"
        }
    ])
}

fn resource_templates() -> Value {
    json!([
        {
            "uriTemplate": "avd://device/{avd}/snapshot",
            "name": "Device screen",
            "description": "The current screen of a running AVD as text with @eN element refs.",
            "mimeType": "text/plain"
        },
        {
            "uriTemplate": "avd://device/{avd}/info",
            "name": "Device info",
            "description": "Hardware, OS, screen, rotation and battery info for a running AVD (JSON).",
            "mimeType": "application/json"
        },
        {
            "uriTemplate": "avd://device/{avd}/screenshot",
            "name": "Device screenshot",
            "description": "A PNG screenshot of a running AVD.",
            "mimeType": "image/png"
        }
    ])
}

fn read_resource(host: &mut Host, params: &Value) -> RpcResult {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return Err((-32602, "resources/read requires params.uri".into()));
    };
    if uri == "avd://devices" {
        return match tools::dispatch(host, "avd_list", &json!({})) {
            Ok(outcome) => Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": outcome.text }]
            })),
            Err(error) => Err((-32002, error)),
        };
    }
    let info_uri = uri
        .strip_prefix("avd://device/")
        .and_then(|rest| rest.strip_suffix("/info"));
    if let Some(avd) = info_uri.filter(|name| !name.is_empty() && !name.contains('/')) {
        return match tools::dispatch(host, "device_info", &json!({ "avd": avd })) {
            Ok(outcome) => Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": outcome.text }]
            })),
            Err(error) => Err((-32002, error)),
        };
    }
    let screenshot_uri = uri
        .strip_prefix("avd://device/")
        .and_then(|rest| rest.strip_suffix("/screenshot"));
    if let Some(avd) = screenshot_uri.filter(|name| !name.is_empty() && !name.contains('/')) {
        return match tools::dispatch(host, "screenshot", &json!({ "avd": avd, "inline": true })) {
            Ok(outcome) => match outcome.image {
                Some((mime, data)) => Ok(json!({
                    "contents": [{ "uri": uri, "mimeType": mime, "blob": data }]
                })),
                None => Err((-32002, "screenshot produced no image".into())),
            },
            Err(error) => Err((-32002, error)),
        };
    }
    let snapshot_uri = uri
        .strip_prefix("avd://device/")
        .and_then(|rest| rest.strip_suffix("/snapshot"));
    if let Some(avd) = snapshot_uri.filter(|name| !name.is_empty() && !name.contains('/')) {
        return match tools::dispatch(host, "snapshot", &json!({ "avd": avd })) {
            Ok(outcome) => Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "text/plain", "text": outcome.text }]
            })),
            Err(error) => Err((-32002, error)),
        };
    }
    Err((-32002, format!("unknown resource \"{uri}\"")))
}

fn prompts() -> Value {
    json!([
        {
            "name": "qa_audit",
            "description": "Explore the app on the emulator like a QA tester and report bugs with reproduction steps.",
            "arguments": [
                { "name": "avd", "description": "AVD to use (optional when exactly one emulator is running).", "required": false },
                { "name": "app", "description": "Package name or package/activity to launch first (optional).", "required": false }
            ]
        },
        {
            "name": "crash_triage",
            "description": "Reproduce an app crash or ANR, capture the stack trace from logcat and report the likely cause.",
            "arguments": [
                { "name": "avd", "description": "AVD to use (optional).", "required": false },
                { "name": "package", "description": "Package name of the app to triage.", "required": true }
            ]
        },
        {
            "name": "explore_flow",
            "description": "Walk through a user goal in the app and report the steps as a reusable flow.",
            "arguments": [
                { "name": "avd", "description": "AVD to use (optional).", "required": false },
                { "name": "goal", "description": "What the flow should accomplish, e.g. 'sign in and open settings'.", "required": true }
            ]
        },
        {
            "name": "smoke_test",
            "description": "Install (optional), launch and smoke-test an app: foreground check, screenshots, logcat crash check and a pass/fail report.",
            "arguments": [
                { "name": "avd", "description": "AVD to use (optional).", "required": false },
                { "name": "app", "description": "Package name or package/activity to launch.", "required": true },
                { "name": "apk", "description": "Optional local APK path to install first.", "required": false }
            ]
        },
        {
            "name": "form_test",
            "description": "Test a form: fill fields, submit, verify validation errors and the success state.",
            "arguments": [
                { "name": "avd", "description": "AVD to use (optional).", "required": false },
                { "name": "fields", "description": "Comma-separated field labels to fill, e.g. 'Email, Password'.", "required": false }
            ]
        }
    ])
}

fn arg_text(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn prompt_text(name: &str, args: &Value) -> Result<Value, (i64, String)> {
    let avd_hint = arg_text(args, "avd")
        .map(|a| format!(" Always pass \"avd\": \"{a}\" to device tools."))
        .unwrap_or_default();
    let text = match name {
        "qa_audit" => {
            let app = arg_text(args, "app");
            let launch = match &app {
                Some(app) => format!("The app under test is `{app}`. Start it with app_launch (pass app=\"{app}\") if it is not already in front."),
                None => "No app was named: use app_list (and the snapshot's foreground component) to find the app under test, or ask which app to audit.".into(),
            };
            format!(
                "Audit the Android app on the emulator as a QA tester, using only the avd-mcp tools.{avd_hint}\n\n\
                 {launch}\n\n\
                 1. Check the device: avd_status. If nothing is running, avd_list, then avd_start (headless=true if no window is needed), app_launch if needed.\n\
                 2. Read the screen with snapshot. Move with tap, long_press, scroll, swipe, type_text and key, preferring targets by visible text or id: over raw x/y. Read the screen each action returns; when the screen is large use after=\"diff\" to see only what changed.\n\
                 3. Walk the main screens and controls. Look for: crashes and ANRs (logcat with package=<pkg>, filter=\"FATAL EXCEPTION\" or \"ANR in\"), dead buttons, blank or stuck loading states, error dialogs, clipped or overlapping text visible in the snapshot, flows that need retries, and back-button traps.\n\
                 4. Record every finding with severity, the snapshot header line (device/foreground), the target ref/id/text, what you did, expected vs actual, and the relevant logcat lines. Use expect/wait_for to confirm state instead of guessing.\n\
                 5. Finish with a concise report ordered by severity and exact reproduction steps (tools + targets) for each finding. Do not delete AVDs, wipe data, or change settings you do not need."
            )
        }
        "crash_triage" => {
            let package = arg_text(args, "package").ok_or((
                -32602,
                "crash_triage requires the \"package\" argument".to_string(),
            ))?;
            format!(
                "Triage the crash or ANR of `{package}` on the Android emulator using only the avd-mcp tools.{avd_hint}\n\n\
                 1. avd_status to find the running emulator. If none is running, avd_list and avd_start.\n\
                 2. logcat with clear=true, package=\"{package}\" to start from a clean buffer.\n\
                 3. app_launch app=\"{package}\" (append a component with app_terminate first if you need a cold start). Read the screen the launch returns; snapshot as needed while you reproduce the steps the user described.\n\
                 4. If the app dies or hangs: logcat package=\"{package}\" lines=400, then filter=\"FATAL EXCEPTION\" (or \"ANR in\") and read the full stack trace. Note the exception type, message, and the first app-owned frame (line with your package name).\n\
                 5. Check avd_status and snapshot afterwards to see whether the system returned to the launcher or shows a crash dialog. If the crash is not reproducible, say so and list what you tried.\n\
                 6. Report: summary, exception + top frames, likely cause, exact reproduction steps (tools and targets), and suggested next step. Do not delete or wipe anything."
            )
        }
        "explore_flow" => {
            let goal = arg_text(args, "goal").ok_or((
                -32602,
                "explore_flow requires the \"goal\" argument".to_string(),
            ))?;
            format!(
                "Explore the goal \"{goal}\" in the Android app on the emulator using only the avd-mcp tools.{avd_hint}\n\n\
                 1. avd_status (start an emulator with avd_start if needed); snapshot to see where you are. Launch the relevant app with app_launch if it is not in front.\n\
                 2. Repeat until the goal is reached or clearly blocked: snapshot, choose one action (tap/long_press/scroll/swipe/type_text/key), perform it, read the screen it returns. Prefer targets by text or id: and use after=\"none\" when you will take a fresh snapshot next.\n\
                 3. When typing into a field, type_text with target=<field>, clear=true where needed, and submit=true for the final field. Use wait_for/expect for loading states instead of sleeping blindly.\n\
                 4. If something fails, try one recovery (back, dismiss dialog) and note it; check logcat if the app misbehaves.\n\
                 5. Report the flow as numbered steps: the tool call (with target), what appeared on screen, and any dead ends or bugs found. Finish with a ready-to-run batch definition (steps=[...]) that replays the successful path."
            )
        }
        "smoke_test" => {
            let app = arg_text(args, "app").ok_or((
                -32602,
                "smoke_test requires the \"app\" argument".to_string(),
            ))?;
            let apk = arg_text(args, "apk");
            let install = match &apk {
                Some(apk) => format!("Install the build with app_install (apk=\"{apk}\"), then "),
                None => "First check app_state that the package is installed (app_install if you have an APK), then ".into(),
            };
            format!(
                "Smoke-test `{app}` on the Android emulator using only the avd-mcp tools.{avd_hint}\n\n\
                 1. avd_status to find the running emulator (avd_list + avd_start headless=true if none is running).\n\
                 2. {install}clear the log with logcat (clear=true) and launch with app_launch (app=\"{app}\"); read the screen the launch returns.\n\
                 3. app_foreground to confirm the app's package is in front. wait_idle to let the first screen settle; snapshot or screenshot (inline=true) to inspect it.\n\
                 4. Walk the first key interaction or two (tap a primary button, open a tab) and check the screen each returns.\n\
                 5. crashes (lines=400) and logcat package=\"{app}\" filter=\"FATAL\" to confirm there is no crash or ANR.\n\
                 6. Report PASS or FAIL with: foreground component, screens seen (snapshot headers), errors found, and the relevant log lines. Do not delete or wipe the AVD."
            )
        }
        "form_test" => {
            let fields = arg_text(args, "fields")
                .map(|f| format!("The fields to fill (in order): {f}."))
                .unwrap_or_else(|| "Identify the form's fields from snapshot first.".into());
            format!(
                "Test the form currently on screen using only the avd-mcp tools.{avd_hint}\n\n\
                 1. snapshot to read the form. {fields}\n\
                 2. Test validation first: use fill with empty or clearly invalid values (or clear a required field), tap submit, and expect/wait_for the error text.\n\
                 3. Then fill the real values with one fill call (fields=[{{target, text, clear:true}}, ...], submit=\"<button target>\"); read the returned screen.\n\
                 4. If a field fails, the fill error names the field and visible labels — correct the target. Use type_text/click if a custom control is not a normal EditText.\n\
                 5. Confirm the success state with expect or wait_for and check logcat for errors. Report the values used, validation messages seen, the final screen, and any bug found (with steps)."
            )
        }
        other => return Err((-32602, format!("unknown prompt \"{other}\""))),
    };
    Ok(json!({
        "description": format!("avd-mcp prompt {name}"),
        "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
    }))
}

fn handle(host: &mut Host, method: &str, params: &Value, protocol: &mut String) -> RpcResult {
    match method {
        "initialize" => {
            if let Some(version) = params.get("protocolVersion").and_then(Value::as_str) {
                *protocol = version.to_string();
            }
            let supported = ["2024-11-05", "2025-03-26", "2025-06-18"];
            let negotiated = if supported.contains(&protocol.as_str()) {
                protocol.clone()
            } else {
                "2025-06-18".to_string()
            };
            Ok(json!({
                "protocolVersion": negotiated,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false },
                    "prompts": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "avd-mcp",
                    "title": "AVD Manager",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": INSTRUCTIONS
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools::tool_specs() })),
        "tools/call" => call_tool(host, params),
        "resources/list" => Ok(json!({ "resources": resources() })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": resource_templates() })),
        "resources/read" => read_resource(host, params),
        "prompts/list" => Ok(json!({ "prompts": prompts() })),
        "prompts/get" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Err((-32602, "prompts/get requires params.name".into()));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            prompt_text(name, &args)
        }
        other => Err((-32601, format!("method not found: {other}"))),
    }
}

/// Serve MCP on stdin/stdout until stdin closes.
pub fn serve() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut host = Host::new();
    let mut protocol = "2025-06-18".to_string();
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(error) => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {error}") }
                });
                let _ = writeln!(out, "{response}");
                let _ = out.flush();
                continue;
            }
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue; // responses to server-initiated requests are not expected
        };
        let Some(id) = message.get("id").cloned() else {
            continue; // notification (notifications/initialized, notifications/cancelled, ...)
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let response = match handle(&mut host, method, &params, &mut protocol) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": message }
            }),
        };
        if writeln!(out, "{response}").is_err() || out.flush().is_err() {
            break;
        }
    }
}
