//! Tool definitions and execution for the avd-mcp MCP server (and `avd-mcp call`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use avd_core::avd::{self, CreateAvd, LaunchOptions};
use avd_core::device::{self, RefTable, Snapshot};
use avd_core::packages;
use avd_core::sdk::Sdk;

pub const SDK_MISSING: &str = "Android SDK not found. Set ANDROID_HOME (or ANDROID_SDK_ROOT) to an SDK with emulator/, cmdline-tools/latest/bin and platform-tools.";

pub struct Host {
    sdk: Option<Sdk>,
    refs: HashMap<String, RefTable>,
    last: HashMap<String, Snapshot>,
}

impl Host {
    pub fn new() -> Host {
        Host {
            sdk: Sdk::discover(),
            refs: HashMap::new(),
            last: HashMap::new(),
        }
    }

    pub fn sdk(&mut self) -> Result<Sdk, String> {
        if self.sdk.is_none() {
            self.sdk = Sdk::discover();
        }
        self.sdk.clone().ok_or_else(|| SDK_MISSING.to_string())
    }

    fn snapshot_for(&mut self, sdk: &Sdk, avd: &str, serial: &str) -> Result<Snapshot, String> {
        let refs = self.refs.entry(avd.to_string()).or_default();
        let snap = device::take_snapshot(sdk, serial, avd, refs)?;
        self.last.insert(avd.to_string(), snap.clone());
        Ok(snap)
    }
}

pub struct Outcome {
    pub text: String,
    pub json: Option<Value>,
}

impl Outcome {
    fn text(text: impl Into<String>) -> Outcome {
        Outcome {
            text: text.into(),
            json: None,
        }
    }
    fn json(value: Value) -> Outcome {
        Outcome {
            text: serde_json::to_string_pretty(&value).unwrap_or_default(),
            json: Some(value),
        }
    }
    fn with_json(text: impl Into<String>, value: Value) -> Outcome {
        Outcome {
            text: text.into(),
            json: Some(value),
        }
    }
}

// ---------------------------------------------------------------- argument helpers

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn req_str(args: &Value, key: &str) -> Result<String, String> {
    arg_str(args, key)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("missing required argument \"{key}\""))
}

fn req_path(args: &Value, key: &str) -> Result<PathBuf, String> {
    req_str(args, key).map(PathBuf::from)
}

fn opt_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn opt_u64(args: &Value, key: &str, default: u64) -> u64 {
    args.get(key).and_then(Value::as_u64).unwrap_or(default)
}

fn opt_u32(args: &Value, key: &str) -> Option<u32> {
    args.get(key)
        .and_then(Value::as_u64)
        .map(|v| v.min(u32::MAX as u64) as u32)
}

fn opt_i64(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(Value::as_i64)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("\n… (truncated)");
    out
}

// ---------------------------------------------------------------- tool schemas

fn p_avd() -> Value {
    json!({
        "type": "string",
        "description": "AVD name (from avd_list). Optional when exactly one emulator is running; defaults to $AVD_MCP_AVD if set."
    })
}

fn p_after() -> Value {
    json!({
        "type": "string",
        "enum": ["full", "diff", "none"],
        "description": "Answer after the action: \"full\" next screen (default), \"diff\" only changes, \"none\" just the action line."
    })
}

fn p_settle() -> Value {
    json!({
        "type": "integer",
        "description": "Milliseconds to wait after the input before reading the screen (default 450)."
    })
}

