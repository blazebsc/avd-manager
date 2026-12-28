//! Talking to a running emulator through `adb`: devices, boot state, apps, logs, screenshots,
//! input events, and the `uiautomator` dump rendered as a screen of text with stable refs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::sdk::Sdk;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AdbDevice {
    pub serial: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunningEmulator {
    pub avd: String,
    pub serial: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BootInfo {
    pub avd: String,
    pub serial: String,
    pub elapsed_ms: u64,
}

// ---------------------------------------------------------------- adb plumbing

/// Parse `adb devices` output into `(serial, state)` pairs.
pub fn parse_adb_devices(output: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else { continue };
        let Some(state) = parts.next() else { continue };
        devices.push(AdbDevice {
            serial: serial.to_string(),
            state: state.to_string(),
        });
    }
    devices
}

pub fn adb_devices(sdk: &Sdk) -> Result<Vec<AdbDevice>, String> {
    let output = sdk.run(sdk.adb()?, &["devices"])?;
    Ok(parse_adb_devices(&output))
}

/// Emulators currently attached to adb, mapped back to their AVD names.
pub fn running_emulators(sdk: &Sdk) -> Vec<RunningEmulator> {
    let Ok(devices) = adb_devices(sdk) else {
        return Vec::new();
    };
    let mut running = Vec::new();
    for device in devices {
        if !device.serial.starts_with("emulator-") || device.state != "device" {
            continue;
        }
        if let Ok(output) = sdk.run(
            sdk.adb().unwrap_or(Path::new("adb")),
            &["-s", &device.serial, "emu", "avd", "name"],
        ) && let Some(name) = parse_avd_name(&output)
        {
            running.push(RunningEmulator {
                avd: name,
                serial: device.serial.clone(),
                state: device.state,
            });
        }
    }
    running
}

/// `adb emu avd name` prints the AVD name followed by `OK`.
pub fn parse_avd_name(output: &str) -> Option<String> {
    let first = output.lines().next()?.trim();
    if first.is_empty() || first.starts_with("error") || first.starts_with("KO") || first == "OK" {
        return None;
    }
    Some(first.to_string())
}

pub fn serial_for_avd(sdk: &Sdk, avd: &str) -> Option<String> {
    running_emulators(sdk)
        .into_iter()
        .find(|r| r.avd == avd)
        .map(|r| r.serial)
}

pub fn emu_kill(sdk: &Sdk, serial: &str) -> Result<(), String> {
    sdk.run(sdk.adb()?, &["-s", serial, "emu", "kill"])
        .map(|_| ())
}

/// Run `adb -s <serial> shell <args...>` and return trimmed stdout.
pub fn adb_shell(sdk: &Sdk, serial: &str, args: &[&str]) -> Result<String, String> {
    let mut full: Vec<&str> = vec!["-s", serial, "shell"];
    full.extend_from_slice(args);
    sdk.run(sdk.adb()?, &full)
}

/// Run a raw remote shell command line (already quoted for the device shell).
pub fn adb_shell_line(sdk: &Sdk, serial: &str, command: &str) -> Result<String, String> {
    sdk.run(sdk.adb()?, &["-s", serial, "shell", command])
}

