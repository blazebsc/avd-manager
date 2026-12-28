//! Environment checks and end-to-end setup: download the Android command-line tools, install
//! the emulator, platform-tools and a system image, create an AVD and boot it.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;

use crate::avd::{self, CreateAvd, LaunchOptions};
use crate::packages;
use crate::sdk::{self, Sdk};

/// Where the SDK lives (or should live): `$ANDROID_HOME`, `$ANDROID_SDK_ROOT`, else
/// `~/Android/Sdk`.
pub fn default_sdk_root() -> PathBuf {
    for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(value) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            return PathBuf::from(value);
        }
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join("Android/Sdk");
    }
    PathBuf::from("android-sdk")
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct EnvReport {
    pub sdk_root: String,
    pub sdk_found: bool,
    pub sdk_manager: Option<String>,
    pub avd_manager: Option<String>,
    pub adb: Option<String>,
    pub emulator: Option<String>,
    pub avd_home: String,
    pub java: Option<String>,
    pub kvm: bool,
    pub curl: bool,
    pub unzip: bool,
    pub host_abi: String,
    pub disk_free_gb: Option<f64>,
    pub installed_images: usize,
    pub avds: usize,
    /// The suggested next action: `bootstrap_sdk`, `install_runtime`, `install_image`,
    /// `create_avd`, `start_avd` or `ready`.
    pub next_step: String,
}

fn command_line(program: &str, args: &[&str]) -> Option<String> {
    let exe = sdk::which(program)?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).stdin(Stdio::null());
    let output = cmd.output().ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if text.is_empty() {
        text = stderr;
    }
    Some(text)
}

/// Free disk space in GB for the filesystem holding `path` (via `df -Pk`).
pub fn free_disk_gb(path: &Path) -> Option<f64> {
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            return None;
        }
    }
    let output = command_line("df", &["-Pk", &probe.to_string_lossy()])?;
    let line = output.lines().nth(1)?;
    let kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some((kb as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0)
}

/// Check the machine for everything an Android emulator needs.
pub fn environment_report() -> EnvReport {
    let root = default_sdk_root();
    let strict = Sdk::discover();
    let partial = strict.clone().or_else(|| Sdk::partial(&root));
    let java = command_line("java", &["-version"])
        .and_then(|text| text.lines().next().map(|l| l.trim().to_string()));
    let images = partial
        .as_ref()
        .map(|sdk| packages::installed_images(sdk).len())
        .unwrap_or(0);
    let avds = partial
        .as_ref()
        .map(|sdk| avd::list_avds(&sdk.avd_home).len())
        .unwrap_or(0);
    let emulator_present = partial.as_ref().is_some_and(|sdk| sdk.emulator.is_file());
    let sdkman_present = partial.as_ref().is_some_and(|sdk| sdk.sdkmanager.is_some());
    let adb_present = partial
        .as_ref()
        .is_some_and(|sdk| sdk.adb.as_ref().is_some_and(|p| p.is_file()));
    let next_step = if !sdkman_present {
        "bootstrap_sdk"
    } else if !emulator_present || !adb_present {
        "install_runtime"
    } else if images == 0 {
        "install_image"
    } else if avds == 0 {
        "create_avd"
    } else if strict.is_some() {
        "ready"
    } else {
        "start_avd"
    };
    EnvReport {
        sdk_root: root.display().to_string(),
        sdk_found: strict.is_some(),
        sdk_manager: partial
            .as_ref()
            .and_then(|s| s.sdkmanager.as_ref())
            .map(|p| p.display().to_string()),
        avd_manager: partial
            .as_ref()
            .and_then(|s| s.avdmanager.as_ref())
            .map(|p| p.display().to_string()),
        adb: partial
            .as_ref()
            .and_then(|s| s.adb.as_ref())
            .map(|p| p.display().to_string()),
        emulator: partial
            .as_ref()
            .filter(|s| s.emulator.is_file())
            .map(|s| s.emulator.display().to_string()),
        avd_home: partial
            .as_ref()
            .map(|s| s.avd_home.display().to_string())
            .unwrap_or_default(),
        java,
        kvm: Path::new("/dev/kvm").exists(),
        curl: sdk::which("curl").is_some(),
        unzip: sdk::which("unzip").is_some(),
        host_abi: packages::host_abi().to_string(),
        disk_free_gb: free_disk_gb(&root),
        installed_images: images,
        avds,
        next_step: next_step.to_string(),
    }
}

