//! Android Virtual Device files: listing, creating, editing, deleting, wiping and launching.
//!
//! An AVD is `<avd_home>/<name>.ini` (pointing at a folder) plus `<folder>/config.ini`.
//! We read and patch those files directly and shell out to `avdmanager` for creation and
//! deletion, exactly like Android Studio's Device Manager does underneath.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::device;
use crate::sdk::Sdk;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Avd {
    /// AVD name (the `.ini` file stem); what `-avd` / `-n` take.
    pub name: String,
    /// User-facing name (`avd.ini.displayname`, falling back to `name`).
    pub display_name: String,
    /// Directory holding `config.ini`, disk images and snapshots.
    pub dir: PathBuf,
    /// API folder from `image.sysdir.1`, e.g. `android-37.0`.
    pub api: String,
    /// System image tag, e.g. `google_apis`.
    pub tag: String,
    /// CPU ABI, e.g. `x86_64`.
    pub abi: String,
    /// `hw.ramSize` in MB (0 when unset).
    pub ram_mb: u32,
    /// `hw.cpu.ncore` (0 when unset).
    pub cores: u32,
    /// Raw `disk.dataPartition.size` value, e.g. `16G`.
    pub disk: String,
    /// `hw.device.name` (the device profile id), when set.
    pub device: String,
}

#[derive(Clone, Debug)]
pub struct CreateAvd {
    pub name: String,
    /// SDK package path, e.g. `system-images;android-37.0;google_apis;x86_64`.
    pub image: String,
    /// Device profile id from `avdmanager list device`, e.g. `pixel_8`. Empty = no profile.
    pub device: String,
    pub ram_mb: Option<u32>,
    pub cores: Option<u32>,
    pub disk_gb: Option<u32>,
}

/// Parse a `key=value` ini file, ignoring blank lines, comments and lines without `=`.
pub fn parse_ini(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            map.insert(key.trim().to_string(), value.to_string());
        }
    }
    map
}

/// Apply `updates` to ini `text`, preserving every other line and its order. Missing keys are
/// appended. Returns the new file contents.
pub fn patch_ini(text: &str, updates: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut pending: BTreeMap<&str, &str> = updates.iter().copied().collect();
    for line in &mut lines {
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if let Some(value) = pending.remove(key) {
            *line = format!("{key}={value}");
        }
    }
    for (key, value) in pending {
        lines.push(format!("{key}={value}"));
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn read_ini(path: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .map(|t| parse_ini(&t))
        .unwrap_or_default()
}

fn parse_mb(value: &str) -> u32 {
    let value = value.trim();
    let digits: String = value.chars().take_while(|c| c.is_ascii_digit()).collect();
    let n: u32 = digits.parse().unwrap_or(0);
    if value.ends_with('G') || value.ends_with('g') {
        n.saturating_mul(1024)
    } else {
        n
    }
}

/// Smoothed API label: `android-37.0` → `Android 17 (API 37.0)`.
pub fn pretty_api(api: &str) -> String {
    let level = api.trim_start_matches("android-");
    let major = level.split('.').next().unwrap_or(level);
    let version = match major {
        "33" => Some("13"),
        "34" => Some("14"),
        "35" => Some("15"),
        "36" => Some("16"),
        "37" => Some("17"),
        _ => None,
    };
    match version {
        Some(v) => format!("Android {v} (API {level})"),
        None => format!("API {level}"),
    }
}

/// Friendly tag name: `google_apis` → `Google APIs`.
pub fn pretty_tag(tag: &str) -> String {
    if let Some(rest) = tag.strip_prefix("google_apis_playstore") {
        return if rest.is_empty() {
            "Google Play".into()
        } else {
            format!("Google Play ({rest})")
        };
    }
    match tag {
        "google_apis" => "Google APIs".into(),
        "default" => "AOSP".into(),
        "android-tv" => "Android TV".into(),
        "android-desktop" => "Android Desktop".into(),
        "android-wear" | "android-wear-signed" => "Wear OS".into(),
        "android-automotive" | "android-automotive-playstore" => "Automotive".into(),
        other if other.starts_with("android-wear") || other.starts_with("android-automotive") => {
            other.to_string()
        }
        other => other.to_string(),
    }
}

fn avd_from_files(name: &str, dir: &Path) -> Avd {
    let config = read_ini(&dir.join("config.ini"));
    let get = |key: &str| config.get(key).map(String::as_str).unwrap_or("");
    // system-images/<api>/<tag>/<abi>
    let sysdir = get("image.sysdir.1").replace('\\', "/");
    let sysdir = sysdir.trim_end_matches('/');
    let sys_parts: Vec<&str> = sysdir.split('/').filter(|p| !p.is_empty()).collect();
    let (api, tag, abi) = if sys_parts.len() >= 3 && sys_parts[0] == "system-images" {
        (
            sys_parts[sys_parts.len() - 3].to_string(),
            sys_parts[sys_parts.len() - 2].to_string(),
            sys_parts[sys_parts.len() - 1].to_string(),
        )
    } else {
        (
            get("target").to_string(),
            get("tag.id").to_string(),
            get("abi.type").to_string(),
        )
    };
    let display = config
        .get("avd.ini.displayname")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| config.get("AvdId").filter(|s| !s.trim().is_empty()))
        .cloned()
        .unwrap_or_else(|| name.to_string());
    Avd {
        name: name.to_string(),
        display_name: display,
        dir: dir.to_path_buf(),
        api,
        tag,
        abi,
        ram_mb: parse_mb(get("hw.ramSize")),
        cores: get("hw.cpu.ncore").trim().parse().unwrap_or(0),
        disk: get("disk.dataPartition.size")
            .trim()
            .trim_start_matches('=')
            .to_string(),
        device: get("hw.device.name").to_string(),
    }
}

/// List every AVD in `avd_home`, sorted by name. Unreadable `.ini` files are skipped.
pub fn list_avds(avd_home: &Path) -> Vec<Avd> {
    let mut avds = Vec::new();
    let Ok(entries) = std::fs::read_dir(avd_home) else {
        return avds;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ini") || !path.is_file() {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let ini = read_ini(&path);
        let dir = ini
            .get("path")
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| avd_home.join(format!("{name}.avd")));
        if !dir.is_dir() {
            continue;
        }
        avds.push(avd_from_files(name, &dir));
    }
    avds.sort_by_key(|a| a.name.to_lowercase());
    avds
}