fn adb_exec_out(sdk: &Sdk, serial: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut full: Vec<&str> = vec!["-s", serial, "exec-out"];
    full.extend_from_slice(args);
    let output = sdk
        .command(sdk.adb()?, &full)
        .output()
        .map_err(|e| format!("could not run adb: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "adb exec-out {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

// ---------------------------------------------------------------- boot state

pub fn is_booted(sdk: &Sdk, serial: &str) -> bool {
    adb_shell(sdk, serial, &["getprop", "sys.boot_completed"]).is_ok_and(|v| v.trim() == "1")
}

/// Wait until the AVD is attached and `sys.boot_completed` is 1.
pub fn wait_boot(sdk: &Sdk, avd: &str, timeout: Duration) -> Result<BootInfo, String> {
    let start = Instant::now();
    loop {
        if let Some(serial) = serial_for_avd(sdk, avd)
            && is_booted(sdk, &serial)
        {
            return Ok(BootInfo {
                avd: avd.to_string(),
                serial,
                elapsed_ms: start.elapsed().as_millis() as u64,
            });
        }
        if start.elapsed() > timeout {
            let running = running_emulators(sdk);
            let hint = if running.iter().any(|r| r.avd == avd) {
                "the emulator is running but did not finish booting".to_string()
            } else {
                "the emulator is not attached to adb".to_string()
            };
            return Err(format!(
                "AVD \"{avd}\" did not boot within {}s: {hint}",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

// ---------------------------------------------------------------- screen and foreground

/// Parse `wm size` output; an `Override size` wins over `Physical size`.
pub fn parse_wm_size(output: &str) -> Option<(u32, u32)> {
    let parse = |line: &str| -> Option<(u32, u32)> {
        let dims = line.split(':').nth(1)?.trim();
        let (w, h) = dims.split_once('x')?;
        Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
    };
    let mut physical = None;
    for line in output.lines() {
        let line = line.trim();
        if line.starts_with("Override size") {
            if let Some(v) = parse(line) {
                return Some(v);
            }
        } else if line.starts_with("Physical size") {
            physical = parse(line);
        }
    }
    physical
}

/// Current display size from `dumpsys window displays` (`cur=WxH`), which follows rotation.
pub fn parse_current_display_size(dump: &str) -> Option<(u32, u32)> {
    for token in dump.split_whitespace() {
        if let Some(value) = token.strip_prefix("cur=")
            && let Some((w, h)) = value.split_once('x')
            && let (Ok(w), Ok(h)) = (w.parse(), h.parse())
        {
            return Some((w, h));
        }
    }
    None
}

/// Rotation index (0-3) from `ROTATION_0/90/180/270` in `dumpsys window displays`.
pub fn parse_rotation_index(dump: &str) -> Option<u32> {
    for token in dump.split_whitespace() {
        let value = token
            .split(['=', ',', '}'])
            .find(|part| part.starts_with("ROTATION_"));
        if let Some(value) = value {
            return match value {
                "ROTATION_0" => Some(0),
                "ROTATION_90" => Some(1),
                "ROTATION_180" => Some(2),
                "ROTATION_270" => Some(3),
                _ => None,
            };
        }
    }
    None
}

/// Current display size in pixels (follows rotation when available, falling back to `wm size`).
pub fn screen_size(sdk: &Sdk, serial: &str) -> Result<(u32, u32), String> {
    if let Ok(dump) = adb_shell(sdk, serial, &["dumpsys", "window", "displays"])
        && let Some(size) = parse_current_display_size(&dump)
    {
        return Ok(size);
    }
    let output = adb_shell(sdk, serial, &["wm", "size"])?;
    parse_wm_size(&output).ok_or_else(|| format!("could not parse wm size output: {output:?}"))
}

/// The resumed activity component (e.g. `com.android.settings/.Settings`) from
/// `dumpsys activity activities`.
pub fn parse_foreground(dump: &str) -> Option<String> {
    for line in dump.lines() {
        if line.contains("topResumedActivity")
            || line.contains("mResumedActivity")
            || line.contains("ResumedActivity")
        {
            for token in line.split_whitespace() {
                let token = token.trim_matches(|c| c == '{' || c == '}' || c == ',' || c == ';');
                if let Some((pkg, activity)) = token.split_once('/') {
                    let pkg_ok = !pkg.is_empty()
                        && pkg
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
                    let act_ok = !activity.is_empty()
                        && activity
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '$' || c == '_');
                    if pkg_ok && act_ok && pkg.contains('.') {
                        return Some(format!("{pkg}/{activity}"));
                    }
                }
            }
        }
    }
    None
}

pub fn foreground_component(sdk: &Sdk, serial: &str) -> Option<String> {
    let dump = adb_shell(sdk, serial, &["dumpsys", "activity", "activities"]).ok()?;
    parse_foreground(&dump)
}

// ---------------------------------------------------------------- apps

pub fn install_apk(
    sdk: &Sdk,
    serial: &str,
    apk: &Path,
    grant_permissions: bool,
) -> Result<String, String> {
    if !apk.is_file() {
        return Err(format!("APK not found: {}", apk.display()));
    }
    let mut args: Vec<String> = vec!["-s".into(), serial.into(), "install".into(), "-r".into()];
    if grant_permissions {
        args.push("-g".into());
    }
    args.push(apk.to_string_lossy().into_owned());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = sdk.run(sdk.adb()?, &refs)?;
    if output.contains("Success") || output.contains("success") {
        Ok(output)
    } else {
        Err(format!("adb install did not report success: {output}"))
    }
}

pub fn uninstall_package(sdk: &Sdk, serial: &str, package: &str) -> Result<String, String> {
    let output = sdk.run(sdk.adb()?, &["-s", serial, "uninstall", package])?;
    if output.contains("Success") {
        Ok(output)
    } else {
        Err(format!("adb uninstall did not report success: {output}"))
    }
}

/// Resolve `package` (or accept `package/activity`) to a component string.
pub fn resolve_component(
    sdk: &Sdk,
    serial: &str,
    package_or_component: &str,
) -> Result<String, String> {
    if package_or_component.contains('/') {
        return Ok(package_or_component.to_string());
    }
    let output = adb_shell(
        sdk,
        serial,
        &[
            "cmd",
            "package",
            "resolve-activity",
            "--brief",
            package_or_component,
        ],
    )?;
    if let Some(line) = output.lines().rev().find(|l| l.contains('/')) {
        return Ok(line.trim().to_string());
    }
    Err(format!(
        "no launchable activity for \"{package_or_component}\": {output}"
    ))
}

/// Launch an app and wait for its first activity (`am start -W`).
pub fn launch_app(sdk: &Sdk, serial: &str, package_or_component: &str) -> Result<String, String> {
    let component = resolve_component(sdk, serial, package_or_component)?;
    let output = adb_shell(sdk, serial, &["am", "start", "-W", "-n", &component])?;
    if output.contains("Error:") || output.contains("Exception") {
        return Err(format!("am start failed for {component}: {output}"));
    }
    Ok(format!(
        "{} ({})",
        component,
        output
            .lines()
            .find(|l| l.contains("Status"))
            .unwrap_or("started")
            .trim()
    ))
}

pub fn force_stop(sdk: &Sdk, serial: &str, package: &str) -> Result<(), String> {
    adb_shell(sdk, serial, &["am", "force-stop", package]).map(|_| ())
}

pub fn list_packages(
    sdk: &Sdk,
    serial: &str,
    third_party_only: bool,
) -> Result<Vec<String>, String> {
    let output = if third_party_only {
        adb_shell(sdk, serial, &["pm", "list", "packages", "-3"])?
    } else {
        adb_shell(sdk, serial, &["pm", "list", "packages"])?
    };
    Ok(output
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(str::to_string)
        .collect())
}

pub fn pids_of(sdk: &Sdk, serial: &str, package: &str) -> Option<String> {
    let out = adb_shell(sdk, serial, &["pidof", package]).ok()?;
    let first = out.split_whitespace().next()?;
    first
        .chars()
        .all(|c| c.is_ascii_digit())
        .then(|| first.to_string())
}

/// Read the logcat ring buffer; optionally restricted to an app's pid and a substring filter.
pub fn logcat(
    sdk: &Sdk,
    serial: &str,
    package: Option<&str>,
    lines: usize,
    filter: Option<&str>,
    clear: bool,
) -> Result<String, String> {
    if clear {
        adb_shell(sdk, serial, &["logcat", "-c"]).ok();
    }
    let lines = lines.clamp(1, 5000);
    let pid = package.and_then(|p| pids_of(sdk, serial, p));
    let mut args: Vec<String> = vec![
        "-s".into(),
        serial.into(),
        "logcat".into(),
        "-d".into(),
        "-t".into(),
        lines.to_string(),
    ];
    if let Some(pid) = &pid {
        args.push(format!("--pid={pid}"));
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = sdk.run(sdk.adb()?, &refs)?;
    let filter = filter.map(str::to_lowercase);
    let kept: Vec<&str> = output
        .lines()
        .filter(|line| {
            filter
                .as_deref()
                .is_none_or(|f| line.to_lowercase().contains(f))
        })
        .collect();
    Ok(if kept.is_empty() {
        format!(
            "(no logcat lines match{})",
            filter.map(|f| format!(" \"{f}\"")).unwrap_or_default()
        )
    } else {
        kept.join("\n")
    })
}

pub fn push_file(sdk: &Sdk, serial: &str, local: &Path, remote: &str) -> Result<String, String> {
    if !local.is_file() {
        return Err(format!("local file not found: {}", local.display()));
    }
    let local = local.to_string_lossy().into_owned();
    sdk.run(sdk.adb()?, &["-s", serial, "push", &local, remote])
}

pub fn pull_file(sdk: &Sdk, serial: &str, remote: &str, local: &Path) -> Result<String, String> {
    if let Some(parent) = local.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let local = local.to_string_lossy().into_owned();
    sdk.run(sdk.adb()?, &["-s", serial, "pull", remote, &local])
}

// ---------------------------------------------------------------- screenshot

/// Capture the framebuffer as PNG into `path` (parent folders are created).
pub fn screenshot(sdk: &Sdk, serial: &str, path: &Path) -> Result<PathBuf, String> {
    let bytes = adb_exec_out(sdk, serial, &["screencap", "-p"])?;
    if bytes.is_empty() {
        return Err("screencap returned no data".into());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, &bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let absolute = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Ok(absolute)
}

// ---------------------------------------------------------------- input

/// Map a friendly key name to an `input keyevent` keycode string.
pub fn keycode_for(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let mapped = match lower.as_str() {
        "back" => "4",
        "home" => "3",
        "enter" | "return" => "66",
        "tab" => "61",
        "delete" | "del" | "backspace" => "67",
        "forward_delete" | "forwarddel" => "112",
        "escape" | "esc" => "111",
        "up" => "19",
        "down" => "20",
        "left" => "21",
        "right" => "22",
        "menu" => "82",
        "app_switch" | "recents" => "187",
        "power" => "26",
        "volume_up" => "24",
        "volume_down" => "25",
        "mute" => "91",
        "search" => "84",
        "space" => "62",
        "move_home" => "122",
        "move_end" => "123",
        "page_up" => "92",
        "page_down" => "93",
        "camera" => "27",
        "center" | "dpad_center" => "23",
        "sleep" => "223",
        "wakeup" => "224",
        _ => {
            if lower.starts_with("keycode_")
                || (lower.len() > 1 && lower.chars().all(|c| c.is_ascii_digit()))
            {
                return if lower.starts_with("keycode_") {
                    lower.to_uppercase()
                } else {
                    lower
                };
            }
            if lower.len() == 1 {
                let c = lower.as_bytes()[0];
                if c.is_ascii_lowercase() {
                    return (29 + (c - b'a')).to_string();
                }
                if c.is_ascii_digit() {
                    return (7 + (c - b'0')).to_string();
                }
            }
            return lower.to_uppercase();
        }
    };
    mapped.to_string()
}

fn chord_token(part: &str) -> String {
    match part.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "113".to_string(),
        "shift" => "59".to_string(),
        "alt" => "57".to_string(),
        "meta" | "super" | "win" | "cmd" => "117".to_string(),
        other => keycode_for(other),
    }
}

/// Key combination such as `ctrl+a`, `shift+tab` or `alt+back`: the keycodes for
/// `input keycombination` (API 31+), or `None` for a single key.
pub fn key_chord(key: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = key
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    Some(parts.iter().map(|p| chord_token(p)).collect())
}

/// Press one key, or a `+`-joined chord such as `ctrl+a` via `input keycombination`.
pub fn input_key(sdk: &Sdk, serial: &str, key: &str) -> Result<(), String> {
    if let Some(codes) = key_chord(key) {
        let mut args: Vec<&str> = vec!["input", "keycombination"];
        args.extend(codes.iter().map(String::as_str));
        return adb_shell(sdk, serial, &args).map(|_| ());
    }
    let code = keycode_for(key);
    adb_shell(sdk, serial, &["input", "keyevent", &code]).map(|_| ())
}

pub fn input_key_sequence(sdk: &Sdk, serial: &str, keys: &[&str]) -> Result<(), String> {
    for key in keys {
        input_key(sdk, serial, key)?;
    }
    Ok(())
}

pub fn input_tap(sdk: &Sdk, serial: &str, x: i32, y: i32) -> Result<(), String> {
    adb_shell(
        sdk,
        serial,
        &["input", "tap", &x.to_string(), &y.to_string()],
    )
    .map(|_| ())
}

pub fn input_swipe(
    sdk: &Sdk,
    serial: &str,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    duration_ms: u64,
) -> Result<(), String> {
    adb_shell(
        sdk,
        serial,
        &[
            "input",
            "swipe",
            &x1.to_string(),
            &y1.to_string(),
            &x2.to_string(),
            &y2.to_string(),
            &duration_ms.to_string(),
        ],
    )
    .map(|_| ())
}

/// Quote text for `input text`: spaces become `%s`, the rest is single-quoted for the device shell.
pub fn escape_input_text(text: &str) -> String {
    let mut out = String::from("'");
    for ch in text.chars() {
        match ch {
            ' ' => out.push_str("%s"),
            '\'' => out.push_str("'\\''"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

/// Type text into the focused field. Newlines press Enter between lines.
pub fn input_text(sdk: &Sdk, serial: &str, text: &str) -> Result<(), String> {
    let parts: Vec<&str> = text.split('\n').collect();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            input_key(sdk, serial, "enter")?;
        }
        if part.is_empty() {
            continue;
        }
        let command = format!("input text {}", escape_input_text(part));
        adb_shell_line(sdk, serial, &command)?;
    }
    Ok(())
}

/// Select all and delete inside the focused field.
pub fn input_clear(sdk: &Sdk, serial: &str) -> Result<(), String> {
    // Ctrl+A then Del; falls back to a run of backspaces on images without keycombination.
    let command = "input keycombination 113 29; input keyevent 67";
    if adb_shell_line(sdk, serial, command).is_err() {
        adb_shell(sdk, serial, &["input", "keyevent", "67"]).ok();
    }
    Ok(())
}

// ---------------------------------------------------------------- UI hierarchy as text

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UiNode {
    pub text: String,
    pub resource_id: String,
    pub content_desc: String,
    pub class: String,
    pub package: String,
    pub clickable: bool,
    pub long_clickable: bool,
    pub checkable: bool,
    pub checked: bool,
    pub selected: bool,
    pub focused: bool,
    pub enabled: bool,
    pub scrollable: bool,
    pub editable: bool,
    /// left, top, right, bottom in screen pixels
    pub bounds: (i32, i32, i32, i32),
}

impl UiNode {
    pub fn center(&self) -> (i32, i32) {
        (
            (self.bounds.0 + self.bounds.2) / 2,
            (self.bounds.1 + self.bounds.3) / 2,
        )
    }
    pub fn label(&self) -> String {
        if !self.text.is_empty() {
            self.text.clone()
        } else if !self.content_desc.is_empty() {
            self.content_desc.clone()
        } else {
            self.resource_id
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string()
        }
    }
    /// Keep elements an agent can identify or act on: anything with visible text or a content
    /// description, editable/checkable controls, and interactive elements that carry a
    /// resource-id (tappable by `id:` even without a label). Anonymous layout wrappers and
    /// non-interactive containers are dropped as noise.
    fn interesting(&self) -> bool {
        let has_label = !self.text.is_empty() || !self.content_desc.is_empty();
        let interactive = self.clickable
            || self.long_clickable
            || self.editable
            || self.focused
            || matches!(
                role_for_class(&self.class),
                "button" | "textfield" | "checkbox" | "switch" | "radio" | "tab"
            );
        let identifiable = !self.resource_id.is_empty() && interactive;
        (has_label || self.editable || self.checkable || identifiable)
            && self.bounds.2 > self.bounds.0
            && self.bounds.3 > self.bounds.1
    }
}

fn unescape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(semi) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let entity = &after[1..semi];
        let decoded: Option<String> = match entity {
            "amp" => Some("&".into()),
            "lt" => Some("<".into()),
            "gt" => Some(">".into()),
            "quot" => Some("\"".into()),
            "apos" => Some("'".into()),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            }
            _ if entity.starts_with('#') => entity[1..]
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string()),
            _ => None,
        };
        match decoded {
            Some(text) => {
                out.push_str(&text);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_attrs(tag: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let bytes = tag.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !(bytes[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key = &tag[key_start..i];
        while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            continue;
        }
        let quote = bytes[i];
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let value = unescape_xml(&tag[value_start..i]);
        if i < bytes.len() {
            i += 1;
        }
        attrs.insert(key.to_string(), value);
    }
    attrs
}

fn parse_bounds(value: &str) -> Option<(i32, i32, i32, i32)> {
    // "[x1,y1][x2,y2]"
    let inner = value.trim().trim_start_matches('[').trim_end_matches(']');
    let (a, b) = inner.split_once("][")?;
    let (x1, y1) = a.split_once(',')?;
    let (x2, y2) = b.split_once(',')?;
    Some((
        x1.trim().parse().ok()?,
        y1.trim().parse().ok()?,
        x2.trim().parse().ok()?,
        y2.trim().parse().ok()?,
    ))
}

/// Parse a `uiautomator dump` XML document into nodes (document order).
pub fn parse_ui_xml(xml: &str) -> Vec<UiNode> {
    let mut nodes = Vec::new();
    let mut i = 0;
    while let Some(pos) = xml[i..].find("<node") {
        let start = i + pos;
        let after = start + 5;
        // Must be `<node ` or `<node>`-like, not `<nodes`.
        let next = xml[after..].chars().next();
        if !matches!(
            next,
            Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/') | Some('>')
        ) {
            i = after;
            continue;
        }
        let Some(end_rel) = xml[after..].find('>') else {
            break;
        };
        let tag = &xml[after..after + end_rel];
        i = after + end_rel + 1;
        let attrs = parse_attrs(tag);
        let flag = |name: &str| attrs.get(name).is_some_and(|v| v == "true");
        let Some(bounds) = attrs.get("bounds").and_then(|b| parse_bounds(b)) else {
            continue;
        };
        let class = attrs.get("class").cloned().unwrap_or_default();
        let editable =
            attrs.get("editable").is_some_and(|v| v == "true") || class.ends_with("EditText");
        nodes.push(UiNode {
            text: attrs.get("text").cloned().unwrap_or_default(),
            resource_id: attrs.get("resource-id").cloned().unwrap_or_default(),
            content_desc: attrs.get("content-desc").cloned().unwrap_or_default(),
            package: attrs.get("package").cloned().unwrap_or_default(),
            class,
            clickable: flag("clickable"),
            long_clickable: flag("long-clickable"),
            checkable: flag("checkable"),
            checked: flag("checked"),
            selected: flag("selected"),
            focused: flag("focused"),
            enabled: attrs.get("enabled").map(|v| v == "true").unwrap_or(true),
            scrollable: flag("scrollable"),
            editable,
            bounds,
        });
    }
    nodes
}

/// Coarse accessibility role from an Android widget class name.
pub fn role_for_class(class: &str) -> &'static str {
    let short = class.rsplit('.').next().unwrap_or(class);
    let short = short.rsplit('$').next().unwrap_or(short);
    match short {
        "Button" | "ImageButton" | "MaterialButton" | "AppCompatButton" => "button",
        "EditText" | "TextInputEditText" | "AutoCompleteTextView" | "MultiAutoCompleteTextView" => {
            "textfield"
        }
        "CheckBox" => "checkbox",
        "Switch" | "SwitchCompat" | "SwitchMaterial" | "ToggleButton" => "switch",
        "RadioButton" => "radio",
        "SeekBar" | "Slider" => "slider",
        "ImageView" => "image",
        "TextView" | "AppCompatTextView" => "text",
        "RecyclerView" | "ListView" | "GridView" => "list",
        "ScrollView" | "NestedScrollView" | "HorizontalScrollView" => "scroll",
        "TabWidget" | "TabLayout" => "tabs",
        "WebView" => "web",
        _ => "node",
    }
}

/// Maps an element to a stable `@eN` reference across snapshots.
#[derive(Clone, Debug, Default)]
pub struct RefTable {
    refs: HashMap<String, u32>,
    next: u32,
}

impl RefTable {
    pub fn resolve(&mut self, key: &str) -> u32 {
        if let Some(id) = self.refs.get(key) {
            return *id;
        }
        self.next += 1;
        self.refs.insert(key.to_string(), self.next);
        self.next
    }

    /// Drop refs for elements that are no longer in the current snapshot.
    fn prune(&mut self, live: &std::collections::HashSet<String>) {
        self.refs.retain(|key, _| live.contains(key));
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SnapNode {
    pub ref_id: u32,
    pub role: String,
    pub label: String,
    pub text: String,
    pub content_desc: String,
    pub resource_id: String,
    pub class: String,
    pub clickable: bool,
    pub editable: bool,
    pub bounds: (i32, i32, i32, i32),
    pub center: (i32, i32),
    /// The line without the `@eN` prefix, used for snapshot diffs.
    pub bare: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub avd: String,
    pub width: u32,
    pub height: u32,
    pub foreground: Option<String>,
    pub nodes: Vec<SnapNode>,
    /// Full screen as text, header included.
    pub text: String,
}

pub fn quote_label(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Render a parsed hierarchy as a compact screen of text with `@eN` references.
pub fn render_snapshot(
    nodes: &[UiNode],
    avd: &str,
    width: u32,
    height: u32,
    foreground: Option<&str>,
    refs: &mut RefTable,
) -> Snapshot {
    let mut out_nodes = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let header = match foreground {
        Some(fg) => format!("device {avd} · {width}x{height} · {fg}"),
        None => format!("device {avd} · {width}x{height}"),
    };
    lines.push(header);
    // Key each element by what it *is* on this screen. Editable fields key on their resource-id
    // so typing keeps their ref; everything else includes the visible text/description so a
    // recycled row or a new screen never inherits an old element's ref.
    let mut occurrences: HashMap<String, u32> = HashMap::new();
    let mut keyed: Vec<(String, &UiNode)> = Vec::new();
    for node in nodes.iter().filter(|n| n.interesting()) {
        let role = role_for_class(&node.class);
        let editable = node.editable || role == "textfield";
        let base = if editable && !node.resource_id.is_empty() {
            format!("edit:{}|{}", node.resource_id, node.class)
        } else {
            format!(
                "{}|{}|{}|{}",
                node.class, node.resource_id, node.text, node.content_desc
            )
        };
        let seen = occurrences.entry(base.clone()).or_insert(0);
        let key = format!("{base}#{seen}");
        *seen += 1;
        keyed.push((key, node));
    }
    let live: std::collections::HashSet<String> =
        keyed.iter().map(|(key, _)| key.clone()).collect();
    refs.prune(&live);
    for (key, node) in keyed {
        let role = role_for_class(&node.class);
        let ref_id = refs.resolve(&key);

        let mut details = String::new();
        if !node.text.is_empty() {
            details.push_str(&format!("\"{}\"", quote_label(&node.text)));
        }
        if !node.content_desc.is_empty() && node.content_desc != node.text {
            if !details.is_empty() {
                details.push(' ');
            }
            details.push_str(&format!("desc=\"{}\"", quote_label(&node.content_desc)));
        }
        if !node.resource_id.is_empty() {
            if !details.is_empty() {
                details.push(' ');
            }
            details.push_str(&format!("id={}", node.resource_id));
        }
        let mut flags = String::new();
        if node.checkable {
            flags.push_str(if node.checked {
                " [checked]"
            } else {
                " [unchecked]"
            });
        }
        if node.selected {
            flags.push_str(" [selected]");
        }
        if node.focused {
            flags.push_str(" [focused]");
        }
        if !node.enabled {
            flags.push_str(" [disabled]");
        }
        if node.scrollable && role != "list" && role != "scroll" {
            flags.push_str(" [scrollable]");
        }
        let center = node.center();
        let bare = format!("{role} {details}{flags} ({},{})", center.0, center.1);
        lines.push(format!("@e{ref_id} {bare}"));
        out_nodes.push(SnapNode {
            ref_id,
            role: role.to_string(),
            label: node.label(),
            text: node.text.clone(),
            content_desc: node.content_desc.clone(),
            resource_id: node.resource_id.clone(),
            class: node.class.clone(),
            clickable: node.clickable || node.editable || node.long_clickable || node.checkable,
            editable: node.editable,
            bounds: node.bounds,
            center,
            bare,
        });
    }
    if out_nodes.is_empty() {
        lines.push("(no accessible elements on screen; try screenshot)".to_string());
    }
    Snapshot {
        avd: avd.to_string(),
        width,
        height,
        foreground: foreground.map(str::to_string),
        nodes: out_nodes,
        text: lines.join("\n"),
    }
}

/// Dump and render the current UI for `serial` belonging to `avd`.
///
/// `uiautomator dump` occasionally returns an empty result right after boot or while the
/// window is animating, so a failed or empty dump is retried twice.
pub fn take_snapshot(
    sdk: &Sdk,
    serial: &str,
    avd: &str,
    refs: &mut RefTable,
) -> Result<Snapshot, String> {
    const DUMP_PATH: &str = "/sdcard/avd_manager_ui.xml";
    let mut last_error = String::from("empty UI hierarchy");
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(600));
        }
        let dumped = match adb_shell_line(sdk, serial, &format!("uiautomator dump {DUMP_PATH}")) {
            Ok(text) => text,
            Err(error) => {
                last_error = error;
                continue;
            }
        };
        if !dumped.contains("dumped to") && !dumped.contains("/sdcard/avd_manager_ui.xml") {
            last_error = if dumped.trim().is_empty() {
                "uiautomator dump returned nothing".to_string()
            } else {
                format!("uiautomator dump failed: {}", dumped.trim())
            };
            continue;
        }
        let xml = match adb_exec_out(sdk, serial, &["cat", DUMP_PATH]) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => {
                last_error = error;
                continue;
            }
        };
        let nodes = parse_ui_xml(&xml);
        if nodes.is_empty() {
            last_error =
                "uiautomator dump contained no nodes (is the screen on and unlocked?)".to_string();
            continue;
        }
        let (width, height) = screen_size(sdk, serial).unwrap_or((0, 0));
        let foreground = foreground_component(sdk, serial);
        return Ok(render_snapshot(
            &nodes,
            avd,
            width,
            height,
            foreground.as_deref(),
            refs,
        ));
    }
    Err(format!(
        "could not read the screen of {avd} ({serial}): {last_error}"
    ))
}

/// What a target string names: a stable ref, a resource id, or text/description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Ref(u32),
    Id(String),
    Text(String),
}

pub fn parse_target(target: &str) -> Target {
    let t = target.trim();
    if let Some(num) = t.strip_prefix("@e").or_else(|| t.strip_prefix('@'))
        && let Ok(n) = num.parse::<u32>()
    {
        return Target::Ref(n);
    }
    if let Some(id) = t.strip_prefix("id:") {
        return Target::Id(id.trim().to_string());
    }
    Target::Text(t.to_string())
}

/// Find the node a target refers to. Text matches exact, then prefix, then substring,
/// preferring actionable nodes.
pub fn match_target(nodes: &[SnapNode], target: &str) -> Result<usize, String> {
    match parse_target(target) {
        Target::Ref(n) => nodes
            .iter()
            .position(|node| node.ref_id == n)
            .ok_or_else(|| format!("@e{n} is not on screen; take a new snapshot")),
        Target::Id(id) => {
            let matches: Vec<usize> = nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    !n.resource_id.is_empty()
                        && (n.resource_id == id
                            || n.resource_id.ends_with(&format!("/{id}"))
                            || n.resource_id.rsplit('/').next() == Some(id.as_str()))
                })
                .map(|(i, _)| i)
                .collect();
            choose(&matches, nodes, &format!("id:{id}"))
        }
        Target::Text(text) => {
            let wanted = text.to_lowercase();
            let fields = |n: &SnapNode| {
                [
                    n.text.to_lowercase(),
                    n.content_desc.to_lowercase(),
                    n.label.to_lowercase(),
                ]
            };
            let collect = |pred: &dyn Fn(&SnapNode) -> bool| -> Vec<usize> {
                nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| pred(n))
                    .map(|(i, _)| i)
                    .collect()
            };
            let exact = collect(&|n| {
                let f = fields(n);
                f.iter().any(|v| !v.is_empty() && v == &wanted)
            });
            if !exact.is_empty() {
                return choose(&exact, nodes, target);
            }
            let prefix = collect(&|n| {
                let f = fields(n);
                f.iter().any(|v| !v.is_empty() && v.starts_with(&wanted))
            });
            if !prefix.is_empty() {
                return choose(&prefix, nodes, target);
            }
            let contains = collect(&|n| {
                let f = fields(n);
                f.iter().any(|v| !v.is_empty() && v.contains(&wanted))
            });
            if !contains.is_empty() {
                return choose(&contains, nodes, target);
            }
            let visible: Vec<String> = nodes
                .iter()
                .filter(|n| !n.label.is_empty())
                .take(8)
                .map(|n| format!("\"{}\"", n.label))
                .collect();
            let hint = if visible.is_empty() {
                String::new()
            } else {
                format!(" Visible: {}", visible.join(", "))
            };
            Err(format!("no element matches \"{target}\".{hint}"))
        }
    }
}

fn choose(candidates: &[usize], nodes: &[SnapNode], name: &str) -> Result<usize, String> {
    if candidates.is_empty() {
        return Err(format!("no element matches {name}"));
    }
    let actionable = candidates.iter().copied().find(|&i| nodes[i].clickable);
    Ok(actionable.unwrap_or(candidates[0]))
}

/// Human diff between two snapshots, ignoring refs.
pub fn diff_snapshots(before: &Snapshot, after: &Snapshot) -> String {
    let after_nodes: Vec<&SnapNode> = after.nodes.iter().collect();
    let old_bare: Vec<&str> = before.nodes.iter().map(|n| n.bare.as_str()).collect();
    let new_bare: Vec<&str> = after.nodes.iter().map(|n| n.bare.as_str()).collect();
    let mut lines: Vec<String> = Vec::new();
    for old in &old_bare {
        if !new_bare.contains(old) {
            lines.push(format!("- {old}"));
        }
    }
    for (i, new) in new_bare.iter().enumerate() {
        if !old_bare.contains(new) {
            lines.push(format!("+ @e{} {}", after_nodes[i].ref_id, new));
        }
    }
    let header = match &after.foreground {
        Some(fg) => format!(
            "device {} · {}x{} · {fg}",
            after.avd, after.width, after.height
        ),
        None => format!("device {} · {}x{}", after.avd, after.width, after.height),
    };
    if lines.is_empty() {
        format!("{header}\nThe screen did not change.")
    } else {
        format!("{header}\n{}", lines.join("\n"))
    }
}

// ---------------------------------------------------------------- more input gestures

pub fn input_double_tap(sdk: &Sdk, serial: &str, x: i32, y: i32) -> Result<(), String> {
    input_tap(sdk, serial, x, y)?;
    std::thread::sleep(Duration::from_millis(90));
    input_tap(sdk, serial, x, y)
}

/// Press at the start point, hold, drag through interpolated `motionevent` moves and release.
/// Falls back to a long swipe on images without `input motionevent`.
#[allow(clippy::too_many_arguments)]
pub fn input_drag(
    sdk: &Sdk,
    serial: &str,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    hold_ms: u64,
    duration_ms: u64,
) -> Result<(), String> {
    if adb_shell_line(sdk, serial, &format!("input motionevent DOWN {x1} {y1}")).is_err() {
        return input_swipe(sdk, serial, x1, y1, x2, y2, duration_ms.max(500));
    }
    std::thread::sleep(Duration::from_millis(hold_ms.clamp(80, 3000)));
    let steps = 12u64;
    let duration_ms = duration_ms.clamp(120, 5000);
    let mut moved = Ok(());
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let x = (x1 as f32 + (x2 - x1) as f32 * t).round() as i32;
        let y = (y1 as f32 + (y2 - y1) as f32 * t).round() as i32;
        if let Err(error) = adb_shell(
            sdk,
            serial,
            &[
                "input",
                "motionevent",
                "MOVE",
                &x.to_string(),
                &y.to_string(),
            ],
        ) {
            moved = Err(error);
            break;
        }
        std::thread::sleep(Duration::from_millis((duration_ms / steps).max(8)));
    }
    let released = adb_shell(
        sdk,
        serial,
        &[
            "input",
            "motionevent",
            "UP",
            &x2.to_string(),
            &y2.to_string(),
        ],
    )
    .map(|_| ());
    moved?;
    released
}

// ---------------------------------------------------------------- device info and settings

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SystemInfo {
    pub model: String,
    pub manufacturer: String,
    pub android_version: String,
    pub sdk_int: u32,
    pub abi: String,
    pub fingerprint: String,
    pub width: u32,
    pub height: u32,
    pub density_dpi: u32,
    pub rotation: u32,
    pub battery_level: Option<u32>,
    pub battery_status: Option<u32>,
}

fn parse_prefixed_u32(output: &str, prefix: &str) -> Option<u32> {
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix(prefix) {
            let digits: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(value) = digits.parse() {
                return Some(value);
            }
        }
    }
    None
}

/// Parse `wm density` (an `Override density` wins over `Physical density`).
pub fn parse_wm_density(output: &str) -> Option<u32> {
    parse_prefixed_u32(output, "Override density:")
        .or_else(|| parse_prefixed_u32(output, "Physical density:"))
}

/// Parse `SurfaceOrientation: N` from `dumpsys input`.
pub fn parse_surface_orientation(dump: &str) -> Option<u32> {
    for line in dump.lines() {
        if let Some(pos) = line.find("SurfaceOrientation:") {
            let rest = line[pos + "SurfaceOrientation:".len()..].trim();
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(value) = digits.parse() {
                return Some(value);
            }
        }
    }
    None
}

/// Parse `level:` and `status:` from `dumpsys battery`.
pub fn parse_battery(dump: &str) -> (Option<u32>, Option<u32>) {
    (
        parse_prefixed_u32(dump, "level:"),
        parse_prefixed_u32(dump, "status:"),
    )
}

pub fn system_info(sdk: &Sdk, serial: &str) -> Result<SystemInfo, String> {
    let props = adb_shell_line(
        sdk,
        serial,
        "getprop ro.product.model; getprop ro.product.manufacturer; getprop ro.build.version.release; \
         getprop ro.build.version.sdk; getprop ro.product.cpu.abi; getprop ro.build.fingerprint",
    )?;
    let lines: Vec<&str> = props.lines().map(str::trim).collect();
    let get = |index: usize| lines.get(index).copied().unwrap_or("").to_string();
    let display_dump =
        adb_shell(sdk, serial, &["dumpsys", "window", "displays"]).unwrap_or_default();
    let (width, height) = parse_current_display_size(&display_dump)
        .or_else(|| screen_size(sdk, serial).ok())
        .unwrap_or((0, 0));
    let density_dpi = adb_shell(sdk, serial, &["wm", "density"])
        .ok()
        .and_then(|out| parse_wm_density(&out))
        .unwrap_or(0);
    let rotation = parse_rotation_index(&display_dump)
        .or_else(|| {
            adb_shell_line(sdk, serial, "dumpsys input | grep -m1 SurfaceOrientation")
                .ok()
                .and_then(|out| parse_surface_orientation(&out))
        })
        .unwrap_or(0);
    let (battery_level, battery_status) = adb_shell(sdk, serial, &["dumpsys", "battery"])
        .map(|out| parse_battery(&out))
        .unwrap_or((None, None));
    Ok(SystemInfo {
        model: get(0),
        manufacturer: get(1),
        android_version: get(2),
        sdk_int: get(3).parse().unwrap_or(0),
        abi: get(4),
        fingerprint: get(5),
        width,
        height,
        density_dpi,
        rotation,
        battery_level,
        battery_status,
    })
}

/// Freeze auto-rotation and set the display rotation (0, 1, 2 or 3).
pub fn set_rotation(sdk: &Sdk, serial: &str, rotation: u32) -> Result<(), String> {
    if rotation > 3 {
        return Err("rotation must be 0 (portrait), 1, 2 or 3".into());
    }
    adb_shell_line(
        sdk,
        serial,
        &format!(
            "settings put system accelerometer_rotation 0; settings put system user_rotation {rotation}"
        ),
    )?;
    // Give the window manager a moment to finish the rotation animation.
    std::thread::sleep(Duration::from_millis(450));
    Ok(())
}

pub fn set_night_mode(sdk: &Sdk, serial: &str, mode: &str) -> Result<(), String> {
    if !matches!(mode, "yes" | "no" | "auto") {
        return Err("night mode must be \"yes\", \"no\" or \"auto\"".into());
    }
    adb_shell(sdk, serial, &["cmd", "uimode", "night", mode]).map(|_| ())
}

pub fn set_font_scale(sdk: &Sdk, serial: &str, scale: f32) -> Result<(), String> {
    if !(0.5..=3.0).contains(&scale) {
        return Err("font scale must be between 0.5 and 3.0".into());
    }
    adb_shell(
        sdk,
        serial,
        &[
            "settings",
            "put",
            "system",
            "font_scale",
            &format!("{scale}"),
        ],
    )
    .map(|_| ())
}

pub fn set_animations(sdk: &Sdk, serial: &str, enabled: bool) -> Result<(), String> {
    let value = if enabled { "1.0" } else { "0.0" };
    adb_shell_line(
        sdk,
        serial,
        &format!(
            "settings put global window_animation_scale {value}; \
             settings put global transition_animation_scale {value}; \
             settings put global animator_duration_scale {value}"
        ),
    )
    .map(|_| ())
}

/// Wake the screen, optionally dismissing the keyguard and swiping it away.
pub fn wake_device(sdk: &Sdk, serial: &str, unlock: bool) -> Result<(), String> {
    input_key(sdk, serial, "wakeup")?;
    if unlock {
        let _ = adb_shell(sdk, serial, &["wm", "dismiss-keyguard"]);
        std::thread::sleep(Duration::from_millis(250));
        if let Ok((width, height)) = screen_size(sdk, serial)
            && width > 0
            && height > 0
        {
            let cx = (width / 2) as i32;
            let _ = input_swipe(
                sdk,
                serial,
                cx,
                (height * 85 / 100) as i32,
                cx,
                (height * 22 / 100) as i32,
                250,
            );
        }
        std::thread::sleep(Duration::from_millis(350));
    }
    Ok(())
}

pub fn sleep_device(sdk: &Sdk, serial: &str) -> Result<(), String> {
    input_key(sdk, serial, "sleep")
}

/// Set the emulator's GPS fix (uses the emulator console).
pub fn set_location(sdk: &Sdk, serial: &str, lat: f64, lon: f64) -> Result<String, String> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return Err("latitude must be -90..90 and longitude -180..180".into());
    }
    emu_command(
        sdk,
        serial,
        &[
            "geo".to_string(),
            "fix".to_string(),
            format!("{lon:.6}"),
            format!("{lat:.6}"),
        ],
    )
}

/// Run an emulator console command through `adb emu <args...>`.
pub fn emu_command(sdk: &Sdk, serial: &str, args: &[String]) -> Result<String, String> {
    if args.is_empty() {
        return Err("emulator console command is empty".into());
    }
    if args.iter().any(|a| a.contains('\n') || a.contains('\r')) {
        return Err("emulator console command may not contain newlines".into());
    }
    let mut full: Vec<String> = vec!["-s".into(), serial.into(), "emu".into()];
    full.extend(args.iter().cloned());
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    let output = sdk.run(sdk.adb()?, &refs)?;
    if output.trim_start().to_ascii_lowercase().starts_with("ko") {
        return Err(output);
    }
    Ok(output)
}

// ---------------------------------------------------------------- apps in detail

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AppStateInfo {
    pub package: String,
    pub pid: Option<String>,
    pub running: bool,
    pub foreground: bool,
    pub version_name: String,
    pub version_code: String,
}

/// Parse `versionName=` and `versionCode=` from `dumpsys package <pkg>`.
pub fn parse_package_info(dump: &str) -> Option<(String, String)> {
    let mut version_name = None;
    let mut version_code = None;
    for line in dump.lines() {
        let line = line.trim();
        if version_name.is_none()
            && let Some(pos) = line.find("versionName=")
        {
            let rest = &line[pos + "versionName=".len()..];
            let value = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"');
            if !value.is_empty() {
                version_name = Some(value.to_string());
            }
        }
        if version_code.is_none()
            && let Some(pos) = line.find("versionCode=")
        {
            let rest = &line[pos + "versionCode=".len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                version_code = Some(digits);
            }
        }
    }
    Some((version_name?, version_code.unwrap_or_default()))
}

pub fn app_state(sdk: &Sdk, serial: &str, package: &str) -> Result<AppStateInfo, String> {
    let dump = adb_shell(sdk, serial, &["dumpsys", "package", package])?;
    let (version_name, version_code) = parse_package_info(&dump)
        .ok_or_else(|| format!("package \"{package}\" is not installed on {serial}"))?;
    let pid = pids_of(sdk, serial, package);
    let foreground =
        foreground_component(sdk, serial).is_some_and(|c| c.starts_with(&format!("{package}/")));
    Ok(AppStateInfo {
        package: package.to_string(),
        running: pid.is_some(),
        pid,
        foreground,
        version_name,
        version_code,
    })
}

pub fn clear_app_data(sdk: &Sdk, serial: &str, package: &str) -> Result<String, String> {
    let output = adb_shell(sdk, serial, &["pm", "clear", package])?;
    if output.contains("Success") {
        Ok(format!("Cleared data for {package}"))
    } else {
        Err(format!("pm clear did not succeed: {output}"))
    }
}

pub fn open_url(
    sdk: &Sdk,
    serial: &str,
    url: &str,
    package: Option<&str>,
) -> Result<String, String> {
    let url = url.trim();
    if url.is_empty() || url.contains('\n') || url.contains('\r') {
        return Err("url is empty or contains a newline".into());
    }
    let escaped = url.replace('\'', "'\\''");
    let mut command = format!("am start -a android.intent.action.VIEW -d '{escaped}'");
    if let Some(package) = package.map(str::trim).filter(|p| !p.is_empty()) {
        if !package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
        {
            return Err(format!("invalid package name \"{package}\""));
        }
        command.push_str(&format!(" -p {package}"));
    }
    let output = adb_shell_line(sdk, serial, &command)?;
    if output.contains("Error:") || output.contains("Exception") {
        return Err(output);
    }
    Ok(output)
}

pub fn set_app_permission(
    sdk: &Sdk,
    serial: &str,
    package: &str,
    permission: &str,
    grant: bool,
) -> Result<(), String> {
    let valid = |v: &str| {
        !v.is_empty()
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
    };
    if !valid(package) || !valid(permission) {
        return Err("package and permission must be Android identifiers".into());
    }
    let output = adb_shell(
        sdk,
        serial,
        &[
            "pm",
            if grant { "grant" } else { "revoke" },
            package,
            permission,
        ],
    )?;
    if output.contains("Error") || output.contains("Exception") || output.contains("Failure") {
        return Err(output);
    }
    Ok(())
}

/// Record the screen with `adb shell screenrecord` (blocking for `seconds`), pull the MP4 to
/// `local_path` and remove the temporary file on the device.
pub fn record_screen(
    sdk: &Sdk,
    serial: &str,
    seconds: u32,
    local_path: &Path,
) -> Result<PathBuf, String> {
    let seconds = seconds.clamp(1, 180);
    let remote = "/sdcard/avd_manager_record.mp4";
    let _ = adb_shell(sdk, serial, &["rm", "-f", remote]);
    if let Some(parent) = local_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let limit = seconds.to_string();
    let recorded = sdk.run(
        sdk.adb()?,
        &[
            "-s",
            serial,
            "shell",
            "screenrecord",
            "--time-limit",
            &limit,
            "--bit-rate",
            "4000000",
            remote,
        ],
    );
    let record_error = recorded.err();
    let local_text = local_path.to_string_lossy().into_owned();
    let pulled = sdk.run(sdk.adb()?, &["-s", serial, "pull", remote, &local_text]);
    let _ = adb_shell(sdk, serial, &["rm", "-f", remote]);
    pulled?;
    if let Some(error) = record_error
        && !local_path.is_file()
    {
        return Err(error);
    }
    if !local_path.is_file() {
        return Err(format!(
            "screenrecord did not produce {}",
            local_path.display()
        ));
    }
    let absolute = std::fs::canonicalize(local_path).unwrap_or_else(|_| local_path.to_path_buf());
    Ok(absolute)
}

/// Capture a full bug report with `adb bugreport <file>` (blocks until the device finishes;
/// can take a while). Returns the absolute path of the zip.
pub fn bug_report(
    sdk: &Sdk,
    serial: &str,
    local_path: &Path,
) -> Result<std::path::PathBuf, String> {
    if let Some(parent) = local_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let _ = std::fs::remove_file(local_path);
    let path_text = local_path.to_string_lossy().into_owned();
    sdk.run(sdk.adb()?, &["-s", serial, "bugreport", &path_text])?;
    if !local_path.is_file() {
        return Err(format!(
            "bugreport did not produce {}",
            local_path.display()
        ));
    }
    Ok(std::fs::canonicalize(local_path).unwrap_or_else(|_| local_path.to_path_buf()))
}

/// Pull the crash / ANR blocks out of a logcat dump.
pub fn extract_crashes(logcat_text: &str) -> Vec<String> {
    let lines: Vec<&str> = logcat_text.lines().collect();
    let markers = [
        "FATAL EXCEPTION",
        "ANR in ",
        "Fatal signal",
        "has died",
        "Force finishing activity",
    ];
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if markers.iter().any(|marker| lines[index].contains(marker)) {
            let mut end = (index + 35).min(lines.len());
            for (offset, line) in lines.iter().enumerate().take(end).skip(index + 1) {
                if markers.iter().any(|marker| line.contains(marker)) {
                    end = offset;
                    break;
                }
            }
            blocks.push(lines[index..end].join("\n"));
            index = end;
        } else {
            index += 1;
        }
    }
    blocks
}

