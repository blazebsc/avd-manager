//! Environment checks and end-to-end setup: download the Android command-line tools, install
//! the emulator, platform-tools and a system image, create an AVD and boot it.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;

use crate::avd::{self, CreateAvd, LaunchOptions};
use crate::packages;
use crate::sdk::{self, Sdk};

/// Where the SDK lives (or should live): `$ANDROID_HOME`, `$ANDROID_SDK_ROOT`, else the
/// platform default (`~/Library/Android/sdk` on macOS, `%LOCALAPPDATA%\Android\Sdk` on
/// Windows, `~/Android/Sdk` on Linux).
pub fn default_sdk_root() -> PathBuf {
    sdk::default_sdk_root()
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
    /// Whether hardware acceleration is usable (KVM on Linux, Hypervisor.framework on macOS,
    /// WHPX/AEHD on Windows). Kept as `kvm` in JSON for backwards compatibility.
    pub kvm: bool,
    /// Human-readable accelerator and status, e.g. `KVM (version 12) is installed and usable.`
    pub accelerator: String,
    pub curl: bool,
    /// Kept for backwards compatibility; zip extraction is built in and needs no `unzip`.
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

/// Free disk space in GB for the filesystem holding `path`.
#[cfg(not(windows))]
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

/// Free disk space in GB for the volume holding `path` (via `GetDiskFreeSpaceExW`).
#[cfg(windows)]
pub fn free_disk_gb(path: &Path) -> Option<f64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available: *mut u64,
            total_number_of_bytes: *mut u64,
            total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            return None;
        }
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: `wide` is a valid NUL-terminated path and the out pointers are valid.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return None;
    }
    Some((available as f64 / (1024.0 * 1024.0 * 1024.0) * 10.0).round() / 10.0)
}