/// Directory of an existing AVD (`<avd_home>/<name>.avd` or the `path=` in its `.ini`).
pub fn avd_dir(sdk: &Sdk, name: &str) -> Result<PathBuf, String> {
    let ini_path = sdk.avd_home.join(format!("{name}.ini"));
    let ini = read_ini(&ini_path);
    let dir = ini
        .get("path")
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| sdk.avd_home.join(format!("{name}.avd")));
    if dir.is_dir() {
        return Ok(dir);
    }
    Err(format!(
        "AVD \"{name}\" not found in {}",
        sdk.avd_home.display()
    ))
}

/// Name of the device is restricted to letters, digits, `_`, `.` and `-`.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("name is empty".into());
    }
    if name.len() > 64 {
        return Err("name is longer than 64 characters".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err("name may only use letters, digits, '_', '.' and '-'".into());
    }
    if name.starts_with('.') {
        return Err("name may not start with '.'".into());
    }
    Ok(())
}

/// Create an AVD through `avdmanager` and patch RAM / cores / disk into its `config.ini`.
pub fn create_avd(sdk: &Sdk, request: &CreateAvd) -> Result<Avd, String> {
    validate_name(&request.name)?;
    let avdmanager = sdk.avdmanager()?;
    if sdk.avd_home.join(format!("{}.ini", request.name)).exists() {
        return Err(format!("an AVD named \"{}\" already exists", request.name));
    }
    let mut args: Vec<&str> = vec!["create", "avd", "-n", &request.name, "-k", &request.image];
    if !request.device.trim().is_empty() {
        args.push("-d");
        args.push(request.device.trim());
    }
    let output = sdk.output_with_input(avdmanager, &args, Some("no\n"))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let failed = !output.status.success()
        || combined
            .lines()
            .any(|line| line.trim_start().starts_with("Error:"));
    if failed {
        let message: Vec<&str> = combined
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('['))
            .collect();
        return Err(if message.is_empty() {
            format!("avdmanager create avd failed ({})", output.status)
        } else {
            message.join("\n")
        });
    }
    apply_options(
        sdk,
        &request.name,
        request.ram_mb,
        request.cores,
        request.disk_gb,
    )?;
    let dir = avd_dir(sdk, &request.name)?;
    Ok(avd_from_files(&request.name, &dir))
}