// ---------------------------------------------------------------- low-latency input session

/// Shell command line that presses `key` (a single key name/number or a `ctrl+a` chord).
pub fn input_key_command(key: &str) -> String {
    if let Some(codes) = key_chord(key) {
        format!("input keycombination {}", codes.join(" "))
    } else {
        format!("input keyevent {}", keycode_for(key))
    }
}

/// Shell command lines that type `text` (newlines become Enter key presses).
pub fn input_text_commands(text: &str) -> Vec<String> {
    let parts: Vec<&str> = text.split('\n').collect();
    let mut commands = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            commands.push("input keyevent 66".to_string());
        }
        if !part.is_empty() {
            commands.push(format!("input text {}", escape_input_text(part)));
        }
    }
    commands
}

/// A persistent `adb shell` for sending input events. Keeping one adb shell open per device
/// avoids paying adb process startup for every tap/key and makes queued input fast.
pub struct InputSession {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    sdk: Sdk,
    serial: String,
}

impl InputSession {
    pub fn start(sdk: &Sdk, serial: &str) -> Result<InputSession, String> {
        let mut cmd = sdk.command(sdk.adb()?, &["-s", serial, "shell"]);
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not start adb shell: {e}"))?;
        let stdin = child.stdin.take().ok_or("adb shell did not expose stdin")?;
        Ok(InputSession {
            child,
            stdin: Some(stdin),
            sdk: sdk.clone(),
            serial: serial.to_string(),
        })
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn restart(&mut self) -> Result<(), String> {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        *self = InputSession::start(&self.sdk, &self.serial)?;
        Ok(())
    }

    /// Send one shell command line to the open device shell.
    pub fn run(&mut self, command: &str) -> Result<(), String> {
        if command.contains('\n') || command.contains('\r') {
            return Err("input command contains a newline".into());
        }
        if !self.is_alive() {
            self.restart()?;
        }
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("input session is closed".into());
        };
        use std::io::Write;
        writeln!(stdin, "{command}")
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("input session write failed: {e}"))
    }
}

