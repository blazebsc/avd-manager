//! Wear OS emulator/device pairing via the same ADB bridge Android Studio's Wear OS pairing
//! assistant uses: a phone-side forward and a watch-side reverse of port 5601, a GMS refresh
//! broadcast on the watch, and the Wear OS companion app (normally Pixel Watch) on the phone.

use std::time::Duration;

use crate::avd::Avd;
use crate::device;
use crate::sdk::Sdk;

const PIXEL_COMPANION_APP: &str = "com.google.android.apps.wear.companion";
const LEGACY_COMPANION_APP: &str = "com.google.android.wearable.app";
const GMS_PACKAGE: &str = "com.google.android.gms";
const REFRESH_CONNECTION_COMMAND: &str = "am broadcast -a com.google.android.gms.wearable.EMULATOR --es operation refresh-emulator-connection";
const GET_PAIRING_STATUS_COMMAND: &str =
    "am broadcast -a com.google.android.gms.wearable.EMULATOR --es operation get-pairing-status";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct WearPairStatus {
    pub paired: bool,
    pub host_port: u16,
    pub companion_app: String,
    pub companion_installed: bool,
    pub message: String,
}

/// Whether an AVD is a Wear OS image/profile rather than a phone, TV or desktop.
pub fn avd_is_wear(avd: &Avd) -> bool {
    let hay = format!(
        "{} {} {} {}",
        avd.name, avd.display_name, avd.tag, avd.device
    )
    .to_ascii_lowercase();
    avd.tag.to_ascii_lowercase().contains("wear") || hay.contains("wear") || hay.contains("watch")
}

/// Whether a connected physical device looks like a watch from its adb model/product fields.
pub fn adb_model_looks_wear(device: &device::AdbDeviceInfo) -> bool {
    let hay = [
        device.model.as_deref(),
        device.product.as_deref(),
        device.device.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
    .to_ascii_lowercase();
    hay.contains("watch") || hay.starts_with("sm-r") || hay.contains("wear")
}

/// Valid Android package name (also keeps the value safe inside shell commands).
pub fn is_package_name(value: &str) -> bool {
    let mut parts = value.split('.');
    let valid = |part: &str| {
        !part.is_empty()
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && part.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
    };
    parts.clone().count() >= 2 && parts.all(valid)
}

/// Extract `Local:[node]` (new GMS broadcast) or `local: node` (dumpsys fallback) from text.
pub fn parse_local_node(text: &str) -> Option<String> {
    if let Some(pos) = text.find("Local:[")
        && let Some(end) = text[pos + 7..].find(']')
    {
        let node = text[pos + 7..pos + 7 + end].trim();
        if !node.is_empty() && !node.eq_ignore_ascii_case("null") {
            return Some(node.to_string());
        }
    }
    for line in text.lines() {
        let low = line.to_ascii_lowercase();
        if let Some(pos) = low.find("local: ") {
            let node = line[pos + 7..].trim();
            if !node.is_empty() && !node.eq_ignore_ascii_case("null") {
                return Some(node.to_string());
            }
        }
    }
    None
}

/// Parse `Peer:[node,connected,enabled]` entries from a get-pairing-status reply.
pub fn parse_peer_statuses(text: &str) -> Vec<(String, bool, bool)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find("Peer:[") {
        let tail = &rest[pos + 6..];
        let Some(end) = tail.find(']') else {
            break;
        };
        let fields: Vec<&str> = tail[..end].split(',').collect();
        if fields.len() >= 3 {
            out.push((
                fields[0].trim().to_string(),
                fields[1].trim().eq_ignore_ascii_case("true"),
                fields[2].trim().eq_ignore_ascii_case("true"),
            ));
        }
        rest = &tail[end + 1..];
    }
    out
}

fn shell(sdk: &Sdk, serial: &str, command: &str) -> Result<String, String> {
    device::adb_shell_line(sdk, serial, command)
}