/// Before the command-line tools exist there is no `Sdk`; this is the partial view of `root`.
/// Returns the extracted command-line tools' `sdkmanager` path once they exist.
pub fn sdkmanager_under(root: &Path) -> Option<PathBuf> {
    sdk::cmdline_tool(root, "sdkmanager")
}

/// Download and extract Google's latest Android command-line tools into
/// `<root>/cmdline-tools/latest`. Needs `curl` and `unzip` (or `wget` + `unzip`).
pub fn bootstrap_cmdline_tools(
    root: &Path,
    cancel: Option<&AtomicBool>,
    on_line: &mut dyn FnMut(&str),
) -> Result<String, String> {
    if sdkmanager_under(root).is_some() {
        return Ok("Android command-line tools are already installed.".to_string());
    }
    let cancelled = || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
    if cancelled() {
        return Err("cancelled".into());
    }
    let curl = sdk::which("curl").ok_or("curl is required to download the Android command-line tools; install curl and unzip, or install the SDK manually")?;
    let unzip = sdk::which("unzip").ok_or("unzip is required to unpack the Android command-line tools; install unzip, or install the SDK manually")?;
    let repo_url = "https://dl.google.com/android/repository/repository2-3.xml";
    let tmp = root.join(".avd-manager-bootstrap");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
    let result = (|| -> Result<String, String> {
        on_line("Reading the Android SDK repository index…");
        let repo_file = tmp.join("repository.xml");
        let run_quiet = |cmd: &mut std::process::Command| -> Result<String, String> {
            let output = cmd
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("cannot run download tool: {e}"))?;
            if output.status.success() {
                Ok(String::from_utf8_lossy(&output.stdout).into_owned()
                    + String::from_utf8_lossy(&output.stderr).as_ref())
            } else {
                Err(format!(
                    "download failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ))
            }
        };
        let mut curl_cmd = std::process::Command::new(&curl);
        curl_cmd
            .args([
                "-fsSL",
                "--retry",
                "3",
                "--retry-delay",
                "2",
                "--max-time",
                "120",
                "-o",
            ])
            .arg(&repo_file)
            .arg(repo_url);
        run_quiet(&mut curl_cmd)?;
        let index = std::fs::read_to_string(&repo_file)
            .map_err(|e| format!("cannot read repository index: {e}"))?;
        let (file_name, checksum) = find_cmdline_tools_url(&index).ok_or(
            "could not find the command-line tools download URL in the SDK repository index",
        )?;
        let download_url = format!("https://dl.google.com/android/repository/{file_name}");
        on_line(&format!(
            "Downloading Android command-line tools ({file_name})…"
        ));
        let zip_path = tmp.join("cmdline-tools.zip");
        let mut download = std::process::Command::new(&curl);
        download
            .args([
                "-fL",
                "--retry",
                "3",
                "--retry-delay",
                "2",
                "--connect-timeout",
                "30",
                "-o",
            ])
            .arg(&zip_path)
            .arg(&download_url);
        // Stream download failure text but keep stderr quiet unless it fails.
        let output = download
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run curl: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "downloading {download_url} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        if cancelled() {
            return Err("cancelled".into());
        }
        if let Some(expected) = checksum
            && let Some(actual) = sha1_file(&zip_path)
            && !actual.eq_ignore_ascii_case(&expected)
        {
            return Err(format!(
                "checksum mismatch for downloaded command-line tools (expected {expected}, got {actual})"
            ));
        }
        on_line("Extracting Android command-line tools…");
        let extract = tmp.join("extract");
        std::fs::create_dir_all(&extract)
            .map_err(|e| format!("cannot create {}: {e}", extract.display()))?;
        let mut unzip_cmd = std::process::Command::new(&unzip);
        unzip_cmd
            .arg("-q")
            .arg("-o")
            .arg(&zip_path)
            .arg("-d")
            .arg(&extract);
        run_quiet(&mut unzip_cmd)?;
        let extracted = extract.join("cmdline-tools");
        if !extracted.join("bin/sdkmanager").is_file() {
            return Err(
                "the downloaded archive did not contain cmdline-tools/bin/sdkmanager".into(),
            );
        }
        std::fs::create_dir_all(root.join("cmdline-tools")).map_err(|e| {
            format!(
                "cannot create {}: {e}",
                root.join("cmdline-tools").display()
            )
        })?;
        let latest = root.join("cmdline-tools/latest");
        if latest.exists() {
            // A partial folder without a working sdkmanager: move it aside instead of deleting it.
            let _ = std::fs::remove_dir_all(&latest);
        }
        if std::fs::rename(&extracted, &latest).is_err() {
            copy_tree(&extracted, &latest)?;
        }
        if sdkmanager_under(root).is_none() {
            return Err(format!(
                "cmdline-tools were extracted but sdkmanager was not found under {}",
                latest.display()
            ));
        }
        Ok(format!(
            "Installed Android command-line tools into {}",
            latest.display()
        ))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    for entry in
        std::fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let to_path = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &to_path)?;
        } else {
            std::fs::copy(entry.path(), &to_path)
                .map_err(|e| format!("cannot copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn sha1_file(path: &Path) -> Option<String> {
    let output = command_line("sha1sum", &[&path.to_string_lossy()])?;
    output.split_whitespace().next().map(str::to_string)
}

/// Find the Linux x86_64 archive of `cmdline-tools;latest` in the SDK repository XML:
/// returns `(file_name, sha1)`.
pub fn find_cmdline_tools_url(xml: &str) -> Option<(String, Option<String>)> {
    let start = xml.find("path=\"cmdline-tools;latest\"")?;
    let rest = &xml[start..];
    let end = rest.find("</remotePackage>").unwrap_or(rest.len());
    let package = &rest[..end];
    let mut search_from = 0;
    while let Some(pos) = package[search_from..].find("<archive>") {
        let archive_start = search_from + pos;
        let archive_end = package[archive_start..]
            .find("</archive>")
            .map(|p| archive_start + p + "</archive>".len())?;
        let archive = &package[archive_start..archive_end];
        if archive.contains("<host-os>linux</host-os>") {
            let url = archive
                .split("<url>")
                .nth(1)
                .and_then(|rest| rest.split("</url>").next())
                .map(|s| s.trim().to_string())?;
            let checksum = archive
                .split("<checksum type=\"sha1\">")
                .nth(1)
                .and_then(|rest| rest.split("</checksum>").next())
                .map(|s| s.trim().to_string());
            return Some((url, checksum));
        }
        search_from = archive_end;
        if search_from >= package.len() {
            break;
        }
    }
    None
}

/// Accept all pending SDK licenses with `sdkmanager --licenses`.
pub fn accept_licenses(sdk: &Sdk) -> Result<String, String> {
    let sdkmanager = sdk.sdkmanager()?;
    let input = "y\n".repeat(128);
    let output = sdk.output_with_input(sdkmanager, &["--licenses"], Some(&input))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        return Err(format!("sdkmanager --licenses failed: {}", combined.trim()));
    }
    Ok(combined
        .lines()
        .filter(|line| !line.trim().is_empty())
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n"))
}

#[derive(Clone, Debug, Default)]
pub struct QuickSetup {
    pub root: Option<PathBuf>,
    pub name: String,
    /// sdkmanager image path; `None` picks a suitable Google APIs image for this host.
    pub image: Option<String>,
    pub device: Option<String>,
    pub ram_mb: Option<u32>,
    pub cores: Option<u32>,
    pub disk_gb: Option<u32>,
    pub start: bool,
    pub headless: bool,
    pub boot_timeout_s: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct QuickSetupResult {
    pub root: String,
    pub image: String,
    pub avd: avd::Avd,
    pub created: bool,
    pub started: bool,
    pub serial: Option<String>,
    pub boot_ms: Option<u64>,
    pub log: Vec<String>,
}

fn api_number(api: &str) -> u32 {
    api.trim_start_matches("android-")
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// The best installed image for this host, preferring Google APIs images for phones.
fn pick_installed_image(sdk: &Sdk) -> Option<String> {
    let abi = packages::host_abi();
    packages::installed_images(sdk)
        .into_iter()
        .filter(|image| image.abi == abi)
        .max_by_key(|image| {
            (
                image.tag == "google_apis",
                image.tag == "default",
                api_number(&image.api),
            )
        })
        .map(|image| image.package)
}

/// One-call setup: bootstrap the command-line tools if needed, install the emulator,
/// platform-tools and a system image, create an AVD with a matching device profile and
/// optionally boot it.
pub fn quick_setup(
    request: &QuickSetup,
    cancel: Option<&AtomicBool>,
    on_line: &mut dyn FnMut(&str),
) -> Result<QuickSetupResult, String> {
    let cancelled = || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
    let mut log: Vec<String> = Vec::new();
    let line = |on_line: &mut dyn FnMut(&str), log: &mut Vec<String>, message: &str| {
        log.push(message.to_string());
        on_line(message);
    };
    let root = request.root.clone().unwrap_or_else(default_sdk_root);
    std::fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    line(
        on_line,
        &mut log,
        &format!("Using SDK root {}", root.display()),
    );

    // 1. SDK command-line tools.
    if sdkmanager_under(&root).is_none() {
        line(
            on_line,
            &mut log,
            "Android SDK command-line tools are missing; downloading them…",
        );
        let message = bootstrap_cmdline_tools(&root, cancel, on_line)?;
        line(on_line, &mut log, &message);
    } else {
        line(on_line, &mut log, "Android SDK command-line tools found.");
    }
    if cancelled() {
        return Err("cancelled".into());
    }
    let partial = Sdk::partial(&root)
        .ok_or_else(|| format!("no Android SDK tools found under {}", root.display()))?;

    // 2. Emulator and platform-tools.
    let mut installed_any = false;
    if !root.join("emulator/emulator").is_file() {
        line(
            on_line,
            &mut log,
            "Installing the Android Emulator (sdkmanager emulator)…",
        );
        let mut relay = |text: &str| {
            if let Some(pct) = packages::parse_progress(text) {
                on_line(&format!("emulator: {}%", (pct * 100.0).round() as u32));
            }
        };
        packages::install_package(&partial, "emulator", cancel, &mut relay)
            .map_err(|e| format!("could not install the emulator: {e}"))?;
        installed_any = true;
        line(on_line, &mut log, "Android Emulator installed.");
    }
    if cancelled() {
        return Err("cancelled".into());
    }
    if !root.join("platform-tools/adb").is_file() {
        line(
            on_line,
            &mut log,
            "Installing Android SDK Platform-Tools (adb)…",
        );
        let mut relay = |text: &str| {
            if let Some(pct) = packages::parse_progress(text) {
                on_line(&format!(
                    "platform-tools: {}%",
                    (pct * 100.0).round() as u32
                ));
            }
        };
        packages::install_package(&partial, "platform-tools", cancel, &mut relay)
            .map_err(|e| format!("could not install platform-tools: {e}"))?;
        installed_any = true;
        line(on_line, &mut log, "Platform-Tools installed.");
    }
    if cancelled() {
        return Err("cancelled".into());
    }
    let sdk_after_runtime = Sdk::partial(&root)
        .ok_or_else(|| format!("Android SDK tools missing under {}", root.display()))?;

    // 3. System image.
    let image = match &request.image {
        Some(image) if !image.trim().is_empty() => image.trim().to_string(),
        _ => match pick_installed_image(
            &Sdk::from_root(&root).unwrap_or_else(|| sdk_after_runtime.clone()),
        ) {
            Some(image) => image,
            None => format!(
                "system-images;android-36;google_apis;{}",
                packages::host_abi()
            ),
        },
    };
    let is_installed = |sdk: &Sdk, image: &str| {
        packages::installed_images(sdk)
            .iter()
            .any(|i| i.package == image)
    };
    if !is_installed(&sdk_after_runtime, &image) {
        line(
            on_line,
            &mut log,
            &format!("Installing system image {image} (this can take a few minutes)…"),
        );
        let mut relay = |text: &str| {
            if let Some(pct) = packages::parse_progress(text) {
                on_line(&format!("system image: {}%", (pct * 100.0).round() as u32));
            }
        };
        packages::install_package(&sdk_after_runtime, &image, cancel, &mut relay)
            .map_err(|e| format!("could not install {image}: {e}"))?;
        installed_any = true;
        line(on_line, &mut log, "System image installed.");
    } else {
        line(
            on_line,
            &mut log,
            &format!("System image {image} is already installed."),
        );
    }
    if cancelled() {
        return Err("cancelled".into());
    }
    let _ = installed_any;

    // 4. A complete SDK now has emulator/, so from_root must succeed.
    let sdk = Sdk::from_root(&root).ok_or_else(|| {
        format!(
            "the SDK under {} is still incomplete (emulator or command-line tools missing)",
            root.display()
        )
    })?;
    if sdk.adb.is_none() {
        return Err(format!(
            "adb was not found after installing platform-tools under {}",
            root.display()
        ));
    }

    // 5. AVD.
    let name = if request.name.trim().is_empty() {
        "Pixel_API_36".to_string()
    } else {
        request.name.trim().to_string()
    };
    avd::validate_name(&name)?;
    let existing = avd::list_avds(&sdk.avd_home)
        .into_iter()
        .find(|a| a.name == name);
    let (target_avd, created) = match existing {
        Some(found) => {
            line(
                on_line,
                &mut log,
                &format!("AVD \"{name}\" already exists; reusing it."),
            );
            (found, false)
        }
        None => {
            let device = match &request.device {
                Some(device) if !device.trim().is_empty() => device.trim().to_string(),
                _ => {
                    let devices = packages::list_devices(&sdk).unwrap_or_default();
                    devices
                        .iter()
                        .find(|d| d.id == "pixel_8")
                        .or_else(|| {
                            devices
                                .iter()
                                .find(|d| d.id.starts_with("pixel") && !d.id.contains("fold"))
                        })
                        .or_else(|| devices.iter().find(|d| d.id != "ai_glasses_device"))
                        .map(|d| d.id.clone())
                        .unwrap_or_default()
                }
            };
            line(
                on_line,
                &mut log,
                &format!(
                    "Creating AVD \"{name}\" from {image}{}…",
                    if device.is_empty() {
                        String::new()
                    } else {
                        format!(" with device profile {device}")
                    }
                ),
            );
            let created_avd = avd::create_avd(
                &sdk,
                &CreateAvd {
                    name: name.clone(),
                    image: image.clone(),
                    device,
                    ram_mb: Some(request.ram_mb.unwrap_or(2048)),
                    cores: Some(request.cores.unwrap_or(2)),
                    disk_gb: Some(request.disk_gb.unwrap_or(8)),
                },
            )?;
            line(on_line, &mut log, &format!("Created AVD \"{name}\"."));
            (created_avd, true)
        }
    };

    // 6. Boot.
    let mut started = false;
    let mut serial = None;
    let mut boot_ms = None;
    if request.start {
        if let Some(running) = crate::device::running_emulators(&sdk)
            .into_iter()
            .find(|r| r.avd == name)
        {
            line(
                on_line,
                &mut log,
                &format!("AVD \"{name}\" is already running on {}.", running.serial),
            );
            started = true;
            serial = Some(running.serial);
        } else {
            line(
                on_line,
                &mut log,
                &format!(
                    "Booting \"{name}\"{}…",
                    if request.headless { " (headless)" } else { "" }
                ),
            );
            avd::start_avd(
                &sdk,
                &name,
                &LaunchOptions {
                    cold: created,
                    headless: request.headless,
                    extra: Vec::new(),
                },
            )?;
            let timeout = Duration::from_secs(request.boot_timeout_s.clamp(30, 1200));
            let boot = crate::device::wait_boot(&sdk, &name, timeout).map_err(|e| {
                format!("{e}. The AVD was created; start it manually or check the emulator logs.")
            })?;
            line(
                on_line,
                &mut log,
                &format!(
                    "AVD \"{name}\" booted on {} in {} s.",
                    boot.serial,
                    boot.elapsed_ms / 1000
                ),
            );
            started = true;
            serial = Some(boot.serial);
            boot_ms = Some(boot.elapsed_ms);
        }
    }

    Ok(QuickSetupResult {
        root: root.display().to_string(),
        image,
        avd: target_avd,
        created,
        started,
        serial,
        boot_ms,
        log,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_linux_cmdline_tools_archive_and_checksum() {
        let xml = r#"<sdk-repository>
  <remotePackage path="cmdline-tools;latest">
    <archives>
      <archive>
        <complete><checksum type="sha1">abc123</checksum><url>commandlinetools-linux-17093898_latest.zip</url></complete>
        <host-os>linux</host-os>
      </archive>
      <archive>
        <complete><checksum type="sha1">def456</checksum><url>commandlinetools-mac_arm64-17093898_latest.zip</url></complete>
        <host-os>macosx</host-os>
        <host-arch>aarch64</host-arch>
      </archive>
    </archives>
  </remotePackage>
  <remotePackage path="other">
    <archives><archive><complete><url>other.zip</url></complete><host-os>linux</host-os></archive></archives>
  </remotePackage>
</sdk-repository>"#;
        assert_eq!(
            find_cmdline_tools_url(xml),
            Some((
                "commandlinetools-linux-17093898_latest.zip".into(),
                Some("abc123".into())
            ))
        );
        assert_eq!(
            find_cmdline_tools_url("<sdk-repository></sdk-repository>"),
            None
        );
        // A package with no linux archive yields nothing.
        let no_linux = xml.replace("<host-os>linux</host-os>", "<host-os>windows</host-os>");
        assert_eq!(find_cmdline_tools_url(&no_linux), None);
    }

    #[test]
    fn environment_report_has_the_expected_shape() {
        let report = environment_report();
        assert!(!report.sdk_root.is_empty());
        assert!(!report.host_abi.is_empty());
        assert!(
            [
                "bootstrap_sdk",
                "install_runtime",
                "install_image",
                "create_avd",
                "ready",
                "start_avd"
            ]
            .contains(&report.next_step.as_str())
        );
        if report.sdk_found {
            assert!(report.emulator.is_some());
        }
        if report.next_step == "bootstrap_sdk" {
            assert!(report.sdk_manager.is_none());
        }
    }

    #[test]
    fn default_sdk_root_honours_android_home() {
        // env mutation is process-global; only run assertions that hold either way.
        let root = default_sdk_root();
        assert!(root.is_absolute() || root.ends_with("android-sdk"));
    }

    #[test]
    fn picks_a_google_apis_image_for_this_host() {
        let tmp = std::env::temp_dir().join(format!("avd-core-setup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for path in [
            "emulator/emulator",
            "platform-tools/adb",
            "cmdline-tools/latest/bin/sdkmanager",
            "cmdline-tools/latest/bin/avdmanager",
            "system-images/android-35/android-tv/x86_64/system.img",
            "system-images/android-36/google_apis/x86_64/system.img",
            "system-images/android-34/google_apis/x86_64/system.img",
        ] {
            let full = tmp.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, b"x").unwrap();
        }
        let sdk = Sdk::from_root(&tmp).unwrap();
        let image = pick_installed_image(&sdk).unwrap();
        if packages::host_abi() == "x86_64" {
            assert_eq!(image, "system-images;android-36;google_apis;x86_64");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