impl Drop for InputSession {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------- raw screenshots (GUI preview)

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    /// Opaque straight RGBA8, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// Parse the output of `adb exec-out screencap` (raw pixels).
///
/// Layout: little-endian u32 width, height, pixel format, optionally u32 dataspace (a 16-byte
/// header on newer Android, 12 on older), then pixels. Supports RGBA_8888 (1), RGBX_8888 (2),
/// RGB_888 (3) and BGRA_8888 (5).
pub fn parse_raw_screencap(bytes: &[u8]) -> Result<RawFrame, String> {
    if bytes.len() < 12 {
        return Err("raw screenshot is shorter than its header".into());
    }
    let width = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let height = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let format = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(format!(
            "raw screenshot has unreasonable size {width}x{height}"
        ));
    }
    let pixels = width as usize * height as usize;
    let (header, bpp) = if bytes.len() == 12 + pixels * 4 {
        (12usize, 4usize)
    } else if bytes.len() == 16 + pixels * 4 {
        (16usize, 4usize)
    } else if bytes.len() == 12 + pixels * 3 {
        (12usize, 3usize)
    } else if bytes.len() == 16 + pixels * 3 {
        (16usize, 3usize)
    } else {
        return Err(format!(
            "unexpected raw screenshot length {} for {width}x{height} (format {format})",
            bytes.len()
        ));
    };
    let data = &bytes[header..];
    let mut rgba = vec![0u8; pixels * 4];
    match (format, bpp) {
        (1, 4) => {
            for (i, px) in data.as_chunks::<4>().0.iter().enumerate() {
                rgba[i * 4..i * 4 + 3].copy_from_slice(&px[..3]);
                rgba[i * 4 + 3] = 255;
            }
        }
        (2, 4) => {
            for (i, px) in data.as_chunks::<4>().0.iter().enumerate() {
                rgba[i * 4..i * 4 + 3].copy_from_slice(&px[..3]);
                rgba[i * 4 + 3] = 255;
            }
        }
        (5, 4) => {
            for (i, px) in data.as_chunks::<4>().0.iter().enumerate() {
                rgba[i * 4] = px[2];
                rgba[i * 4 + 1] = px[1];
                rgba[i * 4 + 2] = px[0];
                rgba[i * 4 + 3] = 255;
            }
        }
        (3, 3) => {
            for (i, px) in data.as_chunks::<3>().0.iter().enumerate() {
                rgba[i * 4..i * 4 + 3].copy_from_slice(px);
                rgba[i * 4 + 3] = 255;
            }
        }
        (format, _) => return Err(format!("unsupported raw screenshot pixel format {format}")),
    }
    Ok(RawFrame {
        width,
        height,
        rgba,
    })
}

