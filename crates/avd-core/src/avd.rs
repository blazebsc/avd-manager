//! Android Virtual Device files: listing, creating, editing, deleting, wiping and launching.
//!
//! An AVD is `<avd_home>/<name>.ini` (pointing at a folder) plus `<folder>/config.ini`.
//! We read and patch those files directly and shell out to `avdmanager` for creation and
//! deletion, exactly like Android Studio's Device Manager does underneath.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::device;
use crate::sdk::Sdk;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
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
    let sysdir = get("image.sysdir.1").trim_end_matches('/');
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
    /// Boot without a window (`-no-window`), for agents and CI.
    pub headless: bool,
    /// Extra emulator flags.
    pub extra: Vec<String>,
}

/// Start an AVD in the background (detached process group; output discarded).
pub fn start_avd(sdk: &Sdk, name: &str, options: &LaunchOptions) -> Result<u32, String> {
    avd_dir(sdk, name)?;
    if let Some(serial) = device::serial_for_avd(sdk, name) {
        return Err(format!("AVD \"{name}\" is already running on {serial}"));
    }
    let mut cmd = sdk.command(&sdk.emulator, &[]);
    cmd.arg("-avd").arg(name);
    if options.cold {
        cmd.arg("-no-snapshot-load");
    }
    if options.headless {
        cmd.arg("-no-window").arg("-no-audio").arg("-no-boot-anim");
    }
    for extra in &options.extra {
        cmd.arg(extra);
    }
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.process_group(0);
    let child = cmd
        .spawn()
        .map_err(|e| format!("could not start emulator for \"{name}\": {e}"))?;
    Ok(child.id())
}

/// Stop a running AVD through the emulator console (`adb emu kill`).
pub fn stop_avd(sdk: &Sdk, name: &str) -> Result<String, String> {
    let serial = device::serial_for_avd(sdk, name)
        .ok_or_else(|| format!("AVD \"{name}\" is not running"))?;
    device::emu_kill(sdk, &serial)?;
    Ok(serial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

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
}