fn p_target(what: &str) -> Value {
    json!({
        "type": "string",
        "description": format!("What to {what}: @eN ref from the last snapshot, id:<resource-id> (or its part after /), or visible text/content description.")
    })
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

/// The `tools/list` result. Descriptions say what each tool returns so an agent can pick well.
pub fn tool_specs() -> Vec<Value> {
    let mut tools = Vec::new();
    let mut add = |name: &str, description: &str, input: Value| {
        tools.push(json!({ "name": name, "description": description, "inputSchema": input }));
    };

    // --- AVD lifecycle
    add(
        "avd_list",
        "List Android Virtual Devices (AVDs) with image, RAM, cores, disk and whether each is running. Returns JSON.",
        schema(json!({}), &[]),
    );
    add(
        "avd_create",
        "Create an AVD from an installed system image (see system_images / sdk_install). Returns the created AVD as JSON.",
        schema(
            json!({
                "name": {"type": "string", "description": "New AVD name: letters, digits, '_', '.', '-' only."},
                "image": {"type": "string", "description": "System image package path, e.g. system-images;android-36;google_apis;x86_64 (from system_images)."},
                "device": {"type": "string", "description": "Device profile id from device_profiles, e.g. pixel_8. Optional."},
                "ram_mb": {"type": "integer", "description": "RAM in MB, e.g. 2048 or 4096. Optional."},
                "cores": {"type": "integer", "description": "CPU cores, e.g. 2 or 4. Optional."},
                "disk_gb": {"type": "integer", "description": "Internal storage in GB, e.g. 8. Optional."},
            }),
            &["name", "image"],
        ),
    );
    add(
        "avd_edit",
        "Change RAM, CPU cores or internal storage of an existing AVD. Returns the updated AVD as JSON.",
        schema(
            json!({
                "name": {"type": "string", "description": "AVD name."},
                "ram_mb": {"type": "integer"},
                "cores": {"type": "integer"},
                "disk_gb": {"type": "integer"},
            }),
            &["name"],
        ),
    );
    add(
        "avd_delete",
        "Delete an AVD and its disk data. Refuses while running unless stop=true. Returns JSON.",
        schema(
            json!({
                "name": {"type": "string"},
                "stop": {"type": "boolean", "description": "Stop the AVD first if it is running (default false)."},
            }),
            &["name"],
        ),
    );
    add(
        "avd_wipe",
        "Wipe an AVD's user data and snapshots without booting it (userdata, cache, snapshots are removed). The AVD must be stopped. Returns JSON.",
        schema(json!({ "name": {"type": "string"} }), &["name"]),
    );
    add(
        "avd_start",
        "Start an emulator for an AVD and (by default) wait until Android has booted. Returns JSON with serial, booted, elapsed_ms. Already-running AVDs are an error.",
        schema(
            json!({
                "name": {"type": "string"},
                "cold": {"type": "boolean", "description": "Cold boot: ignore saved snapshot (-no-snapshot-load)."},
                "headless": {"type": "boolean", "description": "Run without a window (-no-window), ideal for agents and CI."},
                "wipe": {"type": "boolean", "description": "Wipe user data before starting (implies cold)."},
                "wait_boot": {"type": "boolean", "description": "Wait until sys.boot_completed=1 (default true)."},
                "timeout_s": {"type": "integer", "description": "Boot timeout in seconds (default 180)."},
            }),
            &["name"],
        ),
    );
    add(
        "avd_stop",
        "Stop a running AVD with `adb emu kill` and wait until it detaches. Returns JSON.",
        schema(json!({ "name": {"type": "string"} }), &["name"]),
    );
    add(
        "avd_wait_boot",
        "Wait until a running AVD has finished booting (sys.boot_completed=1). Returns JSON with serial and elapsed_ms.",
        schema(
            json!({
                "name": {"type": "string"},
                "timeout_s": {"type": "integer", "description": "Timeout in seconds (default 180)."},
            }),
            &["name"],
        ),
    );
    add(
        "avd_status",
        "Status of a specific AVD (running, serial, booted, foreground app, screen size) or of the whole host (running emulators, adb devices) when no name is given. Returns JSON.",
        schema(json!({ "avd": p_avd() }), &[]),
    );

    // --- SDK / packages
    add(
        "sdk_status",
        "Report where the Android SDK is, which tools were found (emulator, avdmanager, sdkmanager, adb), AVD home and the host ABI. Returns JSON.",
        schema(json!({}), &[]),
    );
    add(
        "device_profiles",
        "List device profile definitions usable with avd_create (id, name, OEM, tag). Returns JSON.",
        schema(json!({}), &[]),
    );
    add(
        "system_images",
        "List system images already installed in the SDK, with their sdkmanager package path. Returns JSON.",
        schema(json!({}), &[]),
    );
    add(
        "sdk_list_packages",
        "List SDK packages from `sdkmanager --list` (network). By default only system images for this host's ABI, newest first, with installed flags. Returns JSON.",
        schema(
            json!({
                "query": {"type": "string", "description": "Case-insensitive substring filter on package path or description."},
                "system_images_only": {"type": "boolean", "description": "Only system images for the host ABI (default true). Set false for every SDK package (emulator, platform-tools, platforms, build-tools, ...)."},
                "installed_only": {"type": "boolean", "description": "Only installed packages (default false)."},
                "limit": {"type": "integer", "description": "Maximum packages to return (default 120, max 1000)."},
            }),
            &[],
        ),
    );
    add(
        "sdk_install",
        "Download and install an SDK package with `sdkmanager` (licenses are accepted automatically). Use for system images, \"emulator\", \"platform-tools\", etc. Blocks until finished; large images take minutes. Returns JSON.",
        schema(
            json!({
                "package": {"type": "string", "description": "Package path, e.g. system-images;android-36;google_apis;x86_64, or emulator / platform-tools."},
            }),
            &["package"],
        ),
    );

    // --- Apps
    add(
        "app_install",
        "Install an APK on the running emulator (`adb install -r`). Returns the adb output.",
        schema(
            json!({
                "apk": {"type": "string", "description": "Path to a local .apk file."},
                "avd": p_avd(),
                "grant_permissions": {"type": "boolean", "description": "Grant runtime permissions listed in the manifest (-g, default true)."},
            }),
            &["apk"],
        ),
    );
    add(
        "app_uninstall",
        "Uninstall a package from the running emulator. Returns the adb output.",
        schema(
            json!({ "package": {"type": "string"}, "avd": p_avd() }),
            &["package"],
        ),
    );
    add(
        "app_launch",
        "Launch an app (package name or package/activity) with `am start -W`, then answer with the screen. Returns an action line plus the next snapshot.",
        schema(
            json!({
                "app": {"type": "string", "description": "Package name (e.g. com.android.settings) or component (com.example/.MainActivity)."},
                "avd": p_avd(),
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["app"],
        ),
    );
    add(
        "app_terminate",
        "Force-stop an app (`am force-stop`). Returns an action line and the next screen.",
        schema(
            json!({ "package": {"type": "string"}, "avd": p_avd(), "after": p_after(), "settle_ms": p_settle() }),
            &["package"],
        ),
    );
    add(
        "app_list",
        "List installed packages. Third-party packages only by default; all=true includes system apps. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "all": {"type": "boolean", "description": "Include system packages (default false)."},
            }),
            &[],
        ),
    );
    add(
        "logcat",
        "Read the device log buffer (`logcat -d`). Optionally filtered to the pid of a package and/or a substring. Returns text.",
        schema(
            json!({
                "avd": p_avd(),
                "package": {"type": "string", "description": "Restrict to this app's current pid."},
                "lines": {"type": "integer", "description": "Number of trailing lines to read (default 100, max 5000)."},
                "filter": {"type": "string", "description": "Only keep lines containing this text (case-insensitive)."},
                "clear": {"type": "boolean", "description": "Clear the buffer first (default false)."},
            }),
            &[],
        ),
    );
    add(
        "push_file",
        "Push a local file to the device with `adb push`.",
        schema(
            json!({
                "avd": p_avd(),
                "local": {"type": "string", "description": "Local file path."},
                "remote": {"type": "string", "description": "Destination path on the device, e.g. /sdcard/test.png."},
            }),
            &["local", "remote"],
        ),
    );
    add(
        "pull_file",
        "Pull a file from the device with `adb pull`.",
        schema(
            json!({
                "avd": p_avd(),
                "remote": {"type": "string", "description": "File path on the device."},
                "local": {"type": "string", "description": "Destination path on this computer."},
            }),
            &["remote", "local"],
        ),
    );

    // --- Screen and input
    add(
        "snapshot",
        "Read the screen as text: one line per element with a stable @eN ref, role, text, resource-id and tap point in pixels. Header names device, screen size and foreground app. Refs stay stable across calls. Use this instead of screenshots to see the screen; returns text.",
        schema(
            json!({
                "avd": p_avd(),
                "diff": {"type": "boolean", "description": "Answer only what changed since the previous snapshot (+ new, - gone)."},
            }),
            &[],
        ),
    );
    add(
        "screenshot",
        "Save a PNG screenshot of the device screen to a local file and return its path. Only when pixels matter (layout, images, games). Returns text with the path.",
        schema(
            json!({
                "avd": p_avd(),
                "path": {"type": "string", "description": "Local PNG path (default: system temp dir)."},
            }),
            &[],
        ),
    );
    add(
        "tap",
        "Tap an element (target: @eN, id:..., text) or pixel coordinates (x, y). Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "target": p_target("tap"),
                "x": {"type": "integer", "description": "Pixel x (with y) instead of target."},
                "y": {"type": "integer", "description": "Pixel y (with x) instead of target."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &[],
        ),
    );
    add(
        "long_press",
        "Press and hold an element or point (default 700 ms). Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "target": p_target("press"),
                "x": {"type": "integer"},
                "y": {"type": "integer"},
                "duration_ms": {"type": "integer", "description": "Hold time in ms (default 700)."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &[],
        ),
    );
    add(
        "swipe",
        "Swipe between two points in pixels. Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "x1": {"type": "integer"}, "y1": {"type": "integer"},
                "x2": {"type": "integer"}, "y2": {"type": "integer"},
                "duration_ms": {"type": "integer", "description": "Swipe duration in ms (default 300)."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["x1", "y1", "x2", "y2"],
        ),
    );
    add(
        "scroll",
        "Scroll the screen content: direction \"down\" reveals content further down (finger swipes up), \"up\"/\"left\"/\"right\" likewise. Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "direction": {"type": "string", "enum": ["down", "up", "left", "right"]},
                "amount": {"type": "number", "description": "Fraction of the screen to travel, 0.1-0.9 (default 0.5)."},
                "at": {"type": "string", "description": "Optional start point \"x,y\" in pixels; default centre of screen."},
                "duration_ms": {"type": "integer", "description": "Swipe duration in ms (default 300)."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["direction"],
        ),
    );
    add(
        "type_text",
        "Type text (ASCII) into the focused field, optionally tapping target first and clearing it. Use submit=true to press Enter afterwards. Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "text": {"type": "string"},
                "target": p_target("tap on before typing (optional; uses the already focused field otherwise)"),
                "clear": {"type": "boolean", "description": "Clear the field before typing (select all + delete)."},
                "submit": {"type": "boolean", "description": "Press Enter after typing (IME action / form submit)."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["text"],
        ),
    );
    add(
        "key",
        "Press a key by name: back, home, enter, tab, delete, escape, up, down, left, right, menu, app_switch, power, volume_up, volume_down, space, move_end, move_home, or KEYCODE_* / numeric. Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "key": {"type": "string"},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["key"],
        ),
    );
    add(
        "wait_for",
        "Wait until a target appears on screen (or disappears with gone=true). Returns PASS with the screen, or FAIL (isError) with what is visible instead. Use it instead of sleeping before asserting.",
        schema(
            json!({
                "avd": p_avd(),
                "target": p_target("wait for"),
                "gone": {"type": "boolean", "description": "Wait until the target is no longer on screen."},
                "contains": {"type": "string", "description": "Also require the matched element's text/content description to contain this substring."},
                "timeout_s": {"type": "number", "description": "Timeout in seconds (default 10)."},
            }),
            &["target"],
        ),
    );
    add(
        "expect",
        "Check right now that a target is on screen (or gone=true that it is not), optionally that its text contains a substring. Returns PASS + screen or FAIL (isError) + screen. Use timeout_s to wait.",
        schema(
            json!({
                "avd": p_avd(),
                "target": p_target("check"),
                "gone": {"type": "boolean"},
                "contains": {"type": "string"},
                "timeout_s": {"type": "number", "description": "Wait up to this many seconds (default 0)."},
            }),
            &["target"],
        ),
    );
    add(
        "wait",
        "Simply wait N seconds (max 30) without touching the screen. Useful between batch steps for animations or network loads.",
        schema(
            json!({ "seconds": {"type": "number", "description": "Seconds to wait (default 1)."} }),
            &[],
        ),
    );
    add(
        "batch",
        "Run several tool calls in one request. Each step is {tool, args}. All tools/arguments are validated before the first step runs; execution stops at the first failing step. Returns one block per step. Do not nest batch.",
        schema(
            json!({
                "steps": {
                    "type": "array",
                    "description": "Steps to run in order, max 50.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "tool": {"type": "string", "description": "Tool name (not \"batch\")."},
                            "args": {"type": "object", "description": "Tool arguments object."},
                        },
                        "required": ["tool"],
                    },
                },
                "stop_on_error": {"type": "boolean", "description": "Stop at the first failing step (default true)."},
            }),
            &["steps"],
        ),
    );

    tools
}