/// Grab a raw screenshot (opaque RGBA8) from the device.
pub fn screenshot_raw(sdk: &Sdk, serial: &str) -> Result<RawFrame, String> {
    let bytes = adb_exec_out(sdk, serial, &["screencap"])?;
    parse_raw_screencap(&bytes)
}

/// Area-average downscale to `target_w` pixels wide, preserving the aspect ratio.
pub fn downscale_rgba(frame: &RawFrame, target_w: u32) -> RawFrame {
    let (w, h) = (frame.width, frame.height);
    if w == 0 || h == 0 || frame.rgba.len() < w as usize * h as usize * 4 {
        return frame.clone();
    }
    let target_w = target_w.max(1).min(w);
    if target_w == w {
        return frame.clone();
    }
    let target_h = ((h as u64 * target_w as u64 + w as u64 / 2) / w as u64).max(1) as u32;
    let mut out = vec![0u8; target_w as usize * target_h as usize * 4];
    for ty in 0..target_h {
        let y0 = (ty as u64 * h as u64 / target_h as u64) as usize;
        let y1 = (((ty as u64 + 1) * h as u64)
            .div_ceil(target_h as u64)
            .max(y0 as u64 + 1) as usize)
            .min(h as usize);
        for tx in 0..target_w {
            let x0 = (tx as u64 * w as u64 / target_w as u64) as usize;
            let x1 = (((tx as u64 + 1) * w as u64)
                .div_ceil(target_w as u64)
                .max(x0 as u64 + 1) as usize)
                .min(w as usize);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in y0..y1 {
                let row = y * w as usize;
                for x in x0..x1 {
                    let i = (row + x) * 4;
                    r += frame.rgba[i] as u32;
                    g += frame.rgba[i + 1] as u32;
                    b += frame.rgba[i + 2] as u32;
                    n += 1;
                }
            }
            let n = n.max(1);
            let o = (ty as usize * target_w as usize + tx as usize) * 4;
            out[o] = (r / n) as u8;
            out[o + 1] = (g / n) as u8;
            out[o + 2] = (b / n) as u8;
            out[o + 3] = 255;
        }
    }
    RawFrame {
        width: target_w,
        height: target_h,
        rgba: out,
    }
}

// ---------------------------------------------------------------- uiautomator file cleanup

