//! SDK packages: device profile definitions, system images, and `sdkmanager` listing and
//! installation with streamed progress.

use std::io::Read;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde::Serialize;

use crate::avd::{pretty_api, pretty_tag};
use crate::sdk::Sdk;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DeviceDef {
    /// Device profile id passed to `avdmanager create avd -d`, e.g. `pixel_8`.
    pub id: String,
    pub name: String,
    pub oem: String,
    pub tag: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SystemImage {
    /// sdkmanager package path, e.g. `system-images;android-37.0;google_apis;x86_64`.
    pub package: String,
    pub api: String,
    pub tag: String,
    pub abi: String,
    /// Human label, e.g. `Android 17 (API 37.0) · Google APIs · x86_64`.
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Package {
    /// sdkmanager package path, e.g. `system-images;android-36;google_apis;x86_64`.
    pub path: String,
    pub version: String,
    pub description: String,
    pub installed: bool,
    /// `system-images`, `emulator`, `platform-tools`, `platforms`, `build-tools`, … or `other`.
    pub kind: String,
}

/// The ABI of system images that run natively on this host.
pub fn host_abi() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64-v8a",
        "x86" => "x86",
        _ => "x86_64",
    }
}

/// Parse `avdmanager list device` output into device definitions.
pub fn parse_devices(output: &str) -> Vec<DeviceDef> {
    let mut devices = Vec::new();
    let mut current: Option<DeviceDef> = None;
    let flush = |current: &mut Option<DeviceDef>, devices: &mut Vec<DeviceDef>| {
        if let Some(d) = current.take()
            && !d.id.is_empty()
        {
            devices.push(d);
        }
    };
    for raw in output.lines() {
        let line = raw.trim();
        if line.starts_with("---------") {
            flush(&mut current, &mut devices);
            continue;
        }
        if let Some(rest) = line.strip_prefix("id:") {
            flush(&mut current, &mut devices);
            let rest = rest.trim();
            let id = rest
                .split_once(" or ")
                .map(|(_, quoted)| quoted.trim().trim_matches('"').to_string())
                .unwrap_or_else(|| rest.trim_matches('"').to_string());
            current = Some(DeviceDef {
                id,
                name: String::new(),
                oem: String::new(),
                tag: None,
            });
            continue;
        }
        let Some(device) = current.as_mut() else {
            continue;
        };
        if let Some(v) = line.strip_prefix("Name:") {
            device.name = v.trim().to_string();
        } else if let Some(v) = line
            .strip_prefix("OEM :")
            .or_else(|| line.strip_prefix("OEM:"))
        {
            device.oem = v.trim().to_string();
        } else if let Some(v) = line
            .strip_prefix("Tag :")
            .or_else(|| line.strip_prefix("Tag:"))
        {
            let v = v.trim();
            if !v.is_empty() {
                device.tag = Some(v.to_string());
            }
        }
    }
    flush(&mut current, &mut devices);
    devices
}

pub fn list_devices(sdk: &Sdk) -> Result<Vec<DeviceDef>, String> {
    let output = sdk.run(sdk.avdmanager()?, &["list", "device"])?;
    Ok(parse_devices(&output))
}

/// Label for a system image tuple.
pub fn image_label(api: &str, tag: &str, abi: &str) -> String {
    format!("{} · {} · {}", pretty_api(api), pretty_tag(tag), abi)
}

/// System images already unpacked under `<sdk>/system-images/<api>/<tag>/<abi>`.
pub fn installed_images(sdk: &Sdk) -> Vec<SystemImage> {
    let mut images = Vec::new();
    let root = sdk.root.join("system-images");
    let Ok(apis) = std::fs::read_dir(&root) else {
        return images;
    };
    for api_entry in apis.flatten().filter(|e| e.path().is_dir()) {
        let api = api_entry.file_name().to_string_lossy().into_owned();
        let Ok(tags) = std::fs::read_dir(api_entry.path()) else {
            continue;
        };
        for tag_entry in tags.flatten().filter(|e| e.path().is_dir()) {
            let tag = tag_entry.file_name().to_string_lossy().into_owned();
            let Ok(abis) = std::fs::read_dir(tag_entry.path()) else {
                continue;
            };
            for abi_entry in abis.flatten().filter(|e| e.path().is_dir()) {
                let abi = abi_entry.file_name().to_string_lossy().into_owned();
                let package = format!("system-images;{api};{tag};{abi}");
                images.push(SystemImage {
                    label: image_label(&api, &tag, &abi),
                    package,
                    api: api.clone(),
                    tag: tag.clone(),
                    abi,
                });
            }
        }
    }
    images.sort_by(|a, b| a.package.cmp(&b.package));
    images
}

