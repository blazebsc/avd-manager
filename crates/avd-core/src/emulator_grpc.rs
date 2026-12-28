//! The Android emulator's own control endpoint (gRPC), the same one Android Studio uses.
//!
//! Running emulators publish a `pid_<pid>.ini` discovery file (`grpc.port`, `grpc.token`,
//! `port.serial`, `avd.id`, ...). The emulator's native Extended Controls window (Displays,
//! Cellular, Battery, Camera, Location, Phone, Microphone, Fingerprint, Virtual sensors,
//! Snapshots, Record, Settings, ...) is opened with the `UiController/ShowExtendedControls`
//! RPC, exactly like Android Studio's Running Devices tool window does.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::device::RawFrame;
use crate::sdk::{self, Sdk};

#[derive(Clone, PartialEq, ::prost::Message)]
struct PaneEntry {
    /// `PaneEntry.PaneIndex`: 0 = KEEP_CURRENT, 1 = LOCATION, 3 = CELLULAR, ...
    #[prost(int32, tag = "1")]
    index: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct ExtendedControlsStatus {
    #[prost(bool, tag = "1")]
    visibility_changed: bool,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct ThemingStyle {
    /// 0 = LIGHT, 1 = DARK, 2 = CONTRAST.
    #[prost(int32, tag = "1")]
    style: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct Empty {}

#[derive(Clone, PartialEq, ::prost::Message)]
struct ImageFormat {
    /// 0 = PNG, 1 = RGBA8888, 2 = RGB888.
    #[prost(int32, tag = "1")]
    format: i32,
    #[prost(uint32, tag = "3")]
    width: u32,
    #[prost(uint32, tag = "4")]
    height: u32,
    #[prost(uint32, tag = "5")]
    display: u32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct Image {
    #[prost(message, optional, tag = "1")]
    format: Option<ImageFormat>,
    #[prost(bytes = "vec", tag = "4")]
    image: Vec<u8>,
    #[prost(uint32, tag = "5")]
    seq: u32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct Touch {
    #[prost(int32, tag = "1")]
    x: i32,
    #[prost(int32, tag = "2")]
    y: i32,
    #[prost(int32, tag = "3")]
    identifier: i32,
    #[prost(int32, tag = "4")]
    pressure: i32,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct TouchEvent {
    #[prost(message, repeated, tag = "1")]
    touches: Vec<Touch>,
    #[prost(int32, tag = "2")]
    display: i32,
}

/// A running emulator's local gRPC endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrpcEndpoint {
    pub port: u16,
    pub token: String,
    pub avd: String,
    pub serial: String,
}

/// Directories where the emulator writes its `pid_<pid>.ini` discovery files, in search order
/// (mirrors `ConfigDirs::getDiscoveryDirectory` in the emulator source).
pub fn discovery_dirs() -> Vec<PathBuf> {
    let env_dir = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(runtime) = env_dir("XDG_RUNTIME_DIR") {
        roots.push(runtime);
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = sdk::home_dir() {
            roots.push(home.join("Library/Caches/TemporaryItems"));
        }
    } else if cfg!(windows) {
        if let Some(local) = env_dir("LOCALAPPDATA") {
            roots.push(local.join("Temp"));
        }
        if let Some(home) = sdk::home_dir() {
            roots.push(home.join("AppData/Local/Temp"));
        }
        if let Some(tmp) = env_dir("TEMP").or_else(|| env_dir("TMP")) {
            roots.push(tmp);
        }
    } else {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(meta) = std::fs::metadata("/proc/self") {
                roots.push(PathBuf::from(format!("/run/user/{}", meta.uid())));
            }
        }
        if let Some(tmp) = env_dir("TMPDIR") {
            let user = std::env::var("USER").unwrap_or_default();
            if !user.is_empty() {
                roots.push(tmp.join(format!("android-{user}")));
            }
        }
    }
    if let Some(home) = sdk::home_dir() {
        roots.push(home.join(".android"));
    }
    let mut dirs: Vec<PathBuf> = roots
        .into_iter()
        .map(|root| root.join("avd").join("running"))
        .chain(std::iter::once(
            std::env::temp_dir().join("avd").join("running"),
        ))
        .collect();
    dirs.dedup();
    dirs
}

fn parse_ini(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some((key, value)) = line.split_once('=') {
            map.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    map
}

/// True when `cmdline` has `flag` followed by `value` as a separate argument.
fn cmdline_has(cmdline: &str, flag: &str, value: &str) -> bool {
    cmdline.contains(&format!("\"{flag}\" \"{value}\""))
        || cmdline.contains(&format!("{flag} {value}"))
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(not(target_os = "linux"))]
fn pid_alive(_pid: u32) -> bool {
    // The files are garbage-collected by the emulator itself; stale ports simply fail to
    // connect and are skipped.
    true
}

/// Parse one discovery file and score how well it matches `(avd, serial)`.
/// Returns `(serial_matches, modified, endpoint)`.
pub fn endpoint_from_discovery(
    path: &Path,
    avd: &str,
    serial: &str,
) -> Option<(bool, SystemTime, GrpcEndpoint)> {
    let text = std::fs::read_to_string(path).ok()?;
    let ini = parse_ini(&text);
    let port: u16 = ini.get("grpc.port")?.parse().ok()?;
    let token = ini.get("grpc.token")?.trim().to_string();
    if port == 0 || token.is_empty() {
        return None;
    }
    let serial_port = serial.strip_prefix("emulator-").unwrap_or(serial);
    let port_serial = ini.get("port.serial").map(String::as_str).unwrap_or("");
    let cmdline = ini.get("cmdline").cloned().unwrap_or_default();
    let avd_id = ini.get("avd.id").cloned().unwrap_or_default();
    let avd_name = ini.get("avd.name").cloned().unwrap_or_default();
    let serial_matches = !port_serial.is_empty() && port_serial == serial_port;
    let avd_matches = (!avd.is_empty()
        && (avd_id == avd || avd_name == avd || cmdline_has(&cmdline, "-avd", avd)))
        || (!serial_port.is_empty() && cmdline_has(&cmdline, "-port", serial_port));
    if !serial_matches && !avd_matches {
        return None;
    }
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    Some((
        serial_matches,
        modified,
        GrpcEndpoint {
            port,
            token,
            avd: if avd_id.is_empty() { avd_name } else { avd_id },
            serial: serial.to_string(),
        },
    ))
}

/// All live discovery entries matching this emulator, best match first.
pub fn candidates(sdk: &Sdk, avd: &str, serial: &str) -> Vec<GrpcEndpoint> {
    let _ = sdk;
    let mut found: Vec<(bool, SystemTime, GrpcEndpoint)> = Vec::new();
    for dir in discovery_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(pid) = name
                .strip_prefix("pid_")
                .and_then(|rest| rest.strip_suffix(".ini"))
                .and_then(|digits| digits.parse::<u32>().ok())
            else {
                continue;
            };
            if !pid_alive(pid) {
                continue;
            }
            if let Some(found_one) = endpoint_from_discovery(&entry.path(), avd, serial) {
                found.push(found_one);
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    found.into_iter().map(|(_, _, endpoint)| endpoint).collect()
}

/// Find the best gRPC endpoint for a running AVD or adb serial.
pub fn endpoint(sdk: &Sdk, avd: &str, serial: &str) -> Option<GrpcEndpoint> {
    candidates(sdk, avd, serial).into_iter().next()
}

async fn rpc<M1, M2>(port: u16, token: &str, path: &'static str, message: M1) -> Result<M2, String>
where
    M1: prost::Message + Default + 'static,
    M2: prost::Message + Default + 'static,
{
    let endpoint = tonic::transport::Endpoint::from_shared(format!("http://127.0.0.1:{port}"))
        .map_err(|e| format!("invalid emulator gRPC address: {e}"))?
        .connect_timeout(Duration::from_millis(900))
        .timeout(Duration::from_secs(4));
    let channel = endpoint.connect().await.map_err(|e| {
        format!("cannot connect to the emulator's gRPC endpoint on port {port}: {e}")
    })?;
    let mut grpc = tonic::client::Grpc::new(channel);
    grpc.ready()
        .await
        .map_err(|e| format!("emulator gRPC endpoint is not ready: {e}"))?;
    let mut request = tonic::Request::new(message);
    let auth = format!("Bearer {token}");
    request.metadata_mut().insert(
        "authorization",
        auth.parse()
            .map_err(|_| "invalid emulator gRPC token".to_string())?,
    );
    let codec = tonic_prost::ProstCodec::<M1, M2>::default();
    let response = grpc
        .unary(
            request,
            tonic::codegen::http::uri::PathAndQuery::from_static(path),
            codec,
        )
        .await
        .map_err(|status| {
            format!(
                "emulator gRPC call failed ({}): {}",
                status.code(),
                status.message()
            )
        })?;
    Ok(response.into_inner())
}

fn run_rpc<F, Fut, T>(future: F) -> Result<T, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start async runtime: {e}"))?;
    runtime.block_on(future())
}

/// Persistent connection to the emulator's `EmulatorController` gRPC service, used for the
/// fast live screen preview (`getScreenshot`) and touch injection (`sendTouch`), the same
/// channel Android Studio's embedded emulator uses.
pub struct EmulatorClient {
    runtime: tokio::runtime::Runtime,
    channel: tonic::transport::Channel,
    token: String,
    pub endpoint: GrpcEndpoint,
}

impl EmulatorClient {
    pub fn connect(sdk: &Sdk, avd: &str, serial: &str) -> Result<Self, String> {
        let endpoint = endpoint(sdk, avd, serial).ok_or_else(|| {
            "no emulator gRPC endpoint (start the emulator from AVD Manager or with -grpc)"
                .to_string()
        })?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("cannot start async runtime: {e}"))?;
        let address = format!("http://127.0.0.1:{}", endpoint.port);
        let channel = runtime.block_on(async {
            tonic::transport::Endpoint::from_shared(address)
                .map_err(|e| format!("invalid emulator gRPC address: {e}"))?
                .connect_timeout(Duration::from_millis(900))
                .timeout(Duration::from_secs(4))
                .connect()
                .await
                .map_err(|e| {
                    format!(
                        "cannot connect to the emulator's gRPC endpoint on port {}: {e}",
                        endpoint.port
                    )
                })
        })?;
        Ok(EmulatorClient {
            runtime,
            channel,
            token: endpoint.token.clone(),
            endpoint,
        })
    }

    fn call<M1, M2>(&self, path: &'static str, message: M1) -> Result<M2, String>
    where
        M1: prost::Message + Default + 'static,
        M2: prost::Message + Default + 'static,
    {
        let channel = self.channel.clone();
        let token = self.token.clone();
        self.runtime.block_on(async move {
            let mut grpc =
                tonic::client::Grpc::new(channel).max_decoding_message_size(64 * 1024 * 1024);
            grpc.ready()
                .await
                .map_err(|e| format!("emulator gRPC endpoint is not ready: {e}"))?;
            let mut request = tonic::Request::new(message);
            let auth = format!("Bearer {token}");
            request.metadata_mut().insert(
                "authorization",
                auth.parse()
                    .map_err(|_| "invalid emulator gRPC token".to_string())?,
            );
            let response = grpc
                .unary(
                    request,
                    tonic::codegen::http::uri::PathAndQuery::from_static(path),
                    tonic_prost::ProstCodec::<M1, M2>::default(),
                )
                .await
                .map_err(|status| {
                    format!(
                        "emulator gRPC call failed ({}): {}",
                        status.code(),
                        status.message()
                    )
                })?;
            Ok(response.into_inner())
        })
    }

    /// Grab the current screen frame as top-down RGBA8888 at native resolution.
    pub fn screenshot(&self) -> Result<RawFrame, String> {
        let image: Image = self.call(
            "/android.emulation.control.EmulatorController/getScreenshot",
            ImageFormat {
                format: 1,
                width: 0,
                height: 0,
                display: 0,
            },
        )?;
        let format = image.format.unwrap_or_default();
        let (width, height) = (format.width, format.height);
        if width == 0 || height == 0 {
            return Err("the display is inactive".to_string());
        }
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if image.image.len() != expected {
            return Err(format!(
                "unexpected screenshot size {} for {width}x{height}",
                image.image.len()
            ));
        }
        Ok(RawFrame {
            width,
            height,
            rgba: image.image,
        })
    }

    /// Press (`down = true`) or release (`down = false`) a single finger at device pixels.
    pub fn send_touch(&self, x: i32, y: i32, down: bool) -> Result<(), String> {
        let touch = Touch {
            x,
            y,
            identifier: 0,
            pressure: if down { 1 } else { 0 },
        };
        let _: Empty = self.call(
            "/android.emulation.control.EmulatorController/sendTouch",
            TouchEvent {
                touches: vec![touch],
                display: 0,
            },
        )?;
        Ok(())
    }
}

/// Open the emulator's own Extended Controls window, the same dialog Android Studio opens.
/// `pane` is the `PaneEntry.PaneIndex` (0 keeps the current pane, 3 opens Cellular, ...).
pub fn show_extended_controls(
    sdk: &Sdk,
    avd: &str,
    serial: &str,
    pane: i32,
) -> Result<bool, String> {
    let endpoints = candidates(sdk, avd, serial);
    if endpoints.is_empty() {
        return Err(
            "This emulator has no gRPC control endpoint. Stop it and start it again from AVD Manager to open the native Extended Controls window."
                .to_string(),
        );
    }
    let mut last_error = String::new();
    for candidate in endpoints {
        let port = candidate.port;
        let token = candidate.token.clone();
        match run_rpc(|| {
            rpc::<PaneEntry, ExtendedControlsStatus>(
                port,
                &token,
                "/android.emulation.control.UiController/showExtendedControls",
                PaneEntry { index: pane },
            )
        }) {
            Ok(status) => return Ok(status.visibility_changed),
            Err(error) => last_error = error,
        }
    }
    Err(format!(
        "Could not open the emulator's Extended Controls window: {last_error}. Emulators started outside AVD Manager with -no-window do not have a Qt UI; stop and start it from AVD Manager."
    ))
}

/// Set the emulator UI theme (0 = light, 1 = dark, 2 = high contrast).
pub fn set_ui_theme(sdk: &Sdk, avd: &str, serial: &str, style: i32) -> Result<(), String> {
    let Some(endpoint) = endpoint(sdk, avd, serial) else {
        return Err("This emulator has no gRPC control endpoint.".to_string());
    };
    let port = endpoint.port;
    let token = endpoint.token;
    run_rpc(|| {
        rpc::<ThemingStyle, Empty>(
            port,
            &token,
            "/android.emulation.control.UiController/setUiTheme",
            ThemingStyle { style },
        )
    })
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_file_matches_by_serial_and_avd() {
        let dir = std::env::temp_dir().join(format!("avd-core-grpc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pid_4242.ini");
        std::fs::write(
            &file,
            "grpc.port=8560\ngrpc.token=abc==\nport.serial=5560\navd.id=mcp_smoke\navd.name=mcp_smoke\ncmdline=\"/x/qemu-system-x86_64\" \"-avd\" \"mcp_smoke\" \"-port\" \"5560\"\n",
        )
        .unwrap();
        let (serial_matches, _, endpoint) =
            endpoint_from_discovery(&file, "mcp_smoke", "emulator-5560").expect("match by serial");
        assert!(serial_matches);
        assert_eq!(endpoint.port, 8560);
        assert_eq!(endpoint.token, "abc==");
        assert_eq!(endpoint.avd, "mcp_smoke");
        assert!(endpoint_from_discovery(&file, "other", "emulator-5560").is_some());
        assert!(endpoint_from_discovery(&file, "other", "emulator-5554").is_none());
        std::fs::write(
            dir.join("pid_4243.ini"),
            "grpc.port=8561\nport.serial=5554\navd.id=Pixel_10\n",
        )
        .unwrap();
        assert!(
            endpoint_from_discovery(&dir.join("pid_9999.ini"), "Pixel_10", "emulator-5554")
                .is_none()
        );
        // A discovery file without a token is not usable.
        let no_token = dir.join("pid_4244.ini");
        std::fs::write(
            &no_token,
            "grpc.port=8562\nport.serial=5554\navd.id=Pixel_10\n",
        )
        .unwrap();
        assert!(endpoint_from_discovery(&no_token, "Pixel_10", "emulator-5554").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pane_entry_encodes_like_the_emulator_proto() {
        let bytes = prost::Message::encode_to_vec(&PaneEntry { index: 3 });
        assert_eq!(bytes, vec![0x08, 0x03]);
        let decoded = <PaneEntry as prost::Message>::decode(&bytes[..]).unwrap();
        assert_eq!(decoded.index, 3);
    }

    #[test]
    #[ignore = "needs a running emulator started by AVD Manager; opens its native Extended Controls window"]
    fn live_opens_native_extended_controls() {
        let avd = std::env::var("AVD_TEST_AVD").expect("set AVD_TEST_AVD");
        let serial = std::env::var("AVD_TEST_SERIAL").expect("set AVD_TEST_SERIAL");
        let sdk = Sdk::discover().expect("Android SDK");
        let opened =
            show_extended_controls(&sdk, &avd, &serial, 0).expect("open Extended Controls");
        assert!(opened);
    }
}