pub fn dump_xml_path() -> &'static str {
    "/sdcard/avd_manager_ui.xml"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_devices() {
        let out = "List of devices attached\nemulator-5554\tdevice\nemulator-5556\toffline\nR58M123\tunauthorized\n\n* daemon started successfully\n";
        let devices = parse_adb_devices(out);
        assert_eq!(devices.len(), 3);
        assert_eq!(
            devices[0],
            AdbDevice {
                serial: "emulator-5554".into(),
                state: "device".into()
            }
        );
        assert_eq!(devices[1].state, "offline");
        assert_eq!(devices[2].serial, "R58M123");
    }

    #[test]
    fn parses_adb_avd_name() {
        assert_eq!(
            parse_avd_name("Pixel_10\nOK\n").as_deref(),
            Some("Pixel_10")
        );
        assert_eq!(
            parse_avd_name("error: could not connect to TCP port 5554: Connection refused\n"),
            None
        );
        assert_eq!(parse_avd_name("KO: something\n"), None);
        assert_eq!(parse_avd_name(""), None);
    }

    #[test]
    fn parses_wm_size_preferring_override() {
        assert_eq!(
            parse_wm_size("Physical size: 1080x2400\n"),
            Some((1080, 2400))
        );
        assert_eq!(
            parse_wm_size("Physical size: 1080x2400\nOverride size: 720x1600\n"),
            Some((720, 1600))
        );
        assert_eq!(parse_wm_size("garbage"), None);
    }

    #[test]
    fn parses_foreground_component() {
        let dump =
            "  mResumedActivity: ActivityRecord{8f1 u0 com.android.settings/.Settings t42}\n";
        assert_eq!(
            parse_foreground(dump).as_deref(),
            Some("com.android.settings/.Settings")
        );
        let dump = "  topResumedActivity=ActivityRecord{1a2 u0 com.example.app/com.example.app.MainActivity t7}\n";
        assert_eq!(
            parse_foreground(dump).as_deref(),
            Some("com.example.app/com.example.app.MainActivity")
        );
        assert_eq!(parse_foreground("  mFocusedApp=null\n"), None);
    }

    #[test]
    fn maps_keys_to_keycodes() {
        assert_eq!(keycode_for("back"), "4");
        assert_eq!(keycode_for("Home"), "3");
        assert_eq!(keycode_for("enter"), "66");
        assert_eq!(keycode_for("a"), "29");
        assert_eq!(keycode_for("z"), "54");
        assert_eq!(keycode_for("0"), "7");
        assert_eq!(keycode_for("KEYCODE_VOLUME_UP"), "KEYCODE_VOLUME_UP");
        assert_eq!(keycode_for("187"), "187");
        assert_eq!(keycode_for("f5"), "F5");
    }

    #[test]
    fn escapes_input_text_for_device_shell() {
        assert_eq!(escape_input_text("hello world"), "'hello%sworld'");
        assert_eq!(escape_input_text("it's"), "'it'\\''s'");
        assert_eq!(escape_input_text("a@b.com"), "'a@b.com'");
    }

    #[test]
    fn parses_uiautomator_xml_and_renders_snapshot() {
        let xml = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node index="0" text="" resource-id="" class="android.widget.FrameLayout" package="com.example.app" content-desc="" checkable="false" checked="false" clickable="false" enabled="true" focusable="false" focused="false" scrollable="false" long-clickable="false" password="false" selected="false" bounds="[0,0][1080,2400]"><node index="0" text="Sign in" resource-id="com.example.app:id/sign_in" class="android.widget.Button" package="com.example.app" content-desc="" checkable="false" checked="false" clickable="true" enabled="true" focused="false" scrollable="false" long-clickable="false" password="false" selected="false" bounds="[100,2000][980,2120]" /><node index="1" text="" resource-id="com.example.app:id/email" class="android.widget.EditText" package="com.example.app" content-desc="Email &amp; phone" checkable="false" checked="false" clickable="true" enabled="true" focused="true" scrollable="false" long-clickable="true" password="false" selected="false" bounds="[100,400][980,520]" /></node></hierarchy>"#;
        let nodes = parse_ui_xml(xml);
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[1].text, "Sign in");
        assert_eq!(nodes[1].bounds, (100, 2000, 980, 2120));
        assert_eq!(nodes[1].center(), (540, 2060));
        assert!(nodes[2].editable);
        assert_eq!(nodes[2].content_desc, "Email & phone");

        let mut refs = RefTable::default();
        let snap = render_snapshot(
            &nodes,
            "Demo",
            1080,
            2400,
            Some("com.example.app/.MainActivity"),
            &mut refs,
        );
        assert!(
            snap.text
                .starts_with("device Demo · 1080x2400 · com.example.app/.MainActivity\n")
        );
        assert!(
            snap.text
                .contains("@e1 button \"Sign in\" id=com.example.app:id/sign_in (540,2060)"),
            "{}",
            snap.text
        );
        assert!(snap.text.contains("@e2 textfield desc=\"Email & phone\" id=com.example.app:id/email [focused] (540,460)"), "{}", snap.text);
        assert_eq!(snap.nodes.len(), 2);
        assert_eq!(snap.nodes[0].ref_id, 1);
        assert!(snap.nodes[0].clickable);

        // Same hierarchy again: same refs.
        let snap2 = render_snapshot(&nodes, "Demo", 1080, 2400, None, &mut refs);
        assert_eq!(snap2.nodes[0].ref_id, 1);
        assert_eq!(snap2.nodes[1].ref_id, 2);

        // Matching by ref, id and text.
        assert_eq!(match_target(&snap.nodes, "@e1").unwrap(), 0);
        assert_eq!(match_target(&snap.nodes, "id:email").unwrap(), 1);
        assert_eq!(
            match_target(&snap.nodes, "id:com.example.app:id/sign_in").unwrap(),
            0
        );
        assert_eq!(match_target(&snap.nodes, "Sign in").unwrap(), 0);
        assert_eq!(match_target(&snap.nodes, "sign").unwrap(), 0);
        assert_eq!(match_target(&snap.nodes, "Email & phone").unwrap(), 1);
        assert!(match_target(&snap.nodes, "@e9").is_err());
        assert!(
            match_target(&snap.nodes, "Nope")
                .unwrap_err()
                .contains("Visible:")
        );
    }

    #[test]
    fn diff_reports_added_and_removed_nodes() {
        let xml = r#"<hierarchy><node text="One" resource-id="a:id/one" class="android.widget.TextView" clickable="true" bounds="[0,0][100,100]"/></hierarchy>"#;
        let xml2 = r#"<hierarchy><node text="Two" resource-id="a:id/two" class="android.widget.TextView" clickable="true" bounds="[0,100][100,200]"/></hierarchy>"#;
        let mut refs = RefTable::default();
        let a = render_snapshot(&parse_ui_xml(xml), "A", 100, 200, None, &mut refs);
        let b = render_snapshot(&parse_ui_xml(xml2), "A", 100, 200, None, &mut refs);
        let diff = diff_snapshots(&a, &b);
        assert!(diff.contains("- text \"One\" id=a:id/one"), "{diff}");
        assert!(diff.contains("+ @e2 text \"Two\" id=a:id/two"), "{diff}");
        let same = diff_snapshots(&a, &a);
        assert!(same.contains("The screen did not change."));
    }

    #[test]
    fn refs_stay_with_fields_while_typing_and_follow_distinct_labels() {
        let mut refs = RefTable::default();
        let xml1 = r#"<hierarchy>
          <node text="Google" resource-id="android:id/title" class="android.widget.TextView" clickable="true" bounds="[0,0][100,50]"/>
          <node text="" resource-id="app:id/search" class="android.widget.EditText" bounds="[0,60][500,120]"/>
        </hierarchy>"#;
        let a = render_snapshot(&parse_ui_xml(xml1), "A", 100, 200, None, &mut refs);
        assert_eq!(a.nodes.len(), 2);
        let (title_ref, edit_ref) = (a.nodes[0].ref_id, a.nodes[1].ref_id);

        // The label changed (a different row on a sub-screen): new element, new ref.
        // The text field's value changed: same element, same ref.
        let xml2 = r#"<hierarchy>
          <node text="Network" resource-id="android:id/title" class="android.widget.TextView" clickable="true" bounds="[0,0][100,50]"/>
          <node text="battery" resource-id="app:id/search" class="android.widget.EditText" bounds="[0,60][500,120]"/>
        </hierarchy>"#;
        let b = render_snapshot(&parse_ui_xml(xml2), "A", 100, 200, None, &mut refs);
        assert_eq!(
            b.nodes[1].ref_id, edit_ref,
            "field keeps its ref while typing"
        );
        assert_ne!(
            b.nodes[0].ref_id, title_ref,
            "changed label must not reuse the old ref"
        );

        // The same screen again keeps its refs.
        let c = render_snapshot(&parse_ui_xml(xml2), "A", 100, 200, None, &mut refs);
        assert_eq!(c.nodes[0].ref_id, b.nodes[0].ref_id);
        assert_eq!(c.nodes[1].ref_id, b.nodes[1].ref_id);

        // An element that left the screen gets a fresh ref when it returns later.
        let d = render_snapshot(&parse_ui_xml(xml1), "A", 100, 200, None, &mut refs);
        assert_ne!(d.nodes[0].ref_id, title_ref);
        assert_eq!(
            d.nodes[1].ref_id, edit_ref,
            "the editable field stayed on screen the whole time"
        );
    }

    #[test]
    fn parses_entity_and_numeric_bounds_defensively() {
        let xml = r#"<hierarchy><node text="A &lt;b&gt; &#10;line2" class="android.widget.TextView" clickable="true" bounds="[0,0][10,10]"/><node text="bad" class="x" bounds="nope"/></hierarchy>"#;
        let nodes = parse_ui_xml(xml);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].text, "A <b> \nline2");
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    fn raw_header(w: u32, h: u32, format: u32, header_len: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.extend_from_slice(&format.to_le_bytes());
        if header_len == 16 {
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn parses_raw_screencap_formats() {
        // 2x1 RGBA_8888 with a 12-byte header.
        let mut bytes = raw_header(2, 1, 1, 12);
        bytes.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
        let frame = parse_raw_screencap(&bytes).unwrap();
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(frame.rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);

        // Same pixels with a 16-byte header (newer Android adds dataspace).
        let mut bytes16 = raw_header(2, 1, 1, 16);
        bytes16.extend_from_slice(&[10, 20, 30, 255, 40, 50, 60, 255]);
        assert_eq!(parse_raw_screencap(&bytes16).unwrap().rgba, frame.rgba);

        // BGRA_8888 (format 5) swaps red and blue.
        let mut bgra = raw_header(1, 1, 5, 16);
        bgra.extend_from_slice(&[1, 2, 3, 0]);
        let frame = parse_raw_screencap(&bgra).unwrap();
        assert_eq!(frame.rgba, vec![3, 2, 1, 255]);

        // RGBX_8888 (format 2) ignores the fourth byte.
        let mut rgbx = raw_header(1, 1, 2, 12);
        rgbx.extend_from_slice(&[9, 8, 7, 0]);
        assert_eq!(parse_raw_screencap(&rgbx).unwrap().rgba, vec![9, 8, 7, 255]);

        // RGB_888 (format 3) expands to opaque RGBA.
        let mut rgb = raw_header(1, 1, 3, 12);
        rgb.extend_from_slice(&[4, 5, 6]);
        assert_eq!(parse_raw_screencap(&rgb).unwrap().rgba, vec![4, 5, 6, 255]);
    }

    #[test]
    fn rejects_bad_raw_screencaps() {
        assert!(parse_raw_screencap(&[0u8; 4]).is_err());
        let mut truncated = raw_header(10, 10, 1, 12);
        truncated.extend_from_slice(&[0u8; 16]);
        assert!(
            parse_raw_screencap(&truncated)
                .unwrap_err()
                .contains("unexpected raw screenshot length")
        );
        let mut bad_format = raw_header(1, 1, 99, 12);
        bad_format.extend_from_slice(&[0, 0, 0, 0]);
        assert!(
            parse_raw_screencap(&bad_format)
                .unwrap_err()
                .contains("unsupported")
        );
        let zero = raw_header(0, 10, 1, 12);
        assert!(parse_raw_screencap(&zero).is_err());
    }

    #[test]
    fn downscales_with_area_average() {
        // 4x2 image, red channel 0..=7; downscale to 2 wide -> 2x1, averaging pairs of rows/cols.
        let mut rgba = Vec::new();
        for i in 0..8u8 {
            rgba.extend_from_slice(&[i * 10, 100, 200, 255]);
        }
        let frame = RawFrame {
            width: 4,
            height: 2,
            rgba,
        };
        let small = downscale_rgba(&frame, 2);
        assert_eq!((small.width, small.height), (2, 1));
        // Left output pixel covers source columns 0,1 in both rows: values 0,10,40,50 -> avg 25.
        assert_eq!(small.rgba[0], 25);
        // Right output pixel covers columns 2,3: 20,30,60,70 -> avg 45.
        assert_eq!(small.rgba[4], 45);
        assert_eq!(small.rgba[3], 255);
        // A target at or above the source width is a no-op.
        assert_eq!(downscale_rgba(&frame, 10), frame);
    }

    #[test]
    fn parses_device_settings_outputs() {
        assert_eq!(parse_wm_density("Physical density: 420\n"), Some(420));
        assert_eq!(
            parse_wm_density("Physical density: 420\nOverride density: 320\n"),
            Some(320)
        );
        assert_eq!(parse_wm_density("garbage"), None);
        assert_eq!(
            parse_surface_orientation("  SurfaceOrientation: 1;\n  something else"),
            Some(1)
        );
        assert_eq!(parse_surface_orientation("no orientation here"), None);
        let battery = "Current Battery Service state:\n  level: 87\n  status: 2\n  powered: true\n";
        assert_eq!(parse_battery(battery), (Some(87), Some(2)));
    }

    #[test]
    fn parses_current_display_size_and_rotation() {
        let dump = "  Display: mDisplayId=0 rootTaskId=1\n    init=1080x2400 420dpi cur=2400x1080 app=2400x1080 rng=1080x1080-2400x2400\n    mDisplayRotation=ROTATION_90 mWindowingMode=fullscreen";
        assert_eq!(parse_current_display_size(dump), Some((2400, 1080)));
        assert_eq!(parse_rotation_index(dump), Some(1));
        assert_eq!(parse_current_display_size("no size here"), None);
        assert_eq!(parse_rotation_index("ROTATION_270"), Some(3));
        assert_eq!(parse_rotation_index("ROTATION_0"), Some(0));
    }

    #[test]
    fn parses_package_version_info() {
        let dump = "Packages:\n  Package [com.example.app] (abc):\n    versionCode=42 minSdk=24 targetSdk=35\n    versionName=1.2.3\n";
        assert_eq!(
            parse_package_info(dump),
            Some(("1.2.3".into(), "42".into()))
        );
        assert_eq!(parse_package_info("Unable to find package: foo"), None);
    }

    #[test]
    fn extracts_crash_and_anr_blocks() {
        let log = "\
10-01 10:00:00.000  1000  1000 I ActivityTaskManager: Displayed com.foo/.Main
10-01 10:00:05.000  1234  1234 E AndroidRuntime: FATAL EXCEPTION: main
10-01 10:00:05.000  1234  1234 E AndroidRuntime: Process: com.foo, PID: 1234
10-01 10:00:05.000  1234  1234 E AndroidRuntime: java.lang.NullPointerException: boom
10-01 10:00:05.000  1234  1234 E AndroidRuntime: \tat com.foo.Main.onCreate(Main.kt:12)
10-01 10:00:06.000  1000  1000 I WindowManager: next unrelated line
10-01 10:00:10.000  1000  1000 E ActivityManager: ANR in com.foo (com.foo/.Main)
10-01 10:00:10.000  1000  1000 E ActivityManager: Reason: Input dispatching timed out
";
        let blocks = extract_crashes(log);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].contains("FATAL EXCEPTION"));
        assert!(blocks[0].contains("NullPointerException"));
        assert!(blocks[1].contains("ANR in com.foo"));
        assert!(extract_crashes("nothing to see here").is_empty());
    }

    #[test]
    fn key_chords_map_modifiers_and_keys() {
        assert_eq!(key_chord("back"), None);
        assert_eq!(
            key_chord("ctrl+a"),
            Some(vec!["113".to_string(), "29".to_string()])
        );
        assert_eq!(
            key_chord("shift+tab"),
            Some(vec!["59".to_string(), "61".to_string()])
        );
        assert_eq!(
            key_chord("ctrl+shift+z"),
            Some(vec!["113".to_string(), "59".to_string(), "54".to_string()])
        );
    }
}