pub fn has_tool(name: &str) -> bool {
    tool_specs()
        .iter()
        .any(|t| t.get("name").and_then(Value::as_str) == Some(name))
}

/// Required argument names for pre-validating `batch` steps and `avd-mcp call`.
pub fn required_args(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "avd_list" | "avd_status" | "sdk_status" | "device_profiles" | "system_images"
        | "sdk_list_packages" | "app_list" | "logcat" | "snapshot" | "screenshot" | "tap"
        | "long_press" | "wait" => &[],
        "avd_create" => &["name", "image"],
        "avd_edit" | "avd_wait_boot" | "avd_stop" | "avd_wipe" => &["name"],
        "avd_delete" => &["name"],
        "avd_start" => &["name"],
        "sdk_install" => &["package"],
        "app_install" => &["apk"],
        "app_uninstall" | "app_terminate" => &["package"],
        "app_launch" => &["app"],
        "push_file" => &["local", "remote"],
        "pull_file" => &["remote", "local"],
        "swipe" => &["x1", "y1", "x2", "y2"],
        "scroll" => &["direction"],
        "type_text" => &["text"],
        "key" => &["key"],
        "wait_for" | "expect" => &["target"],
        "batch" => &["steps"],
        _ => return None,
    })
}

// ---------------------------------------------------------------- device resolution

fn running_list_text(sdk: &Sdk) -> String {
    let running = device::running_emulators(sdk);
    if running.is_empty() {
        "none are running".to_string()
    } else {
        let names: Vec<String> = running
            .iter()
            .map(|r| format!("{} ({})", r.avd, r.serial))
            .collect();
        format!("running: {}", names.join(", "))
    }
}