/// Split a `sdkmanager` path into its parts (`system-images;android-36;google_apis;x86_64`).
pub fn package_parts(path: &str) -> Vec<&str> {
    path.split(';').collect()
}

fn package_kind(path: &str) -> &'static str {
    if path.starts_with("system-images;") {
        "system-images"
    } else if path == "emulator" || path.starts_with("emulator;") {
        "emulator"
    } else if path == "platform-tools" || path.starts_with("platform-tools;") {
        "platform-tools"
    } else if path.starts_with("platforms;") {
        "platforms"
    } else if path.starts_with("build-tools;") {
        "build-tools"
    } else if path.starts_with("cmdline-tools;") {
        "cmdline-tools"
    } else if path.starts_with("add-ons;") {
        "add-ons"
    } else {
        "other"
    }
}

/// Parse the table output of `sdkmanager --list`.
pub fn parse_sdkmanager_list(output: &str) -> Vec<Package> {
    let mut packages: Vec<Package> = Vec::new();
    let mut section = "";
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for raw in output.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed == "Installed packages:" {
            section = "installed";
            continue;
        }
        if trimmed == "Available packages:" || trimmed == "Available Packages:" {
            section = "available";
            continue;
        }
        if !line.starts_with("  ") || !line.contains('|') {
            continue;
        }
        let cols: Vec<&str> = line.split('|').map(str::trim).collect();
        if cols.len() < 3 {
            let _ = cols;
            continue;
        }
        let path = cols[0];
        if path.is_empty() || path == "Path" || path.starts_with("---") {
            continue;
        }
        let installed = section == "installed";
        let record = Package {
            path: path.to_string(),
            version: cols[1].to_string(),
            description: cols[2].to_string(),
            installed,
            kind: package_kind(path).to_string(),
        };
        if let Some(&existing) = index.get(path) {
            if installed {
                packages[existing].installed = true;
            }
        } else {
            index.insert(path.to_string(), packages.len());
            packages.push(record);
        }
    }
    packages
}

/// Run `sdkmanager --list` and parse both installed and available packages.
pub fn list_packages(sdk: &Sdk) -> Result<Vec<Package>, String> {
    let output = sdk.run(sdk.sdkmanager()?, &["--list"])?;
    let packages = parse_sdkmanager_list(&output);
    if packages.is_empty()
        && !output.contains("Installed packages:")
        && !output.contains("Available Packages:")
    {
        return Err(format!("sdkmanager --list returned no packages:\n{output}"));
    }
    Ok(packages)
}

/// System images available to download for this host's ABI, newest API first.
pub fn available_system_images(packages: &[Package]) -> Vec<Package> {
    let abi = host_abi();
    let mut images: Vec<Package> = packages
        .iter()
        .filter(|p| p.kind == "system-images" && package_parts(&p.path).last() == Some(&abi))
        .cloned()
        .collect();
    images.sort_by(|a, b| b.path.cmp(&a.path));
    images
}

/// Extract a percentage from an `sdkmanager` progress line such as
/// `[=====    ] 42% Downloading…` or `[=====    ] 42% Unzipping…`.
pub fn parse_progress(line: &str) -> Option<f32> {
    let pct = line.find('%')?;
    let bytes = line.as_bytes();
    let mut start = pct;
    while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
        start -= 1;
    }
    if start == pct {
        return None;
    }
    line[start..pct]
        .parse::<f32>()
        .ok()
        .map(|v| (v / 100.0).clamp(0.0, 1.0))
}

/// Shorten a progress line for display: strips the `[==== ] NN%` bar but keeps the percentage
/// and what is happening.
pub fn tidy_progress_line(line: &str) -> String {
    let line = line.trim();
    if let Some(close) = line.find(']')
        && line.starts_with('[')
        && close < line.len()
    {
        let rest = line[close + 1..].trim();
        if !rest.is_empty() {
            return rest.to_string();
        }
    }
    line.to_string()
}

