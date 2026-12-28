//! Locating the Android SDK and running its command-line tools.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Extra directories added in front of the inherited `PATH` for child processes, so
/// `avdmanager` still finds `java` when the GUI is launched from a desktop entry.
/// Directories put in front of `PATH` for SDK tools, so `sdkmanager`/`avdmanager` find
/// `java` even when the GUI was started from a desktop launcher with a minimal `PATH`.
fn extra_path_dirs() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/usr/sbin"),
            PathBuf::from("/sbin"),
        ]
    } else if cfg!(windows) {
        vec![
            PathBuf::from(r"C:\Program Files\Android\Android Studio\jbr\bin"),
            PathBuf::from(r"C:\Program Files\Android\Android Studio\jre\bin"),
        ]
    } else {
        vec![
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/usr/sbin"),
            PathBuf::from("/sbin"),
            PathBuf::from("/opt/android-studio/jbr/bin"),
        ]
    }
}

#[derive(Clone, Debug)]
pub struct Sdk {
    /// SDK root (`$ANDROID_HOME`).
    pub root: PathBuf,
    /// `emulator/emulator` inside the root.
    pub emulator: PathBuf,
    /// `cmdline-tools/.../bin/avdmanager`, if installed.
    pub avdmanager: Option<PathBuf>,
    /// `cmdline-tools/.../bin/sdkmanager`, if installed.
    pub sdkmanager: Option<PathBuf>,
    /// `platform-tools/adb`, if installed.
    pub adb: Option<PathBuf>,
    /// Directory holding `<name>.ini` and `<name>.avd`.
    pub avd_home: PathBuf,
}

/// The current user's home directory (`HOME` on Unix, `USERPROFILE` on Windows).
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let drive = env::var_os("HOMEDRIVE")?;
                let path = env::var_os("HOMEPATH")?;
                let mut full = std::ffi::OsString::from(drive);
                full.push(path);
                Some(PathBuf::from(full))
            })
    }
    #[cfg(not(windows))]
    {
        env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

/// Executable file name for `name` on this platform (`emulator.exe`/`adb.exe` on Windows).
pub fn host_exe(name: &str) -> String {
    if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Candidate file names for an SDK command-line tool (`avdmanager.bat` first on Windows).
pub fn tool_names(tool: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            format!("{tool}.bat"),
            format!("{tool}.exe"),
            format!("{tool}.cmd"),
            tool.to_string(),
        ]
    } else {
        vec![tool.to_string()]
    }
}

/// First existing candidate of a command-line tool inside `dir`.
pub fn find_tool_in(dir: &Path, tool: &str) -> Option<PathBuf> {
    tool_names(tool)
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// Look up a program on `PATH` (using `PATHEXT` on Windows).
pub fn which(program: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    let names: Vec<String> = if cfg!(windows) && Path::new(program).extension().is_none() {
        let pathext = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        let mut names = vec![program.to_string()];
        for ext in pathext.split(';').filter(|ext| !ext.is_empty()) {
            names.push(format!("{program}{}", ext.to_ascii_lowercase()));
        }
        names
    } else {
        vec![program.to_string()]
    };
    for dir in env::split_paths(&path) {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// `cmdline-tools/latest/bin/<tool>`, else the highest-numbered `cmdline-tools/*`, else
/// the legacy `tools/bin/<tool>`.
pub(crate) fn cmdline_tool(root: &Path, tool: &str) -> Option<PathBuf> {
    let latest = root.join("cmdline-tools").join("latest").join("bin");
    if let Some(path) = find_tool_in(&latest, tool) {
        return Some(path);
    }
    let mut found: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("cmdline-tools")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "latest" {
                continue;
            }
            let bin = entry.path().join("bin");
            if let Some(path) = find_tool_in(&bin, tool) {
                found.push((version_key(&name), path));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some((_, path)) = found.pop() {
        return Some(path);
    }
    find_tool_in(&root.join("tools").join("bin"), tool)
}

/// Where the SDK lives when no environment variable says otherwise, following each
/// platform's Android Studio convention.
pub fn default_sdk_root() -> PathBuf {
    for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(value) = env::var_os(key).filter(|v| !v.is_empty()) {
            return PathBuf::from(value);
        }
    }
    if cfg!(target_os = "macos")
        && let Some(home) = home_dir()
    {
        return home.join("Library/Android/sdk");
    }
    if cfg!(windows) {
        if let Some(local) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(local).join("Android").join("Sdk");
        }
        if let Some(home) = home_dir() {
            return home.join("AppData/Local/Android/Sdk");
        }
    }
    if let Some(home) = home_dir() {
        return home.join("Android/Sdk");
    }
    PathBuf::from("android-sdk")
}

/// Root of the emulator binary inside an SDK root.
pub fn emulator_path(root: &Path) -> PathBuf {
    root.join("emulator").join(host_exe("emulator"))
}

/// Root of the adb binary inside an SDK root.
pub fn adb_path(root: &Path) -> PathBuf {
    root.join("platform-tools").join(host_exe("adb"))
}

fn version_key(name: &str) -> Vec<u32> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect()
}

/// Default AVD directory (`$ANDROID_AVD_HOME`, else `$ANDROID_USER_HOME/avd` or
/// `~/.android/avd`).
pub fn default_avd_home() -> PathBuf {
    auto_avd_home()
}

fn auto_avd_home() -> PathBuf {
    if let Some(dir) = env::var_os("ANDROID_AVD_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let user_home = env::var_os("ANDROID_USER_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".android")));
    match user_home {
        Some(dir) => dir.join("avd"),
        None => PathBuf::from(".android/avd"),
    }
}