/// Patch hardware options of an existing AVD. `None` leaves a value untouched.
pub fn update_avd(
    sdk: &Sdk,
    name: &str,
    ram_mb: Option<u32>,
    cores: Option<u32>,
    disk_gb: Option<u32>,
) -> Result<Avd, String> {
    let dir = avd_dir(sdk, name)?;
    apply_options(sdk, name, ram_mb, cores, disk_gb)?;
    Ok(avd_from_files(name, &dir))
}

fn apply_options(
    sdk: &Sdk,
    name: &str,
    ram_mb: Option<u32>,
    cores: Option<u32>,
    disk_gb: Option<u32>,
) -> Result<(), String> {
    let dir = avd_dir(sdk, name)?;
    let path = dir.join("config.ini");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut updates: Vec<(String, String)> = Vec::new();
    if let Some(ram) = ram_mb {
        if !(256..=262_144).contains(&ram) {
            return Err("RAM must be between 256 and 262144 MB".into());
        }
        updates.push(("hw.ramSize".into(), ram.to_string()));
    }
    if let Some(n) = cores {
        if !(1..=64).contains(&n) {
            return Err("cores must be between 1 and 64".into());
        }
        updates.push(("hw.cpu.ncore".into(), n.to_string()));
    }
    if let Some(gb) = disk_gb {
        if !(1..=2048).contains(&gb) {
            return Err("internal storage must be between 1 and 2048 GB".into());
        }
        updates.push(("disk.dataPartition.size".into(), format!("{gb}G")));
    }
    if updates.is_empty() {
        return Ok(());
    }
    let refs: Vec<(&str, &str)> = updates
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let patched = patch_ini(&text, &refs);
    std::fs::write(&path, patched).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Delete an AVD with `avdmanager delete avd`; falls back to removing its files.
pub fn delete_avd(sdk: &Sdk, name: &str) -> Result<(), String> {
    let dir = avd_dir(sdk, name)?;
    if let Ok(avdmanager) = sdk.avdmanager()
        && let Ok(output) =
            sdk.output_with_input(avdmanager, &["delete", "avd", "-n", name], Some("no\n"))
        && output.status.success()
    {
        return Ok(());
    }
    // Fallback: remove the folder and its .ini.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(sdk.avd_home.join(format!("{name}.ini")));
    Ok(())
}

/// Wipe user data and snapshots without booting: removes `userdata-qemu.img*`, `cache.img*`
/// and the `snapshots/` folder. The next boot starts from a fresh data partition.
pub fn wipe_avd(sdk: &Sdk, name: &str) -> Result<Vec<String>, String> {
    if let Some(serial) = device::serial_for_avd(sdk, name) {
        return Err(format!(
            "AVD \"{name}\" is running on {serial}; stop it before wiping data"
        ));
    }
    let dir = avd_dir(sdk, name)?;
    let mut removed = Vec::new();
    let entries =
        std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let is_data = file_name.starts_with("userdata-qemu.img")
            || file_name.starts_with("cache.img")
            || file_name.starts_with("encryptionkey.img")
            || file_name == "bootcompleted.ini"
            || file_name == "hardware-qemu.ini";
        if !is_data {
            continue;
        }
        let ok = if path.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        if ok {
            removed.push(file_name);
        }
    }
    let snapshots = dir.join("snapshots");
    if snapshots.is_dir() && std::fs::remove_dir_all(&snapshots).is_ok() {
        removed.push("snapshots/".to_string());
    }
    Ok(removed)
}

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    /// Boot without loading a snapshot (`-no-snapshot-load`).
    pub cold: bool,
    /// Boot without a window (`-no-window`), for agents and CI using the headless emulator binary.
    pub headless: bool,
    /// GUI mode: use the normal emulator binary with its Qt window hidden (`-qt-hide-window`)
    /// and enable the gRPC control endpoint on loopback with token authentication. That is how
    /// Android Studio opens the emulator's native Extended Controls window for its own UI.
    pub hidden_window: bool,
    /// Extra emulator flags.
    pub extra: Vec<String>,
}

