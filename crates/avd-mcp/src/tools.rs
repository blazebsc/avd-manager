//! Tool definitions and execution for the avd-mcp MCP server (and `avd-mcp call`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use avd_core::apk;
use avd_core::avd::{self, CreateAvd, LaunchOptions};
use avd_core::device::{self, RefTable, Snapshot};
use avd_core::packages;
use avd_core::sdk::Sdk;
use avd_core::setup;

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
    /// Optional inline image content: (mime type, base64 data).
    pub image: Option<(String, String)>,
}

impl Outcome {
    fn text(text: impl Into<String>) -> Outcome {
        Outcome {
            text: text.into(),
            json: None,
            image: None,
        }
    }
    fn json(value: Value) -> Outcome {
        Outcome {
            text: serde_json::to_string_pretty(&value).unwrap_or_default(),
            json: Some(value),
            image: None,
        }
    }
    fn with_json(text: impl Into<String>, value: Value) -> Outcome {
        Outcome {
            text: text.into(),
            json: Some(value),
            image: None,
        }
    }
    fn with_image(mut self, mime: &str, base64_data: String) -> Outcome {
        self.image = Some((mime.to_string(), base64_data));
        self
    }
}

/// Standard base64 with padding (for inline image content and resource blobs).
pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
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
        "description": "Running AVD name (from avd_list) OR adb device serial (emulator-5554, a USB phone serial, or a Wi-Fi host:port from adb_connect). Optional when exactly one device is connected; defaults to $AVD_MCP_AVD if set."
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
                "hidden_window": {"type": "boolean", "description": "Keep the Qt window hidden but start the loopback gRPC endpoint so the native Extended Controls window can be opened, like Android Studio's Running Devices."},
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
                "level": {"type": "string", "description": "Minimum log level: V, D, I, W, E or F (default V)."},
                "tag": {"type": "string", "description": "Only keep lines whose tag contains this text (case-insensitive)."},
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
                "inline": {"type": "boolean", "description": "Also return the PNG as image content in the MCP result (default false)."},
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

    // --- cloned AVDs, snapshots and SDK removal
    add(
        "avd_clone",
        "Clone an AVD's configuration into a new AVD with a fresh data partition (copies config.ini and small files; excludes user data, caches and snapshots). Returns the new AVD as JSON.",
        schema(
            json!({
                "name": {"type": "string", "description": "Existing AVD to copy."},
                "new_name": {"type": "string", "description": "Name for the clone: letters, digits, '_', '.', '-' only."},
            }),
            &["name", "new_name"],
        ),
    );
    add(
        "avd_snapshots",
        "List the emulator snapshots stored in an AVD's snapshots/ folder with their sizes. Returns JSON.",
        schema(json!({ "name": {"type": "string"} }), &["name"]),
    );
    add(
        "snapshot_save",
        "Save a snapshot of the running emulator (`adb emu avd snapshot save <name>`); the screen freezes while saving.",
        schema(
            json!({
                "avd": p_avd(),
                "snapshot": {"type": "string", "description": "Snapshot name: letters, digits, '_', '-', '.'."},
            }),
            &["snapshot"],
        ),
    );
    add(
        "snapshot_load",
        "Load a saved snapshot into the running emulator (`adb emu avd snapshot load <name>`). Take a new snapshot afterwards.",
        schema(
            json!({
                "avd": p_avd(),
                "snapshot": {"type": "string", "description": "Snapshot name from avd_snapshots."},
            }),
            &["snapshot"],
        ),
    );
    add(
        "snapshot_delete",
        "Delete one snapshot folder from a stopped AVD. Refuses while the AVD is running. Returns JSON.",
        schema(
            json!({
                "name": {"type": "string", "description": "AVD name."},
                "snapshot": {"type": "string", "description": "Snapshot name from avd_snapshots."},
            }),
            &["name", "snapshot"],
        ),
    );
    add(
        "sdk_uninstall",
        "Uninstall an SDK package with `sdkmanager --uninstall` (e.g. an unneeded system image). Returns JSON.",
        schema(
            json!({ "package": {"type": "string", "description": "Package path from sdk_list_packages / system_images."} }),
            &["package"],
        ),
    );

    // --- device info and settings
    add(
        "device_info",
        "Hardware and OS details of the running emulator: model, manufacturer, Android version, SDK level, ABI, fingerprint, screen size, density, rotation and battery. Returns JSON.",
        schema(json!({ "avd": p_avd() }), &[]),
    );
    add(
        "device_rotate",
        "Set the display rotation: 0/\"portrait\", 1/\"landscape\" (90°), 2 (upside down), 3 (270°). Freezes auto-rotation. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "rotation": {"type": ["string", "integer"], "description": "0-3, portrait or landscape."},
            }),
            &["rotation"],
        ),
    );
    add(
        "device_ui_mode",
        "Switch dark mode: night = \"yes\" (dark), \"no\" (light) or \"auto\". Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "night": {"type": "string", "enum": ["yes", "no", "auto"]},
            }),
            &["night"],
        ),
    );
    add(
        "device_font_scale",
        "Set the system font scale (0.5-3.0; 1.0 = default, 1.15 = large, 1.3 = largest). Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "scale": {"type": "number", "description": "Font scale, 0.5 to 3.0."},
            }),
            &["scale"],
        ),
    );
    add(
        "device_animations",
        "Turn window, transition and animator duration scales on (1.0) or off (0.0). Off makes UI automation faster and more stable. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "enabled": {"type": "boolean", "description": "true = normal animations, false = disabled."},
            }),
            &["enabled"],
        ),
    );
    add(
        "device_power",
        "Power and lock control: \"wake\" turns the screen on, \"sleep\" turns it off, \"unlock\" wakes and swipes the keyguard away (no PIN/pattern). Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "action": {"type": "string", "enum": ["wake", "sleep", "unlock"]},
            }),
            &["action"],
        ),
    );
    add(
        "device_location",
        "Set the emulator's GPS location (emulator console `geo fix`). Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "lat": {"type": "number", "description": "Latitude, -90 to 90."},
                "lon": {"type": "number", "description": "Longitude, -180 to 180."},
            }),
            &["lat", "lon"],
        ),
    );
    add(
        "emulator_console",
        "Run any emulator console command via `adb emu <command>`: e.g. \"power capacity 50\", \"power status charging\", \"network delay gprs\", \"network speed edge\", \"network status\", \"avd snapshot list\", \"geo fix <lon> <lat>\", \"gsm call <number>\", \"sms send <number> <text>\". Returns the console output.",
        schema(
            json!({
                "avd": p_avd(),
                "command": {"type": "string", "description": "Console command without the leading \"emu\", e.g. \"power capacity 50\"."},
            }),
            &["command"],
        ),
    );

    // --- apps in detail
    add(
        "app_state",
        "State of one package: installed version (versionName/versionCode), running/pid and whether it is the foreground app. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "package": {"type": "string", "description": "Android package name, e.g. com.example.app."},
            }),
            &["package"],
        ),
    );
    add(
        "app_clear_data",
        "Clear all app data and cache (`pm clear <package>`), as if freshly installed. Stops the app. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "package": {"type": "string"},
            }),
            &["package"],
        ),
    );
    add(
        "app_permission",
        "Grant or revoke a runtime permission for a package (`pm grant` / `pm revoke`). Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "package": {"type": "string"},
                "permission": {"type": "string", "description": "e.g. android.permission.CAMERA or android.permission.ACCESS_FINE_LOCATION."},
                "action": {"type": "string", "enum": ["grant", "revoke"]},
            }),
            &["package", "permission", "action"],
        ),
    );
    add(
        "app_foreground",
        "The app currently in front: component and package. Returns JSON.",
        schema(json!({ "avd": p_avd() }), &[]),
    );
    add(
        "open_url",
        "Open a URL or deep link with an ACTION_VIEW intent (`am start -d <url>`, optionally limited to a package), then answer with the screen.",
        schema(
            json!({
                "avd": p_avd(),
                "url": {"type": "string", "description": "URL or deep link, e.g. https://example.com or myapp://settings."},
                "package": {"type": "string", "description": "Optional package to handle the intent (-p)."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["url"],
        ),
    );

    // --- more input gestures and checks
    add(
        "double_tap",
        "Double-tap an element or point. Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "target": p_target("double-tap"),
                "x": {"type": "integer"},
                "y": {"type": "integer"},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &[],
        ),
    );
    add(
        "drag",
        "Press, hold and drag from one point or element to another (uses input motionevent; falls back to a long swipe). `from` and `to` are \"x,y\" pixels or targets (@eN / id: / text). Answers with the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "from": {"type": "string", "description": "\"x,y\" or a target to press."},
                "to": {"type": "string", "description": "\"x,y\" or a target to drop on."},
                "hold_ms": {"type": "integer", "description": "How long to hold before dragging (default 600)."},
                "duration_ms": {"type": "integer", "description": "Drag duration (default 400)."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["from", "to"],
        ),
    );
    add(
        "scroll_to",
        "Scroll until a target is visible (direction down/up/left/right, max_scrolls default 8). Returns PASS with the screen, or FAIL with the last screen. It does not tap the target.",
        schema(
            json!({
                "avd": p_avd(),
                "target": p_target("scroll into view"),
                "direction": {"type": "string", "enum": ["down", "up", "left", "right"]},
                "amount": {"type": "number", "description": "Fraction of the screen per scroll, 0.1-0.8 (default 0.5)."},
                "max_scrolls": {"type": "integer", "description": "Maximum scrolls (default 8, max 30)."},
            }),
            &["target"],
        ),
    );
    add(
        "fill",
        "Fill a form in one call: for each field it finds the target (text/id/@eN), taps it, optionally clears it, types the text and can press Enter; finally optionally taps a submit target. Stops at the first field that fails and says which. Answers with the lines plus the next screen.",
        schema(
            json!({
                "avd": p_avd(),
                "fields": {
                    "type": "array",
                    "description": "Fields to fill in order.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "target": {"type": "string", "description": "Field target: label/placeholder text, id:..., or @eN."},
                            "text": {"type": "string", "description": "Text to type (ASCII)."},
                            "clear": {"type": "boolean", "description": "Clear the field first (default true)."},
                            "submit": {"type": "boolean", "description": "Press Enter right after this field (default false)."}
                        },
                        "required": ["target", "text"]
                    }
                },
                "submit": {"type": "string", "description": "Optional target to tap after filling all fields (e.g. \"Sign in\")."},
                "submit_enter": {"type": "boolean", "description": "Press Enter after filling all fields (default false)."},
                "after": p_after(),
                "settle_ms": p_settle(),
            }),
            &["fields"],
        ),
    );
    add(
        "wait_idle",
        "Wait until two consecutive snapshots are identical (animations and loading finished). Returns PASS with the stable screen, or FAIL with the last screen. Default timeout 8 s.",
        schema(
            json!({
                "avd": p_avd(),
                "timeout_s": {"type": "number", "description": "Timeout in seconds (default 8, max 60)."},
            }),
            &[],
        ),
    );

    // --- logs, recording and escape hatches
    add(
        "crashes",
        "Read logcat and return crash and ANR blocks (FATAL EXCEPTION, ANR in, Fatal signal, process died) with their stack traces. Returns text.",
        schema(
            json!({
                "avd": p_avd(),
                "package": {"type": "string", "description": "Optional package to restrict to its pid."},
                "lines": {"type": "integer", "description": "Trailing logcat lines to scan (default 400)."},
                "clear": {"type": "boolean", "description": "Clear the log buffer first (default false)."},
            }),
            &[],
        ),
    );
    add(
        "screen_record",
        "Record the screen with `adb shell screenrecord` for N seconds (1-180) and save the MP4 locally. Blocks until done. Returns JSON with the saved path.",
        schema(
            json!({
                "avd": p_avd(),
                "seconds": {"type": "integer", "description": "Recording length in seconds (default 5)."},
                "path": {"type": "string", "description": "Local MP4 path (default: system temp dir)."},
            }),
            &[],
        ),
    );
    add(
        "shell",
        "Run a raw `adb shell` command on the running emulator and return its output. An escape hatch for things the dedicated tools do not cover (e.g. \"dumpsys meminfo com.example.app\", \"pm list features\"). Prefer dedicated tools when one exists.",
        schema(
            json!({
                "avd": p_avd(),
                "command": {"type": "string", "description": "Command line to run in the device shell (no newlines)."},
            }),
            &["command"],
        ),
    );

    // --- environment setup (end-to-end provisioning)
    add(
        "env_check",
        "Check whether this machine can run Android emulators: SDK root and tools (sdkmanager/avdmanager/adb/emulator), Java, hardware acceleration (KVM, Hypervisor.framework or WHPX/AEHD), curl, free disk, host ABI, installed images, AVD count and the suggested next step (bootstrap_sdk, install_runtime, install_image, create_avd or ready). Returns JSON.",
        schema(json!({}), &[]),
    );
    add(
        "sdk_bootstrap",
        "Install Google's Android SDK command-line tools into the SDK root (default: $ANDROID_HOME, $ANDROID_SDK_ROOT or the platform SDK folder) by downloading the official zip for this OS from dl.google.com and unpacking it into cmdline-tools/latest (zip extraction is built in). Needs curl. Returns JSON.",
        schema(
            json!({ "root": {"type": "string", "description": "Optional SDK root folder (default: the standard SDK location)."} }),
            &[],
        ),
    );
    add(
        "sdk_licenses",
        "Accept all pending Android SDK licenses with `sdkmanager --licenses` (installs already accept licenses automatically). Returns JSON.",
        schema(json!({}), &[]),
    );
    add(
        "quickstart",
        "Full end-to-end setup in one call: install the SDK command-line tools if missing, install the emulator, platform-tools and a system image with sdkmanager (licenses accepted), create an AVD with a matching phone device profile (default Pixel_8_API_36) and boot it headless. Idempotent: already-installed pieces and an existing AVD are reused. Blocks while downloading (first run downloads ~1.5 GB and can take minutes). Returns JSON with the setup log, AVD info, serial and boot time.",
        schema(
            json!({
                "name": {"type": "string", "description": "AVD name to create or reuse (default Pixel_8_API_36)."},
                "image": {"type": "string", "description": "System image package path (default: best installed Google APIs image for this host, else system-images;android-36;google_apis;<host abi>)."},
                "device": {"type": "string", "description": "Device profile id from device_profiles (default: pixel_8 when available)."},
                "ram_mb": {"type": "integer", "description": "RAM in MB for a new AVD (default 2048)."},
                "cores": {"type": "integer", "description": "CPU cores for a new AVD (default 2)."},
                "disk_gb": {"type": "integer", "description": "Internal storage in GB for a new AVD (default 8)."},
                "start": {"type": "boolean", "description": "Boot the AVD when setup finishes (default true)."},
                "headless": {"type": "boolean", "description": "Boot without a window (default true)."},
                "hidden_window": {"type": "boolean", "description": "Keep the Qt window hidden but start gRPC so the native Extended Controls window works."},
                "timeout_s": {"type": "integer", "description": "Boot timeout in seconds (default 240)."},
                "root": {"type": "string", "description": "Optional SDK root to install into (default: the standard SDK location)."},
            }),
            &[],
        ),
    );

    // --- physical devices and wireless ADB
    add(
        "devices_list",
        "List every device adb sees right now - running emulators (with their AVD name) and physical phones/tablets over USB or Wi-Fi - with serial, state, model, product and transport id, plus `wireless_discovered` (devices advertising Wireless debugging via adb mDNS). Returns JSON.",
        schema(json!({}), &[]),
    );
    add(
        "adb_pair",
        "Pair with an Android phone's Wireless debugging pairing screen: `adb pair <address> <code>`. Use the host:port and 6-digit code shown under \"Pair device with pairing code\", then connect with adb_connect to the IP:port shown on the main Wireless debugging screen. Returns JSON.",
        schema(
            json!({
                "address": {"type": "string", "description": "Pairing host:port shown on the phone's pairing dialog."},
                "code": {"type": "string", "description": "Pairing code shown on the phone."},
            }),
            &["address", "code"],
        ),
    );
    add(
        "adb_connect",
        "Connect to a phone over Wi-Fi / TCP (`adb connect host:port`), e.g. the IP address and port on the Wireless debugging screen, or an emulator/device exposed on TCP. Returns JSON.",
        schema(
            json!({ "address": {"type": "string", "description": "host:port, e.g. 192.168.1.42:37000."} }),
            &["address"],
        ),
    );
    add(
        "adb_disconnect",
        "Disconnect a Wi-Fi/TCP device (`adb disconnect <host:port>`), or every network device when no address is given. Returns JSON.",
        schema(
            json!({ "address": {"type": "string", "description": "Optional host:port to disconnect."} }),
            &[],
        ),
    );
    add(
        "adb_restart",
        "Restart the local adb server (`adb kill-server` then `adb start-server`), like Android Studio's Restart ADB. Returns JSON.",
        schema(json!({}), &[]),
    );

    add(
        "wear_pair",
        "Pair a Wear OS emulator or watch with a phone emulator or physical phone, like Android Studio's Pair Wearable: sets up the adb forward/reverse bridge on port 5601, refreshes Google Play services on the Wear device, downloads and installs the Google-signed Wear companion APK if the phone lacks it (cached, verified by size and MD5; set AVD_WEAR_COMPANION_APK for a local file), grants BLUETOOTH_CONNECT, launches the companion pairing activity, waits for pairing, then closes the companion app so no sign-in screen is left open. `phone` and `wear` can be adb serials or running AVD names. Returns JSON.",
        schema(
            json!({
                "phone": {"type": "string", "description": "Phone adb serial or running phone AVD name."},
                "wear": {"type": "string", "description": "Wear device adb serial or running Wear OS AVD name."},
                "wear_name": {"type": "string", "description": "Optional watch AVD name passed to the companion EmulatorActivity when identifying an emulator."},
            }),
            &["phone", "wear"],
        ),
    );
    add(
        "wear_unpair",
        "Remove the adb forward/reverse bridge for a paired phone and Wear OS device and refresh the watch connection. Returns JSON.",
        schema(
            json!({
                "phone": {"type": "string", "description": "Phone adb serial or running phone AVD name."},
                "wear": {"type": "string", "description": "Wear device adb serial or running Wear OS AVD name."},
            }),
            &["phone", "wear"],
        ),
    );

    // --- emulator extended controls (battery, network, calls, SMS)
    add(
        "device_battery",
        "Read the emulator's virtual battery (level 0-100, status, charging) and optionally change it: level and/or charging. Uses the emulator console. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "level": {"type": "integer", "description": "Battery level 0-100 to set (optional)."},
                "charging": {"type": "boolean", "description": "true = charging, false = discharging (optional)."},
            }),
            &[],
        ),
    );
    add(
        "device_network",
        "Read the emulator's network speed/latency and optionally shape it: profile = full, lte, hsdpa, umts, edge, gprs, gsm, hscsd or none, and/or latency_ms. Uses the emulator console (network speed/delay/status). Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "profile": {"type": "string", "enum": ["full", "lte", "hsdpa", "umts", "edge", "gprs", "gsm", "hscsd", "none"]},
                "latency_ms": {"type": "integer", "description": "Round-trip latency in milliseconds to apply (optional)."},
            }),
            &[],
        ),
    );
    add(
        "device_call",
        "Simulate an incoming phone call to the emulator (`gsm call <number>`). Returns JSON.",
        schema(
            json!({ "avd": p_avd(), "number": {"type": "string", "description": "Caller number, digits with optional leading +."} }),
            &["number"],
        ),
    );
    add(
        "device_end_call",
        "Cancel a simulated incoming call (`gsm cancel <number>`). Returns JSON.",
        schema(
            json!({ "avd": p_avd(), "number": {"type": "string"} }),
            &["number"],
        ),
    );
    add(
        "device_sms",
        "Deliver a simulated SMS to the emulator (`sms send <number> <text>`). Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "number": {"type": "string", "description": "Sender number, digits with optional leading +."},
                "text": {"type": "string", "description": "Message body."},
            }),
            &["number", "text"],
        ),
    );

    // --- device files and APK inspection
    add(
        "files_list",
        "List a directory on the device (`ls -la`), e.g. /sdcard or /sdcard/Download, with name, kind (dir/file/link), size and mode. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "path": {"type": "string", "description": "Directory path on the device, e.g. /sdcard."},
            }),
            &["path"],
        ),
    );
    add(
        "read_file",
        "Read a text file from the device (`cat`), capped at max_bytes (default 64 KB). Binary files are refused - use pull_file for those. Returns the file text.",
        schema(
            json!({
                "avd": p_avd(),
                "path": {"type": "string", "description": "File path on the device, e.g. /sdcard/Download/notes.txt."},
                "max_bytes": {"type": "integer", "description": "Maximum bytes to return (default 65536, max 262144)."},
            }),
            &["path"],
        ),
    );
    add(
        "delete_file",
        "Delete a file on the device (`rm -f`), or a directory tree with recursive=true (`rm -rf`). Refuses to delete / and /sdcard roots. Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "path": {"type": "string", "description": "File or directory path on the device."},
                "recursive": {"type": "boolean", "description": "Delete directories recursively (default false)."},
            }),
            &["path"],
        ),
    );
    add(
        "make_dir",
        "Create a directory on the device, including parents (`mkdir -p`). Returns JSON.",
        schema(
            json!({
                "avd": p_avd(),
                "path": {"type": "string", "description": "Directory path to create."},
            }),
            &["path"],
        ),
    );
    add(
        "apk_info",
        "Inspect a local APK like Android Studio's APK Analyzer: package id, versionName/versionCode, min/target SDK, debuggable flag, permissions and file size (uses apkanalyzer from the SDK command-line tools). Works offline, no device needed. Returns JSON.",
        schema(
            json!({ "path": {"type": "string", "description": "Local path to an .apk file."} }),
            &["path"],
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
        "wait_for" | "expect" | "scroll_to" => &["target"],
        "batch" => &["steps"],
        "avd_clone" => &["name", "new_name"],
        "avd_snapshots" => &["name"],
        "snapshot_save" | "snapshot_load" => &["snapshot"],
        "snapshot_delete" => &["name", "snapshot"],
        "sdk_uninstall" => &["package"],
        "device_rotate" => &["rotation"],
        "device_ui_mode" => &["night"],
        "device_font_scale" => &["scale"],
        "device_animations" => &["enabled"],
        "device_power" => &["action"],
        "device_location" => &["lat", "lon"],
        "emulator_console" | "shell" => &["command"],
        "app_state" | "app_clear_data" => &["package"],
        "app_permission" => &["package", "permission", "action"],
        "open_url" => &["url"],
        "drag" => &["from", "to"],
        "fill" => &["fields"],
        "device_info" | "app_foreground" | "double_tap" | "wait_idle" | "screen_record"
        | "crashes" => &[],
        "env_check" | "sdk_bootstrap" | "sdk_licenses" | "quickstart" => &[],
        "devices_list" | "adb_restart" | "device_battery" | "device_network" | "adb_disconnect" => {
            &[]
        }
        "adb_pair" => &["address", "code"],
        "wear_pair" | "wear_unpair" => &["phone", "wear"],
        "adb_connect" => &["address"],
        "device_call" | "device_end_call" => &["number"],
        "device_sms" => &["number", "text"],
        "files_list" | "read_file" | "delete_file" | "make_dir" | "apk_info" => &["path"],
        _ => return None,
    })
}