fn resolve_device(host: &mut Host, args: &Value) -> Result<(Sdk, String, String), String> {
    let sdk = host.sdk()?;
    let running = device::running_emulators(&sdk);
    if let Some(name) = arg_str(args, "avd")
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        if let Some(r) = running.iter().find(|r| r.avd == name) {
            return Ok((sdk.clone(), name.to_string(), r.serial.clone()));
        }
        return Err(format!(
            "AVD \"{name}\" is not running ({})",
            running_list_text(&sdk)
        ));
    }
    if let Ok(name) = std::env::var("AVD_MCP_AVD")
        && !name.trim().is_empty()
        && let Some(r) = running.iter().find(|r| r.avd == name.trim())
    {
        return Ok((sdk.clone(), name.trim().to_string(), r.serial.clone()));
    }
    match running.as_slice() {
        [] => Err(format!(
            "no emulator is running ({}). Start one with avd_start, or list AVDs with avd_list.",
            running_list_text(&sdk)
        )),
        [one] => Ok((sdk.clone(), one.avd.clone(), one.serial.clone())),
        many => Err(format!(
            "several emulators are running; pass \"avd\": {}",
            many.iter()
                .map(|r| r.avd.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

// ---------------------------------------------------------------- action answers

#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Full,
    Diff,
    None,
}

fn parse_after(args: &Value) -> After {
    match arg_str(args, "after") {
        Some("none") => After::None,
        Some("diff") => After::Diff,
        _ => After::Full,
    }
}

fn finish_action(
    host: &mut Host,
    sdk: &Sdk,
    avd: &str,
    serial: &str,
    action: &str,
    args: &Value,
) -> Result<Outcome, String> {
    let after = parse_after(args);
    if after == After::None {
        return Ok(Outcome::text(action));
    }
    let before = host.last.get(avd).cloned();
    let settle = opt_u64(args, "settle_ms", 450).min(5000);
    std::thread::sleep(Duration::from_millis(settle));
    let snap = host.snapshot_for(sdk, avd, serial)?;
    let body = match after {
        After::Diff => match before {
            Some(before) => device::diff_snapshots(&before, &snap),
            None => snap.text.clone(),
        },
        After::Full => {
            if before.as_ref().is_some_and(|b| b.text == snap.text) {
                "The screen did not change.".to_string()
            } else {
                snap.text.clone()
            }
        }
        After::None => unreachable!(),
    };
    Ok(Outcome::text(format!("{action}\n{body}")))
}

/// Resolve `target` or `x`/`y` to a pixel point, taking a fresh snapshot when needed.
fn resolve_point(
    host: &mut Host,
    sdk: &Sdk,
    avd: &str,
    serial: &str,
    args: &Value,
) -> Result<(i32, i32, String), String> {
    if let Some(target) = arg_str(args, "target")
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let snap = host.snapshot_for(sdk, avd, serial)?;
        let index = device::match_target(&snap.nodes, target)?;
        let node = &snap.nodes[index];
        return Ok((
            node.center.0,
            node.center.1,
            format!("@e{} \"{}\"", node.ref_id, node.label),
        ));
    }
    let (Some(x), Some(y)) = (opt_i64(args, "x"), opt_i64(args, "y")) else {
        return Err("pass either \"target\" or numeric \"x\" and \"y\"".into());
    };
    Ok((x as i32, y as i32, format!("({x},{y})")))
}

// ---------------------------------------------------------------- checks

enum Verdict {
    Pass(String),
    Pending(String),
}

fn evaluate(snap: &Snapshot, target: &str, gone: bool, contains: Option<&str>) -> Verdict {
    match device::match_target(&snap.nodes, target) {
        Ok(index) => {
            let node = &snap.nodes[index];
            let name = format!("@e{} \"{}\"", node.ref_id, node.label);
            if gone {
                return Verdict::Pending(format!("{name} is still on screen"));
            }
            if let Some(needle) = contains {
                let haystack =
                    format!("{} {} {}", node.text, node.content_desc, node.label).to_lowercase();
                if !haystack.contains(&needle.to_lowercase()) {
                    return Verdict::Pending(format!(
                        "{name} is on screen but its text does not contain \"{needle}\""
                    ));
                }
                return Verdict::Pass(format!("{name} contains \"{needle}\""));
            }
            Verdict::Pass(format!("{name} is on screen"))
        }
        Err(why) => {
            if gone {
                Verdict::Pass(format!("\"{target}\" is not on screen"))
            } else {
                Verdict::Pending(why)
            }
        }
    }
}

fn wait_or_expect(host: &mut Host, args: &Value, default_timeout: f64) -> Result<Outcome, String> {
    let (sdk, avd, serial) = resolve_device(host, args)?;
    let target = req_str(args, "target")?;
    let gone = opt_bool(args, "gone", false);
    let contains = arg_str(args, "contains").map(str::to_string);
    let timeout_s = args
        .get("timeout_s")
        .and_then(Value::as_f64)
        .unwrap_or(default_timeout)
        .clamp(0.0, 600.0);
    let start = Instant::now();
    let deadline = start + Duration::from_secs_f64(timeout_s);
    loop {
        let snap = host.snapshot_for(&sdk, &avd, &serial)?;
        match evaluate(&snap, &target, gone, contains.as_deref()) {
            Verdict::Pass(why) => {
                return Ok(Outcome::text(format!(
                    "PASS: {why} ({} ms)\n{}",
                    start.elapsed().as_millis(),
                    snap.text
                )));
            }
            Verdict::Pending(why) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "FAIL: {why} (after {:.1}s)\n{}",
                        start.elapsed().as_secs_f64(),
                        snap.text
                    ));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(350));
    }
}

// ---------------------------------------------------------------- JSON views

fn avd_json(sdk: &Sdk, a: &avd::Avd, running: &[device::RunningEmulator]) -> Value {
    let serial = running
        .iter()
        .find(|r| r.avd == a.name)
        .map(|r| r.serial.clone());
    json!({
        "name": a.name,
        "display_name": a.display_name,
        "api": a.api,
        "tag": a.tag,
        "abi": a.abi,
        "image": if a.api.is_empty() { String::new() } else { packages::image_label(&a.api, &a.tag, &a.abi) },
        "ram_mb": a.ram_mb,
        "cores": a.cores,
        "disk": a.disk,
        "device": a.device,
        "dir": a.dir.display().to_string(),
        "running": serial.is_some(),
        "serial": serial,
    })
    .tap(|_| {
        let _ = sdk;
    })
}