// ---------------------------------------------------------------- adb devices (detailed) and wireless adb

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AdbDeviceInfo {
    pub serial: String,
    pub state: String,
    /// `emulator`, `network` (host:port) or `usb`.
    pub kind: String,
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

/// Parse `adb devices -l` (the long form adds `model:... product:... device:... transport_id:...`).
pub fn parse_adb_devices_long(output: &str) -> Vec<AdbDeviceInfo> {
    let mut devices = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let Some(serial) = tokens.next() else {
            continue;
        };
        let Some(state) = tokens.next() else { continue };
        let mut model = None;
        let mut product = None;
        let mut device_name = None;
        let mut transport_id = None;
        for token in tokens {
            if let Some((key, value)) = token.split_once(':') {
                match key {
                    "model" => model = Some(value.to_string()),
                    "product" => product = Some(value.to_string()),
                    "device" => device_name = Some(value.to_string()),
                    "transport_id" => transport_id = Some(value.to_string()),
                    _ => {}
                }
            }
        }
        let kind = if serial.starts_with("emulator-") {
            "emulator"
        } else if serial.contains(':') {
            "network"
        } else {
            "usb"
        };
        devices.push(AdbDeviceInfo {
            serial: serial.to_string(),
            state: state.to_string(),
            kind: kind.to_string(),
            model,
            product,
            device: device_name,
            transport_id,
        });
    }
    devices
}

pub fn adb_devices_long(sdk: &Sdk) -> Result<Vec<AdbDeviceInfo>, String> {
    let output = sdk.run(sdk.adb()?, &["devices", "-l"])?;
    Ok(parse_adb_devices_long(&output))
}

fn valid_adb_address(address: &str) -> bool {
    let address = address.trim();
    !address.is_empty()
        && !address.starts_with('-')
        && address
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '[' | ']'))
}

fn has_adb_failure(output: &str) -> bool {
    let lower = output.to_lowercase();
    lower.contains("failed")
        || lower.contains("unable")
        || lower.contains("cannot")
        || lower.contains("error")
        || lower.contains("refused")
}

/// Pair with a phone's Wireless debugging pairing screen: `adb pair <host:port> <code>`.
pub fn adb_pair(sdk: &Sdk, address: &str, code: &str) -> Result<String, String> {
    let address = address.trim();
    let code = code.trim();
    if !valid_adb_address(address) {
        return Err(
            "pairing address must look like host:port (from the phone's Wireless debugging screen)"
                .into(),
        );
    }
    if code.is_empty()
        || !code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("pairing code must be letters and digits".into());
    }
    let output = sdk.run(sdk.adb()?, &["pair", address, code])?;
    if has_adb_failure(&output) {
        return Err(format!("adb pair failed: {output}"));
    }
    Ok(output)
}

/// Connect to a phone over Wi-Fi / TCP: `adb connect <host:port>`. Also works for reconnecting.
pub fn adb_connect(sdk: &Sdk, address: &str) -> Result<String, String> {
    let address = address.trim();
    if !valid_adb_address(address) {
        return Err("address must look like host:port".into());
    }
    let output = sdk.run(sdk.adb()?, &["connect", address])?;
    if has_adb_failure(&output) {
        return Err(format!("adb connect failed: {output}"));
    }
    Ok(output)
}

/// Disconnect one network device (`adb disconnect <address>`) or every network device.
pub fn adb_disconnect(sdk: &Sdk, address: Option<&str>) -> Result<String, String> {
    match address.map(str::trim).filter(|a| !a.is_empty()) {
        Some(address) => {
            if !valid_adb_address(address) {
                return Err("address must look like host:port".into());
            }
            sdk.run(sdk.adb()?, &["disconnect", address])
        }
        None => sdk.run(sdk.adb()?, &["disconnect"]),
    }
}

/// Restart the local adb server (`adb kill-server` then `adb start-server`).
pub fn adb_restart(sdk: &Sdk) -> Result<String, String> {
    let adb = sdk.adb()?;
    let _ = sdk.run(adb, &["kill-server"]);
    std::thread::sleep(Duration::from_millis(300));
    let output = sdk.run(adb, &["start-server"])?;
    Ok(output)
}

fn valid_phone_number(number: &str) -> bool {
    let number = number.trim();
    !number.is_empty()
        && !number.starts_with('-')
        && number.chars().all(|c| c.is_ascii_digit() || c == '+')
}

/// Emulator virtual battery: set the charge level (0-100) and/or charging state.
pub fn set_battery(
    sdk: &Sdk,
    serial: &str,
    level: Option<u32>,
    charging: Option<bool>,
) -> Result<Vec<String>, String> {
    if level.is_none() && charging.is_none() {
        return Err("pass a battery level and/or charging state".into());
    }
    let mut outputs = Vec::new();
    if let Some(level) = level {
        if level > 100 {
            return Err("battery level must be between 0 and 100".into());
        }
        outputs.push(emu_command(
            sdk,
            serial,
            &["power".into(), "capacity".into(), level.to_string()],
        )?);
    }
    if let Some(charging) = charging {
        outputs.push(emu_command(
            sdk,
            serial,
            &[
                "power".into(),
                "status".into(),
                if charging { "charging" } else { "discharging" }.into(),
            ],
        )?);
    }
    Ok(outputs)
}

/// Emulator network shaping: a named profile (`full`, `lte`, `hsdpa`, `umts`, `edge`, `gprs`, `gsm`,
/// `hscsd`, `none`) applies both speed and latency; `latency_ms` overrides the delay.
pub fn set_network(
    sdk: &Sdk,
    serial: &str,
    profile: Option<&str>,
    latency_ms: Option<u32>,
) -> Result<Vec<String>, String> {
    if profile.is_none() && latency_ms.is_none() {
        return Err("pass a network profile and/or latency_ms".into());
    }
    let mut outputs = Vec::new();
    if let Some(profile) = profile {
        let profile = profile.trim().to_ascii_lowercase();
        let allowed = [
            "full", "lte", "hsdpa", "umts", "edge", "gprs", "gsm", "hscsd", "none",
        ];
        if !allowed.contains(&profile.as_str()) {
            return Err(format!(
                "unknown network profile \"{profile}\" (use {})",
                allowed.join(", ")
            ));
        }
        let speed = if profile == "none" {
            "gsm"
        } else {
            profile.as_str()
        };
        outputs.push(emu_command(
            sdk,
            serial,
            &["network".into(), "speed".into(), speed.to_string()],
        )?);
        let delay = if profile == "full" || profile == "none" {
            "none"
        } else {
            profile.as_str()
        };
        outputs.push(emu_command(
            sdk,
            serial,
            &["network".into(), "delay".into(), delay.to_string()],
        )?);
    }
    if let Some(latency) = latency_ms {
        if latency > 60_000 {
            return Err("latency_ms must be at most 60000".into());
        }
        outputs.push(emu_command(
            sdk,
            serial,
            &["network".into(), "delay".into(), latency.to_string()],
        )?);
    }
    Ok(outputs)
}

pub fn network_status(sdk: &Sdk, serial: &str) -> Result<String, String> {
    emu_command(sdk, serial, &["network".into(), "status".into()])
}

/// Simulate an incoming phone call on the emulator (`gsm call <number>`).
pub fn gsm_call(sdk: &Sdk, serial: &str, number: &str) -> Result<String, String> {
    if !valid_phone_number(number) {
        return Err("number must contain digits and an optional leading +".into());
    }
    emu_command(
        sdk,
        serial,
        &["gsm".into(), "call".into(), number.trim().into()],
    )
}

pub fn gsm_cancel(sdk: &Sdk, serial: &str, number: &str) -> Result<String, String> {
    if !valid_phone_number(number) {
        return Err("number must contain digits and an optional leading +".into());
    }
    emu_command(
        sdk,
        serial,
        &["gsm".into(), "cancel".into(), number.trim().into()],
    )
}

/// Deliver an SMS to the emulator (`sms send <number> <message>`).
pub fn sms_send(sdk: &Sdk, serial: &str, number: &str, text: &str) -> Result<String, String> {
    if !valid_phone_number(number) {
        return Err("number must contain digits and an optional leading +".into());
    }
    if text.trim().is_empty() || text.contains('\n') || text.contains('\r') {
        return Err("message text is empty or contains a newline".into());
    }
    emu_command(
        sdk,
        serial,
        &[
            "sms".into(),
            "send".into(),
            number.trim().into(),
            text.to_string(),
        ],
    )
}

// ---------------------------------------------------------------- device files

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileEntry {
    pub name: String,
    /// `dir`, `file`, `link`, `device`, `fifo` or `socket`.
    pub kind: String,
    pub size: u64,
    pub mode: String,
}

/// Single-quote a value for the device's `sh`.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn valid_remote_path(path: &str) -> Result<&str, String> {
    let path = path.trim();
    if path.is_empty() || path.contains('\n') || path.contains('\r') {
        return Err("path is empty or contains a newline".into());
    }
    Ok(path)
}