/// Install (or upgrade) one SDK package with `sdkmanager`, auto-accepting license prompts.
///
/// `on_line` receives every progress line as it arrives. If `cancel` is raised the child is
/// killed and `Err("cancelled")` is returned. Returns the last lines of output on success.
pub fn install_package(
    sdk: &Sdk,
    package: &str,
    cancel: Option<&AtomicBool>,
    on_line: &mut dyn FnMut(&str),
) -> Result<String, String> {
    if package.trim().is_empty()
        || package.starts_with('-')
        || package.chars().any(char::is_whitespace)
    {
        return Err(format!("invalid package path: {package:?}"));
    }
    let sdkmanager = sdk.sdkmanager()?;
    let mut cmd = sdk.command(sdkmanager, &[package]);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run sdkmanager: {e}"))?;

    // Answer every license prompt with "y". Pre-filling the small stdin buffer avoids
    // deadlocking while the child is busy downloading.
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        std::thread::spawn(move || {
            for _ in 0..256 {
                if stdin.write_all(b"y\n").is_err() {
                    break;
                }
            }
        });
    }

    let (tx, rx) = mpsc::channel::<String>();
    let spawn_reader = |stream: Option<Box<dyn Read + Send>>, tx: mpsc::Sender<String>| {
        std::thread::spawn(move || {
            let Some(mut reader) = stream else { return };
            let mut buf = [0u8; 4096];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => pending.extend_from_slice(&buf[..n]),
                }
                // sdkmanager emits progress with both '\r' and '\n' line endings.
                while let Some(pos) = pending.iter().position(|b| *b == b'\n' || *b == b'\r') {
                    let line: Vec<u8> = pending.drain(..=pos).collect();
                    let text = String::from_utf8_lossy(&line[..line.len() - 1])
                        .trim()
                        .to_string();
                    if !text.is_empty() {
                        let _ = tx.send(text);
                    }
                }
            }
            let tail = String::from_utf8_lossy(&pending).trim().to_string();
            if !tail.is_empty() {
                let _ = tx.send(tail);
            }
        })
    };
    let stdout_thread = spawn_reader(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        tx.clone(),
    );
    let stderr_thread = spawn_reader(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        tx.clone(),
    );
    drop(tx);

    let mut tail: Vec<String> = Vec::new();
    let mut cancelled = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(line) => {
                on_line(&line);
                tail.push(line);
                if tail.len() > 80 {
                    tail.remove(0);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    cancelled = true;
                    let _ = child.kill();
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if cancelled {
        let _ = child.kill();
        let _ = child.wait();
        return Err("cancelled".into());
    }
    let status = child
        .wait()
        .map_err(|e| format!("sdkmanager did not finish: {e}"))?;
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    // Drain anything that arrived between the last receive and the processes exiting.
    while let Ok(line) = rx.try_recv() {
        on_line(&line);
        tail.push(line);
        if tail.len() > 80 {
            tail.remove(0);
        }
    }
    let text = tail.join("\n");
    if status.success() && !text.lines().any(|l| l.trim_start().starts_with("Error:")) {
        Ok(text)
    } else {
        Err(if text.trim().is_empty() {
            format!("sdkmanager exited with {status}")
        } else {
            text
        })
    }
}

/// Uninstall an SDK package with `sdkmanager --uninstall`.
pub fn uninstall_package(sdk: &Sdk, package: &str) -> Result<String, String> {
    if package.trim().is_empty()
        || package.starts_with('-')
        || package.chars().any(char::is_whitespace)
    {
        return Err(format!("invalid package path: {package:?}"));
    }
    let sdkmanager = sdk.sdkmanager()?;
    let output = sdk.output_with_input(
        sdkmanager,
        &["--uninstall", package],
        Some(&"y\n".repeat(16)),
    )?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success()
        || combined
            .lines()
            .any(|l| l.trim_start().starts_with("Error:"))
    {
        return Err(format!(
            "sdkmanager --uninstall failed: {}",
            combined.trim()
        ));
    }
    Ok(combined.trim().to_string())
}

/// True when the package is a system image for this host's ABI.
pub fn is_host_system_image(path: &str) -> bool {
    path.starts_with("system-images;") && package_parts(path).last() == Some(&host_abi())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    const DEVICES: &str = r#"Available devices definitions:
id: 0 or "ai_glasses_device"
    Name: AI Glasses
    OEM : Google
    Tag : ai-glasses
---------
id: 43 or "pixel_8"
    Name: Pixel 8
    OEM : Google
---------
id: 58 or "tv_1080p"
    Name: Television (1080p)
    OEM : Google
    Tag : android-tv
---------
"#;

    #[test]
    fn parses_device_definitions() {
        let devices = parse_devices(DEVICES);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].id, "ai_glasses_device");
        assert_eq!(devices[0].tag.as_deref(), Some("ai-glasses"));
        assert_eq!(
            devices[1],
            DeviceDef {
                id: "pixel_8".into(),
                name: "Pixel 8".into(),
                oem: "Google".into(),
                tag: None
            }
        );
        assert_eq!(devices[2].name, "Television (1080p)");
    }

    const LIST: &str = r#"Installed packages:
  Path                                                  | Version       | Description                                         | Location
  -------                                               | -------       | -------                                             | -------
  emulator                                              | 37.2.12       | Android Emulator                                    | emulator
  system-images;android-37.0;google_apis;x86_64         | 6             | Google APIs Intel x86_64 Atom System Image          | system-images/android-37.0/google_apis/x86_64