trait Tap: Sized {
    fn tap(self, f: impl FnOnce(&Self)) -> Self {
        f(&self);
        self
    }
}
impl<T> Tap for T {}

fn package_json(p: &packages::Package) -> Value {
    let mut value = json!({
        "path": p.path,
        "version": p.version,
        "description": p.description,
        "installed": p.installed,
        "kind": p.kind,
    });
    if p.kind == "system-images" {
        let parts = packages::package_parts(&p.path);
        if parts.len() >= 4 {
            value["label"] = json!(packages::image_label(parts[1], parts[2], parts[3]));
            value["api"] = json!(parts[1]);
            value["tag"] = json!(parts[2]);
            value["abi"] = json!(parts[3]);
        }
    }
    value
}

// ---------------------------------------------------------------- dispatch

pub fn dispatch(host: &mut Host, name: &str, args: &Value) -> Result<Outcome, String> {
    let args = if args.is_null() { &json!({}) } else { args };
    if !args.is_object() {
        return Err("arguments must be a JSON object".into());
    }
    match name {
        // ------------------------------------------------ AVD lifecycle
        "avd_list" => {
            let sdk = host.sdk()?;
            let running = device::running_emulators(&sdk);
            let avds: Vec<Value> = avd::list_avds(&sdk.avd_home)
                .iter()
                .map(|a| avd_json(&sdk, a, &running))
                .collect();
            Ok(Outcome::json(json!({
                "schema": 1,
                "sdk_root": sdk.root.display().to_string(),
                "avd_home": sdk.avd_home.display().to_string(),
                "count": avds.len(),
                "avds": avds,
            })))
        }
        "avd_create" => {
            let sdk = host.sdk()?;
            let request = CreateAvd {
                name: req_str(args, "name")?,
                image: req_str(args, "image")?,
                device: arg_str(args, "device").unwrap_or("").trim().to_string(),
                ram_mb: opt_u32(args, "ram_mb"),
                cores: opt_u32(args, "cores"),
                disk_gb: opt_u32(args, "disk_gb"),
            };
            let created = avd::create_avd(&sdk, &request)?;
            let running = device::running_emulators(&sdk);
            Ok(Outcome::json(json!({
                "schema": 1,
                "created": avd_json(&sdk, &created, &running),
                "message": format!("Created AVD \"{}\". Start it with avd_start.", created.name),
            })))
        }
        "avd_edit" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let (ram, cores, disk) = (
                opt_u32(args, "ram_mb"),
                opt_u32(args, "cores"),
                opt_u32(args, "disk_gb"),
            );
            if ram.is_none() && cores.is_none() && disk.is_none() {
                return Err("pass at least one of ram_mb, cores, disk_gb".into());
            }
            let updated = avd::update_avd(&sdk, &name, ram, cores, disk)?;
            let running = device::running_emulators(&sdk);
            Ok(Outcome::json(
                json!({ "schema": 1, "updated": avd_json(&sdk, &updated, &running) }),
            ))
        }
        "avd_delete" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            if device::serial_for_avd(&sdk, &name).is_some() {
                if opt_bool(args, "stop", false) {
                    avd::stop_avd(&sdk, &name)?;
                    let start = Instant::now();
                    while device::serial_for_avd(&sdk, &name).is_some()
                        && start.elapsed() < Duration::from_secs(15)
                    {
                        std::thread::sleep(Duration::from_millis(300));
                    }
                } else {
                    return Err(format!(
                        "AVD \"{name}\" is running; stop it first with avd_stop or pass stop=true"
                    ));
                }
            }
            avd::delete_avd(&sdk, &name)?;
            host.refs.remove(&name);
            host.last.remove(&name);
            Ok(Outcome::json(json!({ "schema": 1, "deleted": name })))
        }
        "avd_wipe" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let removed = avd::wipe_avd(&sdk, &name)?;
            Ok(Outcome::json(json!({
                "schema": 1,
                "wiped": name,
                "removed": removed,
                "message": "User data and snapshots removed; the next boot starts fresh.",
            })))
        }
        "avd_start" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let wipe = opt_bool(args, "wipe", false);
            if wipe {
                avd::wipe_avd(&sdk, &name)?;
            }
            let options = LaunchOptions {
                cold: opt_bool(args, "cold", false) || wipe,
                headless: opt_bool(args, "headless", false),
                extra: Vec::new(),
            };
            let pid = avd::start_avd(&sdk, &name, &options)?;
            let wait = opt_bool(args, "wait_boot", true);
            if !wait {
                return Ok(Outcome::json(json!({
                    "schema": 1,
                    "avd": name,
                    "pid": pid,
                    "started": true,
                    "booted": false,
                    "note": "Call avd_wait_boot to wait for sys.boot_completed=1.",
                })));
            }
            let timeout = opt_u64(args, "timeout_s", 180).clamp(5, 1800);
            let boot = device::wait_boot(&sdk, &name, Duration::from_secs(timeout))?;
            Ok(Outcome::json(json!({
                "schema": 1,
                "avd": boot.avd,
                "pid": pid,
                "serial": boot.serial,
                "booted": true,
                "elapsed_ms": boot.elapsed_ms,
                "headless": options.headless,
            })))
        }
        "avd_stop" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let serial = avd::stop_avd(&sdk, &name)?;
            let start = Instant::now();
            while device::serial_for_avd(&sdk, &name).is_some()
                && start.elapsed() < Duration::from_secs(15)
            {
                std::thread::sleep(Duration::from_millis(300));
            }
            Ok(Outcome::json(
                json!({ "schema": 1, "avd": name, "serial": serial, "stopped": true }),
            ))
        }
        "avd_wait_boot" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let timeout = opt_u64(args, "timeout_s", 180).clamp(5, 1800);
            let boot = device::wait_boot(&sdk, &name, Duration::from_secs(timeout))?;
            Ok(Outcome::json(json!({
                "schema": 1, "avd": boot.avd, "serial": boot.serial, "booted": true, "elapsed_ms": boot.elapsed_ms,
            })))
        }
        "avd_status" => {
            let sdk = host.sdk()?;
            let running = device::running_emulators(&sdk);
            if let Some(name) = arg_str(args, "avd")
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                if let Some(r) = running.iter().find(|r| r.avd == name) {
                    let booted = device::is_booted(&sdk, &r.serial);
                    let foreground = if booted {
                        device::foreground_component(&sdk, &r.serial)
                    } else {
                        None
                    };
                    let screen = if booted {
                        device::screen_size(&sdk, &r.serial).ok()
                    } else {
                        None
                    };
                    return Ok(Outcome::json(json!({
                        "schema": 1,
                        "avd": name,
                        "running": true,
                        "serial": r.serial,
                        "booted": booted,
                        "foreground": foreground,
                        "screen": screen.map(|(w, h)| json!([w, h])),
                    })));
                }
                if !avd::list_avds(&sdk.avd_home).iter().any(|a| a.name == name) {
                    return Err(format!("no AVD named \"{name}\" (see avd_list)"));
                }
                return Ok(Outcome::json(
                    json!({ "schema": 1, "avd": name, "running": false, "booted": false }),
                ));
            }
            let adb_devices = device::adb_devices(&sdk).unwrap_or_default();
            Ok(Outcome::json(json!({
                "schema": 1,
                "sdk_root": sdk.root.display().to_string(),
                "avd_home": sdk.avd_home.display().to_string(),
                "running": running,
                "adb_devices": adb_devices,
            })))
        }

        // ------------------------------------------------ SDK / packages
        "sdk_status" => match host.sdk() {
            Ok(sdk) => {
                let has = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
                let images = packages::installed_images(&sdk);
                Ok(Outcome::json(json!({
                    "schema": 1,
                    "found": true,
                    "root": sdk.root.display().to_string(),
                    "avd_home": sdk.avd_home.display().to_string(),
                    "host_abi": packages::host_abi(),
                    "tools": {
                        "emulator": sdk.emulator.display().to_string(),
                        "avdmanager": has(&sdk.avdmanager),
                        "sdkmanager": has(&sdk.sdkmanager),
                        "adb": has(&sdk.adb),
                    },
                    "installed_images": images.len(),
                })))
            }
            Err(_) => Ok(Outcome::json(json!({
                "schema": 1,
                "found": false,
                "host_abi": packages::host_abi(),
                "hint": SDK_MISSING,
                "searched": ["$ANDROID_HOME", "$ANDROID_SDK_ROOT", "emulator on $PATH", "~/Android/Sdk", "/opt/android-sdk"],
            }))),
        },
        "device_profiles" => {
            let sdk = host.sdk()?;
            let devices = packages::list_devices(&sdk)?;
            Ok(Outcome::json(json!({
                "schema": 1,
                "count": devices.len(),
                "devices": devices,
            })))
        }
        "system_images" => {
            let sdk = host.sdk()?;
            let images = packages::installed_images(&sdk);
            Ok(Outcome::json(json!({
                "schema": 1,
                "host_abi": packages::host_abi(),
                "count": images.len(),
                "images": images,
            })))
        }
        "sdk_list_packages" => {
            let sdk = host.sdk()?;
            let all = packages::list_packages(&sdk)?;
            let images_only = opt_bool(args, "system_images_only", true);
            let installed_only = opt_bool(args, "installed_only", false);
            let query = arg_str(args, "query").map(str::to_lowercase);
            let limit = opt_u64(args, "limit", 120).clamp(1, 1000) as usize;
            let mut filtered: Vec<packages::Package> = if images_only {
                let mut list: Vec<packages::Package> = all
                    .iter()
                    .filter(|p| packages::is_host_system_image(&p.path))
                    .cloned()
                    .collect();
                list.sort_by(|a, b| b.path.cmp(&a.path));
                list
            } else {
                all.clone()
            };
            if installed_only {
                filtered.retain(|p| p.installed);
            }
            if let Some(q) = &query {
                filtered.retain(|p| {
                    p.path.to_lowercase().contains(q) || p.description.to_lowercase().contains(q)
                });
            }
            let total = filtered.len();
            let packages_json: Vec<Value> = filtered.iter().take(limit).map(package_json).collect();
            Ok(Outcome::json(json!({
                "schema": 1,
                "host_abi": packages::host_abi(),
                "system_images_only": images_only,
                "total": total,
                "returned": packages_json.len(),
                "packages": packages_json,
            })))
        }
        "sdk_install" => {
            let sdk = host.sdk()?;
            let package = req_str(args, "package")?;
            let mut lines: Vec<String> = Vec::new();
            let result = packages::install_package(&sdk, &package, None, &mut |line| {
                let tidy = packages::tidy_progress_line(line);
                if !tidy.is_empty() {
                    if lines.last().map(String::as_str) != Some(tidy.as_str()) {
                        lines.push(tidy);
                    }
                    if lines.len() > 40 {
                        lines.remove(0);
                    }
                }
            });
            match result {
                Ok(_) => Ok(Outcome::json(json!({
                    "schema": 1,
                    "installed": true,
                    "package": package,
                    "tail": lines,
                }))),
                Err(error) => Err(format!("sdkmanager failed for \"{package}\": {error}")),
            }
        }

        // ------------------------------------------------ Apps
        "app_install" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let apk = req_path(args, "apk")?;
            let output = device::install_apk(
                &sdk,
                &serial,
                &apk,
                opt_bool(args, "grant_permissions", true),
            )?;
            Ok(Outcome::with_json(
                output.clone(),
                json!({ "schema": 1, "installed": true, "apk": apk.display().to_string(), "output": output }),
            ))
        }
        "app_uninstall" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let package = req_str(args, "package")?;
            let output = device::uninstall_package(&sdk, &serial, &package)?;
            Ok(Outcome::with_json(
                output.clone(),
                json!({ "schema": 1, "uninstalled": package, "output": output }),
            ))
        }
        "app_launch" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let app = req_str(args, "app")?;
            let line = device::launch_app(&sdk, &serial, &app)?;
            finish_action(host, &sdk, &avd, &serial, &format!("Launched {line}"), args)
        }
        "app_terminate" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let package = req_str(args, "package")?;
            device::force_stop(&sdk, &serial, &package)?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Force-stopped {package}"),
                args,
            )
        }
        "app_list" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let packages = device::list_packages(&sdk, &serial, !opt_bool(args, "all", false))?;
            Ok(Outcome::json(
                json!({ "schema": 1, "count": packages.len(), "packages": packages }),
            ))
        }
        "logcat" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let package = arg_str(args, "package").map(str::to_string);
            let lines = opt_u64(args, "lines", 100) as usize;
            let filter = arg_str(args, "filter");
            let text = device::logcat(
                &sdk,
                &serial,
                package.as_deref(),
                lines,
                filter,
                opt_bool(args, "clear", false),
            )?;
            Ok(Outcome::text(text))
        }
        "push_file" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let local = req_path(args, "local")?;
            let remote = req_str(args, "remote")?;
            let out = device::push_file(&sdk, &serial, &local, &remote)?;
            Ok(Outcome::text(out))
        }
        "pull_file" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let remote = req_str(args, "remote")?;
            let local = req_path(args, "local")?;
            let out = device::pull_file(&sdk, &serial, &remote, &local)?;
            Ok(Outcome::text(out))
        }

        // ------------------------------------------------ Screen and input
        "snapshot" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let before = host.last.get(&avd).cloned();
            let snap = host.snapshot_for(&sdk, &avd, &serial)?;
            if opt_bool(args, "diff", false) {
                let text = match before {
                    Some(before) => device::diff_snapshots(&before, &snap),
                    None => snap.text.clone(),
                };
                Ok(Outcome::text(text))
            } else {
                Ok(Outcome::text(snap.text))
            }
        }
        "screenshot" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let path = match arg_str(args, "path").filter(|p| !p.trim().is_empty()) {
                Some(p) => PathBuf::from(p),
                None => std::env::temp_dir().join(format!("avd-{avd}-screen.png")),
            };
            let saved = device::screenshot(&sdk, &serial, &path)?;
            let screen = device::screen_size(&sdk, &serial).ok();
            let text = match screen {
                Some((w, h)) => format!("Screenshot saved to {} ({w}x{h})", saved.display()),
                None => format!("Screenshot saved to {}", saved.display()),
            };
            Ok(Outcome::with_json(
                text,
                json!({ "schema": 1, "path": saved.display().to_string(), "width": screen.map(|s| s.0), "height": screen.map(|s| s.1) }),
            ))
        }
        "tap" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let (x, y, what) = resolve_point(host, &sdk, &avd, &serial, args)?;
            device::input_tap(&sdk, &serial, x, y)?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Tapped {what} at ({x},{y})"),
                args,
            )
        }
        "long_press" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let (x, y, what) = resolve_point(host, &sdk, &avd, &serial, args)?;
            let hold = opt_u64(args, "duration_ms", 700).clamp(100, 10_000);
            device::input_swipe(&sdk, &serial, x, y, x, y, hold)?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Long-pressed {what} at ({x},{y}) for {hold} ms"),
                args,
            )
        }
        "swipe" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let x1 = opt_i64(args, "x1").ok_or("missing required argument \"x1\"")? as i32;
            let y1 = opt_i64(args, "y1").ok_or("missing required argument \"y1\"")? as i32;
            let x2 = opt_i64(args, "x2").ok_or("missing required argument \"x2\"")? as i32;
            let y2 = opt_i64(args, "y2").ok_or("missing required argument \"y2\"")? as i32;
            let duration = opt_u64(args, "duration_ms", 300).clamp(10, 20_000);
            device::input_swipe(&sdk, &serial, x1, y1, x2, y2, duration)?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Swiped ({x1},{y1}) → ({x2},{y2}) in {duration} ms"),
                args,
            )
        }
        "scroll" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let direction = req_str(args, "direction")?;
            let amount = args
                .get("amount")
                .and_then(Value::as_f64)
                .unwrap_or(0.5)
                .clamp(0.05, 0.95) as f32;
            let (w, h) = device::screen_size(&sdk, &serial)?;
            let (fw, fh) = (w as f32, h as f32);
            let (cx, cy) = match arg_str(args, "at") {
                Some(point) => {
                    let (x, y) = point
                        .split_once(',')
                        .ok_or("at must be \"x,y\" in pixels")?;
                    (
                        x.trim()
                            .parse::<f32>()
                            .map_err(|_| "at x is not a number")?,
                        y.trim()
                            .parse::<f32>()
                            .map_err(|_| "at y is not a number")?,
                    )
                }
                None => (fw / 2.0, fh / 2.0),
            };
            let horizontal = fw * amount.clamp(0.05, 0.8) / 2.0;
            let vertical = fh * amount.clamp(0.05, 0.8) / 2.0;
            let (x1, y1, x2, y2) = match direction.as_str() {
                "down" => (cx, cy + vertical, cx, cy - vertical),
                "up" => (cx, cy - vertical, cx, cy + vertical),
                "left" => (cx + horizontal, cy, cx - horizontal, cy),
                "right" => (cx - horizontal, cy, cx + horizontal, cy),
                other => {
                    return Err(format!(
                        "unknown scroll direction \"{other}\" (use down, up, left, right)"
                    ));
                }
            };
            let duration = opt_u64(args, "duration_ms", 300).clamp(10, 20_000);
            device::input_swipe(
                &sdk, &serial, x1 as i32, y1 as i32, x2 as i32, y2 as i32, duration,
            )?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!(
                    "Scrolled {direction} ({}% of screen)",
                    (amount * 100.0).round()
                ),
                args,
            )
        }
        "type_text" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let text = arg_str(args, "text").ok_or("missing required argument \"text\"")?;
            let mut prefix = String::new();
            if let Some(target) = arg_str(args, "target")
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                let snap = host.snapshot_for(&sdk, &avd, &serial)?;
                let index = device::match_target(&snap.nodes, target)?;
                let node = &snap.nodes[index];
                device::input_tap(&sdk, &serial, node.center.0, node.center.1)?;
                prefix = format!("Tapped @e{} \"{}\", ", node.ref_id, node.label);
                std::thread::sleep(Duration::from_millis(250));
            }
            if opt_bool(args, "clear", false) {
                device::input_clear(&sdk, &serial)?;
                std::thread::sleep(Duration::from_millis(120));
            }
            device::input_text(&sdk, &serial, text)?;
            if opt_bool(args, "submit", false) {
                std::thread::sleep(Duration::from_millis(150));
                device::input_key(&sdk, &serial, "enter")?;
            }
            let shown = if text.chars().count() > 40 {
                format!(
                    "{}… ({} chars)",
                    text.chars().take(40).collect::<String>(),
                    text.chars().count()
                )
            } else {
                text.to_string()
            };
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("{prefix}Typed \"{shown}\""),
                args,
            )
        }
        "key" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let key = req_str(args, "key")?;
            device::input_key(&sdk, &serial, &key)?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Pressed \"{key}\" (keycode {})", device::keycode_for(&key)),
                args,
            )
        }
        "wait_for" => wait_or_expect(host, args, 10.0),
        "expect" => wait_or_expect(host, args, 0.0),
        "wait" => {
            let seconds = args
                .get("seconds")
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
                .clamp(0.0, 30.0);
            std::thread::sleep(Duration::from_secs_f64(seconds));
            Ok(Outcome::text(format!("Waited {seconds}s")))
        }
        "batch" => dispatch_batch(host, args),
        other => Err(format!(
            "unknown tool \"{other}\" (call tools/list for available tools)"
        )),
    }
}