/// Whether a process id still refers to a live process (zombies count as dead on Linux).
fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            && let Some(close) = stat.rfind(')')
            && let Some(state) = stat[close + 1..].split_whitespace().next()
        {
            return state != "Z";
        }
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: kill(pid, 0) only probes process existence.
        unsafe { kill(pid as i32, 0) == 0 }
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
            fn GetExitCodeProcess(handle: *mut core::ffi::c_void, code: *mut u32) -> i32;
            fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: Win32 calls with a valid handle and out pointer; handle closed afterwards.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok != 0 && code == STILL_ACTIVE
        }
    }
}

/// Remove emulator lock files left behind by a crashed or killed instance, and report a live
/// lock pid (an instance that is still starting). A zombie child used to keep its pid in
/// `hardware-qemu.ini.lock`, which made the next start fail with "Running multiple emulators
/// with the same AVD".
fn resolve_lock(dir: &Path) -> Result<(), String> {
    let hw_lock = dir.join("hardware-qemu.ini.lock");
    let multi_lock = dir.join("multiinstance.lock");
    if let Ok(bytes) = std::fs::read(&hw_lock) {
        let pid: u32 = bytes
            .split(|byte| *byte == 0 || *byte == b'\n' || *byte == b'\r')
            .next()
            .and_then(|part| std::str::from_utf8(part).ok())
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0);
        if pid > 0 && process_alive(pid) {
            return Err(format!(
                "AVD is already starting or running (pid {pid}); wait for it or stop it first"
            ));
        }
        let _ = std::fs::remove_file(&hw_lock);
        let _ = std::fs::remove_file(&multi_lock);
    } else if multi_lock.exists() {
        // No pid lock, only a leftover second lock from a crash.
        let _ = std::fs::remove_file(&multi_lock);
    }
    Ok(())
}

/// Reserve a free localhost TCP port for the emulator gRPC endpoint.
fn free_grpc_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|listener| listener.local_addr().ok())
        .map(|addr| addr.port())
}

/// Start an AVD in the background (detached process group; output discarded).
pub fn start_avd(sdk: &Sdk, name: &str, options: &LaunchOptions) -> Result<u32, String> {
    let dir = avd_dir(sdk, name)?;
    if let Some(serial) = device::serial_for_avd(sdk, name) {
        return Err(format!("AVD \"{name}\" is already running on {serial}"));
    }
    if !options.extra.iter().any(|flag| flag == "-read-only") {
        resolve_lock(&dir).map_err(|error| format!("AVD \"{name}\": {error}"))?;
    }
    let mut cmd = sdk.command(&sdk.emulator, &[]);
    cmd.arg("-avd").arg(name);
    if options.cold {
        cmd.arg("-no-snapshot-load");
    }
    if options.headless {
        cmd.arg("-no-window").arg("-no-audio").arg("-no-boot-anim");
    }
    if options.hidden_window {
        // Same setup as Android Studio's Running Devices: no visible emulator window, but the
        // Qt UI lives so its native Extended Controls window can be opened over gRPC.
        cmd.arg("-qt-hide-window");
        if let Some(port) = free_grpc_port() {
            cmd.arg("-grpc")
                .arg(port.to_string())
                .arg("-grpc-use-token");
        }
    }
    for extra in &options.extra {
        cmd.arg(extra);
    }
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start emulator for \"{name}\": {e}"))?;
    let pid = child.id();
    // Reap the emulator when it exits. Without this, a stopped or crashed emulator stays a
    // zombie child of the GUI, and its pid in hardware-qemu.ini.lock blocks the next start.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// Stop a running AVD through the emulator console (`adb emu kill`).
pub fn stop_avd(sdk: &Sdk, name: &str) -> Result<String, String> {
    let serial = device::serial_for_avd(sdk, name)
        .ok_or_else(|| format!("AVD \"{name}\" is not running"))?;
    device::emu_kill(sdk, &serial)?;
    Ok(serial)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SnapshotInfo {
    pub name: String,
    pub bytes: u64,
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            total += if p.is_dir() {
                dir_size(&p)
            } else {
                entry.metadata().map(|m| m.len()).unwrap_or(0)
            };
        }
    }
    total
}