/// Parse one toybox `ls -la` line: `mode links owner group size date time name...`.
pub fn parse_ls_line(line: &str) -> Option<FileEntry> {
    let line = line.trim_end();
    if line.is_empty() || line.starts_with("total ") {
        return None;
    }
    let mut tokens = line.split_whitespace();
    let mode = tokens.next()?;
    let kind = match mode.chars().next()? {
        'd' => "dir",
        'l' => "link",
        '-' => "file",
        'c' | 'b' => "device",
        'p' => "fifo",
        's' => "socket",
        _ => return None,
    };
    let _links = tokens.next()?;
    let _owner = tokens.next()?;
    let _group = tokens.next()?;
    let rest: Vec<&str> = tokens.collect();
    if rest.len() < 4 {
        return None;
    }
    let size: u64 = rest[0].parse().ok()?;
    // rest[1] is the date, rest[2] the time; the name starts at rest[3].
    let name = rest[3..].join(" ");
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(FileEntry {
        name,
        kind: kind.to_string(),
        size,
        mode: mode.to_string(),
    })
}

/// List a directory on the device (`ls -la`), hiding `.` and `..`.
pub fn list_files(sdk: &Sdk, serial: &str, path: &str) -> Result<Vec<FileEntry>, String> {
    let path = valid_remote_path(path)?;
    let output = adb_shell_line(sdk, serial, &format!("ls -la {}", shell_quote(path)))?;
    let entries: Vec<FileEntry> = output.lines().filter_map(parse_ls_line).collect();
    if entries.is_empty() && !output.trim().is_empty() {
        return Err(format!("ls {path}: {}", output.trim()));
    }
    Ok(entries)
}

/// Read a text file from the device (`cat`), capped at `max_bytes` (binary files are refused).
pub fn read_remote_text(
    sdk: &Sdk,
    serial: &str,
    path: &str,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let path = valid_remote_path(path)?;
    let max_bytes = max_bytes.clamp(1, 262_144);
    let command = format!("cat {}", shell_quote(path));
    let bytes = adb_exec_out(sdk, serial, &[command.as_str()])?;
    if bytes.is_empty() {
        return Ok((String::new(), false));
    }
    if bytes.iter().take(max_bytes).any(|b| *b == 0) {
        return Err(format!(
            "{path} looks like a binary file; use pull_file to copy it"
        ));
    }
    let truncated = bytes.len() > max_bytes;
    let slice = &bytes[..bytes.len().min(max_bytes)];
    Ok((String::from_utf8_lossy(slice).into_owned(), truncated))
}

/// Delete a file (or a directory tree with `recursive`).
pub fn delete_remote(
    sdk: &Sdk,
    serial: &str,
    path: &str,
    recursive: bool,
) -> Result<String, String> {
    let path = valid_remote_path(path)?;
    if path == "/" || path == "/sdcard" || path == "/storage/emulated/0" {
        return Err(format!("refusing to delete {path}"));
    }
    let flags = if recursive { "-rf" } else { "-f" };
    let output = adb_shell_line(sdk, serial, &format!("rm {flags} -- {}", shell_quote(path)))?;
    if !output.trim().is_empty() && output.to_lowercase().contains("no such") {
        return Err(format!("rm {path}: {}", output.trim()));
    }
    Ok(format!(
        "Deleted {path}{}",
        if recursive { " (recursive)" } else { "" }
    ))
}

/// Create a directory (including parents) on the device.
pub fn make_dir(sdk: &Sdk, serial: &str, path: &str) -> Result<String, String> {
    let path = valid_remote_path(path)?;
    let output = adb_shell_line(sdk, serial, &format!("mkdir -p -- {}", shell_quote(path)))?;
    if !output.trim().is_empty() && output.to_lowercase().contains("no such") {
        return Err(format!("mkdir {path}: {}", output.trim()));
    }
    Ok(format!("Created {path}"))
}

#[cfg(test)]
mod extra_tests2 {
    use super::*;

    #[test]
    fn parses_long_adb_device_listing_with_kinds() {
        let out = "List of devices attached\n\
emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:4\n\
192.168.1.42:37000     device product:husky model:Pixel_8_Pro device:husky transport_id:7\n\
R58M123ABC             unauthorized usb:1-1 transport_id:8\n\
\n";
        let devices = parse_adb_devices_long(out);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].kind, "emulator");
        assert_eq!(devices[0].model.as_deref(), Some("sdk_gphone64_x86_64"));
        assert_eq!(devices[0].state, "device");
        assert_eq!(devices[1].kind, "network");
        assert_eq!(devices[1].serial, "192.168.1.42:37000");
        assert_eq!(devices[1].model.as_deref(), Some("Pixel_8_Pro"));
        assert_eq!(devices[2].kind, "usb");
        assert_eq!(devices[2].state, "unauthorized");
        assert_eq!(devices[2].model, None);
    }

    #[test]
    fn validates_wireless_addresses_and_numbers() {
        assert!(valid_adb_address("192.168.1.42:37000"));
        assert!(valid_adb_address("phone.local:5555"));
        assert!(valid_adb_address("[fe80::1]:5555"));
        assert!(!valid_adb_address(""));
        assert!(!valid_adb_address("-s"));
        assert!(!valid_adb_address("host name:5555"));
        assert!(valid_phone_number("+61412345678"));
        assert!(valid_phone_number("5551234"));
        assert!(!valid_phone_number("555 1234"));
        assert!(!valid_phone_number("-123"));
        assert!(!valid_phone_number(""));
    }

    #[test]
    fn parses_ls_lines_and_quotes_paths() {
        let line = "-rw-rw---- 1 u0_a180 media_rw 1234 2026-12-29 07:20 my file.txt";
        let entry = parse_ls_line(line).unwrap();
        assert_eq!(entry.name, "my file.txt");
        assert_eq!(entry.kind, "file");
        assert_eq!(entry.size, 1234);
        assert_eq!(entry.mode, "-rw-rw----");
        let dir =
            parse_ls_line("drwxrwx--x 2 root sdcard_rw 4096 2026-12-29 07:20 Download").unwrap();
        assert_eq!(dir.kind, "dir");
        assert_eq!(dir.name, "Download");
        let link = parse_ls_line(
            "lrwxrwxrwx 1 root root 21 2026-12-29 07:20 sdcard -> /storage/self/primary",
        )
        .unwrap();
        assert_eq!(link.kind, "link");
        assert_eq!(link.name, "sdcard -> /storage/self/primary");
        assert!(parse_ls_line("total 8").is_none());
        assert!(parse_ls_line("").is_none());
        assert!(parse_ls_line(".\n..").is_none());
        assert!(parse_ls_line("drwx------ 2 root root 4096 2026-12-29 07:20 .").is_none());
        assert_eq!(shell_quote("/sdcard/a b.txt"), "'/sdcard/a b.txt'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn validates_console_wrappers_before_touching_adb() {
        let tmp = std::env::temp_dir().join(format!("avd-core-net-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sdk = Sdk::partial(&tmp);
        assert!(sdk.is_none());
        // Validation errors must not need a device at all.
        let sdk = Sdk {
            root: tmp.clone(),
            emulator: tmp.join("emulator/emulator"),
            avdmanager: None,
            sdkmanager: None,
            adb: None,
            avd_home: tmp.join("avd"),
        };
        assert!(
            set_network(&sdk, "x", Some("warp"), None)
                .unwrap_err()
                .contains("unknown network profile")
        );
        assert!(set_network(&sdk, "x", None, None).is_err());
        assert!(
            set_battery(&sdk, "x", Some(101), None)
                .unwrap_err()
                .contains("between 0 and 100")
        );
        assert!(gsm_call(&sdk, "x", "abc").is_err());
        assert!(sms_send(&sdk, "x", "5551234", "").is_err());
        assert!(
            delete_remote(&sdk, "x", "/", true)
                .unwrap_err()
                .contains("refusing")
        );
    }
}

#[cfg(test)]
mod input_session_tests {
    use super::*;

    #[test]
    fn builds_low_latency_input_commands() {
        assert_eq!(input_key_command("back"), "input keyevent 4");
        assert_eq!(input_key_command("ctrl+a"), "input keycombination 113 29");
        assert_eq!(
            input_text_commands("hi there"),
            vec!["input text 'hi%sthere'".to_string()]
        );
        assert_eq!(
            input_text_commands("one\ntwo"),
            vec![
                "input text 'one'".to_string(),
                "input keyevent 66".to_string(),
                "input text 'two'".to_string()
            ]
        );
        assert_eq!(
            input_text_commands("a\n\nb"),
            vec![
                "input text 'a'".to_string(),
                "input keyevent 66".to_string(),
                "input keyevent 66".to_string(),
                "input text 'b'".to_string()
            ]
        );
    }

    #[test]
    #[ignore = "needs a running emulator: set AVD_TEST_SERIAL to its adb serial"]
    fn live_input_session_runs_commands_without_dropping_them() {
        let Ok(serial) = std::env::var("AVD_TEST_SERIAL") else {
            panic!("set AVD_TEST_SERIAL");
        };
        let sdk = crate::sdk::Sdk::discover().expect("Android SDK");
        let mut session = InputSession::start(&sdk, &serial).expect("start persistent adb shell");
        let started = std::time::Instant::now();
        for i in 0..5 {
            session
                .run(&format!("input tap {} 1200", 300 + i * 10))
                .expect("session accepts queued taps");
        }
        assert!(session.is_alive(), "persistent shell stays open");
        assert!(
            started.elapsed().as_millis() < 1500,
            "writing 5 taps is quick"
        );
    }

    #[test]
    fn input_session_rejects_newlines_before_touching_adb() {
        let tmp = std::env::temp_dir().join(format!("avd-core-input-test-{}", std::process::id()));
        let sdk = Sdk {
            root: tmp.clone(),
            emulator: tmp.join("emulator/emulator"),
            avdmanager: None,
            sdkmanager: None,
            adb: None,
            avd_home: tmp.join("avd"),
        };
        assert!(InputSession::start(&sdk, "x").is_err());
    }
}

// ---------------------------------------------------------------- wireless debugging mDNS discovery

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MdnsService {
    pub name: String,
    pub service: String,
    pub address: String,
}

/// Parse `adb mdns services` (lines of `instance _adb-tls-connect._tcp host:port`).
pub fn parse_mdns_services(output: &str) -> Vec<MdnsService> {
    let mut services = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("List of discovered") {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else { continue };
        let Some(service) = fields.next() else {
            continue;
        };
        let address = fields.next().unwrap_or("").to_string();
        services.push(MdnsService {
            name: name.to_string(),
            service: service.to_string(),
            address,
        });
    }
    services
}

/// Devices advertising Wireless debugging (or pairing) on the local network via adb's mDNS.
pub fn mdns_services(sdk: &Sdk) -> Vec<MdnsService> {
    match sdk.adb() {
        Ok(adb) => sdk
            .run(adb, &["mdns", "services"])
            .map(|output| parse_mdns_services(&output))
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod mdns_tests {
    use super::*;

    #[test]
    fn parses_mdns_service_lines() {
        let out = "List of discovered mdns services\n\
adb-RFCX90401MA-KICoT4\t_adb-tls-connect._tcp\t192.168.68.223:44433\n\
adb-RFCW80JVHKP-6DhpAX\t_adb-tls-pairing._tcp\t192.168.68.215:37119\n\
\n";
        let services = parse_mdns_services(out);
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].name, "adb-RFCX90401MA-KICoT4");
        assert_eq!(services[0].service, "_adb-tls-connect._tcp");
        assert_eq!(services[0].address, "192.168.68.223:44433");
        assert_eq!(services[1].service, "_adb-tls-pairing._tcp");
        assert!(parse_mdns_services("List of discovered mdns services\n").is_empty());
    }
}
