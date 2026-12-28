//! Locating the Android SDK and running its command-line tools.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Extra directories added in front of the inherited `PATH` for child processes, so
/// `avdmanager` still finds `java` when the GUI is launched from a desktop entry.
const EXTRA_PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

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

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Look up a program on `PATH`.
pub fn which(program: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
}

/// `cmdline-tools/latest/bin/<tool>`, else the highest-numbered `cmdline-tools/*`, else
/// the legacy `tools/bin/<tool>`.
pub(crate) fn cmdline_tool(root: &Path, tool: &str) -> Option<PathBuf> {
    let latest = root.join("cmdline-tools/latest/bin").join(tool);
    if latest.is_file() {
        return Some(latest);
    }
    let mut found: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("cmdline-tools")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "latest" {
                continue;
            }
            let path = entry.path().join("bin").join(tool);
            if path.is_file() {
                found.push((version_key(&name), path));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some((_, path)) = found.pop() {
        return Some(path);
    }
    let legacy = root.join("tools/bin").join(tool);
    legacy.is_file().then_some(legacy)
}

fn version_key(name: &str) -> Vec<u32> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect()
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
        let emulator = root.join("emulator/emulator");
        if !emulator.is_file() {
            return None;
        }
        let adb = root.join("platform-tools/adb");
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
        let emulator = root.join("emulator/emulator");
        let avdmanager = cmdline_tool(root, "avdmanager");
        let sdkmanager = cmdline_tool(root, "sdkmanager");
        let adb = root.join("platform-tools/adb");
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
        let path = env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{EXTRA_PATH}:{path}"));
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
        std::fs::write(tmp.join("emulator/emulator"), b"#!/bin/sh\n").unwrap();
        let sdk = Sdk::from_root(&tmp).expect("emulator present");
        assert_eq!(sdk.emulator, tmp.join("emulator/emulator"));
        assert!(sdk.avdmanager.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn partial_sdk_exposes_cmdline_tools_before_the_emulator_exists() {
        let tmp = env::temp_dir().join(format!("avd-core-partial-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(Sdk::partial(&tmp).is_none());
        let sdkmanager = tmp.join("cmdline-tools/latest/bin/sdkmanager");
        std::fs::create_dir_all(sdkmanager.parent().unwrap()).unwrap();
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
        for tool in [
            "9.0/bin/avdmanager",
            "12.0/bin/avdmanager",
            "latest/bin/sdkmanager",
        ] {
            let path = tmp.join("cmdline-tools").join(tool);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        assert_eq!(
            cmdline_tool(&tmp, "avdmanager"),
            Some(tmp.join("cmdline-tools/12.0/bin/avdmanager"))
        );
        assert_eq!(
            cmdline_tool(&tmp, "sdkmanager"),
            Some(tmp.join("cmdline-tools/latest/bin/sdkmanager"))
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