/// Clone an AVD's configuration into a new AVD: copies `config.ini` and the other small files
/// but leaves out user data, caches, snapshots and lock files, so the clone starts fresh.
pub fn clone_avd(sdk: &Sdk, name: &str, new_name: &str) -> Result<Avd, String> {
    validate_name(new_name)?;
    if name == new_name {
        return Err("the new name is the same as the old name".into());
    }
    let source_dir = avd_dir(sdk, name)?;
    if sdk.avd_home.join(format!("{new_name}.ini")).exists() {
        return Err(format!("an AVD named \"{new_name}\" already exists"));
    }
    let new_dir = sdk.avd_home.join(format!("{new_name}.avd"));
    if new_dir.exists() {
        return Err(format!("{} already exists", new_dir.display()));
    }
    let clean_up = |new_dir: &Path, ini: &Path| {
        let _ = std::fs::remove_dir_all(new_dir);
        let _ = std::fs::remove_file(ini);
    };
    let new_ini = sdk.avd_home.join(format!("{new_name}.ini"));
    std::fs::create_dir_all(&new_dir)
        .map_err(|e| format!("cannot create {}: {e}", new_dir.display()))?;
    let skip = |file_name: &str| {
        file_name == "snapshots"
            || file_name == "hardware-qemu.ini"
            || file_name == "hardware-qemu.ini.lock"
            || file_name == "bootcompleted.ini"
            || file_name == "modem_simulator"
            || file_name.starts_with("userdata-qemu.img")
            || file_name.starts_with("cache.img")
            || file_name.starts_with("encryptionkey.img")
            || file_name.ends_with(".lock")
    };
    let copy_result = (|| -> Result<(), String> {
        for entry in std::fs::read_dir(&source_dir)
            .map_err(|e| format!("cannot read {}: {e}", source_dir.display()))?
        {
            let entry = entry.map_err(|e| format!("cannot read {}: {e}", source_dir.display()))?;
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if skip(&file_name) || entry.path().is_dir() {
                continue;
            }
            std::fs::copy(entry.path(), new_dir.join(&file_name))
                .map_err(|e| format!("cannot copy {file_name}: {e}"))?;
        }
        let source_config = read_ini(&source_dir.join("config.ini"));
        let old_display = source_config
            .get("avd.ini.displayname")
            .cloned()
            .or_else(|| source_config.get("AvdId").cloned())
            .unwrap_or_else(|| name.to_string());
        let display = format!("{old_display} copy");
        let config_path = new_dir.join("config.ini");
        let config_text = std::fs::read_to_string(&config_path).unwrap_or_default();
        let patched = patch_ini(
            &config_text,
            &[("AvdId", new_name), ("avd.ini.displayname", &display)],
        );
        std::fs::write(&config_path, patched)
            .map_err(|e| format!("cannot write config.ini: {e}"))?;

        let source_ini = read_ini(&sdk.avd_home.join(format!("{name}.ini")));
        let target = source_ini.get("target").map(String::as_str).unwrap_or("");
        let ini_text = format!(
            "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{new_name}.avd\ntarget={target}\n",
            new_dir.display()
        );
        std::fs::write(&new_ini, ini_text)
            .map_err(|e| format!("cannot write {new_name}.ini: {e}"))?;
        Ok(())
    })();
    if let Err(error) = copy_result {
        clean_up(&new_dir, &new_ini);
        return Err(error);
    }
    Ok(avd_from_files(new_name, &new_dir))
}