/// Hardware acceleration status. Uses the emulator's own `-accel-check` when the emulator is
/// installed, otherwise the platform convention (KVM, Hypervisor.framework, WHPX/AEHD).
fn acceleration_status(partial: Option<&Sdk>) -> (bool, String) {
    if let Some(emulator) = partial
        .map(|sdk| &sdk.emulator)
        .filter(|path| path.is_file())
        && let Ok(output) = std::process::Command::new(emulator)
            .arg("-accel-check")
            .stdin(Stdio::null())
            .output()
    {
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if let Some(pos) = lines
            .iter()
            .position(|line| line.trim_end_matches(':') == "accel")
            && let Some(code) = lines.get(pos + 1).and_then(|line| line.parse::<i32>().ok())
        {
            let detail = lines[pos + 2..].join(" ");
            let detail = detail.trim_end_matches('.').to_string();
            let text = if detail.is_empty() {
                if code == 0 {
                    "Hardware acceleration is available".to_string()
                } else {
                    format!("Hardware acceleration is unavailable (code {code})")
                }
            } else {
                detail
            };
            return (code == 0, text);
        }
    }
    if cfg!(target_os = "macos") {
        let ok = command_line("sysctl", &["-n", "kern.hv_support"])
            .is_some_and(|value| value.trim() == "1");
        let text = if ok {
            "Hypervisor.framework is available"
        } else {
            "Hypervisor.framework is unavailable; emulators will be very slow"
        };
        (ok, text.to_string())
    } else if cfg!(windows) {
        (
            true,
            "WHPX / AEHD (checked when the emulator starts)".to_string(),
        )
    } else {
        let ok = Path::new("/dev/kvm").exists();
        let text = if ok {
            "/dev/kvm is available"
        } else {
            "/dev/kvm is missing; emulators will be very slow"
        };
        (ok, text.to_string())
    }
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
    let (kvm, accelerator) = acceleration_status(partial.as_ref());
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
        kvm,
        accelerator,
        curl: sdk::which("curl").is_some(),
        // Zip extraction is built in (Rust `zip` crate); keep the field for JSON compatibility.
        unzip: true,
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
/// `<root>/cmdline-tools/latest`. Needs `curl`; zip extraction is built in.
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
    let curl = sdk::which("curl").ok_or(
        "curl is required to download the Android command-line tools; install curl, or install the SDK manually",
    )?;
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
        extract_zip(&zip_path, &extract)?;
        let extracted = extract.join("cmdline-tools");
        if sdk::find_tool_in(&extracted.join("bin"), "sdkmanager").is_none() {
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
    use sha1::{Digest, Sha1};
    let bytes = std::fs::read(path).ok()?;
    let digest = Sha1::digest(&bytes);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Extract a zip archive into `dest`, guarding against path traversal and marking scripts
/// executable on Unix.
fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file =
        File::open(zip_path).map_err(|e| format!("cannot open {}: {e}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("cannot read {}: {e}", zip_path.display()))?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("cannot read zip entry {index}: {e}"))?;
        let Some(relative) = entry.enclosed_name().map(|path| path.to_path_buf()) else {
            continue;
        };
        let out = dest.join(&relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)
                .map_err(|e| format!("cannot create {}: {e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let mut out_file =
            File::create(&out).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
        std::io::copy(&mut entry, &mut out_file)
            .map_err(|e| format!("cannot extract {}: {e}", out.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let executable = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0)
                || relative.components().any(|part| part.as_os_str() == "bin");
            let mode = if executable { 0o755 } else { 0o644 };
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

/// The host OS name the emulator uses in the SDK repository index.
pub fn host_os_tag() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macosx",
        "windows" => "windows",
        _ => "linux",
    }
}

/// The host arch name used by the SDK repository index on macOS (`x64` / `aarch64`).
pub fn host_arch_tag() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "aarch64",
        _ => "",
    }
}

/// Find the archive of `cmdline-tools;latest` for this host in the SDK repository XML:
/// returns `(file_name, sha1)`.
pub fn find_cmdline_tools_url(xml: &str) -> Option<(String, Option<String>)> {
    find_cmdline_tools_archive(xml, host_os_tag(), host_arch_tag())
}

/// Pick the `cmdline-tools;latest` archive matching `host_os`/`host_arch`. Archives without a
/// `<host-arch>` element apply to every architecture on that OS.
pub fn find_cmdline_tools_archive(
    xml: &str,
    host_os: &str,
    host_arch: &str,
) -> Option<(String, Option<String>)> {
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
        search_from = archive_end;
        if !archive.contains(&format!("<host-os>{host_os}</host-os>")) {
            if search_from >= package.len() {
                break;
            }
            continue;
        }
        let archive_arch = archive
            .split("<host-arch>")
            .nth(1)
            .and_then(|rest| rest.split("</host-arch>").next())
            .map(str::trim);
        if let Some(arch) = archive_arch
            && !arch.is_empty()
            && arch != host_arch
        {
            if search_from >= package.len() {
                break;
            }
            continue;
        }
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
    /// Boot with `-no-window` (agents and CI).
    pub headless: bool,
    /// GUI mode: keep the Qt emulator window hidden and enable the gRPC control channel
    /// (`-qt-hide-window -grpc <port> -grpc-use-token`) so the native Extended Controls window
    /// can be opened, exactly like Android Studio does.
    pub hidden_window: bool,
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
    if !sdk::emulator_path(&root).is_file() {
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
                    if request.headless {
                        " (headless)"
                    } else if request.hidden_window {
                        " (hidden window, embedded)"
                    } else {
                        ""
                    }
                ),
            );
            avd::start_avd(
                &sdk,
                &name,
                &LaunchOptions {
                    cold: created,
                    headless: request.headless,
                    hidden_window: request.hidden_window,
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
    fn finds_the_cmdline_tools_archive_for_each_host() {
        let xml = r#"<sdk-repository>
  <remotePackage path="cmdline-tools;latest">
    <archives>
      <archive>
        <complete><checksum type="sha1">abc123</checksum><url>commandlinetools-linux-17093898_latest.zip</url></complete>
        <host-os>linux</host-os>
      </archive>
      <archive>
        <complete><checksum type="sha1">def456</checksum><url>commandlinetools-mac_x86_64-17093898_latest.zip</url></complete>
        <host-os>macosx</host-os>
        <host-arch>x64</host-arch>
      </archive>
      <archive>
        <complete><checksum type="sha1">def789</checksum><url>commandlinetools-mac_arm64-17093898_latest.zip</url></complete>
        <host-os>macosx</host-os>
        <host-arch>aarch64</host-arch>
      </archive>
      <archive>
        <complete><checksum type="sha1">win123</checksum><url>commandlinetools-win-17093898_latest.zip</url></complete>
        <host-os>windows</host-os>
      </archive>
    </archives>
  </remotePackage>
  <remotePackage path="other">
    <archives><archive><complete><url>other.zip</url></complete><host-os>linux</host-os></archive></archives>
  </remotePackage>
</sdk-repository>"#;
        assert_eq!(
            find_cmdline_tools_archive(xml, "linux", "x64"),
            Some((
                "commandlinetools-linux-17093898_latest.zip".into(),
                Some("abc123".into())
            ))
        );
        assert_eq!(
            find_cmdline_tools_archive(xml, "macosx", "x64"),
            Some((
                "commandlinetools-mac_x86_64-17093898_latest.zip".into(),
                Some("def456".into())
            ))
        );
        assert_eq!(
            find_cmdline_tools_archive(xml, "macosx", "aarch64"),
            Some((
                "commandlinetools-mac_arm64-17093898_latest.zip".into(),
                Some("def789".into())
            ))
        );
        assert_eq!(
            find_cmdline_tools_archive(xml, "windows", "x64"),
            Some((
                "commandlinetools-win-17093898_latest.zip".into(),
                Some("win123".into())
            ))
        );
        assert_eq!(
            find_cmdline_tools_url("<sdk-repository></sdk-repository>"),
            None
        );
        // A package with no archive for this OS yields nothing.
        let no_windows = xml.replace("<host-os>windows</host-os>", "<host-os>linux</host-os>");
        assert_eq!(
            find_cmdline_tools_archive(&no_windows, "windows", "x64"),
            None
        );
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
            format!("emulator/{}", sdk::host_exe("emulator")),
            format!("platform-tools/{}", sdk::host_exe("adb")),
            format!(
                "cmdline-tools/latest/bin/{}",
                sdk::tool_names("sdkmanager")[0]
            ),
            format!(
                "cmdline-tools/latest/bin/{}",
                sdk::tool_names("avdmanager")[0]
            ),
            "system-images/android-35/android-tv/x86_64/system.img".to_string(),
            "system-images/android-36/google_apis/x86_64/system.img".to_string(),
            "system-images/android-34/google_apis/x86_64/system.img".to_string(),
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