Available Packages:
  Path                                                                           | Version           | Description
  -------                                                                        | -------           | -------
  add-ons;addon-google_apis-google-15                                            | 3                 | Google APIs
  system-images;android-36;google_apis;arm64-v8a                                 | 8                 | Google APIs ARM 64 v8a System Image
  system-images;android-36;google_apis;x86_64                                    | 8                 | Google APIs Intel x86_64 Atom System Image
  system-images;android-37.0;google_apis;x86_64                                  | 6                 | Google APIs Intel x86_64 Atom System Image
"#;

    #[test]
    fn parses_sdkmanager_listing_and_marks_installed() {
        let packages = parse_sdkmanager_list(LIST);
        let find = |p: &str| packages.iter().find(|x| x.path == p).cloned().unwrap();
        assert!(find("emulator").installed);
        assert_eq!(find("emulator").kind, "emulator");
        let installed_image = find("system-images;android-37.0;google_apis;x86_64");
        assert!(installed_image.installed);
        assert_eq!(installed_image.version, "6");
        let arm = find("system-images;android-36;google_apis;arm64-v8a");
        assert!(!arm.installed);
        assert_eq!(arm.kind, "system-images");
        assert_eq!(find("add-ons;addon-google_apis-google-15").kind, "add-ons");
        // Header rows and dashed separators are ignored.
        assert!(
            packages
                .iter()
                .all(|p| p.path != "Path" && !p.path.starts_with("---"))
        );
    }

    #[test]
    fn available_images_filter_to_host_abi() {
        let packages = parse_sdkmanager_list(LIST);
        let images = available_system_images(&packages);
        assert!(images.iter().all(|p| p.path.ends_with(host_abi())));
        if host_abi() == "x86_64" {
            assert_eq!(images.len(), 2);
            // Newest API sorts first.
            assert_eq!(
                images[0].path,
                "system-images;android-37.0;google_apis;x86_64"
            );
        } else {
            // The fixture has one arm64-v8a image.
            assert_eq!(images.len(), 1);
            assert_eq!(
                images[0].path,
                "system-images;android-36;google_apis;arm64-v8a"
            );
        }
    }

    #[test]
    fn parses_progress_lines() {
        assert_eq!(parse_progress("[========  ] 42% Downloading"), Some(0.42));
        assert_eq!(
            parse_progress("[==========] 100% Unzipping... foo"),
            Some(1.0)
        );
        assert_eq!(
            parse_progress("Preparing \"Install Android Emulator\""),
            None
        );
        assert_eq!(
            tidy_progress_line("[===   ] 42% Downloading foo.zip"),
            "42% Downloading foo.zip"
        );
        assert_eq!(tidy_progress_line("plain line"), "plain line");
    }

    #[test]
    fn image_labels_are_friendly() {
        assert_eq!(
            image_label("android-36", "google_apis_playstore", "x86_64"),
            "Android 16 (API 36) · Google Play · x86_64"
        );
        assert_eq!(
            image_label("android-37.0", "default", "x86_64"),
            "Android 17 (API 37.0) · AOSP · x86_64"
        );
    }

    #[test]
    fn rejects_unsafe_package_arguments() {
        let tmp = env::temp_dir().join(format!("avd-core-pkg-test-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("emulator")).unwrap();
        std::fs::write(crate::sdk::emulator_path(&tmp), b"x").unwrap();
        let sdk = Sdk::from_root(&tmp).unwrap();
        assert!(install_package(&sdk, "--sdk_root=/tmp", None, &mut |_| {}).is_err());
        assert!(install_package(&sdk, "two words", None, &mut |_| {}).is_err());
        assert!(install_package(&sdk, "", None, &mut |_| {}).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