impl Sdk {
    /// Find the SDK from `ANDROID_HOME`, `ANDROID_SDK_ROOT`, `emulator` on `PATH`, or the
    /// usual install locations. A root counts only if it contains `emulator/emulator`.
    pub fn discover() -> Option<Sdk> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Some(value) = env::var_os(key).filter(|v| !v.is_empty()) {
                candidates.push(PathBuf::from(value));
            }
        }
        if let Some(emulator) = which("emulator")
            && let Some(root) = emulator.parent().and_then(Path::parent)
        {
            candidates.push(root.to_path_buf());
        }
        if let Some(home) = home_dir() {
            if cfg!(target_os = "macos") {
                candidates.push(home.join("Library/Android/sdk"));
            }
            if cfg!(windows) {
                if let Some(local) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
                    candidates.push(PathBuf::from(local).join("Android/Sdk"));
                }
                candidates.push(home.join("AppData/Local/Android/Sdk"));
            }
            candidates.push(home.join("Android/Sdk"));
            candidates.push(home.join("Android/sdk"));
            candidates.push(home.join("android-sdk"));
        }
        candidates.push(PathBuf::from("/opt/android-sdk"));
        candidates.push(PathBuf::from("/opt/android/Sdk"));
        for root in candidates {
            if let Some(sdk) = Sdk::from_root(&root) {
                return Some(sdk);
            }
        }
        None
    }

    /// Build an `Sdk` for an explicit root. Returns `None` when `emulator/emulator` is
    /// missing there.
    pub fn from_root(root: &Path) -> Option<Sdk> {
        let emulator = emulator_path(root);
        if !emulator.is_file() {
            return None;
        }
        let adb = adb_path(root);
        Some(Sdk {
            root: root.to_path_buf(),
            emulator,
            avdmanager: cmdline_tool(root, "avdmanager"),
            sdkmanager: cmdline_tool(root, "sdkmanager"),
            adb: adb.is_file().then_some(adb).or_else(|| which("adb")),
            avd_home: auto_avd_home(),
        })
    }

    /// Build an `Sdk` for `root` even when the emulator itself is not installed yet (as long
    /// as `root` has at least one SDK tool). Used while setting up a fresh SDK.
    pub fn partial(root: &Path) -> Option<Sdk> {
        let emulator = emulator_path(root);
        let avdmanager = cmdline_tool(root, "avdmanager");
        let sdkmanager = cmdline_tool(root, "sdkmanager");
        let adb = adb_path(root);
        if avdmanager.is_none() && sdkmanager.is_none() && !emulator.is_file() {
            return None;
        }
        Some(Sdk {
            root: root.to_path_buf(),
            emulator,
            avdmanager,
            sdkmanager,
            adb: adb.is_file().then_some(adb).or_else(|| which("adb")),
            avd_home: auto_avd_home(),
        })
    }

    pub fn avdmanager(&self) -> Result<&Path, String> {
        self.avdmanager.as_deref().ok_or_else(|| {
            format!(
                "avdmanager not found under {} (install \"cmdline-tools;latest\" with sdkmanager)",
                self.root.display()
            )
        })
    }

    pub fn sdkmanager(&self) -> Result<&Path, String> {
        self.sdkmanager
            .as_deref()
            .ok_or_else(|| format!("sdkmanager not found under {}", self.root.display()))
    }

    pub fn adb(&self) -> Result<&Path, String> {
        self.adb.as_deref().ok_or_else(|| {
            format!(
                "adb not found under {}/platform-tools (install \"platform-tools\")",
                self.root.display()
            )
        })
    }

    /// A `Command` for an SDK tool with the SDK environment filled in.
    pub fn command(&self, exe: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .env("ANDROID_HOME", &self.root)
            .env("ANDROID_SDK_ROOT", &self.root)
            .env("ANDROID_AVD_HOME", &self.avd_home);
        let mut dirs = extra_path_dirs();
        if let Some(home) = home_dir() {
            dirs.push(home.join("Applications/Android Studio.app/Contents/jbr/Contents/Home/bin"));
        }
        if let Some(path) = env::var_os("PATH") {
            dirs.extend(env::split_paths(&path));
        }
        if let Ok(joined) = env::join_paths(dirs) {
            cmd.env("PATH", joined);
        }
        cmd
    }

    /// Run a tool and return its combined stdout+stderr on success.
    pub fn run(&self, exe: &Path, args: &[&str]) -> Result<String, String> {
        self.run_with_input(exe, args, None)
    }

    /// Run a tool feeding `input` on stdin; returns trimmed stdout on success.
    pub fn run_with_input(
        &self,
        exe: &Path,
        args: &[&str],
        input: Option<&str>,
    ) -> Result<String, String> {
        let output = self.output_with_input(exe, args, input)?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        } else {
            Err(describe_failure(exe, &output))
        }
    }

    pub fn output_with_input(
        &self,
        exe: &Path,
        args: &[&str],
        input: Option<&str>,
    ) -> Result<Output, String> {
        use std::io::Write;
        use std::process::Stdio;
        let mut cmd = self.command(exe, args);
        if input.is_some() {
            cmd.stdin(Stdio::piped());
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not run {}: {e}", exe.display()))?;
        if let Some(input) = input
            && let Some(mut stdin) = child.stdin.take()
        {
            // The child may exit before reading everything; that is fine.
            let _ = stdin.write_all(input.as_bytes());
        }
        child
            .wait_with_output()
            .map_err(|e| format!("{} did not finish: {e}", exe.display()))
    }
}