/// Directory of the SDK device-frame skin for an AVD (`skin.path`, `skin.name` or
/// `hw.device.name` looked up under `<sdk>/skins`), when it exists and has a `layout` file.
pub fn skin_dir(sdk: &Sdk, name: &str) -> Option<PathBuf> {
    let dir = avd_dir(sdk, name).ok()?;
    let config = read_ini(&dir.join("config.ini"));
    if let Some(path) = config.get("skin.path").filter(|p| !p.trim().is_empty()) {
        let path = PathBuf::from(path.trim());
        if path.join("layout").is_file() {
            return Some(path);
        }
    }
    for key in ["skin.name", "hw.device.name"] {
        if let Some(skin) = config.get(key).map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let path = sdk.root.join("skins").join(skin);
            if path.join("layout").is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// Snapshots saved in an AVD's `snapshots/` folder (works while stopped; the folder is also
/// present while running).
pub fn avd_snapshots(sdk: &Sdk, name: &str) -> Result<Vec<SnapshotInfo>, String> {
    let dir = avd_dir(sdk, name)?.join("snapshots");
    let mut snapshots = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(snapshots);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let snap_name = entry.file_name().to_string_lossy().into_owned();
        snapshots.push(SnapshotInfo {
            name: snap_name,
            bytes: dir_size(&path),
        });
    }
    snapshots.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(snapshots)
}

/// Delete one snapshot folder from a stopped AVD.
pub fn delete_snapshot(sdk: &Sdk, name: &str, snapshot: &str) -> Result<(), String> {
    if snapshot.is_empty()
        || snapshot.starts_with('.')
        || !snapshot
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("invalid snapshot name".into());
    }
    if let Some(serial) = device::serial_for_avd(sdk, name) {
        return Err(format!(
            "AVD \"{name}\" is running on {serial}; stop it before deleting snapshots"
        ));
    }
    let snapshots_dir = avd_dir(sdk, name)?.join("snapshots");
    let target = snapshots_dir.join(snapshot);
    if !target.is_dir() {
        let existing: Vec<String> = avd_snapshots(sdk, name)?
            .into_iter()
            .map(|s| s.name)
            .collect();
        return Err(format!(
            "snapshot \"{snapshot}\" not found (have: {})",
            if existing.is_empty() {
                "none".to_string()
            } else {
                existing.join(", ")
            }
        ));
    }
    std::fs::remove_dir_all(&target).map_err(|e| format!("cannot delete {}: {e}", target.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn fake_sdk(home: &Path) -> Sdk {
        std::fs::create_dir_all(home.join("emulator")).unwrap();
        std::fs::write(crate::sdk::emulator_path(home), b"x").unwrap();
        let mut sdk = Sdk::from_root(home).unwrap();
        sdk.avd_home = home.to_path_buf();
        sdk
    }

    #[test]
    fn clones_configuration_without_user_data_or_snapshots() {
        let tmp = env::temp_dir().join(format!("avd-core-clone-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sdk = fake_sdk(&tmp);
        let src = tmp.join("Original.avd");
        std::fs::create_dir_all(src.join("snapshots/default_boot")).unwrap();
        std::fs::write(
            tmp.join("Original.ini"),
            format!(
                "path={}\npath.rel=avd/Original.avd\ntarget=android-36\n",
                src.display()
            ),
        )
        .unwrap();
        std::fs::write(
            src.join("config.ini"),
            "AvdId=Original\navd.ini.displayname=Original Phone\nhw.ramSize=2048\n",
        )
        .unwrap();
        std::fs::write(src.join("userdata-qemu.img"), b"huge user data").unwrap();
        std::fs::write(src.join("cache.img"), b"cache").unwrap();
        std::fs::write(src.join("hardware-qemu.ini"), b"generated").unwrap();
        std::fs::write(src.join("AVD.conf"), b"misc").unwrap();
        std::fs::write(src.join("snapshots/default_boot/ram.bin"), b"snap").unwrap();

        let cloned = clone_avd(&sdk, "Original", "Copy_1").unwrap();
        assert_eq!(cloned.name, "Copy_1");
        assert_eq!(cloned.display_name, "Original Phone copy");
        assert_eq!(cloned.ram_mb, 2048);
        assert_eq!(cloned.api, ""); // config had no image.sysdir
        let copy_dir = tmp.join("Copy_1.avd");
        assert!(copy_dir.join("config.ini").is_file());
        assert!(copy_dir.join("AVD.conf").is_file());
        assert!(!copy_dir.join("userdata-qemu.img").exists());
        assert!(!copy_dir.join("cache.img").exists());
        assert!(!copy_dir.join("hardware-qemu.ini").exists());
        assert!(!copy_dir.join("snapshots").exists());
        let ini = std::fs::read_to_string(tmp.join("Copy_1.ini")).unwrap();
        assert!(ini.contains(&format!("path={}", copy_dir.display())));
        assert!(ini.contains("path.rel=avd/Copy_1.avd"));
        assert!(ini.contains("target=android-36"));
        let config = std::fs::read_to_string(copy_dir.join("config.ini")).unwrap();
        assert!(config.contains("AvdId=Copy_1"));
        assert!(config.contains("avd.ini.displayname=Original Phone copy"));

        // Cloning onto an existing name fails, as does an invalid name.
        assert!(clone_avd(&sdk, "Original", "Copy_1").is_err());
        assert!(clone_avd(&sdk, "Original", "bad name").is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lists_and_deletes_snapshots_from_a_stopped_avd() {
        let tmp = env::temp_dir().join(format!("avd-core-snap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sdk = fake_sdk(&tmp);
        let dir = tmp.join("Demo.avd");
        std::fs::create_dir_all(dir.join("snapshots/quick")).unwrap();
        std::fs::create_dir_all(dir.join("snapshots/default_boot")).unwrap();
        std::fs::write(tmp.join("Demo.ini"), format!("path={}\n", dir.display())).unwrap();
        std::fs::write(dir.join("config.ini"), "AvdId=Demo\n").unwrap();
        std::fs::write(dir.join("snapshots/quick/ram.bin"), vec![0u8; 10]).unwrap();
        std::fs::write(dir.join("snapshots/default_boot/ram.bin"), vec![0u8; 3]).unwrap();

        let snaps = avd_snapshots(&sdk, "Demo").unwrap();
        assert_eq!(
            snaps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["default_boot", "quick"]
        );
        assert_eq!(snaps[0].bytes, 3);
        assert_eq!(snaps[1].bytes, 10);

        delete_snapshot(&sdk, "Demo", "quick").unwrap();
        assert!(!dir.join("snapshots/quick").exists());
        let error = delete_snapshot(&sdk, "Demo", "quick").unwrap_err();
        assert!(
            error.contains("not found") && error.contains("default_boot"),
            "{error}"
        );
        assert!(delete_snapshot(&sdk, "Demo", "../config.ini").is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn finds_the_skin_directory_for_an_avd() {
        let tmp = env::temp_dir().join(format!("avd-core-skin-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sdk = fake_sdk(&tmp);
        let avd_dir = tmp.join("Demo.avd");
        std::fs::create_dir_all(&avd_dir).unwrap();
        std::fs::write(
            tmp.join("Demo.ini"),
            format!("path={}\n", avd_dir.display()),
        )
        .unwrap();
        std::fs::write(avd_dir.join("config.ini"), "skin.name=pixel_demo\n").unwrap();
        assert_eq!(skin_dir(&sdk, "Demo"), None, "no skins folder yet");
        let skin = tmp.join("skins/pixel_demo");
        std::fs::create_dir_all(&skin).unwrap();
        std::fs::write(skin.join("layout"), "parts { }\n").unwrap();
        assert_eq!(skin_dir(&sdk, "Demo"), Some(skin.clone()));
        // An explicit skin.path pointing at another skin wins.
        let custom = tmp.join("custom-skin");
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(custom.join("layout"), "parts { }\n").unwrap();
        std::fs::write(
            avd_dir.join("config.ini"),
            format!("skin.name=pixel_demo\nskin.path={}\n", custom.display()),
        )
        .unwrap();
        assert_eq!(skin_dir(&sdk, "Demo"), Some(custom));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parse_ini_handles_comments_blanks_and_values_with_equals() {
        let text = "# comment\n\nAvdId=Pixel_10\nhw.device.hash2=MD5:abc=def\nportrait=yes\n";
        let map = parse_ini(text);
        assert_eq!(map["AvdId"], "Pixel_10");
        assert_eq!(map["hw.device.hash2"], "MD5:abc=def");
        assert_eq!(map.len(), 3);
    }

    #[test]
    fn patch_ini_preserves_order_and_appends_missing_keys() {
        let text = "AvdId=X\nhw.ramSize=2048\nshowDeviceFrame=yes\n";
        let out = patch_ini(text, &[("hw.ramSize", "4096"), ("hw.cpu.ncore", "4")]);
        assert_eq!(
            out,
            "AvdId=X\nhw.ramSize=4096\nshowDeviceFrame=yes\nhw.cpu.ncore=4\n"
        );
        // Re-patching an existing value never duplicates it.
        let again = patch_ini(&out, &[("hw.cpu.ncore", "8")]);
        assert_eq!(again.matches("hw.cpu.ncore").count(), 1);
        assert!(again.contains("hw.cpu.ncore=8"));
    }

    #[test]
    fn pretty_labels() {
        assert_eq!(pretty_api("android-37.0"), "Android 17 (API 37.0)");
        assert_eq!(pretty_api("android-34"), "Android 14 (API 34)");
        assert_eq!(pretty_tag("google_apis"), "Google APIs");
        assert_eq!(pretty_tag("google_apis_playstore"), "Google Play");
        assert_eq!(pretty_tag("default"), "AOSP");
    }

    #[test]
    fn parse_mb_reads_plain_numbers_and_gigabytes() {
        assert_eq!(parse_mb("6144"), 6144);
        assert_eq!(parse_mb("2048M"), 2048);
        assert_eq!(parse_mb("4G"), 4096);
        assert_eq!(parse_mb(""), 0);
    }

    #[test]
    fn names_are_validated() {
        assert!(validate_name("Pixel_8_API_35").is_ok());
        assert!(validate_name("my-avd.1").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("has space").is_err());
        assert!(validate_name(".hidden").is_err());
        assert!(validate_name("semi;colon").is_err());
    }

    #[test]
    fn list_avds_reads_real_layout_from_a_fake_home() {
        let tmp = env::temp_dir().join(format!("avd-core-list-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("Demo.avd");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            tmp.join("Demo.ini"),
            format!(
                "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/Demo.avd\ntarget=android-36\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("config.ini"),
            "AvdId=Demo\navd.ini.displayname=Demo Phone\nhw.ramSize=4096\nhw.cpu.ncore=4\n\
             disk.dataPartition.size=8G\nimage.sysdir.1=system-images/android-36/google_apis/x86_64/\n\
             hw.device.name=pixel_8\n",
        )
        .unwrap();
        // An ini whose folder is missing is skipped, and non-ini files are ignored.
        std::fs::write(tmp.join("Gone.ini"), "path=/nonexistent/Gone.avd\n").unwrap();
        std::fs::write(tmp.join("notes.txt"), "ignore me").unwrap();

        let avds = list_avds(&tmp);
        assert_eq!(avds.len(), 1);
        let avd = &avds[0];
        assert_eq!(avd.name, "Demo");
        assert_eq!(avd.display_name, "Demo Phone");
        assert_eq!(avd.api, "android-36");
        assert_eq!(avd.tag, "google_apis");
        assert_eq!(avd.abi, "x86_64");
        assert_eq!(avd.ram_mb, 4096);
        assert_eq!(avd.cores, 4);
        assert_eq!(avd.disk, "8G");
        assert_eq!(avd.device, "pixel_8");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn clears_stale_emulator_locks_but_keeps_live_ones() {
        let tmp = env::temp_dir().join(format!("avd-core-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // A lock recording a pid that cannot exist is stale and removed with multiinstance.lock.
        std::fs::write(tmp.join("hardware-qemu.ini.lock"), "4294967290\0").unwrap();
        std::fs::write(tmp.join("multiinstance.lock"), b"").unwrap();
        resolve_lock(&tmp).expect("stale lock cleared");
        assert!(!tmp.join("hardware-qemu.ini.lock").exists());
        assert!(!tmp.join("multiinstance.lock").exists());
        // A lock held by the current (alive) process refuses the start and leaves the files.
        std::fs::write(
            tmp.join("hardware-qemu.ini.lock"),
            format!("{}\0", std::process::id()),
        )
        .unwrap();
        std::fs::write(tmp.join("multiinstance.lock"), b"").unwrap();
        assert!(resolve_lock(&tmp).is_err());
        assert!(tmp.join("hardware-qemu.ini.lock").exists());
        // A leftover multiinstance.lock without a pid lock is removed too.
        std::fs::remove_file(tmp.join("hardware-qemu.ini.lock")).unwrap();
        resolve_lock(&tmp).expect("orphan multiinstance lock cleared");
        assert!(!tmp.join("multiinstance.lock").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
