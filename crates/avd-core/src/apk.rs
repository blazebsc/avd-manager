//! Inspecting APK files with the SDK's `apkanalyzer` (manifest, versions, permissions, size).

use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::sdk;
use crate::setup;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ApkInfo {
    pub path: String,
    pub bytes: u64,
    pub package: String,
    pub version_name: String,
    pub version_code: String,
    pub min_sdk: String,
    pub target_sdk: String,
    pub debuggable: bool,
    pub permissions: Vec<String>,
}

fn analyzer_path() -> Option<std::path::PathBuf> {
    let root = setup::default_sdk_root();
    sdk::cmdline_tool(&root, "apkanalyzer").or_else(|| sdk::which("apkanalyzer"))
}

fn run_analyzer(analyzer: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(analyzer)
        .args(args)
        .output()
        .map_err(|e| format!("could not run apkanalyzer: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let message = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        return Err(format!("apkanalyzer {} failed: {message}", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn parse_permissions(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.eq_ignore_ascii_case("null"))
        .map(str::to_string)
        .collect()
}

fn apk_info_with(analyzer: &Path, apk: &Path) -> Result<ApkInfo, String> {
    if !apk.is_file() {
        return Err(format!("APK not found: {}", apk.display()));
    }
    let apk_text = apk.to_string_lossy().into_owned();
    let bytes = std::fs::metadata(apk).map(|m| m.len()).unwrap_or(0);
    let package = run_analyzer(analyzer, &["manifest", "application-id", &apk_text])?;
    let version_name =
        run_analyzer(analyzer, &["manifest", "version-name", &apk_text]).unwrap_or_default();
    let version_code =
        run_analyzer(analyzer, &["manifest", "version-code", &apk_text]).unwrap_or_default();
    let min_sdk = run_analyzer(analyzer, &["manifest", "min-sdk", &apk_text]).unwrap_or_default();
    let target_sdk =
        run_analyzer(analyzer, &["manifest", "target-sdk", &apk_text]).unwrap_or_default();
    let debuggable = run_analyzer(analyzer, &["manifest", "debuggable", &apk_text])
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let permissions = run_analyzer(analyzer, &["manifest", "permissions", &apk_text])
        .map(|text| parse_permissions(&text))
        .unwrap_or_default();
    Ok(ApkInfo {
        path: apk
            .canonicalize()
            .unwrap_or_else(|_| apk.to_path_buf())
            .display()
            .to_string(),
        bytes,
        package,
        version_name,
        version_code,
        min_sdk,
        target_sdk,
        debuggable,
        permissions,
    })
}

/// Inspect a local APK file: package id, versions, SDK levels, debuggable flag, permissions.
pub fn apk_info(apk: &Path) -> Result<ApkInfo, String> {
    let analyzer = analyzer_path()
        .ok_or("apkanalyzer not found: install the Android SDK command-line tools (sdkmanager is in cmdline-tools/latest/bin)")?;
    apk_info_with(&analyzer, apk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_permission_lists() {
        assert_eq!(
            parse_permissions("android.permission.CAMERA\n\nandroid.permission.INTERNET\n"),
            vec![
                "android.permission.CAMERA".to_string(),
                "android.permission.INTERNET".to_string()
            ]
        );
        assert!(parse_permissions("").is_empty());
        assert!(parse_permissions("null\n").is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn inspects_an_apk_through_apkanalyzer() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("avd-core-apk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let analyzer = tmp.join("fake-apkanalyzer");
        std::fs::write(
            &analyzer,
            r#"#!/bin/sh
case "$1 $2" in
  "manifest application-id") echo "com.example.demo" ;;
  "manifest version-name") echo "1.2.3" ;;
  "manifest version-code") echo "42" ;;
  "manifest min-sdk") echo "26" ;;
  "manifest target-sdk") echo "35" ;;
  "manifest debuggable") echo "true" ;;
  "manifest permissions") printf "android.permission.INTERNET\nandroid.permission.CAMERA\n" ;;
  *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&analyzer, std::fs::Permissions::from_mode(0o755)).unwrap();
        let apk = tmp.join("demo.apk");
        std::fs::write(&apk, b"not really an apk").unwrap();
        let info = apk_info_with(&analyzer, &apk).unwrap();
        assert_eq!(info.package, "com.example.demo");
        assert_eq!(info.version_name, "1.2.3");
        assert_eq!(info.version_code, "42");
        assert_eq!(info.min_sdk, "26");
        assert_eq!(info.target_sdk, "35");
        assert!(info.debuggable);
        assert_eq!(
            info.permissions,
            vec!["android.permission.INTERNET", "android.permission.CAMERA"]
        );
        assert_eq!(info.bytes, 17);

        assert!(apk_info_with(&analyzer, &tmp.join("missing.apk")).is_err());
        // A failing analyzer surfaces its error through apk_info_with.
        let broken = tmp.join("broken-analyzer");
        std::fs::write(&broken, "#!/bin/sh\necho boom >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = apk_info_with(&broken, &apk).unwrap_err();
        assert!(
            error.contains("apkanalyzer manifest application-id") && error.contains("failed: boom"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