/// Human-readable failure text from a non-zero `Output`.
pub fn describe_failure(exe: &Path, output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut parts: Vec<&str> = Vec::new();
    if !stdout.trim().is_empty() {
        parts.push(stdout.trim());
    }
    if !stderr.trim().is_empty() && stderr.trim() != stdout.trim() {
        parts.push(stderr.trim());
    }
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if parts.is_empty() {
        format!("{name} exited with {}", output.status)
    } else {
        format!("{name} failed: {}", parts.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_key_orders_numerically() {
        assert!(version_key("16.0") > version_key("9.0"));
        assert_eq!(version_key("12.0"), vec![12, 0]);
        assert!(version_key("latest").is_empty());
    }

    #[test]
    fn from_root_requires_the_emulator_binary() {
        let tmp = env::temp_dir().join(format!("avd-core-sdk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("emulator")).unwrap();
        assert!(Sdk::from_root(&tmp).is_none());
        let emulator = emulator_path(&tmp);
        std::fs::write(&emulator, b"#!/bin/sh\n").unwrap();
        let sdk = Sdk::from_root(&tmp).expect("emulator present");
        assert_eq!(sdk.emulator, emulator);
        assert!(sdk.avdmanager.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn partial_sdk_exposes_cmdline_tools_before_the_emulator_exists() {
        let tmp = env::temp_dir().join(format!("avd-core-partial-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(Sdk::partial(&tmp).is_none());
        let bin = tmp.join("cmdline-tools/latest/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let sdkmanager = bin.join(&tool_names("sdkmanager")[0]);
        std::fs::write(&sdkmanager, b"x").unwrap();
        assert!(
            Sdk::from_root(&tmp).is_none(),
            "strict discovery needs the emulator"
        );
        let partial = Sdk::partial(&tmp).expect("partial succeeds with sdkmanager present");
        assert_eq!(partial.sdkmanager.as_deref(), Some(sdkmanager.as_path()));
        assert!(!partial.emulator.is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cmdline_tool_prefers_latest_then_highest_version() {
        let tmp = env::temp_dir().join(format!("avd-core-cmdline-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let avd_name = &tool_names("avdmanager")[0];
        let sdk_name = &tool_names("sdkmanager")[0];
        for tool in [
            format!("9.0/bin/{avd_name}"),
            format!("12.0/bin/{avd_name}"),
            format!("latest/bin/{sdk_name}"),
        ] {
            let path = tmp.join("cmdline-tools").join(tool);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        assert_eq!(
            cmdline_tool(&tmp, "avdmanager"),
            Some(tmp.join("cmdline-tools/12.0/bin").join(avd_name))
        );
        assert_eq!(
            cmdline_tool(&tmp, "sdkmanager"),
            Some(tmp.join("cmdline-tools/latest/bin").join(sdk_name))
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
