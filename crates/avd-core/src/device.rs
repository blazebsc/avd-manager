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

pub fn screen_size(sdk: &Sdk, serial: &str) -> Result<(u32, u32), String> {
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

pub fn input_key(sdk: &Sdk, serial: &str, key: &str) -> Result<(), String> {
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