// ---------------------------------------------------------------- device resolution

fn available_devices_text(sdk: &Sdk) -> String {
    let running = device::running_emulators(sdk);
    let devices = device::adb_devices_long(sdk).unwrap_or_default();
    let mut parts: Vec<String> = running
        .iter()
        .map(|r| format!("{} ({})", r.avd, r.serial))
        .collect();
    for d in &devices {
        if d.kind == "emulator" {
            continue;
        }
        parts.push(format!(
            "{} [{} {}, {}]",
            d.serial,
            d.kind,
            d.model.clone().unwrap_or_else(|| "unknown model".into()),
            d.state
        ));
    }
    if parts.is_empty() {
        "none are connected".to_string()
    } else {
        format!("available: {}", parts.join(", "))
    }
}

/// Resolve the device a tool should act on. `avd` may be a running AVD name or any adb serial
/// (emulator, USB phone, or Wi-Fi `host:port`). With no argument, the single ready device is used.
fn resolve_device(host: &mut Host, args: &Value) -> Result<(Sdk, String, String), String> {
    let sdk = host.sdk()?;
    let running = device::running_emulators(&sdk);
    let devices = device::adb_devices_long(&sdk).unwrap_or_default();
    let explicit = arg_str(args, "avd")
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("AVD_MCP_AVD")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        });
    if let Some(name) = explicit {
        if let Some(r) = running.iter().find(|r| r.avd == name) {
            return Ok((sdk.clone(), name, r.serial.clone()));
        }
        if let Some(d) = devices.iter().find(|d| d.serial == name) {
            if d.state != "device" {
                return Err(format!(
                    "device {name} is {}, not ready (authorize USB debugging on the phone or reconnect it)",
                    d.state
                ));
            }
            let key = running
                .iter()
                .find(|r| r.serial == name)
                .map(|r| r.avd.clone())
                .unwrap_or_else(|| name.clone());
            return Ok((sdk.clone(), key, d.serial.clone()));
        }
        return Err(format!(
            "no running emulator named \"{name}\" and no adb device with serial \"{name}\" ({})",
            available_devices_text(&sdk)
        ));
    }
    let online: Vec<&device::AdbDeviceInfo> =
        devices.iter().filter(|d| d.state == "device").collect();
    match online.as_slice() {
        [] => {
            let attached: Vec<String> = devices
                .iter()
                .map(|d| format!("{} ({})", d.serial, d.state))
                .collect();
            if attached.is_empty() {
                Err("no emulator or device is connected. Start an AVD with avd_start, or connect a phone with adb_connect/adb_pair.".into())
            } else {
                Err(format!(
                    "no device is ready (attached: {}). Authorize USB debugging on the phone or restart the connection.",
                    attached.join(", ")
                ))
            }
        }
        [only] => {
            let key = running
                .iter()
                .find(|r| r.serial == only.serial)
                .map(|r| r.avd.clone())
                .unwrap_or_else(|| only.serial.clone());
            Ok((sdk.clone(), key, only.serial.clone()))
        }
        many => Err(format!(
            "several devices are connected ({}); pass \"avd\" with an AVD name or serial",
            many.iter()
                .map(|d| d.serial.as_str())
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

fn parse_xy(value: &str) -> Option<(i32, i32)> {
    let (x, y) = value.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Swipe points for one `scroll` step: `direction` is the content direction (`down` reveals
/// content further down, i.e. the finger swipes up).
fn scroll_points(
    width: u32,
    height: u32,
    direction: &str,
    amount: f32,
    at: Option<&str>,
) -> Result<(i32, i32, i32, i32), String> {
    let (fw, fh) = (width as f32, height as f32);
    let (cx, cy) = match at {
        Some(point) => {
            let (x, y) = parse_xy(point).ok_or("at must be \"x,y\" in pixels")?;
            (x as f32, y as f32)
        }
        None => (fw / 2.0, fh / 2.0),
    };
    let horizontal = fw * amount.clamp(0.05, 0.8) / 2.0;
    let vertical = fh * amount.clamp(0.05, 0.8) / 2.0;
    let (x1, y1, x2, y2) = match direction {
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
    Ok((
        x1.round() as i32,
        y1.round() as i32,
        x2.round() as i32,
        y2.round() as i32,
    ))
}

/// A drag endpoint: `"x,y"` coordinates, or a target resolved against a fresh snapshot.
fn resolve_flex_point(
    host: &mut Host,
    sdk: &Sdk,
    avd: &str,
    serial: &str,
    value: &str,
) -> Result<(i32, i32), String> {
    if let Some(point) = parse_xy(value) {
        return Ok(point);
    }
    let snap = host.snapshot_for(sdk, avd, serial)?;
    let index = device::match_target(&snap.nodes, value)?;
    Ok(snap.nodes[index].center)
}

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
            let request = CreateAvd {
                name: req_str(args, "name")?,
                image: req_str(args, "image")?,
                device: arg_str(args, "device").unwrap_or("").trim().to_string(),
                ram_mb: opt_u32(args, "ram_mb"),
                cores: opt_u32(args, "cores"),
                disk_gb: opt_u32(args, "disk_gb"),
            };
            let sdk = host.sdk()?;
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
                hidden_window: opt_bool(args, "hidden_window", false),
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
                "hidden_window": options.hidden_window,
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
            let devices = device::adb_devices_long(&sdk).unwrap_or_default();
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
                        "kind": "emulator",
                        "running": true,
                        "serial": r.serial,
                        "booted": booted,
                        "foreground": foreground,
                        "screen": screen.map(|(w, h)| json!([w, h])),
                    })));
                }
                if let Some(d) = devices.iter().find(|d| d.serial == name) {
                    let ready = d.state == "device";
                    let booted = ready && device::is_booted(&sdk, &d.serial);
                    let foreground = if booted {
                        device::foreground_component(&sdk, &d.serial)
                    } else {
                        None
                    };
                    let screen = if booted {
                        device::screen_size(&sdk, &d.serial).ok()
                    } else {
                        None
                    };
                    let info = if booted {
                        device::system_info(&sdk, &d.serial).ok()
                    } else {
                        None
                    };
                    return Ok(Outcome::json(json!({
                        "schema": 1,
                        "avd": name,
                        "device": d,
                        "kind": d.kind,
                        "running": ready,
                        "serial": d.serial,
                        "state": d.state,
                        "booted": booted,
                        "foreground": foreground,
                        "screen": screen.map(|(w, h)| json!([w, h])),
                        "info": info,
                    })));
                }
                if !avd::list_avds(&sdk.avd_home).iter().any(|a| a.name == name) {
                    return Err(format!(
                        "no AVD named \"{name}\" and no adb device with serial \"{name}\" (see avd_list or devices_list)"
                    ));
                }
                return Ok(Outcome::json(
                    json!({ "schema": 1, "avd": name, "running": false, "booted": false }),
                ));
            }
            let detailed: Vec<Value> = devices
                .iter()
                .map(|d| {
                    let avd_name = running
                        .iter()
                        .find(|r| r.serial == d.serial)
                        .map(|r| r.avd.clone());
                    let mut v = serde_json::to_value(d).unwrap_or_else(|_| json!({}));
                    if let Some(object) = v.as_object_mut() {
                        object.insert("avd".into(), json!(avd_name));
                    }
                    v
                })
                .collect();
            Ok(Outcome::json(json!({
                "schema": 1,
                "sdk_root": sdk.root.display().to_string(),
                "avd_home": sdk.avd_home.display().to_string(),
                "running": running,
                "adb_devices": detailed,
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
                "searched": ["$ANDROID_HOME", "$ANDROID_SDK_ROOT", "emulator on $PATH", "~/Android/Sdk", "~/Library/Android/sdk", "%LOCALAPPDATA%/Android/Sdk", "/opt/android-sdk"],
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
            let mut text = device::logcat(
                &sdk,
                &serial,
                package.as_deref(),
                lines,
                filter,
                opt_bool(args, "clear", false),
            )?;
            let level = arg_str(args, "level").map(str::to_uppercase);
            let tag = arg_str(args, "tag").map(str::to_lowercase);
            if level.is_some() || tag.is_some() {
                let rank = |c: char| match c {
                    'V' => 0,
                    'D' => 1,
                    'I' => 2,
                    'W' => 3,
                    'E' => 4,
                    'F' => 5,
                    'S' => 6,
                    _ => 0,
                };
                let minimum = level
                    .as_deref()
                    .and_then(|value| value.chars().next())
                    .map(rank)
                    .unwrap_or(0);
                let kept: Vec<&str> = text
                    .lines()
                    .filter(|line| {
                        let mut fields = line.split_whitespace();
                        let _date = fields.next();
                        let _time = fields.next();
                        let _pid = fields.next();
                        let _tid = fields.next();
                        let line_level = fields
                            .next()
                            .and_then(|value| value.chars().next())
                            .map(rank)
                            .unwrap_or(0);
                        let line_tag = fields.next().unwrap_or("").to_lowercase();
                        let level_ok = level.is_none() || line_level >= minimum;
                        let tag_ok = tag
                            .as_deref()
                            .is_none_or(|wanted| line_tag.contains(wanted));
                        level_ok && tag_ok
                    })
                    .collect();
                text = if kept.is_empty() {
                    "(no logcat lines match the level/tag filters)".to_string()
                } else {
                    kept.join("\n")
                };
            }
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
            let mut outcome = Outcome::with_json(
                text,
                json!({ "schema": 1, "path": saved.display().to_string(), "width": screen.map(|s| s.0), "height": screen.map(|s| s.1) }),
            );
            if opt_bool(args, "inline", false)
                && let Ok(bytes) = std::fs::read(&saved)
            {
                outcome = outcome.with_image("image/png", base64_encode(&bytes));
            }
            Ok(outcome)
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
            let (x1, y1, x2, y2) = scroll_points(w, h, &direction, amount, arg_str(args, "at"))?;
            let duration = opt_u64(args, "duration_ms", 300).clamp(10, 20_000);
            device::input_swipe(&sdk, &serial, x1, y1, x2, y2, duration)?;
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
            let detail = match device::key_chord(&key) {
                Some(codes) => format!("combination {}", codes.join("+")),
                None => format!("keycode {}", device::keycode_for(&key)),
            };
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Pressed \"{key}\" ({detail})"),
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
        "avd_clone" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let new_name = req_str(args, "new_name")?;
            let cloned = avd::clone_avd(&sdk, &name, &new_name)?;
            let running = device::running_emulators(&sdk);
            Ok(Outcome::json(json!({
                "schema": 1,
                "cloned": avd_json(&sdk, &cloned, &running),
                "message": format!("Cloned \"{name}\" into \"{new_name}\" (fresh data partition)."),
            })))
        }
        "avd_snapshots" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let snaps = avd::avd_snapshots(&sdk, &name)?;
            Ok(Outcome::json(json!({
                "schema": 1, "avd": name, "count": snaps.len(), "snapshots": snaps,
            })))
        }
        "snapshot_save" | "snapshot_load" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let snapshot = req_str(args, "snapshot")?;
            if snapshot.starts_with('.')
                || !snapshot
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                return Err("snapshot name may only use letters, digits, '_', '-' and '.'".into());
            }
            let verb = if name == "snapshot_save" {
                "save"
            } else {
                "load"
            };
            let out = device::emu_command(
                &sdk,
                &serial,
                &[
                    "avd".into(),
                    "snapshot".into(),
                    verb.into(),
                    snapshot.clone(),
                ],
            )?;
            if verb == "load" {
                host.last.remove(&avd);
                // Loading a snapshot restarts the guest and briefly detaches adb; wait for it.
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(20) {
                    if device::serial_for_avd(&sdk, &avd).is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(400));
                }
                if device::serial_for_avd(&sdk, &avd).is_none() {
                    return Err(format!(
                        "snapshot \"{snapshot}\" load was sent, but {avd} did not come back to adb within 20s; check avd_status or restart the emulator"
                    ));
                }
                std::thread::sleep(Duration::from_millis(400));
            }
            let past = if verb == "save" { "saved" } else { "loaded" };
            let text = format!(
                "Snapshot \"{snapshot}\" {past} on {avd}{}",
                if out.trim().is_empty() {
                    String::new()
                } else {
                    format!(": {}", out.trim())
                }
            );
            Ok(Outcome::with_json(
                text,
                json!({ "schema": 1, "avd": avd, "snapshot": snapshot, "action": verb, "output": out }),
            ))
        }
        "snapshot_delete" => {
            let sdk = host.sdk()?;
            let name = req_str(args, "name")?;
            let snapshot = req_str(args, "snapshot")?;
            avd::delete_snapshot(&sdk, &name, &snapshot)?;
            Ok(Outcome::json(
                json!({ "schema": 1, "avd": name, "deleted": snapshot }),
            ))
        }
        "sdk_uninstall" => {
            let sdk = host.sdk()?;
            let package = req_str(args, "package")?;
            let output = packages::uninstall_package(&sdk, &package)?;
            Ok(Outcome::with_json(
                format!("Uninstalled {package}"),
                json!({ "schema": 1, "uninstalled": package, "output": output }),
            ))
        }
        "device_info" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let info = device::system_info(&sdk, &serial)?;
            let mut value = serde_json::to_value(&info).map_err(|e| e.to_string())?;
            if let Some(object) = value.as_object_mut() {
                object.insert("schema".into(), json!(1));
                object.insert("serial".into(), json!(serial));
                object.insert("screen".into(), json!([info.width, info.height]));
            }
            Ok(Outcome::json(value))
        }
        "device_rotate" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let raw = args
                .get("rotation")
                .ok_or("missing required argument \"rotation\"")?;
            let rotation = match raw {
                Value::Number(n) => n.as_u64().unwrap_or(99) as u32,
                Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                    "portrait" | "0" => 0,
                    "landscape" | "90" | "1" => 1,
                    "2" | "180" | "upside_down" | "upside-down" => 2,
                    "270" | "3" => 3,
                    other => {
                        return Err(format!(
                            "unknown rotation \"{other}\" (use 0-3, portrait or landscape)"
                        ));
                    }
                },
                _ => {
                    return Err(
                        "rotation must be a number 0-3 or \"portrait\"/\"landscape\"".into(),
                    );
                }
            };
            device::set_rotation(&sdk, &serial, rotation)?;
            Ok(Outcome::json(json!({ "schema": 1, "rotation": rotation })))
        }
        "device_ui_mode" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let night = req_str(args, "night")?;
            device::set_night_mode(&sdk, &serial, &night)?;
            Ok(Outcome::json(json!({ "schema": 1, "night": night })))
        }
        "device_font_scale" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let scale = args
                .get("scale")
                .and_then(Value::as_f64)
                .ok_or("missing required argument \"scale\"")?;
            device::set_font_scale(&sdk, &serial, scale as f32)?;
            Ok(Outcome::json(json!({ "schema": 1, "scale": scale })))
        }
        "device_animations" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let enabled = args
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("missing required argument \"enabled\" (boolean)")?;
            device::set_animations(&sdk, &serial, enabled)?;
            Ok(Outcome::json(
                json!({ "schema": 1, "animations_enabled": enabled }),
            ))
        }
        "device_power" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let action = req_str(args, "action")?;
            match action.as_str() {
                "wake" => device::wake_device(&sdk, &serial, false)?,
                "unlock" => device::wake_device(&sdk, &serial, true)?,
                "sleep" => device::sleep_device(&sdk, &serial)?,
                other => {
                    return Err(format!(
                        "unknown action \"{other}\" (use wake, sleep, unlock)"
                    ));
                }
            }
            Ok(Outcome::json(json!({ "schema": 1, "action": action })))
        }
        "device_location" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let lat = args
                .get("lat")
                .and_then(Value::as_f64)
                .ok_or("missing required argument \"lat\"")?;
            let lon = args
                .get("lon")
                .and_then(Value::as_f64)
                .ok_or("missing required argument \"lon\"")?;
            let output = device::set_location(&sdk, &serial, lat, lon)?;
            Ok(Outcome::with_json(
                format!("Location set to ({lat}, {lon})"),
                json!({ "schema": 1, "latitude": lat, "longitude": lon, "output": output }),
            ))
        }
        "emulator_console" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let command = req_str(args, "command")?;
            let parts: Vec<String> = command.split_whitespace().map(str::to_string).collect();
            let out = device::emu_command(&sdk, &serial, &parts)?;
            Ok(Outcome::text(if out.trim().is_empty() {
                "(no output)".to_string()
            } else {
                out
            }))
        }
        "app_state" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let package = req_str(args, "package")?;
            let info = device::app_state(&sdk, &serial, &package)?;
            let mut value = serde_json::to_value(&info).map_err(|e| e.to_string())?;
            if let Some(object) = value.as_object_mut() {
                object.insert("schema".into(), json!(1));
            }
            Ok(Outcome::json(value))
        }
        "app_clear_data" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let package = req_str(args, "package")?;
            let message = device::clear_app_data(&sdk, &serial, &package)?;
            Ok(Outcome::with_json(
                message,
                json!({ "schema": 1, "package": package, "cleared": true }),
            ))
        }
        "app_permission" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let package = req_str(args, "package")?;
            let permission = req_str(args, "permission")?;
            let action = req_str(args, "action")?;
            let grant = match action.as_str() {
                "grant" => true,
                "revoke" => false,
                other => return Err(format!("unknown action \"{other}\" (use grant or revoke)")),
            };
            device::set_app_permission(&sdk, &serial, &package, &permission, grant)?;
            Ok(Outcome::json(
                json!({ "schema": 1, "package": package, "permission": permission, "action": action }),
            ))
        }
        "app_foreground" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let component = device::foreground_component(&sdk, &serial);
            let package = component
                .as_deref()
                .and_then(|c| c.split('/').next())
                .map(str::to_string);
            Ok(Outcome::json(
                json!({ "schema": 1, "component": component, "package": package }),
            ))
        }
        "open_url" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let url = req_str(args, "url")?;
            let package = arg_str(args, "package").map(str::to_string);
            device::open_url(&sdk, &serial, &url, package.as_deref())?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!(
                    "Opened {url}{}",
                    package.map(|p| format!(" in {p}")).unwrap_or_default()
                ),
                args,
            )
        }
        "double_tap" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let (x, y, what) = resolve_point(host, &sdk, &avd, &serial, args)?;
            device::input_double_tap(&sdk, &serial, x, y)?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Double-tapped {what} at ({x},{y})"),
                args,
            )
        }
        "drag" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let from = req_str(args, "from")?;
            let to = req_str(args, "to")?;
            let (x1, y1) = resolve_flex_point(host, &sdk, &avd, &serial, &from)?;
            let (x2, y2) = resolve_flex_point(host, &sdk, &avd, &serial, &to)?;
            let hold = opt_u64(args, "hold_ms", 600).clamp(80, 5000);
            let duration = opt_u64(args, "duration_ms", 400).clamp(100, 8000);
            device::input_drag(&sdk, &serial, x1, y1, x2, y2, hold, duration)?;
            finish_action(
                host,
                &sdk,
                &avd,
                &serial,
                &format!("Dragged ({x1},{y1}) → ({x2},{y2}) (hold {hold} ms, {duration} ms)"),
                args,
            )
        }
        "scroll_to" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let target = req_str(args, "target")?;
            let direction = arg_str(args, "direction").unwrap_or("down").to_string();
            let amount = args
                .get("amount")
                .and_then(Value::as_f64)
                .unwrap_or(0.5)
                .clamp(0.05, 0.9) as f32;
            let max_scrolls = opt_u64(args, "max_scrolls", 8).clamp(1, 30) as usize;
            let mut last_screen = String::new();
            for attempt in 0..=max_scrolls {
                let snap = host.snapshot_for(&sdk, &avd, &serial)?;
                if let Ok(index) = device::match_target(&snap.nodes, &target) {
                    let node = &snap.nodes[index];
                    return Ok(Outcome::text(format!(
                        "PASS: @e{} \"{}\" is on screen after {attempt} scroll(s)\n{}",
                        node.ref_id, node.label, snap.text
                    )));
                }
                last_screen = snap.text;
                if attempt == max_scrolls {
                    break;
                }
                let (width, height) = device::screen_size(&sdk, &serial)?;
                let (x1, y1, x2, y2) = scroll_points(width, height, &direction, amount, None)?;
                device::input_swipe(&sdk, &serial, x1, y1, x2, y2, 300)?;
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(format!(
                "FAIL: \"{target}\" not found after {max_scrolls} {direction} scroll(s)\n{last_screen}"
            ))
        }
        "fill" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let fields = args
                .get("fields")
                .and_then(Value::as_array)
                .ok_or("missing required argument \"fields\" (an array of {target, text})")?;
            if fields.is_empty() {
                return Err("fields is empty".into());
            }
            if fields.len() > 30 {
                return Err("fill allows at most 30 fields".into());
            }
            let mut log: Vec<String> = Vec::new();
            for (index, field) in fields.iter().enumerate() {
                let target = field
                    .get("target")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| format!("field {}: missing \"target\"", index + 1))?;
                let text = field.get("text").and_then(Value::as_str).ok_or_else(|| {
                    format!("field {} (\"{target}\"): missing \"text\"", index + 1)
                })?;
                let clear = field.get("clear").and_then(Value::as_bool).unwrap_or(true);
                let snap = host.snapshot_for(&sdk, &avd, &serial)?;
                let node_index = device::match_target(&snap.nodes, target)
                    .map_err(|e| format!("field {} (\"{target}\"): {e}", index + 1))?;
                let node = &snap.nodes[node_index];
                let (ref_id, label, x, y) = (
                    node.ref_id,
                    node.label.clone(),
                    node.center.0,
                    node.center.1,
                );
                device::input_tap(&sdk, &serial, x, y)?;
                std::thread::sleep(Duration::from_millis(260));
                if clear {
                    device::input_clear(&sdk, &serial)?;
                    std::thread::sleep(Duration::from_millis(120));
                }
                device::input_text(&sdk, &serial, text)?;
                log.push(format!(
                    "field {}: @e{} \"{}\" ← \"{}\"{}",
                    index + 1,
                    ref_id,
                    label,
                    text,
                    if clear { " (cleared first)" } else { "" }
                ));
                if field
                    .get("submit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    std::thread::sleep(Duration::from_millis(150));
                    device::input_key(&sdk, &serial, "enter")?;
                    log.push("pressed Enter".into());
                }
                std::thread::sleep(Duration::from_millis(180));
            }
            if opt_bool(args, "submit_enter", false) {
                std::thread::sleep(Duration::from_millis(120));
                device::input_key(&sdk, &serial, "enter")?;
                log.push("pressed Enter".into());
            }
            if let Some(submit) = arg_str(args, "submit")
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                let snap = host.snapshot_for(&sdk, &avd, &serial)?;
                let node_index = device::match_target(&snap.nodes, submit)
                    .map_err(|e| format!("submit target: {e}"))?;
                let node = &snap.nodes[node_index];
                device::input_tap(&sdk, &serial, node.center.0, node.center.1)?;
                log.push(format!(
                    "tapped submit @e{} \"{}\"",
                    node.ref_id, node.label
                ));
            }
            let action = format!("Filled {} field(s):\n{}", fields.len(), log.join("\n"));
            finish_action(host, &sdk, &avd, &serial, &action, args)
        }
        "wait_idle" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let timeout = args
                .get("timeout_s")
                .and_then(Value::as_f64)
                .unwrap_or(8.0)
                .clamp(0.5, 60.0);
            let start = Instant::now();
            let deadline = start + Duration::from_secs_f64(timeout);
            let mut previous: Option<String> = None;
            loop {
                let snap = host.snapshot_for(&sdk, &avd, &serial)?;
                if previous.as_deref() == Some(snap.text.as_str()) {
                    return Ok(Outcome::text(format!(
                        "PASS: screen stopped changing after {} ms\n{}",
                        start.elapsed().as_millis(),
                        snap.text
                    )));
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "FAIL: screen was still changing after {:.1}s\n{}",
                        start.elapsed().as_secs_f64(),
                        snap.text
                    ));
                }
                previous = Some(snap.text);
            }
        }
        "crashes" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let lines = opt_u64(args, "lines", 400) as usize;
            let package = arg_str(args, "package").map(str::to_string);
            let log = device::logcat(
                &sdk,
                &serial,
                package.as_deref(),
                lines,
                None,
                opt_bool(args, "clear", false),
            )?;
            let blocks = device::extract_crashes(&log);
            if blocks.is_empty() {
                Ok(Outcome::text(format!(
                    "No crashes or ANRs found in the last {lines} logcat lines."
                )))
            } else {
                Ok(Outcome::text(format!(
                    "Found {} crash/ANR block(s) in the last {lines} logcat lines:\n\n{}",
                    blocks.len(),
                    blocks.join("\n\n---\n\n")
                )))
            }
        }
        "screen_record" => {
            let (sdk, avd, serial) = resolve_device(host, args)?;
            let seconds = opt_u64(args, "seconds", 5).clamp(1, 180) as u32;
            let path = match arg_str(args, "path").filter(|p| !p.trim().is_empty()) {
                Some(p) => PathBuf::from(p),
                None => std::env::temp_dir().join(format!("avd-{avd}-recording.mp4")),
            };
            let saved = device::record_screen(&sdk, &serial, seconds, &path)?;
            let text = format!("Recorded {seconds}s to {}", saved.display());
            Ok(Outcome::with_json(
                text,
                json!({ "schema": 1, "path": saved.display().to_string(), "seconds": seconds }),
            ))
        }
        "shell" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let command = req_str(args, "command")?;
            if command.contains('\n') || command.contains('\r') {
                return Err("command may not contain newlines".into());
            }
            let output = device::adb_shell_line(&sdk, &serial, &command)?;
            Ok(Outcome::text(if output.trim().is_empty() {
                "(no output)".to_string()
            } else {
                truncate(&output, 16_000)
            }))
        }
        "env_check" => {
            let report = setup::environment_report();
            let mut value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
            if let Some(object) = value.as_object_mut() {
                object.insert("schema".into(), json!(1));
            }
            Ok(Outcome::json(value))
        }
        "sdk_bootstrap" => {
            let root = arg_str(args, "root")
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(setup::default_sdk_root);
            let mut tail: Vec<String> = Vec::new();
            let mut on_line = |line: &str| {
                if tail.last().map(String::as_str) != Some(line) {
                    tail.push(line.to_string());
                    if tail.len() > 30 {
                        tail.remove(0);
                    }
                }
            };
            let message = setup::bootstrap_cmdline_tools(&root, None, &mut on_line)?;
            host.sdk = Sdk::discover();
            Ok(Outcome::with_json(
                format!("{message} (SDK root: {})", root.display()),
                json!({
                    "schema": 1,
                    "root": root.display().to_string(),
                    "message": message,
                    "output": tail,
                }),
            ))
        }
        "sdk_licenses" => {
            let sdk = match host.sdk() {
                Ok(sdk) => sdk,
                Err(_) => Sdk::partial(&setup::default_sdk_root())
                    .ok_or("no Android SDK command-line tools found; run sdk_bootstrap first")?,
            };
            let output = setup::accept_licenses(&sdk)?;
            Ok(Outcome::with_json(
                "All pending Android SDK licenses accepted.",
                json!({ "schema": 1, "output": output }),
            ))
        }
        "quickstart" => {
            let request = setup::QuickSetup {
                root: arg_str(args, "root")
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(PathBuf::from),
                name: arg_str(args, "name").unwrap_or("").to_string(),
                image: arg_str(args, "image").map(str::to_string),
                device: arg_str(args, "device").map(str::to_string),
                ram_mb: opt_u32(args, "ram_mb"),
                cores: opt_u32(args, "cores"),
                disk_gb: opt_u32(args, "disk_gb"),
                start: opt_bool(args, "start", true),
                headless: opt_bool(args, "headless", true),
                hidden_window: opt_bool(args, "hidden_window", false),
                boot_timeout_s: opt_u64(args, "timeout_s", 240),
            };
            let mut tail: Vec<String> = Vec::new();
            let mut on_line = |line: &str| {
                if tail.last().map(String::as_str) != Some(line) {
                    tail.push(line.to_string());
                    if tail.len() > 80 {
                        tail.remove(0);
                    }
                }
            };
            let result = setup::quick_setup(&request, None, &mut on_line);
            host.sdk = Sdk::discover();
            match result {
                Ok(resolved) => {
                    host.last.remove(&resolved.avd.name);
                    let mut value = serde_json::to_value(&resolved).map_err(|e| e.to_string())?;
                    if let Some(object) = value.as_object_mut() {
                        object.insert("schema".into(), json!(1));
                        object.insert("tail".into(), json!(tail));
                    }
                    Ok(Outcome::json(value))
                }
                Err(error) => Err(format!(
                    "quickstart failed: {error}\nSetup progress:\n{}",
                    tail.join("\n")
                )),
            }
        }
        "devices_list" => {
            let sdk = host.sdk()?;
            let running = device::running_emulators(&sdk);
            let devices = device::adb_devices_long(&sdk)?;
            let list: Vec<Value> = devices
                .iter()
                .map(|d| {
                    let avd_name = running
                        .iter()
                        .find(|r| r.serial == d.serial)
                        .map(|r| r.avd.clone());
                    let mut v = serde_json::to_value(d).unwrap_or_else(|_| json!({}));
                    if let Some(object) = v.as_object_mut() {
                        object.insert("avd".into(), json!(avd_name));
                    }
                    v
                })
                .collect();
            let wireless = device::mdns_services(&sdk);
            Ok(Outcome::json(json!({
                "schema": 1,
                "count": list.len(),
                "devices": list,
                "wireless_discovered": wireless,
            })))
        }
        "adb_pair" => {
            let sdk = host.sdk()?;
            let address = req_str(args, "address")?;
            let code = req_str(args, "code")?;
            let output = device::adb_pair(&sdk, &address, &code)?;
            Ok(Outcome::with_json(
                format!("Paired with {address}"),
                json!({
                    "schema": 1,
                    "paired": true,
                    "address": address,
                    "output": output,
                    "note": "Pairing used the pairing port/code. Now run adb_connect with the IP address and port shown on the main Wireless debugging screen.",
                }),
            ))
        }
        "adb_connect" => {
            let sdk = host.sdk()?;
            let address = req_str(args, "address")?;
            let output = device::adb_connect(&sdk, &address)?;
            Ok(Outcome::with_json(
                format!("Connected to {address}"),
                json!({ "schema": 1, "connected": true, "address": address, "output": output }),
            ))
        }
        "adb_disconnect" => {
            let sdk = host.sdk()?;
            let address = arg_str(args, "address")
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(str::to_string);
            let output = device::adb_disconnect(&sdk, address.as_deref())?;
            Ok(Outcome::with_json(
                format!(
                    "Disconnected {}",
                    address.as_deref().unwrap_or("all network devices")
                ),
                json!({ "schema": 1, "address": address, "output": output }),
            ))
        }
        "adb_restart" => {
            let sdk = host.sdk()?;
            let output = device::adb_restart(&sdk)?;
            Ok(Outcome::with_json(
                "Restarted the adb server",
                json!({ "schema": 1, "restarted": true, "output": output }),
            ))
        }
        name @ ("wear_pair" | "wear_unpair") => {
            let sdk = host.sdk()?;
            let running = device::running_emulators(&sdk);
            let devices = device::adb_devices_long(&sdk).unwrap_or_default();
            let resolve = |arg: &str| -> Result<(String, String), String> {
                let value = req_str(args, arg)?;
                if let Some(found) = running.iter().find(|r| r.avd == value) {
                    return Ok((found.serial.clone(), found.avd.clone()));
                }
                if devices.iter().any(|d| d.serial == value) {
                    let avd = running
                        .iter()
                        .find(|r| r.serial == value)
                        .map(|r| r.avd.clone())
                        .unwrap_or_default();
                    return Ok((value.clone(), avd));
                }
                Err(format!(
                    "{arg} \"{value}\" is not a running AVD or connected adb device"
                ))
            };
            let (phone_serial, _) = resolve("phone")?;
            let (wear_serial, mut wear_name) = resolve("wear")?;
            if name == "wear_unpair" {
                avd_core::wear::unpair_wearable(&sdk, &phone_serial, &wear_serial)?;
                Ok(Outcome::json(json!({
                    "schema": 1,
                    "unpaired": true,
                    "phone": phone_serial,
                    "wear": wear_serial,
                })))
            } else {
                if let Some(name) = arg_str(args, "wear_name")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    wear_name = name.to_string();
                }
                let status =
                    avd_core::wear::pair_wearable(&sdk, &phone_serial, &wear_serial, &wear_name)?;
                let mut value = serde_json::to_value(&status).map_err(|e| e.to_string())?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("schema".into(), json!(1));
                    object.insert("phone".into(), json!(phone_serial));
                    object.insert("wear".into(), json!(wear_serial));
                }
                Ok(Outcome::json(value))
            }
        }
        "device_battery" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let level = opt_u32(args, "level");
            let charging = args.get("charging").and_then(Value::as_bool);
            let applied = if level.is_some() || charging.is_some() {
                device::set_battery(&sdk, &serial, level, charging)?
            } else {
                Vec::new()
            };
            let info = device::system_info(&sdk, &serial)?;
            let status = info.battery_status;
            let charging_now = matches!(status, Some(2) | Some(5));
            Ok(Outcome::json(json!({
                "schema": 1,
                "serial": serial,
                "level": info.battery_level,
                "status": status,
                "charging": charging_now,
                "applied": applied,
            })))
        }
        "device_network" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let profile = arg_str(args, "profile").map(str::to_string);
            let latency = opt_u32(args, "latency_ms");
            let applied = if profile.is_some() || latency.is_some() {
                device::set_network(&sdk, &serial, profile.as_deref(), latency)?
            } else {
                Vec::new()
            };
            let status = device::network_status(&sdk, &serial)?;
            Ok(Outcome::json(json!({
                "schema": 1,
                "serial": serial,
                "applied": applied,
                "status": status,
            })))
        }
        "device_call" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let number = req_str(args, "number")?;
            let output = device::gsm_call(&sdk, &serial, &number)?;
            Ok(Outcome::with_json(
                format!("Incoming call from {number}"),
                json!({ "schema": 1, "called": number, "output": output }),
            ))
        }
        "device_end_call" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let number = req_str(args, "number")?;
            let output = device::gsm_cancel(&sdk, &serial, &number)?;
            Ok(Outcome::with_json(
                format!("Ended call from {number}"),
                json!({ "schema": 1, "ended": number, "output": output }),
            ))
        }
        "device_sms" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let number = req_str(args, "number")?;
            let text = req_str(args, "text")?;
            let output = device::sms_send(&sdk, &serial, &number, &text)?;
            Ok(Outcome::with_json(
                format!("Sent SMS from {number}"),
                json!({ "schema": 1, "number": number, "text": text, "output": output }),
            ))
        }
        "files_list" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let path = req_str(args, "path")?;
            let entries = device::list_files(&sdk, &serial, &path)?;
            Ok(Outcome::json(json!({
                "schema": 1, "path": path, "count": entries.len(), "entries": entries,
            })))
        }
        "read_file" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let path = req_str(args, "path")?;
            let max_bytes = opt_u64(args, "max_bytes", 65_536).clamp(1, 262_144) as usize;
            let (text, truncated) = device::read_remote_text(&sdk, &serial, &path, max_bytes)?;
            Ok(Outcome::text(if truncated {
                format!(
                    "{text}\\n… (truncated at {max_bytes} bytes; use pull_file for the whole file)"
                )
            } else {
                text
            }))
        }
        "delete_file" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let path = req_str(args, "path")?;
            let recursive = opt_bool(args, "recursive", false);
            let output = device::delete_remote(&sdk, &serial, &path, recursive)?;
            Ok(Outcome::with_json(
                output.clone(),
                json!({ "schema": 1, "deleted": path, "recursive": recursive, "output": output }),
            ))
        }
        "make_dir" => {
            let (sdk, _avd, serial) = resolve_device(host, args)?;
            let path = req_str(args, "path")?;
            let output = device::make_dir(&sdk, &serial, &path)?;
            Ok(Outcome::with_json(
                output.clone(),
                json!({ "schema": 1, "created": path, "output": output }),
            ))
        }
        "apk_info" => {
            let path = req_path(args, "path")?;
            let info = apk::apk_info(&path)?;
            let mut value = serde_json::to_value(&info).map_err(|e| e.to_string())?;
            if let Some(object) = value.as_object_mut() {
                object.insert("schema".into(), json!(1));
            }
            Ok(Outcome::json(value))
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
            specs.len() >= 80,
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

    #[test]
    fn base64_encodes_with_padding() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0xff, 0xfe, 0xfd]), "//79");
    }
}