fn adb(sdk: &Sdk, args: &[&str]) -> Result<String, String> {
    sdk.run(sdk.adb()?, args)
}

/// Node ID of a device's Wearable service (empty when Google Play services is not ready).
pub fn node_id(sdk: &Sdk, serial: &str) -> String {
    if let Ok(output) = shell(sdk, serial, GET_PAIRING_STATUS_COMMAND)
        && let Some(node) = parse_local_node(&output)
    {
        return node;
    }
    shell(
        sdk,
        serial,
        "dumpsys activity service WearableService | grep 'local: '",
    )
    .ok()
    .and_then(|out| parse_local_node(&out))
    .unwrap_or_default()
}

/// Whether the phone and Wear device currently report an active pairing.
pub fn is_paired(sdk: &Sdk, phone_serial: &str, wear_serial: &str) -> bool {
    let wear_node = node_id(sdk, wear_serial);
    if wear_node.is_empty() {
        return false;
    }
    if let Ok(status) = shell(sdk, phone_serial, GET_PAIRING_STATUS_COMMAND) {
        let phone_peers = parse_peer_statuses(&status);
        if let Some((_, connected, enabled)) = phone_peers
            .iter()
            .find(|(id, _, _)| id.eq_ignore_ascii_case(&wear_node))
        {
            return *connected && *enabled;
        }
        if parse_local_node(&status).is_some() && !phone_peers.is_empty() {
            return false;
        }
    }
    let phone_node = node_id(sdk, phone_serial);
    if phone_node.is_empty() {
        return false;
    }
    let needle = format!("connection to peer node: {phone_node}");
    shell(
        sdk,
        wear_serial,
        &format!(
            "dumpsys activity service WearableService | grep {}",
            device::shell_quote(&needle)
        ),
    )
    .is_ok_and(|out| !out.trim().is_empty())
}

fn package_installed(sdk: &Sdk, serial: &str, package: &str) -> bool {
    if !is_package_name(package) {
        return false;
    }
    device::adb_shell(sdk, serial, &["pm", "path", package])
        .is_ok_and(|out| out.contains("package:"))
}

/// Companion app id expected by the watch (Pixel Watch app by default) and whether the phone
/// has it installed.
pub fn companion_app(sdk: &Sdk, phone_serial: &str, wear_serial: &str) -> (String, bool) {
    let mut candidates: Vec<String> = Vec::new();
    for command in [
        "settings get secure cw.oem_companion_package",
        "getprop ro.oem.companion_package",
    ] {
        if let Ok(value) = shell(sdk, wear_serial, command) {
            let value = value.trim();
            if is_package_name(value) && !candidates.iter().any(|c| c == value) {
                candidates.push(value.to_string());
            }
        }
    }
    for fallback in [PIXEL_COMPANION_APP, LEGACY_COMPANION_APP] {
        if !candidates.iter().any(|c| c == fallback) {
            candidates.push(fallback.to_string());
        }
    }
    for candidate in &candidates {
        if package_installed(sdk, phone_serial, candidate) {
            return (candidate.clone(), true);
        }
    }
    (candidates[0].clone(), false)
}

fn free_host_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("cannot reserve a host port for pairing: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("cannot read the reserved pairing port: {e}"))
}

fn remove_bridge(sdk: &Sdk, phone_serial: &str, wear_serial: &str) {
    let _ = adb(sdk, &["-s", wear_serial, "reverse", "--remove", "tcp:5601"]);
    if let Ok(list) = adb(sdk, &["-s", phone_serial, "forward", "--list"]) {
        for line in list.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() >= 3 && fields[2] == "tcp:5601" {
                let _ = adb(sdk, &["-s", phone_serial, "forward", "--remove", fields[1]]);
            }
        }
    }
}