fn validate_call(name: &str, args: &Value) -> Result<(), String> {
    if name == "batch" {
        return Err("\"batch\" cannot be nested".into());
    }
    let Some(required) = required_args(name) else {
        return Err(format!("unknown tool \"{name}\""));
    };
    if !args.is_null() && !args.is_object() {
        return Err("args must be a JSON object".into());
    }
    for key in required {
        let ok = args
            .get(key)
            .is_some_and(|v| !v.is_null() && !(v.is_string() && v.as_str() == Some("")));
        if !ok {
            return Err(format!(
                "missing required argument \"{key}\" for tool \"{name}\""
            ));
        }
    }
    Ok(())
}

fn dispatch_batch(host: &mut Host, args: &Value) -> Result<Outcome, String> {
    let steps = args
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("missing required argument \"steps\" (an array of {tool, args})")?;
    if steps.is_empty() {
        return Err("steps is empty".into());
    }
    if steps.len() > 50 {
        return Err("batch allows at most 50 steps".into());
    }
    let stop_on_error = opt_bool(args, "stop_on_error", true);
    let mut parsed: Vec<(String, Value)> = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let tool = step
            .get("tool")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("step {}: missing \"tool\"", i + 1))?;
        let args = step.get("args").cloned().unwrap_or_else(|| json!({}));
        validate_call(tool, &args).map_err(|e| format!("step {}: {e}", i + 1))?;
        parsed.push((tool.to_string(), args));
    }
    let total = parsed.len();
    let mut blocks: Vec<String> = Vec::new();
    let mut failed = false;
    for (i, (tool, step_args)) in parsed.into_iter().enumerate() {
        let header = format!("[{}/{}] {tool}", i + 1, total);
        match dispatch(host, &tool, &step_args) {
            Ok(outcome) => blocks.push(format!("{header}: ok\n{}", truncate(&outcome.text, 6000))),
            Err(error) => {
                blocks.push(format!("{header}: FAILED\n{}", truncate(&error, 6000)));
                failed = true;
                if stop_on_error {
                    break;
                }
            }
        }
    }
    let text = blocks.join("\n\n");
    if failed {
        Err(text)
    } else {
        Ok(Outcome::text(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avd_core::device::{RefTable, parse_ui_xml, render_snapshot};

    fn snap_with(xml: &str) -> Snapshot {
        let mut refs = RefTable::default();
        render_snapshot(&parse_ui_xml(xml), "Demo", 1080, 2400, None, &mut refs)
    }

    #[test]
    fn validation_requires_arguments_and_rejects_nesting() {
        assert!(
            validate_call("avd_create", &json!({"name": "x"}))
                .unwrap_err()
                .contains("image")
        );
        assert!(
            validate_call(
                "avd_create",
                &json!({"name": "x", "image": "system-images;a;b;c"})
            )
            .is_ok()
        );
        assert!(validate_call("batch", &json!({"steps": []})).is_err());
        assert!(validate_call("nope", &json!({})).is_err());
        assert!(validate_call("snapshot", &json!({})).is_ok());
        assert!(validate_call("type_text", &json!({"text": ""})).is_err());
    }

    #[test]
    fn every_declared_tool_has_required_args_metadata() {
        for tool in tool_specs() {
            let name = tool["name"].as_str().unwrap();
            assert!(
                required_args(name).is_some(),
                "{name} has no required_args entry"
            );
            let schema_required = tool["inputSchema"]["required"].as_array().unwrap();
            let listed = required_args(name).unwrap();
            assert_eq!(
                schema_required.len(),
                listed.len(),
                "{name} required list mismatch"
            );
            for req in schema_required {
                assert!(
                    listed.contains(&req.as_str().unwrap()),
                    "{name}: {req} not in required_args"
                );
            }
        }
    }

    #[test]
    fn evaluate_checks_presence_absence_and_contains() {
        let snap = snap_with(
            r#"<hierarchy><node text="Welcome back" resource-id="app:id/title" class="android.widget.TextView" clickable="true" bounds="[0,0][500,100]"/><node text="Sign in" resource-id="app:id/go" class="android.widget.Button" clickable="true" bounds="[100,200][980,320]"/></hierarchy>"#,
        );
        assert!(matches!(
            evaluate(&snap, "Sign in", false, None),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            evaluate(&snap, "id:go", false, None),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            evaluate(&snap, "@e1", false, None),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            evaluate(&snap, "Sign in", true, None),
            Verdict::Pending(_)
        ));
        assert!(matches!(
            evaluate(&snap, "Missing", true, None),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            evaluate(&snap, "Welcome", false, Some("back")),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            evaluate(&snap, "Welcome", false, Some("nope")),
            Verdict::Pending(_)
        ));
        assert!(matches!(
            evaluate(&snap, "Missing", false, None),
            Verdict::Pending(_)
        ));
    }

    #[test]
    fn tool_specs_are_well_formed() {
        let specs = tool_specs();
        assert!(
            specs.len() >= 30,
            "expected a full tool set, got {}",
            specs.len()
        );
        let mut names = std::collections::HashSet::new();
        for spec in &specs {
            let name = spec["name"].as_str().unwrap();
            assert!(names.insert(name), "duplicate tool {name}");
            assert!(
                spec["description"].as_str().is_some_and(|d| d.len() > 20),
                "{name} needs a useful description"
            );
            assert_eq!(spec["inputSchema"]["type"], "object", "{name}");
            for req in spec["inputSchema"]["required"].as_array().unwrap() {
                let key = req.as_str().unwrap();
                assert!(
                    spec["inputSchema"]["properties"].get(key).is_some(),
                    "{name}: required {key} has no property"
                );
            }
        }
    }
}