fn refresh_watch_connection(sdk: &Sdk, wear_serial: &str, wear_node: &str) {
    let _ = shell(sdk, wear_serial, REFRESH_CONNECTION_COMMAND);
    if !wear_node.is_empty() {
        return;
    }
    // Older GMS builds only reconnect after Play services restarts (Android Studio does the
    // same, skipping the kill during the first two minutes of boot).
    let uptime_ok = shell(sdk, wear_serial, "cat /proc/uptime")
        .ok()
        .and_then(|out| out.split_whitespace().next()?.parse::<f64>().ok())
        .is_some_and(|seconds| seconds > 120.0);
    if uptime_ok {
        let _ = shell(sdk, wear_serial, &format!("am force-stop {GMS_PACKAGE}"));
    }
    for _ in 0..8 {
        let _ = shell(
            sdk,
            wear_serial,
            &format!("am broadcast -a {GMS_PACKAGE}.INITIALIZE"),
        );
        std::thread::sleep(Duration::from_millis(800));
        if !node_id(sdk, wear_serial).is_empty() {
            break;
        }
    }
}

/// Pair a Wear device (usually a Wear OS emulator) with a phone (physical phone or emulator).
/// Both serials must be online. `wear_name` is the watch AVD name when the watch is an
/// emulator (used by the companion app's EmulatorActivity), or empty for a physical watch.
pub fn pair_wearable(
    sdk: &Sdk,
    phone_serial: &str,
    wear_serial: &str,
    wear_name: &str,
) -> Result<WearPairStatus, String> {
    if phone_serial == wear_serial {
        return Err("Choose two different devices to pair".into());
    }
    let devices = device::adb_devices_long(sdk)?;
    for (role, serial) in [("Phone", phone_serial), ("Wear device", wear_serial)] {
        let Some(dev) = devices.iter().find(|d| d.serial == serial) else {
            return Err(format!("{role} {serial} is not connected to adb"));
        };
        if dev.state != "device" {
            return Err(format!("{role} {serial} is {} (not ready)", dev.state));
        }
    }

    let (companion, companion_installed) = companion_app(sdk, phone_serial, wear_serial);
    let mut wear_node = node_id(sdk, wear_serial);
    refresh_watch_connection(sdk, wear_serial, &wear_node);
    if wear_node.is_empty() {
        wear_node = node_id(sdk, wear_serial);
    }
    if wear_node.is_empty() {
        return Err(
            "The Wear device has no Wearable node ID yet. Open the watch, make sure Google Play services is ready, and try again."
                .into(),
        );
    }

    remove_bridge(sdk, phone_serial, wear_serial);
    let host_port = free_host_port()?;
    let local = format!("tcp:{host_port}");
    adb(sdk, &["-s", phone_serial, "forward", &local, "tcp:5601"])
        .map_err(|e| format!("could not forward port {host_port} on the phone: {e}"))?;
    if let Err(error) = adb(sdk, &["-s", wear_serial, "reverse", "tcp:5601", &local]) {
        let _ = adb(sdk, &["-s", phone_serial, "forward", "--remove", &local]);
        return Err(format!(
            "could not reverse port 5601 on the Wear device: {error}"
        ));
    }
    let _ = shell(sdk, wear_serial, REFRESH_CONNECTION_COMMAND);

    if !companion_installed {
        let _ = shell(
            sdk,
            phone_serial,
            &format!(
                "am start -a android.intent.action.VIEW -d {}",
                device::shell_quote(&format!("market://details?id={companion}"))
            ),
        );
        return Err(format!(
            "The Wear companion app ({companion}) is not installed on the phone. Install it (the Play Store page was opened on the phone if available) and pair again. The ADB bridge is already set up on port {host_port}."
        ));
    }

    let _ = shell(
        sdk,
        phone_serial,
        &format!("pm grant {companion} android.permission.BLUETOOTH_CONNECT"),
    );
    let mut launched_emulator_activity = false;
    if wear_serial.starts_with("emulator-") && !wear_name.is_empty() {
        let command = format!(
            "am start -n {companion}/.EmulatorActivity --es emulator-name {} --es emulator-id {}",
            device::shell_quote(wear_name),
            device::shell_quote(&wear_node)
        );
        if let Ok(output) = shell(sdk, phone_serial, &command)
            && !output.to_ascii_lowercase().contains("error")
        {
            launched_emulator_activity = true;
        }
    }
    if !launched_emulator_activity {
        let _ = shell(
            sdk,
            phone_serial,
            &format!("monkey -p {companion} -c android.intent.category.LAUNCHER 1"),
        );
    }

    // The companion app shows a consent prompt; give the user time to accept it.
    let mut paired = false;
    for _ in 0..25 {
        if is_paired(sdk, phone_serial, wear_serial) {
            paired = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
    let message = if paired {
        format!("Paired with {companion} over ADB bridge port {host_port}.")
    } else if launched_emulator_activity {
        format!(
            "Pairing request sent to the phone ({companion}). Confirm the pairing prompt on the phone; the emulator bridge is active on port {host_port}."
        )
    } else {
        format!(
            "Opened {companion} on the phone. Follow the pairing prompt there; the emulator bridge is active on port {host_port}."
        )
    };
    Ok(WearPairStatus {
        paired,
        host_port,
        companion_app: companion,
        companion_installed,
        message,
    })
}

/// Remove the ADB bridge created for a phone/Wear pair.
pub fn unpair_wearable(sdk: &Sdk, phone_serial: &str, wear_serial: &str) -> Result<(), String> {
    remove_bridge(sdk, phone_serial, wear_serial);
    let _ = shell(sdk, wear_serial, REFRESH_CONNECTION_COMMAND);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pairing_status_replies() {
        let reply =
            "Broadcast completed: result=1, data=\"Local:[22376902]\nPeer:[null,false,true]\n\"";
        assert_eq!(parse_local_node(reply).as_deref(), Some("22376902"));
        assert_eq!(
            parse_peer_statuses(reply),
            vec![("null".to_string(), false, true)]
        );
        let paired = "Local:[abc]\nPeer:[22376902,true,true]\nPeer:[other,false,true]";
        assert_eq!(
            parse_peer_statuses(paired),
            vec![
                ("22376902".to_string(), true, true),
                ("other".to_string(), false, true)
            ]
        );
        assert_eq!(
            parse_local_node("  local: d2a9da6e\n"),
            Some("d2a9da6e".into())
        );
        assert_eq!(parse_local_node(""), None);
    }

    #[test]
    fn validates_package_names_and_detects_wear_candidates() {
        assert!(is_package_name("com.google.android.apps.wear.companion"));
        assert!(!is_package_name("bad; rm -rf /"));
        assert!(!is_package_name("single"));
        assert!(!is_package_name("1com.example"));
        let wear = Avd {
            name: "Wear_OS_Small_Round".into(),
            display_name: "Wear OS Small Round".into(),
            tag: "android-wear-signed".into(),
            ..Default::default()
        };
        assert!(avd_is_wear(&wear));
        let phone = Avd {
            name: "Pixel_10".into(),
            display_name: "Pixel 10".into(),
            tag: "google_apis".into(),
            device: "pixel_10".into(),
            ..Default::default()
        };
        assert!(!avd_is_wear(&phone));
    }

    #[test]
    #[ignore = "needs two running devices and sets up ADB forward/reverse; set WEAR_TEST_PHONE and WEAR_TEST_WEAR"]
    fn live_pair_bridge_setup_and_cleanup() {
        let phone = std::env::var("WEAR_TEST_PHONE").expect("WEAR_TEST_PHONE");
        let wear = std::env::var("WEAR_TEST_WEAR").expect("WEAR_TEST_WEAR");
        let sdk = Sdk::discover().expect("Android SDK");
        let result = pair_wearable(&sdk, &phone, &wear, "Wear_OS_Small_Round");
        eprintln!("pair result: {result:?}");
        unpair_wearable(&sdk, &phone, &wear).expect("cleanup");
    }
}
