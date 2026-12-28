//! AVD Manager GUI (Rune): list, create, edit, start, stop, wipe and delete Android Virtual
//! Devices and download system images with sdkmanager — without Android Studio.

#![forbid(unsafe_code)]

mod view;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rune::{App, AppSpec, Latest, Pixels, TextEdit, Tx, Waker};

use avd_core::avd::{self, CreateAvd, LaunchOptions};
use avd_core::device;
use avd_core::packages;
use avd_core::sdk::Sdk;
use avd_core::setup;
use avd_core::skin::{Skin, SkinLayout, SkinRenderer};

pub const REFRESH_SECS: f64 = 2.0;

#[derive(Clone)]
pub struct Data {
    pub sdk: Option<Sdk>,
    pub avds: Vec<avd::Avd>,
    pub running: Vec<device::RunningEmulator>,
    /// Every device adb sees (emulators and physical phones over USB or Wi-Fi).
    pub adb: Vec<device::AdbDeviceInfo>,
    /// Devices advertising Wireless debugging on the local network (adb mDNS).
    pub mdns: Vec<device::MdnsService>,
    /// Names of running emulators that finished booting (sys.boot_completed=1).
    pub booted: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormMode {
    Create,
    Edit,
}

pub struct Form {
    pub mode: FormMode,
    /// AVD name being edited (Edit mode).
    pub original: String,
    pub display: String,
    pub name: TextEdit,
    pub ram: TextEdit,
    pub cores: TextEdit,
    pub disk: TextEdit,
    pub device: usize,
    pub image: usize,
    pub device_open: bool,
    pub image_open: bool,
    pub lists_loaded: bool,
    pub submitting: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKind {
    Wipe,
    Delete,
}

pub struct Confirm {
    pub kind: ConfirmKind,
    pub name: String,
    pub display: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Create,
    Update,
    Delete,
    Wipe,
    Start,
    Stop,
    Disconnect,
}

pub enum ActionRequest {
    Create {
        name: String,
        image: String,
        device: String,
        ram: u32,
        cores: u32,
        disk: u32,
    },
    Update {
        name: String,
        ram: u32,
        cores: u32,
        disk: u32,
    },
    Delete {
        name: String,
    },
    Wipe {
        name: String,
    },
    Start {
        name: String,
        cold: bool,
    },
    Stop {
        name: String,
    },
    Disconnect {
        serial: String,
    },
}

impl ActionRequest {
    fn kind(&self) -> ActionKind {
        match self {
            ActionRequest::Create { .. } => ActionKind::Create,
            ActionRequest::Update { .. } => ActionKind::Update,
            ActionRequest::Delete { .. } => ActionKind::Delete,
            ActionRequest::Wipe { .. } => ActionKind::Wipe,
            ActionRequest::Start { .. } => ActionKind::Start,
            ActionRequest::Stop { .. } => ActionKind::Stop,
            ActionRequest::Disconnect { .. } => ActionKind::Disconnect,
        }
    }

    fn name(&self) -> String {
        match self {
            ActionRequest::Create { name, .. }
            | ActionRequest::Update { name, .. }
            | ActionRequest::Delete { name }
            | ActionRequest::Wipe { name }
            | ActionRequest::Start { name, .. }
            | ActionRequest::Stop { name } => name.clone(),
            ActionRequest::Disconnect { serial } => serial.clone(),
        }
    }

    fn run(self) -> Result<String, String> {
        let sdk = Sdk::discover().ok_or_else(|| view::SDK_MISSING.to_string())?;
        match self {
            ActionRequest::Create {
                name,
                image,
                device,
                ram,
                cores,
                disk,
            } => {
                let created = avd::create_avd(
                    &sdk,
                    &CreateAvd {
                        name,
                        image,
                        device,
                        ram_mb: Some(ram),
                        cores: Some(cores),
                        disk_gb: Some(disk),
                    },
                )?;
                Ok(format!("Created \"{}\"", created.display_name))
            }
            ActionRequest::Update {
                name,
                ram,
                cores,
                disk,
            } => {
                avd::update_avd(&sdk, &name, Some(ram), Some(cores), Some(disk))?;
                Ok(format!("Saved changes to \"{name}\""))
            }
            ActionRequest::Delete { name } => {
                avd::delete_avd(&sdk, &name)?;
                Ok(format!("Deleted \"{name}\""))
            }
            ActionRequest::Wipe { name } => {
                avd::wipe_avd(&sdk, &name)?;
                Ok(format!("Wiped data for \"{name}\""))
            }
            ActionRequest::Start { name, cold } => {
                let pid = avd::start_avd(
                    &sdk,
                    &name,
                    &LaunchOptions {
                        cold,
                        headless: false,
                        hidden_window: true,
                        extra: Vec::new(),
                    },
                )?;
                Ok(if cold {
                    format!("Cold-booting \"{name}\" (pid {pid})")
                } else {
                    format!("Starting \"{name}\" (pid {pid})")
                })
            }
            ActionRequest::Stop { name } => {
                let serial = avd::stop_avd(&sdk, &name)?;
                Ok(format!("Stopped \"{name}\" ({serial})"))
            }
            ActionRequest::Disconnect { serial } => {
                device::adb_disconnect(&sdk, Some(&serial))?;
                Ok(format!("Disconnected {serial}"))
            }
        }
    }
}

pub struct ActionDone {
    pub kind: ActionKind,
    pub name: String,
    pub result: Result<String, String>,
}

pub enum JobMsg {
    Line(String),
    Done(Result<String, String>),
}

pub struct InstallJob {
    pub package: String,
    pub rx: Receiver<JobMsg>,
    pub cancel: Arc<AtomicBool>,
    pub progress: Option<f32>,
    pub status: String,
    pub cancelling: bool,
}

pub struct ToastMsg {
    pub id: u64,
    pub title: String,
    pub description: Option<String>,
    pub error: bool,
}

pub enum FrameMsg {
    Frame {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        device: (u32, u32),
        screen_rect: (f32, f32, f32, f32),
    },
    Error(String),
    Notice {
        message: String,
        error: bool,
    },
}

pub enum ControlCmd {
    Tap(i32, i32),
    Key(String),
    Swipe {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        ms: u64,
    },
    Type {
        text: String,
        enter: bool,
    },
    Rotate,
    RotateLeft,
    Screenshot {
        path: PathBuf,
    },
    /// Open the emulator's own Extended Controls window (the Android Studio dialog) over gRPC.
    ExtendedControls,
    /// Raw touch events on the device screen (used for taps and drags from the preview).
    TouchDown(i32, i32),
    TouchMove(i32, i32),
    TouchUp(i32, i32),
}

/// Preview compositing resolution. `Auto` matches the display's physical pixels (so HiDPI
/// screens stay crisp); the fixed choices let users pick a sharper or faster preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewQuality {
    Auto,
    One,
    OneHalf,
    Two,
}

impl PreviewQuality {
    pub fn factor(self, display_scale: f32) -> f32 {
        match self {
            PreviewQuality::Auto => display_scale.max(1.0),
            PreviewQuality::One => 1.0,
            PreviewQuality::OneHalf => 1.5,
            PreviewQuality::Two => 2.0,
        }
    }
}

pub struct PairForm {
    pub address: TextEdit,
    pub code: TextEdit,
    pub error: Option<String>,
    pub busy: bool,
}

/// Dialog state for pairing a Wear OS device with a phone (Android Studio's Pair Wearable).
pub struct WearPairForm {
    pub phone: Option<String>,
    pub wear: Option<String>,
    pub error: Option<String>,
    pub status: Option<String>,
    pub busy: bool,
}

/// One selectable device in the Wear pairing dialog.
#[derive(Clone, Debug)]
pub struct WearChoice {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub is_wear: bool,
    pub online: bool,
    pub avd: Option<String>,
    pub serial: Option<String>,
}

/// Live screen preview and controls for one running emulator or physical device.
pub struct Control {
    pub avd: String,
    pub display: String,
    pub serial: String,
    pub rx: Receiver<FrameMsg>,
    /// Queued input commands, consumed in order by the input worker thread.
    pub commands: Sender<ControlCmd>,
    pub stop: Arc<AtomicBool>,
    pub frame: Option<Pixels>,
    pub device_size: (u32, u32),
    /// Screen area inside the preview image, as fractions (x, y, w, h); the rest is the bezel.
    pub screen_rect: (f32, f32, f32, f32),
    /// Preview width / height, including the device frame.
    pub frame_aspect: f32,
    /// Height in points the capture worker should compose the preview at.
    pub target_height: Arc<AtomicU32>,
    pub error: Option<String>,
    /// Consecutive refreshes where a framed device was missing from adb.
    pub missed: u8,
    pub text: TextEdit,
}

pub enum SetupMsg {
    Line(String),
    Done(Result<Box<setup::QuickSetupResult>, String>),
}

pub struct SetupJob {
    pub rx: Receiver<SetupMsg>,
    pub cancel: Arc<AtomicBool>,
    pub status: String,
    pub progress: Option<f32>,
    pub cancelling: bool,
}

pub struct State {
    /// When true, `poll` does not refresh from the live SDK (demo scenes and tests).
    pub frozen: bool,
    pub data: Option<Data>,
    pub refresh: Latest<Data>,
    pub next_refresh: f64,
    pub waker: Option<Waker>,

    pub env: Option<setup::EnvReport>,
    pub env_loader: Latest<setup::EnvReport>,

    /// Live preview/input sessions, one per open device (full control page and/or multi-view tiles).
    pub controls: Vec<Control>,
    /// Device key (AVD name or adb serial) shown in the full control page.
    pub open_control: Option<String>,
    /// Grid page showing all AVDs at once, with live interactive tiles for running emulators.
    pub multi_view: bool,
    /// AVDs we asked to start and have not seen finish booting yet: (name, when requested).
    pub starting: Vec<(String, std::time::Instant)>,
    /// AVD to open the control page for once it finishes booting.
    pub pending_control: Option<String>,
    /// Device key whose live preview has an active pointer/touch gesture.
    pub preview_touch: Option<String>,
    /// Preview compositing resolution (Auto follows the display scale).
    pub preview_quality: PreviewQuality,

    pub pair: Option<PairForm>,
    pub pair_action: Latest<Result<String, String>>,
    pub wear_pair: Option<WearPairForm>,
    pub wear_pair_action: Latest<Result<String, String>>,

    pub setup_job: Option<SetupJob>,

    pub action: Latest<ActionDone>,

    pub form: Option<Form>,
    pub form_devices: Vec<packages::DeviceDef>,
    pub form_images: Vec<packages::SystemImage>,
    pub loading_devices: bool,
    pub loading_images: bool,
    pub lists_error: Option<String>,
    pub devices_loader: Latest<Result<Vec<packages::DeviceDef>, String>>,
    pub images_loader: Latest<Vec<packages::SystemImage>>,

    pub confirm: Option<Confirm>,
    pub toast: Option<ToastMsg>,
    pub next_toast: u64,

    pub packages_open: bool,
    pub packages_query: TextEdit,
    pub packages: Vec<packages::Package>,
    pub packages_loading: bool,
    pub packages_loaded: bool,
    pub packages_error: Option<String>,
    pub packages_loader: Latest<Result<Vec<packages::Package>, String>>,
    pub install: Option<InstallJob>,
}

impl State {
    pub fn control(&self, key: &str) -> Option<&Control> {
        self.controls.iter().find(|c| c.avd == key)
    }

    pub fn control_mut(&mut self, key: &str) -> Option<&mut Control> {
        self.controls.iter_mut().find(|c| c.avd == key)
    }

    pub fn active_control(&self) -> Option<&Control> {
        self.open_control
            .as_deref()
            .and_then(|key| self.control(key))
    }

    pub fn active_control_mut(&mut self) -> Option<&mut Control> {
        let key = self.open_control.clone()?;
        self.controls.iter_mut().find(|c| c.avd == key)
    }

    fn mark_starting(&mut self, name: &str) {
        if !self.starting.iter().any(|(existing, _)| existing == name) {
            self.starting
                .push((name.to_string(), std::time::Instant::now()));
        }
        self.pending_control = Some(name.to_string());
    }

    /// AVDs shown as "Starting": requested starts that are not booted yet, plus running emulators
    /// that have not reported sys.boot_completed=1.
    pub fn starting_avds(&self) -> Vec<String> {
        let mut names: Vec<String> = self.starting.iter().map(|(name, _)| name.clone()).collect();
        if let Some(data) = &self.data {
            for running in &data.running {
                if !data.booted.contains(&running.avd) && !names.contains(&running.avd) {
                    names.push(running.avd.clone());
                }
            }
        }
        names
    }
}

impl Default for State {
    fn default() -> State {
        State {
            frozen: false,
            data: None,
            refresh: Latest::default(),
            next_refresh: 0.0,
            waker: None,
            env: None,
            env_loader: Latest::default(),
            controls: Vec::new(),
            open_control: None,
            multi_view: false,
            starting: Vec::new(),
            pending_control: None,
            preview_touch: None,
            preview_quality: PreviewQuality::Auto,
            pair: None,
            pair_action: Latest::default(),
            wear_pair: None,
            wear_pair_action: Latest::default(),
            setup_job: None,
            action: Latest::default(),
            form: None,
            form_devices: Vec::new(),
            form_images: Vec::new(),
            loading_devices: false,
            loading_images: false,
            lists_error: None,
            devices_loader: Latest::default(),
            images_loader: Latest::default(),
            confirm: None,
            toast: None,
            next_toast: 0,
            packages_open: false,
            packages_query: TextEdit::default(),
            packages: Vec::new(),
            packages_loading: false,
            packages_loaded: false,
            packages_error: None,
            packages_loader: Latest::default(),
            install: None,
        }
    }
}

// ---------------------------------------------------------------- background work

fn load_data() -> Data {
    match Sdk::discover() {
        Some(sdk) => {
            let avds = avd::list_avds(&sdk.avd_home);
            let running = device::running_emulators(&sdk);
            let booted: Vec<String> = running
                .iter()
                .filter(|emulator| device::is_booted(&sdk, &emulator.serial))
                .map(|emulator| emulator.avd.clone())
                .collect();
            let adb = device::adb_devices_long(&sdk).unwrap_or_default();
            let mdns = device::mdns_services(&sdk);
            Data {
                sdk: Some(sdk),
                avds,
                running,
                adb,
                mdns,
                booted,
            }
        }
        None => Data {
            sdk: None,
            avds: Vec::new(),
            running: Vec::new(),
            adb: Vec::new(),
            mdns: Vec::new(),
            booted: Vec::new(),
        },
    }
}

fn load_packages() -> Result<Vec<packages::Package>, String> {
    let sdk = Sdk::discover().ok_or_else(|| view::SDK_MISSING.to_string())?;
    packages::list_packages(&sdk)
}

pub fn api_level(api: &str) -> u32 {
    api.trim_start_matches("android-")
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn best_image_index(images: &[packages::SystemImage]) -> usize {
    images
        .iter()
        .enumerate()
        .max_by_key(|(_, img)| (img.tag == "google_apis", api_level(&img.api)))
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn best_device_index(devices: &[packages::DeviceDef]) -> usize {
    devices
        .iter()
        .position(|d| d.id == "pixel_8")
        .or_else(|| {
            devices.iter().position(|d| {
                d.id.starts_with("pixel") && !d.id.contains("fold") && !d.id.contains("tablet")
            })
        })
        .or_else(|| devices.iter().position(|d| d.id != "ai_glasses_device"))
        .unwrap_or(0)
}

// ---------------------------------------------------------------- state transitions

fn toast(s: &mut State, title: impl Into<String>, description: Option<String>, error: bool) {
    s.next_toast += 1;
    s.toast = Some(ToastMsg {
        id: s.next_toast,
        title: title.into(),
        description,
        error,
    });
}

fn request_action(s: &mut State, request: ActionRequest) {
    let kind = request.kind();
    let name = request.name();
    if kind == ActionKind::Start {
        s.mark_starting(&name);
    }
    s.action.request(request, move |request| ActionDone {
        kind,
        name,
        result: request.run(),
    });
}

pub fn request_refresh(s: &mut State) {
    s.refresh.request((), |_| load_data());
    s.env_loader.request((), |_| setup::environment_report());
}

// ---------------------------------------------------------------- live emulator control

/// Map normalized pointer coordinates over the preview image (0..1) to device pixels, using
/// the screen area inside the device bezel. Returns `None` for clicks on the bezel.
pub fn map_composed_pointer(
    nx: f32,
    ny: f32,
    screen_rect: (f32, f32, f32, f32),
    device: (u32, u32),
) -> Option<(i32, i32)> {
    let (rx, ry, rw, rh) = screen_rect;
    if rw <= 0.0 || rh <= 0.0 || device.0 == 0 || device.1 == 0 {
        return None;
    }
    let u = (nx - rx) / rw;
    let v = (ny - ry) / rh;
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return None;
    }
    Some((
        (u * (device.0 - 1) as f32).round() as i32,
        (v * (device.1 - 1) as f32).round() as i32,
    ))
}

/// Like [`map_composed_pointer`], but clamps a drag outside the screen rectangle to its edge so
/// an active touch always receives its release.
pub fn map_composed_pointer_clamped(
    nx: f32,
    ny: f32,
    screen_rect: (f32, f32, f32, f32),
    device: (u32, u32),
) -> Option<(i32, i32)> {
    let (rx, ry, rw, rh) = screen_rect;
    if rw <= 0.0 || rh <= 0.0 || device.0 == 0 || device.1 == 0 {
        return None;
    }
    let u = ((nx - rx) / rw).clamp(0.0, 1.0);
    let v = ((ny - ry) / rh).clamp(0.0, 1.0);
    Some((
        (u * (device.0 - 1) as f32).round() as i32,
        (v * (device.1 - 1) as f32).round() as i32,
    ))
}

struct ComposeState {
    skin_dir: Option<PathBuf>,
    renderer: Option<SkinRenderer>,
    skin_device: (u32, u32),
}

impl ComposeState {
    fn compose(&mut self, raw: &device::RawFrame, height: u32) -> Result<Composed, String> {
        if let Some(dir) = &self.skin_dir {
            let orientation_changed = self.skin_device != (0, 0)
                && ((self.skin_device.0 > self.skin_device.1) != (raw.width > raw.height));
            if self.renderer.is_none() || orientation_changed {
                match Skin::load(dir, (raw.width, raw.height)) {
                    Ok(skin) => {
                        self.renderer = Some(SkinRenderer::new(skin));
                        self.skin_device = (raw.width, raw.height);
                    }
                    Err(_) => self.renderer = None,
                }
            }
            if let Some(renderer) = self.renderer.as_mut()
                && let Ok(composed) = renderer.render(raw, height)
            {
                return Ok((
                    composed.width,
                    composed.height,
                    composed.rgba,
                    composed.screen_rect,
                ));
            }
        }
        fallback_compose(raw, height)
    }
}

fn publish_screen(
    compose: &mut ComposeState,
    raw: &device::RawFrame,
    height: u32,
    tx: &Sender<FrameMsg>,
    waker: &Option<Waker>,
) -> Result<(), ()> {
    match compose.compose(raw, height) {
        Ok((width, height, rgba, screen_rect)) => {
            let message = FrameMsg::Frame {
                width,
                height,
                rgba,
                device: (raw.width, raw.height),
                screen_rect,
            };
            if tx.send(message).is_err() {
                return Err(());
            }
            if let Some(wake) = waker {
                wake();
            }
            Ok(())
        }
        Err(error) => {
            let _ = tx.send(FrameMsg::Error(error));
            if let Some(wake) = waker {
                wake();
            }
            Err(())
        }
    }
}

fn wait_for_nudge(
    nudge: &Arc<(Mutex<bool>, Condvar)>,
    stop: &AtomicBool,
    timeout: Duration,
) -> bool {
    let (lock, cv) = &**nudge;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut guard = if timeout.is_zero() {
        guard
    } else {
        cv.wait_timeout_while(guard, timeout, |flag| {
            !*flag && !stop.load(Ordering::Relaxed)
        })
        .unwrap_or_else(|e| e.into_inner())
        .0
    };
    let nudged = *guard;
    if nudged {
        *guard = false;
    }
    nudged
}

type Composed = (u32, u32, Vec<u8>, (f32, f32, f32, f32));

fn fallback_compose(raw: &device::RawFrame, target_height: u32) -> Result<Composed, String> {
    if raw.width == 0 || raw.height == 0 {
        return Err("empty screenshot".into());
    }
    let target_w = ((raw.width as u64 * target_height as u64 + raw.height as u64 / 2)
        / raw.height as u64)
        .max(1) as u32;
    let scaled = device::downscale_rgba(raw, target_w);
    Ok((
        scaled.width,
        scaled.height,
        scaled.rgba,
        (0.0, 0.0, 1.0, 1.0),
    ))
}

fn ensure_control(s: &mut State, key: &str) -> bool {
    if s.control(key)
        .is_some_and(|control| !control.stop.load(Ordering::Relaxed))
    {
        return true;
    }
    s.controls.retain(|control| control.avd != key);
    // Physical phones work with just adb; keep the control page reachable even when the SDK
    // tools are not installed in the usual place (the UI only offers Control when a device is
    // listed, and a missing SDK shows the setup checklist instead).
    let sdk = Sdk::discover().unwrap_or_else(|| {
        let root = setup::default_sdk_root();
        Sdk {
            emulator: avd_core::sdk::emulator_path(&root),
            adb: avd_core::sdk::which("adb"),
            avdmanager: None,
            sdkmanager: None,
            avd_home: avd_core::sdk::default_avd_home(),
            root,
        }
    });
    let Some(data) = s.data.as_ref() else {
        return false;
    };
    let (serial, display) = if let Some(running) = data.running.iter().find(|r| r.avd == key) {
        let display = data
            .avds
            .iter()
            .find(|a| a.name == key)
            .map(|a| a.display_name.clone())
            .unwrap_or_else(|| key.to_string());
        (running.serial.clone(), display)
    } else if let Some(adb) = data.adb.iter().find(|d| d.serial == key) {
        if adb.state != "device" {
            toast(
                s,
                "Device not ready",
                Some(format!(
                    "{} is {}. Authorize USB debugging on the phone and reconnect.",
                    adb.serial, adb.state
                )),
                true,
            );
            return false;
        }
        let display = adb
            .model
            .as_ref()
            .map(|m| m.replace('_', " "))
            .unwrap_or_else(|| adb.serial.clone());
        (adb.serial.clone(), display)
    } else {
        toast(
            s,
            "Device is not connected",
            Some(format!("Start \"{key}\" or connect the device again.")),
            true,
        );
        return false;
    };
    let is_emulator = data.running.iter().any(|r| r.avd == key);
    let skin_dir = if is_emulator {
        avd::skin_dir(&sdk, key)
    } else {
        None
    };
    let initial_aspect = skin_dir
        .as_ref()
        .and_then(|dir| SkinLayout::parse(dir, false).ok())
        .map(|layout| layout.layout_width as f32 / layout.layout_height.max(1) as f32)
        .unwrap_or(0.5);
    let avd_name = if is_emulator {
        key.to_string()
    } else {
        String::new()
    };
    let (tx, rx) = mpsc::channel::<FrameMsg>();
    let (cmd_tx, cmd_rx) = mpsc::channel::<ControlCmd>();
    let stop = Arc::new(AtomicBool::new(false));
    let target_height = Arc::new(AtomicU32::new(520));
    let nudge: Arc<(Mutex<bool>, Condvar)> = Arc::new((Mutex::new(false), Condvar::new()));
    let waker = s.waker.clone();

    // Capture thread: fast live frames over the emulator's gRPC endpoint (the same channel
    // Android Studio uses), with an adb screencap fallback for physical devices and emulators
    // started without gRPC.
    {
        let stop = stop.clone();
        let waker = waker.clone();
        let tx = tx.clone();
        let sdk = sdk.clone();
        let serial = serial.clone();
        let avd_name = avd_name.clone();
        let target_height = target_height.clone();
        let nudge = nudge.clone();
        let skin_dir = skin_dir.clone();
        std::thread::spawn(move || {
            let mut compose = ComposeState {
                skin_dir,
                renderer: None,
                skin_device: (0, 0),
            };
            if !avd_name.is_empty()
                && let Ok(client) =
                    avd_core::emulator_grpc::EmulatorClient::connect(&sdk, &avd_name, &serial)
            {
                let mut last: Option<(u32, u32, Vec<u8>, u32)> = None;
                let mut errors = 0u8;
                // After input, poll a few times 10 ms apart so the first post-input frame is
                // picked up as soon as the emulator draws it instead of waiting an idle period.
                let mut fast_polls = 0u8;
                let mut idle_polls = 0u8;
                loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let started = Instant::now();
                    match client.screenshot() {
                        Ok(raw) => {
                            errors = 0;
                            let height = target_height.load(Ordering::Relaxed).max(120);
                            let same = last.as_ref().is_some_and(|(w, h, rgba, last_h)| {
                                *last_h == height
                                    && *w == raw.width
                                    && *h == raw.height
                                    && *rgba == raw.rgba
                            });
                            if !same {
                                if publish_screen(&mut compose, &raw, height, &tx, &waker).is_err()
                                {
                                    return;
                                }
                                last = Some((raw.width, raw.height, raw.rgba, height));
                                fast_polls = 0;
                                idle_polls = 0;
                            }
                            let period = if same {
                                if fast_polls > 0 {
                                    fast_polls -= 1;
                                    Duration::from_millis(10)
                                } else {
                                    idle_polls = idle_polls.saturating_add(1);
                                    if idle_polls <= 2 {
                                        Duration::from_millis(55)
                                    } else if idle_polls <= 6 {
                                        Duration::from_millis(90)
                                    } else {
                                        // Several emulators can stream at once; back off polls
                                        // while a screen is static and wake instantly on input.
                                        Duration::from_millis(130)
                                    }
                                }
                            } else {
                                Duration::from_millis(32)
                            };
                            if wait_for_nudge(
                                &nudge,
                                &stop,
                                period.saturating_sub(started.elapsed()),
                            ) {
                                fast_polls = 5;
                                idle_polls = 0;
                            }
                        }
                        Err(_) => {
                            errors += 1;
                            if errors >= 3 {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(60));
                        }
                    }
                }
            }
            // adb screencap fallback (about once a second).
            loop {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                match device::screenshot_raw(&sdk, &serial) {
                    Ok(raw) => {
                        let height = target_height.load(Ordering::Relaxed).max(120);
                        if publish_screen(&mut compose, &raw, height, &tx, &waker).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        // The emulator may still be booting or briefly detached (e.g. snapshot
                        // load). Keep retrying until frames succeed or the control page closes;
                        // the refresh poll reports a real disconnect when the device is gone.
                        for _ in 0..5 {
                            if stop.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        continue;
                    }
                }
                // Rest briefly; an input command nudges the capture to start a fresh frame.
                wait_for_nudge(&nudge, &stop, Duration::from_millis(110));
            }
        });
    }

    // Input thread: one persistent adb shell for low-latency input, processed in order.
    {
        let sdk = sdk.clone();
        let serial = serial.clone();
        let avd_name = avd_name.clone();
        let stop = stop.clone();
        let tx = tx.clone();
        let nudge = nudge.clone();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let mut session: Option<device::InputSession> = None;
            let mut grpc_client: Option<avd_core::emulator_grpc::EmulatorClient> =
                if avd_name.is_empty() {
                    None
                } else {
                    avd_core::emulator_grpc::EmulatorClient::connect(&sdk, &avd_name, &serial).ok()
                };
            let mut touch_active = false;
            let mut touch_start = (0i32, 0i32);
            let mut touch_via_grpc = false;
            let mut touch_started = Instant::now();
            while let Ok(cmd) = cmd_rx.recv() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let mut notice: Option<(String, bool)> = None;
                let mut capture_now = false;
                let mut generic_input = false;
                match &cmd {
                    ControlCmd::Rotate | ControlCmd::RotateLeft => {
                        let delta: u32 = if matches!(cmd, ControlCmd::RotateLeft) {
                            3
                        } else {
                            1
                        };
                        let result = (|| -> Result<String, String> {
                            let info = device::system_info(&sdk, &serial)?;
                            let next = (info.rotation + delta) % 4;
                            device::set_rotation(&sdk, &serial, next)?;
                            let label = match next {
                                0 => "portrait",
                                1 => "landscape",
                                2 => "upside down",
                                _ => "reverse landscape",
                            };
                            Ok(format!("Rotated to {label}"))
                        })();
                        notice = Some(match result {
                            Ok(message) => (message, false),
                            Err(error) => (format!("Rotate failed: {error}"), true),
                        });
                        capture_now = true;
                    }
                    ControlCmd::Screenshot { path } => {
                        match device::screenshot(&sdk, &serial, path) {
                            Ok(saved) => {
                                notice = Some((
                                    format!("Screenshot saved to {}", saved.display()),
                                    false,
                                ))
                            }
                            Err(error) => {
                                notice = Some((format!("Screenshot failed: {error}"), true))
                            }
                        }
                    }
                    ControlCmd::ExtendedControls => {
                        if let Err(error) = avd_core::emulator_grpc::show_extended_controls(
                            &sdk, &avd_name, &serial, 0,
                        ) {
                            notice = Some((error, true));
                        }
                    }
                    ControlCmd::TouchDown(x, y) => {
                        touch_active = true;
                        touch_start = (*x, *y);
                        touch_via_grpc = false;
                        touch_started = Instant::now();
                        if grpc_client.is_none() && !avd_name.is_empty() {
                            grpc_client = avd_core::emulator_grpc::EmulatorClient::connect(
                                &sdk, &avd_name, &serial,
                            )
                            .ok();
                        }
                        if let Some(client) = grpc_client.as_ref() {
                            if client.send_touch(*x, *y, true).is_ok() {
                                touch_via_grpc = true;
                            } else {
                                grpc_client = None;
                            }
                        }
                        capture_now = true;
                    }
                    ControlCmd::TouchMove(x, y) => {
                        if touch_active {
                            if touch_via_grpc
                                && let Some(client) = grpc_client.as_ref()
                                && client.send_touch(*x, *y, true).is_err()
                            {
                                grpc_client = None;
                                touch_via_grpc = false;
                            }
                            capture_now = true;
                        }
                    }
                    ControlCmd::TouchUp(x, y) => {
                        if touch_active {
                            let (sx, sy) = touch_start;
                            let moved = (*x - sx).abs().max(*y - sy).abs();
                            if touch_via_grpc {
                                if let Some(client) = grpc_client.as_ref() {
                                    if client.send_touch(*x, *y, false).is_err() {
                                        grpc_client = None;
                                        let ms = (touch_started.elapsed().as_millis() as u64)
                                            .clamp(50, 1200);
                                        if let Err(error) =
                                            device::input_swipe(&sdk, &serial, sx, sy, *x, *y, ms)
                                        {
                                            notice = Some((format!("Input failed: {error}"), true));
                                        }
                                    }
                                } else if let Err(error) = device::input_tap(&sdk, &serial, *x, *y)
                                {
                                    notice = Some((format!("Input failed: {error}"), true));
                                }
                            } else {
                                let result = if moved <= 6 {
                                    device::input_tap(&sdk, &serial, *x, *y)
                                } else {
                                    let ms = (touch_started.elapsed().as_millis() as u64)
                                        .clamp(50, 1200);
                                    device::input_swipe(&sdk, &serial, sx, sy, *x, *y, ms)
                                };
                                if let Err(error) = result {
                                    notice = Some((format!("Input failed: {error}"), true));
                                }
                            }
                            touch_active = false;
                            capture_now = true;
                        }
                    }
                    ControlCmd::Tap(..)
                    | ControlCmd::Key(_)
                    | ControlCmd::Swipe { .. }
                    | ControlCmd::Type { .. } => generic_input = true,
                }
                if generic_input {
                    let commands: Vec<String> = match &cmd {
                        ControlCmd::Tap(x, y) => vec![format!("input tap {x} {y}")],
                        ControlCmd::Key(key) => vec![device::input_key_command(key)],
                        ControlCmd::Swipe { x1, y1, x2, y2, ms } => {
                            vec![format!("input swipe {x1} {y1} {x2} {y2} {ms}")]
                        }
                        ControlCmd::Type { text, enter } => {
                            let mut lines = device::input_text_commands(text);
                            if *enter {
                                lines.push("input keyevent 66".into());
                            }
                            lines
                        }
                        _ => Vec::new(),
                    };
                    let mut delivered = false;
                    if session.is_none() {
                        session = device::InputSession::start(&sdk, &serial).ok();
                    }
                    if let Some(open) = session.as_mut() {
                        let mut ok = true;
                        for line in &commands {
                            if open.run(line).is_err() {
                                ok = false;
                                break;
                            }
                        }
                        delivered = ok;
                        if !ok {
                            session = None;
                        }
                    }
                    if !delivered {
                        // Fallback to one-shot adb calls when the persistent shell is unavailable.
                        let result = match &cmd {
                            ControlCmd::Tap(x, y) => device::input_tap(&sdk, &serial, *x, *y),
                            ControlCmd::Key(key) => device::input_key(&sdk, &serial, key),
                            ControlCmd::Swipe { x1, y1, x2, y2, ms } => {
                                device::input_swipe(&sdk, &serial, *x1, *y1, *x2, *y2, *ms)
                            }
                            ControlCmd::Type { text, enter } => {
                                device::input_text(&sdk, &serial, text).and_then(|_| {
                                    if *enter {
                                        device::input_key(&sdk, &serial, "enter")
                                    } else {
                                        Ok(())
                                    }
                                })
                            }
                            _ => Ok(()),
                        };
                        if let Err(error) = result {
                            notice = Some((format!("Input failed: {error}"), true));
                        }
                    }
                    capture_now = true;
                }
                if let Some((message, error)) = notice {
                    let _ = tx.send(FrameMsg::Notice { message, error });
                    if let Some(wake) = &waker {
                        wake();
                    }
                }
                if capture_now {
                    let (lock, cv) = &*nudge;
                    {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        *guard = true;
                    }
                    cv.notify_one();
                }
            }
        });
    }

    s.controls.push(Control {
        avd: key.to_string(),
        display,
        serial,
        rx,
        commands: cmd_tx,
        stop,
        frame: None,
        device_size: (0, 0),
        screen_rect: (0.0, 0.0, 1.0, 1.0),
        frame_aspect: initial_aspect,
        target_height,
        error: None,
        missed: 0,
        text: TextEdit::default(),
    });
    true
}

/// Open the full control page for a device, starting its live session if needed.
pub fn open_control(s: &mut State, key: &str) {
    if ensure_control(s, key) {
        s.open_control = Some(key.to_string());
        s.preview_touch = None;
    }
}

/// Leave the full control page. Returns to the multi-view grid when it was opened from there.
pub fn close_control(s: &mut State) {
    s.open_control = None;
    s.preview_touch = None;
    if s.multi_view {
        // Drop sessions that died on the full page so the grid can start them again.
        let existing = std::mem::take(&mut s.controls);
        for control in existing {
            if !control.stop.load(Ordering::Relaxed) {
                s.controls.push(control);
            }
        }
        ensure_multi_controls(s);
    } else {
        stop_all_controls(s);
    }
    request_refresh(s);
}

fn stop_all_controls(s: &mut State) {
    for control in s.controls.drain(..) {
        control.stop.store(true, Ordering::Relaxed);
    }
    s.preview_touch = None;
}

/// Show the grid of every AVD, with live sessions for running emulators.
pub fn open_multi(s: &mut State) {
    s.multi_view = true;
    s.open_control = None;
    s.preview_touch = None;
    ensure_multi_controls(s);
    request_refresh(s);
}

/// Leave the multi-view grid, stopping its live sessions.
pub fn close_multi(s: &mut State) {
    s.multi_view = false;
    s.open_control = None;
    stop_all_controls(s);
    request_refresh(s);
}

/// Ensure each running AVD has a live capture/input session while multi-view is open.
pub fn ensure_multi_controls(s: &mut State) {
    if !s.multi_view {
        return;
    }
    let running: Vec<String> = s
        .data
        .as_ref()
        .map(|data| {
            data.running
                .iter()
                .filter(|r| data.avds.iter().any(|a| a.name == r.avd))
                .map(|r| r.avd.clone())
                .collect()
        })
        .unwrap_or_default();
    for name in running {
        if s.control(&name).is_none() {
            ensure_control(s, &name);
        }
    }
}

/// Queue an input command for one device's input worker (processed in order).
pub fn control_command_for(s: &mut State, key: &str, cmd: ControlCmd) {
    if let Some(control) = s.control(key) {
        let _ = control.commands.send(cmd);
    }
}

/// Queue an input command for the full control page's input worker.
pub fn control_command(s: &mut State, cmd: ControlCmd) {
    if let Some(key) = s.open_control.clone() {
        control_command_for(s, &key, cmd);
    }
}

pub fn control_rotate(s: &mut State) {
    control_command(s, ControlCmd::Rotate);
}

fn control_key_path(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn control_screenshot(s: &mut State) {
    let Some(key) = s.open_control.clone() else {
        return;
    };
    let path = std::env::temp_dir().join(format!("avd-{}-screen.png", control_key_path(&key)));
    control_command_for(s, &key, ControlCmd::Screenshot { path });
}

pub fn control_rotate_left(s: &mut State) {
    control_command(s, ControlCmd::RotateLeft);
}

// ---------------------------------------------------------------- Extended Controls actions

pub fn control_extended_controls(s: &mut State) {
    control_command(s, ControlCmd::ExtendedControls);
}

pub fn control_extended_controls_for(s: &mut State, key: &str) {
    control_command_for(s, key, ControlCmd::ExtendedControls);
}

pub fn control_key(s: &mut State, key: &str) {
    control_command(s, ControlCmd::Key(key.to_string()));
}

pub fn control_scroll(s: &mut State, down: bool) {
    let Some(key) = s.open_control.clone() else {
        return;
    };
    let Some((dw, dh)) = s.control(&key).map(|c| c.device_size) else {
        return;
    };
    if dw == 0 || dh == 0 {
        return;
    }
    let cx = (dw / 2) as i32;
    let upper = (dh as f32 * 0.28) as i32;
    let lower = (dh as f32 * 0.72) as i32;
    let (y1, y2) = if down { (lower, upper) } else { (upper, lower) };
    control_command_for(
        s,
        &key,
        ControlCmd::Swipe {
            x1: cx,
            y1,
            x2: cx,
            y2,
            ms: 320,
        },
    );
}

pub fn send_control_text(s: &mut State, enter: bool) {
    let Some(key) = s.open_control.clone() else {
        return;
    };
    let Some(control) = s.control_mut(&key) else {
        return;
    };
    let text = control.text.text.clone();
    if text.is_empty() && !enter {
        return;
    }
    control.text = TextEdit::default();
    if text.is_empty() {
        control_command_for(s, &key, ControlCmd::Key("enter".into()));
    } else {
        control_command_for(s, &key, ControlCmd::Type { text, enter });
    }
}

// ---------------------------------------------------------------- one-call setup

fn percent_in(line: &str) -> Option<f32> {
    let percent = line.find('%')?;
    let bytes = line.as_bytes();
    let mut start = percent;
    while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
        start -= 1;
    }
    if start == percent {
        return None;
    }
    line[start..percent]
        .parse::<f32>()
        .ok()
        .map(|v| (v / 100.0).clamp(0.0, 1.0))
}

pub fn start_setup(s: &mut State) {
    if s.setup_job.is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel::<SetupMsg>();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_thread = cancel.clone();
    let waker = s.waker.clone();
    std::thread::spawn(move || {
        let request = setup::QuickSetup {
            root: None,
            name: String::new(),
            image: None,
            device: None,
            ram_mb: Some(2048),
            cores: Some(2),
            disk_gb: Some(8),
            start: true,
            headless: false,
            hidden_window: true,
            boot_timeout_s: 300,
        };
        let mut on_line = |line: &str| {
            let _ = tx.send(SetupMsg::Line(line.to_string()));
            if let Some(wake) = &waker {
                wake();
            }
        };
        let result = setup::quick_setup(&request, Some(&cancel_thread), &mut on_line);
        let _ = tx.send(SetupMsg::Done(result.map(Box::new)));
        if let Some(wake) = &waker {
            wake();
        }
    });
    s.setup_job = Some(SetupJob {
        rx,
        cancel,
        status: "Checking the Android SDK…".into(),
        progress: None,
        cancelling: false,
    });
}

pub fn cancel_setup(s: &mut State) {
    if let Some(job) = s.setup_job.as_mut() {
        job.cancel.store(true, Ordering::Relaxed);
        job.cancelling = true;
        job.status = "Cancelling…".into();
    }
}

// ---------------------------------------------------------------- pair / connect a device

pub fn open_pair(s: &mut State) {
    s.pair = Some(PairForm {
        address: TextEdit::default(),
        code: TextEdit::default(),
        error: None,
        busy: false,
    });
}

pub fn close_pair(s: &mut State) {
    s.pair = None;
}

/// `pair = true` pairs with a pairing port + code; `pair = false` runs `adb connect` with the address.
pub fn submit_pair(s: &mut State, pair: bool) {
    let Some(form) = s.pair.as_mut() else { return };
    if form.busy {
        return;
    }
    let address = form.address.text.trim().to_string();
    let code = form.code.text.trim().to_string();
    if address.is_empty() {
        form.error = Some(
            "Enter the IP address and port shown on the phone's Wireless debugging screen.".into(),
        );
        return;
    }
    if pair && code.is_empty() {
        form.error = Some("Enter the pairing code shown on the phone.".into());
        return;
    }
    form.busy = true;
    form.error = None;
    s.pair_action
        .request((address, code, pair), |(address, code, pair)| -> Result<String, String> {
            let sdk = Sdk::discover().ok_or_else(|| view::SDK_MISSING.to_string())?;
            if pair {
                let output = device::adb_pair(&sdk, &address, &code)?;
                Ok(format!(
                    "Paired with {address}: {output} · Now use Connect with the IP:port on the main Wireless debugging screen."
                ))
            } else {
                let output = device::adb_connect(&sdk, &address)?;
                Ok(output)
            }
        });
}

// ---------------------------------------------------------------- Wear OS pairing

pub fn wear_choices(s: &State) -> Vec<WearChoice> {
    let Some(data) = s.data.as_ref() else {
        return Vec::new();
    };
    let mut choices = Vec::new();
    for a in &data.avds {
        let is_wear = avd_core::wear::avd_is_wear(a);
        let running_serial = data
            .running
            .iter()
            .find(|r| r.avd == a.name)
            .map(|r| r.serial.clone());
        let online = running_serial.as_ref().is_some_and(|serial| {
            data.adb
                .iter()
                .any(|d| d.serial == *serial && d.state == "device")
        });
        let (key, detail) = if online {
            let serial = running_serial.clone().unwrap_or_default();
            (serial.clone(), format!("Emulator · {serial}"))
        } else {
            (a.name.clone(), "AVD · starts automatically".to_string())
        };
        choices.push(WearChoice {
            key,
            label: a.display_name.clone(),
            detail,
            is_wear,
            online,
            avd: Some(a.name.clone()),
            serial: running_serial,
        });
    }
    for d in &data.adb {
        if d.kind == "emulator" || d.state != "device" {
            continue;
        }
        let label = d
            .model
            .clone()
            .map(|m| m.replace('_', " "))
            .unwrap_or_else(|| d.serial.clone());
        let detail = format!(
            "{} · {}",
            if d.kind == "network" { "Wi-Fi" } else { "USB" },
            d.serial
        );
        choices.push(WearChoice {
            key: d.serial.clone(),
            label,
            detail,
            is_wear: avd_core::wear::adb_model_looks_wear(d),
            online: true,
            avd: None,
            serial: Some(d.serial.clone()),
        });
    }
    choices.sort_by(|a, b| a.is_wear.cmp(&b.is_wear).then(a.label.cmp(&b.label)));
    choices
}

pub fn open_wear_pair(s: &mut State) {
    s.wear_pair = Some(WearPairForm {
        phone: None,
        wear: None,
        error: None,
        status: None,
        busy: false,
    });
}

pub fn close_wear_pair(s: &mut State) {
    if s.wear_pair.as_ref().is_some_and(|form| !form.busy) {
        s.wear_pair = None;
    }
}

pub fn submit_wear_pair(s: &mut State) {
    let Some((phone_key, wear_key)) = s.wear_pair.as_ref().and_then(|form| {
        if form.busy {
            None
        } else {
            Some((form.phone.clone(), form.wear.clone()))
        }
    }) else {
        return;
    };
    let (Some(phone_key), Some(wear_key)) = (phone_key, wear_key) else {
        if let Some(form) = s.wear_pair.as_mut() {
            form.error = Some("Choose a phone and a Wear device first.".into());
        }
        return;
    };
    let choices = wear_choices(s);
    let phone = choices
        .iter()
        .find(|choice| choice.key == phone_key && !choice.is_wear)
        .cloned();
    let wear = choices
        .iter()
        .find(|choice| choice.key == wear_key && choice.is_wear)
        .cloned();
    let (Some(phone), Some(wear)) = (phone, wear) else {
        if let Some(form) = s.wear_pair.as_mut() {
            form.error = Some("The selected device is no longer available.".into());
        }
        return;
    };
    let Some(form) = s.wear_pair.as_mut() else {
        return;
    };
    form.busy = true;
    form.error = None;
    form.status = Some("Starting devices and pairing…".into());
    s.wear_pair_action.request((phone, wear), |(phone, wear)| {
        let sdk = Sdk::discover().ok_or_else(|| view::SDK_MISSING.to_string())?;
        let resolve = |choice: &WearChoice, role: &str| -> Result<(String, String), String> {
            if choice.online
                && let Some(serial) = &choice.serial
            {
                return Ok((serial.clone(), choice.avd.clone().unwrap_or_default()));
            }
            let avd_name = choice
                .avd
                .clone()
                .ok_or_else(|| format!("{role} {}: no running serial", choice.label))?;
            let serial = if let Some(serial) = device::serial_for_avd(&sdk, &avd_name) {
                serial
            } else {
                avd::start_avd(
                    &sdk,
                    &avd_name,
                    &LaunchOptions {
                        cold: false,
                        headless: false,
                        hidden_window: true,
                        extra: Vec::new(),
                    },
                )
                .map_err(|e| format!("could not start {role} AVD {avd_name}: {e}"))?;
                let boot = device::wait_boot(&sdk, &avd_name, Duration::from_secs(180))
                    .map_err(|e| format!("{role} AVD {avd_name} did not finish booting: {e}"))?;
                boot.serial
            };
            if !device::is_booted(&sdk, &serial) {
                let _ = device::wait_boot(&sdk, &avd_name, Duration::from_secs(120));
            }
            Ok((serial, avd_name))
        };
        let (phone_serial, _) = resolve(&phone, "Phone")?;
        let (wear_serial, wear_name) = resolve(&wear, "Wear")?;
        let status = avd_core::wear::pair_wearable(&sdk, &phone_serial, &wear_serial, &wear_name)?;
        Ok(status.message)
    });
}

pub fn open_create(s: &mut State) {
    s.form_devices.clear();
    s.form_images.clear();
    s.lists_error = None;
    s.loading_devices = true;
    s.loading_images = true;
    s.devices_loader.request((), |_| {
        let sdk = Sdk::discover().ok_or_else(|| view::SDK_MISSING.to_string())?;
        packages::list_devices(&sdk)
    });
    s.images_loader.request((), |_| {
        Sdk::discover()
            .map(|sdk| packages::installed_images(&sdk))
            .unwrap_or_default()
    });
    s.form = Some(Form {
        mode: FormMode::Create,
        original: String::new(),
        display: String::new(),
        name: TextEdit::default(),
        ram: TextEdit::new("2048"),
        cores: TextEdit::new("2"),
        disk: TextEdit::new("8"),
        device: 0,
        image: 0,
        device_open: false,
        image_open: false,
        lists_loaded: false,
        submitting: false,
        error: None,
    });
}

pub fn open_edit(s: &mut State, name: &str) {
    let Some(avd) = s
        .data
        .as_ref()
        .and_then(|d| d.avds.iter().find(|a| a.name == name))
        .cloned()
    else {
        return;
    };
    let ram = if avd.ram_mb > 0 {
        avd.ram_mb.to_string()
    } else {
        "2048".to_string()
    };
    let cores = if avd.cores > 0 {
        avd.cores.to_string()
    } else {
        "2".to_string()
    };
    let disk_gb = avd
        .disk
        .trim()
        .trim_end_matches(['G', 'g', 'M', 'm'])
        .parse::<u32>()
        .map(|n| {
            if avd.disk.ends_with(['M', 'm']) {
                (n / 1024).max(1)
            } else {
                n
            }
        })
        .unwrap_or(8);
    s.form = Some(Form {
        mode: FormMode::Edit,
        original: avd.name.clone(),
        display: avd.display_name.clone(),
        name: TextEdit::new(avd.name.clone()),
        ram: TextEdit::new(ram),
        cores: TextEdit::new(cores),
        disk: TextEdit::new(disk_gb.to_string()),
        device: 0,
        image: 0,
        device_open: false,
        image_open: false,
        lists_loaded: true,
        submitting: false,
        error: None,
    });
}

pub fn close_form(s: &mut State) {
    s.form = None;
}

fn parse_u32_field(edit: &TextEdit, what: &str, min: u32, max: u32) -> Result<u32, String> {
    let raw = edit.text.trim();
    let value: u32 = raw
        .parse()
        .map_err(|_| format!("{what} must be a whole number (got \"{raw}\")"))?;
    if value < min || value > max {
        return Err(format!("{what} must be between {min} and {max}"));
    }
    Ok(value)
}

pub fn submit_form(s: &mut State) {
    let Some(form) = s.form.as_mut() else { return };
    if form.submitting {
        return;
    }
    let parsed = (|| -> Result<(u32, u32, u32), String> {
        let ram = parse_u32_field(&form.ram, "RAM (MB)", 256, 262_144)?;
        let cores = parse_u32_field(&form.cores, "CPU cores", 1, 64)?;
        let disk = parse_u32_field(&form.disk, "Internal storage (GB)", 1, 2048)?;
        Ok((ram, cores, disk))
    })();
    let (ram, cores, disk) = match parsed {
        Ok(values) => values,
        Err(error) => {
            form.error = Some(error);
            return;
        }
    };
    match form.mode {
        FormMode::Edit => {
            let name = form.original.clone();
            form.submitting = true;
            form.error = None;
            form.device_open = false;
            form.image_open = false;
            request_action(
                s,
                ActionRequest::Update {
                    name,
                    ram,
                    cores,
                    disk,
                },
            );
        }
        FormMode::Create => {
            let name = form.name.text.trim().to_string();
            if let Err(error) = avd::validate_name(&name) {
                form.error = Some(format!("Name: {error}"));
                return;
            }
            if s.data
                .as_ref()
                .is_some_and(|d| d.avds.iter().any(|a| a.name == name))
            {
                form.error = Some(format!("An AVD named \"{name}\" already exists."));
                return;
            }
            if s.form_images.is_empty() || form.image >= s.form_images.len() {
                form.error = Some(
                    "Pick a system image (download one under SDK packages if the list is empty)."
                        .into(),
                );
                return;
            }
            let image = s.form_images[form.image].package.clone();
            let device = s
                .form_devices
                .get(form.device)
                .map(|d| d.id.clone())
                .unwrap_or_default();
            form.submitting = true;
            form.error = None;
            form.device_open = false;
            form.image_open = false;
            request_action(
                s,
                ActionRequest::Create {
                    name,
                    image,
                    device,
                    ram,
                    cores,
                    disk,
                },
            );
        }
    }
}

pub fn set_device_choice(s: &mut State, label: &str) {
    let Some(index) = s
        .form_devices
        .iter()
        .position(|d| format!("{} ({})", d.name, d.id) == label)
    else {
        return;
    };
    if let Some(form) = s.form.as_mut() {
        form.device = index;
        form.device_open = false;
    }
}

pub fn set_image_choice(s: &mut State, label: &str) {
    let Some(index) = s.form_images.iter().position(|i| i.label == label) else {
        return;
    };
    if let Some(form) = s.form.as_mut() {
        form.image = index;
        form.image_open = false;
    }
}

pub fn toggle_device_open(s: &mut State) {
    if let Some(form) = s.form.as_mut() {
        form.device_open = !form.device_open;
        form.image_open = false;
    }
}

pub fn toggle_image_open(s: &mut State) {
    if let Some(form) = s.form.as_mut() {
        form.image_open = !form.image_open;
        form.device_open = false;
    }
}

pub fn close_selects(s: &mut State) {
    if let Some(form) = s.form.as_mut() {
        form.device_open = false;
        form.image_open = false;
    }
}

pub fn open_packages(s: &mut State) {
    s.packages_open = true;
    if !s.packages_loaded && !s.packages_loading {
        reload_packages(s);
    }
}

pub fn reload_packages(s: &mut State) {
    s.packages_loading = true;
    s.packages_error = None;
    s.packages_loader.request((), |_| load_packages());
}

pub fn close_packages(s: &mut State) {
    s.packages_open = false;
    s.packages_query = TextEdit::default();
}

pub fn start_install(s: &mut State, package: &str) {
    if s.install.is_some() {
        toast(
            s,
            "A download is already running",
            Some("Wait for it to finish or cancel it first.".into()),
            true,
        );
        return;
    }
    let package = package.to_string();
    let (tx, rx) = mpsc::channel::<JobMsg>();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_thread = cancel.clone();
    let waker = s.waker.clone();
    let pkg_thread = package.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<String, String> {
            let sdk = Sdk::discover().ok_or_else(|| view::SDK_MISSING.to_string())?;
            let mut on_line = |line: &str| {
                let _ = tx.send(JobMsg::Line(line.to_string()));
                if let Some(w) = &waker {
                    w();
                }
            };
            let result =
                packages::install_package(&sdk, &pkg_thread, Some(&cancel_thread), &mut on_line);
            if let Some(w) = &waker {
                w();
            }
            result
        })();
        let _ = tx.send(JobMsg::Done(result));
        if let Some(w) = &waker {
            w();
        }
    });
    s.install = Some(InstallJob {
        package,
        rx,
        cancel,
        progress: None,
        status: "Starting sdkmanager…".into(),
        cancelling: false,
    });
}

pub fn cancel_install(s: &mut State) {
    if let Some(job) = s.install.as_mut() {
        job.cancel.store(true, Ordering::Relaxed);
        job.cancelling = true;
        job.status = "Cancelling…".into();
    }
}

// ---------------------------------------------------------------- poll

pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if s.frozen {
        return false;
    }
    let mut changed = false;

    if now >= s.next_refresh {
        s.next_refresh = now + REFRESH_SECS;
        s.refresh.request((), |_| load_data());
        tx.wake_at(s.next_refresh);
    }
    if let Some(data) = s.refresh.take() {
        let sdk_missing = data.sdk.is_none();
        s.data = Some(data);
        if s.env.is_none() && sdk_missing {
            s.env_loader.request((), |_| setup::environment_report());
        }
        if let Some(data) = s.data.as_ref() {
            for control in s.controls.iter_mut() {
                let still_connected = data
                    .adb
                    .iter()
                    .any(|x| x.serial == control.serial && x.state == "device");
                if still_connected {
                    control.missed = 0;
                } else if control.frame.is_some() {
                    control.missed = control.missed.saturating_add(1);
                    if control.missed >= 2 && control.error.is_none() {
                        control.error = Some("The device disconnected".to_string());
                        control.stop.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        // Drop dead sessions except the one shown on the full control page (which reports the
        // disconnect in place). Grid tiles fall back to their stopped state and can start again.
        let open_key = s.open_control.clone();
        s.controls.retain(|control| {
            !(control.stop.load(Ordering::Relaxed)
                && open_key.as_deref() != Some(control.avd.as_str()))
        });
        if let Some(key) = s.open_control.clone()
            && s.control(&key).is_none()
        {
            s.open_control = None;
            s.preview_touch = None;
        }
        // Forget finished starts and timed-out start requests.
        let now = std::time::Instant::now();
        let booted = s
            .data
            .as_ref()
            .map(|d| d.booted.clone())
            .unwrap_or_default();
        s.starting.retain(|(name, since)| {
            !booted.contains(name) && now.duration_since(*since) < Duration::from_secs(240)
        });
        // Open the control page once a requested start has finished booting (or keep the grid
        // up to date when starting from multi-view).
        if let Some(pending) = s.pending_control.clone() {
            let ready = s
                .data
                .as_ref()
                .is_some_and(|d| d.booted.iter().any(|name| name == &pending));
            if ready {
                s.pending_control = None;
                if s.multi_view {
                    ensure_multi_controls(s);
                } else {
                    open_control(s, &pending);
                }
            }
        }
        if s.multi_view {
            ensure_multi_controls(s);
        }
        changed = true;
    }

    if let Some(report) = s.env_loader.take() {
        s.env = Some(report);
        changed = true;
    }

    if let Some(result) = s.devices_loader.take() {
        s.loading_devices = false;
        match result {
            Ok(devices) => {
                s.form_devices = devices;
                s.lists_error = None;
            }
            Err(error) => {
                s.lists_error = Some(error);
            }
        }
        if !s.loading_devices
            && !s.loading_images
            && let Some(form) = s.form.as_mut()
            && form.mode == FormMode::Create
            && !form.lists_loaded
        {
            form.lists_loaded = true;
            if form.image == 0 {
                form.image = best_image_index(&s.form_images);
            }
            if form.device == 0 {
                form.device = best_device_index(&s.form_devices);
            }
        }
        changed = true;
    }
    if let Some(images) = s.images_loader.take() {
        s.loading_images = false;
        let previous_label = s
            .form
            .as_ref()
            .and_then(|form| s.form_images.get(form.image).map(|img| img.label.clone()));
        let had_images = !s.form_images.is_empty();
        let fallback = best_image_index(&images);
        s.form_images = images;
        if let Some(form) = s.form.as_mut() {
            if !s.loading_devices && !form.lists_loaded && form.mode == FormMode::Create {
                // Devices have not arrived yet; defaults are picked once both lists are in.
            } else if let Some(label) = previous_label {
                if let Some(index) = s.form_images.iter().position(|img| img.label == label) {
                    form.image = index;
                } else if !had_images {
                    form.image = fallback;
                }
            } else if form.mode == FormMode::Create {
                form.image = fallback;
            }
        }
        changed = true;
    }

    if let Some(done) = s.action.take() {
        s.next_refresh = 0.0;
        match done.kind {
            ActionKind::Create | ActionKind::Update => match done.result {
                Ok(message) => {
                    s.form = None;
                    toast(s, message, None, false);
                }
                Err(error) => {
                    if let Some(form) = s.form.as_mut() {
                        form.submitting = false;
                        form.error = Some(error);
                    } else {
                        toast(s, "Something went wrong", Some(error), true);
                    }
                }
            },
            ActionKind::Start => match done.result {
                Ok(message) => {
                    s.mark_starting(&done.name);
                    toast(
                        s,
                        message,
                        Some("The device view opens as soon as it finishes booting.".into()),
                        false,
                    );
                }
                Err(error) => {
                    s.starting.retain(|(name, _)| name != &done.name);
                    if s.pending_control.as_deref() == Some(done.name.as_str()) {
                        s.pending_control = None;
                    }
                    toast(s, "Could not start the emulator", Some(error), true);
                }
            },
            _ => match done.result {
                Ok(message) => toast(s, message, None, false),
                Err(error) => toast(s, "Something went wrong", Some(error), true),
            },
        }
        changed = true;
    }

    if let Some(result) = s.packages_loader.take() {
        s.packages_loading = false;
        match result {
            Ok(list) => {
                s.packages = list;
                s.packages_loaded = true;
                s.packages_error = None;
            }
            Err(error) => {
                s.packages_error = Some(error);
            }
        }
        changed = true;
    }

    let mut install_done: Option<Result<String, String>> = None;
    if let Some(job) = s.install.as_mut() {
        loop {
            match job.rx.try_recv() {
                Ok(JobMsg::Line(line)) => {
                    if let Some(progress) = packages::parse_progress(&line) {
                        job.progress = Some(progress);
                    }
                    let tidy = packages::tidy_progress_line(&line);
                    if !tidy.is_empty() {
                        job.status = tidy;
                    }
                    changed = true;
                }
                Ok(JobMsg::Done(result)) => {
                    install_done = Some(result);
                    changed = true;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    install_done = Some(Err("sdkmanager exited unexpectedly".into()));
                    changed = true;
                    break;
                }
            }
        }
    }
    if let Some(result) = install_done
        && let Some(job) = s.install.take()
    {
        match result {
            Ok(_) => {
                toast(s, format!("Installed {}", job.package), None, false);
                s.packages_loading = true;
                s.packages_error = None;
                s.packages_loaded = false;
                s.packages_loader.request((), |_| load_packages());
                if s.form.as_ref().is_some_and(|f| f.mode == FormMode::Create) {
                    s.loading_images = true;
                    s.images_loader.request((), |_| {
                        Sdk::discover()
                            .map(|sdk| packages::installed_images(&sdk))
                            .unwrap_or_default()
                    });
                }
            }
            Err(error) if error == "cancelled" => {
                toast(s, "Download cancelled", Some(job.package), false);
            }
            Err(error) => {
                toast(
                    s,
                    format!("Could not install {}", job.package),
                    Some(error),
                    true,
                );
            }
        }
        s.next_refresh = 0.0;
    }

    // Live preview frames and input notices from every open device session.
    let mut frame_received = false;
    let mut notices: Vec<(String, bool)> = Vec::new();
    for control in s.controls.iter_mut() {
        loop {
            match control.rx.try_recv() {
                Ok(FrameMsg::Frame {
                    width,
                    height,
                    rgba,
                    device,
                    screen_rect,
                }) => {
                    match &control.frame {
                        Some(pixels) => {
                            let _ = pixels.replace(width, height, rgba);
                        }
                        None => control.frame = Some(Pixels::from_rgba(width, height, rgba)),
                    }
                    control.device_size = device;
                    control.screen_rect = screen_rect;
                    control.frame_aspect = width as f32 / height.max(1) as f32;
                    control.error = None;
                    control.missed = 0;
                    frame_received = true;
                }
                Ok(FrameMsg::Notice { message, error }) => notices.push((message, error)),
                Ok(FrameMsg::Error(error)) => {
                    control.error = Some(error);
                    control.stop.store(true, Ordering::Relaxed);
                    break;
                }
                Err(mpsc::TryRecvError::Empty) | Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
    }
    if frame_received {
        changed = true;
    }
    for (message, error) in notices {
        toast(s, message, None, error);
        changed = true;
    }
    if let Some(result) = s.pair_action.take() {
        match result {
            Ok(message) => {
                s.pair = None;
                toast(s, message, None, false);
                s.next_refresh = 0.0;
            }
            Err(error) => {
                if let Some(form) = s.pair.as_mut() {
                    form.busy = false;
                    form.error = Some(error);
                } else {
                    toast(s, "Could not connect device", Some(error), true);
                }
            }
        }
        changed = true;
    }
    if let Some(result) = s.wear_pair_action.take() {
        match result {
            Ok(message) => {
                if let Some(form) = s.wear_pair.as_mut() {
                    form.busy = false;
                    form.error = None;
                    form.status = Some(message.clone());
                }
                toast(s, "Wear pairing", Some(message), false);
                s.next_refresh = 0.0;
            }
            Err(error) => {
                if let Some(form) = s.wear_pair.as_mut() {
                    form.busy = false;
                    form.status = None;
                    form.error = Some(error);
                } else {
                    toast(s, "Wear pairing failed", Some(error), true);
                }
            }
        }
        changed = true;
    }

    // One-call setup progress.
    let mut setup_done: Option<Result<Box<setup::QuickSetupResult>, String>> = None;
    if let Some(job) = s.setup_job.as_mut() {
        loop {
            match job.rx.try_recv() {
                Ok(SetupMsg::Line(line)) => {
                    if let Some(percent) = percent_in(&line) {
                        job.progress = Some(percent);
                    } else if !line.trim().is_empty() {
                        job.progress = None;
                    }
                    if !line.trim().is_empty() {
                        job.status = line;
                    }
                    changed = true;
                }
                Ok(SetupMsg::Done(result)) => {
                    setup_done = Some(result);
                    changed = true;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    setup_done = Some(Err("the setup thread ended unexpectedly".into()));
                    changed = true;
                    break;
                }
            }
        }
    }
    if let Some(result) = setup_done {
        s.setup_job = None;
        s.next_refresh = 0.0;
        s.env_loader.request((), |_| setup::environment_report());
        match result {
            Ok(resolved) => {
                if resolved.started {
                    s.pending_control = Some(resolved.avd.name.clone());
                }
                toast(
                    s,
                    format!("Emulator ready: {}", resolved.avd.name),
                    Some(format!("SDK: {} · Opening the device view…", resolved.root)),
                    false,
                );
            }
            Err(error) if error == "cancelled" => toast(s, "Setup cancelled", None, false),
            Err(error) => {
                let description = if error.chars().count() > 260 {
                    format!("{}…", error.chars().take(260).collect::<String>())
                } else {
                    error
                };
                toast(s, "Quick setup failed", Some(description), true);
            }
        }
        changed = true;
    }

    changed
}

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker.clone());
    s.refresh.set_waker(waker.clone());
    s.action.set_waker(waker.clone());
    s.devices_loader.set_waker(waker.clone());
    s.images_loader.set_waker(waker.clone());
    s.packages_loader.set_waker(waker.clone());
    s.env_loader.set_waker(waker.clone());
    s.pair_action.set_waker(waker);
}

pub fn build_app() -> App<State> {
    App::new(AppSpec {
        scenes: SCENES,
        setup: Some(setup),
        poll: Some(poll),
        min_size: Some((760.0, 540.0)),
        ..AppSpec::new("AVD Manager", (940.0, 680.0), State::default, view::view)
    })
}

// ---------------------------------------------------------------- demo scenes

/// Sample data for headless screenshots and tests (`--scene NAME`).
pub fn demo_sdk() -> Sdk {
    Sdk {
        root: PathBuf::from("/home/you/Android/Sdk"),
        emulator: PathBuf::from("/home/you/Android/Sdk/emulator/emulator"),
        avdmanager: Some(PathBuf::from(
            "/home/you/Android/Sdk/cmdline-tools/latest/bin/avdmanager",
        )),
        sdkmanager: Some(PathBuf::from(
            "/home/you/Android/Sdk/cmdline-tools/latest/bin/sdkmanager",
        )),
        adb: Some(PathBuf::from("/home/you/Android/Sdk/platform-tools/adb")),
        avd_home: PathBuf::from("/home/you/.android/avd"),
    }
}

#[allow(clippy::too_many_arguments)]
fn demo_avd(
    name: &str,
    display: &str,
    api: &str,
    tag: &str,
    ram: u32,
    cores: u32,
    disk: &str,
    device: &str,
) -> avd::Avd {
    avd::Avd {
        name: name.to_string(),
        display_name: display.to_string(),
        dir: PathBuf::from(format!("/home/you/.android/avd/{name}.avd")),
        api: api.to_string(),
        tag: tag.to_string(),
        abi: "x86_64".to_string(),
        ram_mb: ram,
        cores,
        disk: disk.to_string(),
        device: device.to_string(),
    }
}

pub fn demo_state() -> State {
    let avds = vec![
        demo_avd(
            "Pixel_8_API_36",
            "Pixel 8",
            "android-36",
            "google_apis_playstore",
            4096,
            4,
            "16G",
            "pixel_8",
        ),
        demo_avd(
            "Pixel_Tablet_API_36",
            "Pixel Tablet",
            "android-36",
            "google_apis",
            2048,
            2,
            "8G",
            "pixel_tablet",
        ),
        demo_avd(
            "AOSP_API_35",
            "Android 15 AOSP",
            "android-35",
            "default",
            2048,
            2,
            "8G",
            "pixel_6",
        ),
    ];
    let running = vec![device::RunningEmulator {
        avd: "Pixel_8_API_36".to_string(),
        serial: "emulator-5554".to_string(),
        state: "device".to_string(),
    }];
    let adb = vec![
        device::AdbDeviceInfo {
            serial: "emulator-5554".to_string(),
            state: "device".to_string(),
            kind: "emulator".to_string(),
            model: Some("sdk_gphone64_x86_64".to_string()),
            product: Some("sdk_gphone64_x86_64".to_string()),
            device: Some("emu64xa".to_string()),
            transport_id: Some("1".to_string()),
        },
        device::AdbDeviceInfo {
            serial: "38241FDJH01234".to_string(),
            state: "device".to_string(),
            kind: "usb".to_string(),
            model: Some("Pixel_8_Pro".to_string()),
            product: Some("husky".to_string()),
            device: Some("husky".to_string()),
            transport_id: Some("2".to_string()),
        },
        device::AdbDeviceInfo {
            serial: "192.168.1.42:37000".to_string(),
            state: "device".to_string(),
            kind: "network".to_string(),
            model: Some("Pixel_7".to_string()),
            product: Some("panther".to_string()),
            device: Some("panther".to_string()),
            transport_id: Some("3".to_string()),
        },
    ];
    let mdns = vec![
        device::MdnsService {
            name: "adb-RFCX90401MA-KICoT4".to_string(),
            service: "_adb-tls-connect._tcp".to_string(),
            address: "192.168.68.223:44433".to_string(),
        },
        device::MdnsService {
            name: "adb-RFCW80JVHKP-6DhpAX".to_string(),
            service: "_adb-tls-pairing._tcp".to_string(),
            address: "192.168.68.215:37119".to_string(),
        },
    ];
    State {
        frozen: true,
        data: Some(Data {
            sdk: Some(demo_sdk()),
            avds,
            running,
            adb,
            mdns,
            booted: vec!["Pixel_8_API_36".to_string()],
        }),
        ..State::default()
    }
}

pub fn demo_devices() -> Vec<packages::DeviceDef> {
    let rows = [
        ("ai_glasses_device", "AI Glasses", Some("ai-glasses")),
        ("pixel_6", "Pixel 6", None),
        ("pixel_7", "Pixel 7", None),
        ("pixel_8", "Pixel 8", None),
        ("pixel_8a", "Pixel 8a", None),
        ("pixel_tablet", "Pixel Tablet", None),
        ("tv_1080p", "Television (1080p)", Some("android-tv")),
        (
            "wear_os_small_round",
            "Wear OS Small Round",
            Some("android-wear"),
        ),
    ];
    rows.iter()
        .map(|(id, name, tag)| packages::DeviceDef {
            id: id.to_string(),
            name: name.to_string(),
            oem: "Google".to_string(),
            tag: tag.map(str::to_string),
        })
        .collect()
}

pub fn demo_images() -> Vec<packages::SystemImage> {
    let rows = [
        ("android-37.0", "google_apis"),
        ("android-36", "google_apis"),
        ("android-36", "google_apis_playstore"),
        ("android-35", "default"),
        ("android-34", "android-desktop"),
    ];
    let abi = packages::host_abi();
    let mut images: Vec<packages::SystemImage> = rows
        .iter()
        .map(|(api, tag)| packages::SystemImage {
            package: format!("system-images;{api};{tag};{abi}"),
            api: api.to_string(),
            tag: tag.to_string(),
            abi: abi.to_string(),
            label: packages::image_label(api, tag, abi),
        })
        .collect();
    images.sort_by(|a, b| a.package.cmp(&b.package));
    images
}

pub fn demo_packages() -> Vec<packages::Package> {
    let abi = packages::host_abi();
    let mk = |api: &str, tag: &str, version: &str, description: &str, installed: bool| {
        packages::Package {
            path: format!("system-images;{api};{tag};{abi}"),
            version: version.to_string(),
            description: description.replace("{abi_desc}", abi),
            installed,
            kind: "system-images".to_string(),
        }
    };
    let runtime = |path: &str, version: &str, description: &str, kind: &str| packages::Package {
        path: path.to_string(),
        version: version.to_string(),
        description: description.to_string(),
        installed: true,
        kind: kind.to_string(),
    };
    vec![
        runtime("emulator", "37.2.12", "Android Emulator", "emulator"),
        runtime(
            "platform-tools",
            "37.0.1",
            "Android SDK Platform-Tools",
            "platform-tools",
        ),
        mk(
            "android-36",
            "google_apis_playstore",
            "9",
            "Google Play {abi_desc} System Image",
            false,
        ),
        mk(
            "android-36",
            "google_apis",
            "8",
            "Google APIs {abi_desc} System Image",
            true,
        ),
        mk(
            "android-36",
            "default",
            "4",
            "{abi_desc} System Image",
            false,
        ),
        mk(
            "android-35",
            "google_apis",
            "8",
            "Google APIs {abi_desc} System Image",
            false,
        ),
        mk(
            "android-35",
            "google_apis_playstore",
            "9",
            "Google Play {abi_desc} System Image",
            true,
        ),
        mk(
            "android-34",
            "google_apis",
            "7",
            "Google APIs {abi_desc} System Image",
            false,
        ),
    ]
}

fn demo_create_form() -> Form {
    let images = demo_images();
    let image = images
        .iter()
        .position(|img| {
            img.package
                == format!(
                    "system-images;android-37.0;google_apis;{}",
                    packages::host_abi()
                )
        })
        .unwrap_or(0);
    Form {
        mode: FormMode::Create,
        original: String::new(),
        display: String::new(),
        name: TextEdit::new("Pixel_8_API_37"),
        ram: TextEdit::new("4096"),
        cores: TextEdit::new("4"),
        disk: TextEdit::new("16"),
        device: 3,
        image,
        device_open: false,
        image_open: false,
        lists_loaded: true,
        submitting: false,
        error: None,
    }
}

fn scene_overview(s: &mut State) {
    *s = demo_state();
}

fn scene_no_sdk(s: &mut State) {
    *s = demo_state();
    if let Some(data) = s.data.as_mut() {
        data.sdk = None;
        data.avds.clear();
        data.running.clear();
    }
}

fn scene_empty(s: &mut State) {
    *s = demo_state();
    if let Some(data) = s.data.as_mut() {
        data.avds.clear();
        data.running.clear();
    }
}

fn scene_create(s: &mut State) {
    *s = demo_state();
    s.form_devices = demo_devices();
    s.form_images = demo_images();
    s.form = Some(demo_create_form());
}

fn scene_create_image_select(s: &mut State) {
    scene_create(s);
    if let Some(form) = s.form.as_mut() {
        form.image_open = true;
    }
}

fn scene_edit(s: &mut State) {
    scene_create(s);
    s.form = Some(Form {
        mode: FormMode::Edit,
        original: "Pixel_Tablet_API_36".to_string(),
        display: "Pixel Tablet".to_string(),
        name: TextEdit::new("Pixel_Tablet_API_36"),
        ram: TextEdit::new("2048"),
        cores: TextEdit::new("2"),
        disk: TextEdit::new("8"),
        device: 0,
        image: 0,
        device_open: false,
        image_open: false,
        lists_loaded: true,
        submitting: false,
        error: None,
    });
}

fn scene_confirm(s: &mut State) {
    *s = demo_state();
    s.confirm = Some(Confirm {
        kind: ConfirmKind::Delete,
        name: "Pixel_Tablet_API_36".to_string(),
        display: "Pixel Tablet".to_string(),
    });
}

fn scene_packages(s: &mut State) {
    *s = demo_state();
    s.packages = demo_packages();
    s.packages_loaded = true;
    s.packages_open = true;
}

fn scene_toast(s: &mut State) {
    *s = demo_state();
    s.toast = Some(ToastMsg {
        id: 1,
        title: "Created \"AOSP_API_35\"".to_string(),
        description: Some("Start it from the list; the first boot can take a minute.".to_string()),
        error: false,
    });
}

/// A synthetic 270x600 "phone screen" used by the control demo scene and tests: a dark
/// gradient with an accent header, list cards and a bottom navigation bar.
pub fn demo_screen_pixels() -> Pixels {
    let (w, h, rgba) = demo_screen_rgba();
    Pixels::from_rgba(w, h, rgba)
}

/// Synthetic 270x600 phone screen pixels used by the control demo scene and tests.
pub fn demo_screen_rgba() -> (u32, u32, Vec<u8>) {
    const W: usize = 270;
    const H: usize = 600;
    let mut rgba = vec![0u8; W * H * 4];
    // Background gradient (deep indigo to slate teal).
    for y in 0..H {
        let t = y as f32 / H as f32;
        for x in 0..W {
            let i = (y * W + x) * 4;
            rgba[i] = (15.0 + 14.0 * t) as u8;
            rgba[i + 1] = (23.0 + 32.0 * t) as u8;
            rgba[i + 2] = (42.0 + 38.0 * (1.0 - t)) as u8;
            rgba[i + 3] = 255;
        }
    }
    let fill_rect = |rgba: &mut Vec<u8>,
                     x0: usize,
                     y0: usize,
                     w: usize,
                     h: usize,
                     radius: usize,
                     c: (u8, u8, u8)| {
        for y in y0..(y0 + h).min(H) {
            for x in x0..(x0 + w).min(W) {
                let dx = if x < x0 + radius {
                    x0 + radius - x
                } else if x >= x0 + w - radius {
                    x - (x0 + w - radius - 1)
                } else {
                    0
                };
                let dy = if y < y0 + radius {
                    y0 + radius - y
                } else if y >= y0 + h - radius {
                    y - (y0 + h - radius - 1)
                } else {
                    0
                };
                if dx * dx + dy * dy <= radius * radius {
                    let i = (y * W + x) * 4;
                    rgba[i] = c.0;
                    rgba[i + 1] = c.1;
                    rgba[i + 2] = c.2;
                    rgba[i + 3] = 255;
                }
            }
        }
    };
    // Accent header card.
    fill_rect(&mut rgba, 18, 42, 234, 104, 16, (56, 189, 248));
    fill_rect(&mut rgba, 32, 62, 120, 12, 6, (12, 44, 78));
    fill_rect(&mut rgba, 32, 84, 176, 8, 4, (186, 230, 253));
    fill_rect(&mut rgba, 32, 100, 140, 8, 4, (125, 211, 252));
    // Status bar dots.
    fill_rect(&mut rgba, 18, 14, 44, 8, 4, (148, 163, 184));
    fill_rect(&mut rgba, 224, 14, 28, 8, 4, (148, 163, 184));
    // List cards with an icon dot and two text bars.
    for row in 0..6 {
        let y = 170 + row * 58;
        fill_rect(&mut rgba, 18, y, 234, 48, 12, (30, 41, 59));
        fill_rect(&mut rgba, 30, y + 12, 24, 24, 12, (56, 189, 248));
        fill_rect(
            &mut rgba,
            66,
            y + 12,
            110 + (row % 3) * 18,
            8,
            4,
            (226, 232, 240),
        );
        fill_rect(
            &mut rgba,
            66,
            y + 27,
            70 + (row % 2) * 26,
            6,
            3,
            (100, 116, 139),
        );
        fill_rect(&mut rgba, 226, y + 20, 8, 8, 4, (100, 116, 139));
    }
    // Bottom navigation bar with a raised accent button.
    fill_rect(&mut rgba, 0, 540, W, 60, 0, (15, 23, 42));
    fill_rect(&mut rgba, 30, 558, 12, 12, 6, (148, 163, 184));
    fill_rect(&mut rgba, 92, 558, 12, 12, 6, (148, 163, 184));
    fill_rect(&mut rgba, 178, 558, 12, 12, 6, (148, 163, 184));
    fill_rect(&mut rgba, 226, 558, 12, 12, 6, (148, 163, 184));
    fill_rect(&mut rgba, 119, 548, 32, 32, 16, (56, 189, 248));
    (W as u32, H as u32, rgba)
}

fn scene_control(s: &mut State) {
    *s = demo_state();
    let (w, h, rgba) = demo_screen_rgba();
    let raw = device::RawFrame {
        width: w,
        height: h,
        rgba,
    };
    let preview_h = 572u32;
    let device_size = (1080u32, 2424u32);
    // Prefer the real Pixel 10 skin from the local SDK; tests on machines without it fall back
    // to the plain screen with the default bezel.
    let skin_path = setup::default_sdk_root().join("skins/pixel_10");
    let (frame, screen_rect, aspect) = match Skin::load(&skin_path, device_size) {
        Ok(loaded) => match loaded.compose(&raw, preview_h) {
            Ok(composed) => {
                let pixels = Pixels::from_rgba(composed.width, composed.height, composed.rgba);
                let aspect = composed.width as f32 / composed.height.max(1) as f32;
                (Some(pixels), composed.screen_rect, aspect)
            }
            Err(_) => fallback_demo(&raw, preview_h),
        },
        Err(_) => fallback_demo(&raw, preview_h),
    };
    let (tx, rx) = mpsc::channel::<FrameMsg>();
    std::mem::forget(tx);
    let (cmd_tx, cmd_rx) = mpsc::channel::<ControlCmd>();
    std::mem::forget(cmd_rx);
    s.controls = vec![Control {
        avd: "Pixel_8_API_36".to_string(),
        display: "Pixel 8".to_string(),
        serial: "emulator-5554".to_string(),
        rx,
        commands: cmd_tx,
        stop: Arc::new(AtomicBool::new(false)),
        frame,
        device_size,
        screen_rect,
        frame_aspect: aspect,
        target_height: Arc::new(AtomicU32::new(preview_h)),
        error: None,
        missed: 0,
        text: TextEdit::new(""),
    }];
    s.open_control = Some("Pixel_8_API_36".to_string());
    s.preview_touch = None;
}

fn fallback_demo(
    raw: &device::RawFrame,
    preview_h: u32,
) -> (Option<Pixels>, (f32, f32, f32, f32), f32) {
    let target_w = ((raw.width as u64 * preview_h as u64 + raw.height as u64 / 2)
        / raw.height as u64)
        .max(1) as u32;
    let scaled = device::downscale_rgba(raw, target_w);
    let aspect = scaled.width as f32 / scaled.height.max(1) as f32;
    (
        Some(Pixels::from_rgba(scaled.width, scaled.height, scaled.rgba)),
        (0.0, 0.0, 1.0, 1.0),
        aspect,
    )
}

pub fn demo_env() -> setup::EnvReport {
    setup::EnvReport {
        sdk_root: "/home/you/Android/Sdk".to_string(),
        sdk_found: false,
        sdk_manager: None,
        avd_manager: None,
        adb: None,
        emulator: None,
        avd_home: "/home/you/.android/avd".to_string(),
        java: Some("openjdk version \"21.0.13.1\" 2026-11-17 LTS".to_string()),
        kvm: true,
        accelerator: "/dev/kvm is available".to_string(),
        curl: true,
        unzip: true,
        host_abi: "x86_64".to_string(),
        disk_free_gb: Some(93.4),
        installed_images: 0,
        avds: 0,
        next_step: "bootstrap_sdk".to_string(),
    }
}

fn scene_setup(s: &mut State) {
    *s = demo_state();
    if let Some(data) = s.data.as_mut() {
        data.sdk = None;
        data.avds.clear();
        data.running.clear();
    }
    s.env = Some(demo_env());
}

fn scene_setup_progress(s: &mut State) {
    *s = demo_state();
    if let Some(data) = s.data.as_mut() {
        data.sdk = None;
        data.avds.clear();
        data.running.clear();
    }
    s.env = Some(demo_env());
    let (tx, rx) = mpsc::channel::<SetupMsg>();
    std::mem::forget(tx);
    s.setup_job = Some(SetupJob {
        rx,
        cancel: Arc::new(AtomicBool::new(false)),
        status: "system image: 64%".to_string(),
        progress: Some(0.64),
        cancelling: false,
    });
}

fn scene_multi(s: &mut State) {
    scene_control(s);
    s.open_control = None;
    s.multi_view = true;
    s.preview_touch = None;
}

fn scene_pair(s: &mut State) {
    *s = demo_state();
    s.pair = Some(PairForm {
        address: TextEdit::new("192.168.1.42:37000"),
        code: TextEdit::new("123456"),
        error: None,
        busy: false,
    });
}

pub type Scene = (&'static str, fn(&mut State));

pub const SCENES: &[Scene] = &[
    ("overview", scene_overview),
    ("no-sdk", scene_no_sdk),
    ("setup", scene_setup),
    ("setup-progress", scene_setup_progress),
    ("empty", scene_empty),
    ("create", scene_create),
    ("create-image-select", scene_create_image_select),
    ("edit", scene_edit),
    ("confirm", scene_confirm),
    ("packages", scene_packages),
    ("toast", scene_toast),
    ("control", scene_control),
    ("pair", scene_pair),
    ("multi", scene_multi),
];

fn main() {
    build_app().run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_levels_sort_numerically() {
        assert!(api_level("android-37.0") > api_level("android-9"));
        assert_eq!(api_level("android-36"), 36);
        assert_eq!(api_level("canary"), 0);
    }

    #[test]
    fn pointer_positions_map_to_device_pixels_inside_the_screen_rect() {
        let full = (0.0, 0.0, 1.0, 1.0);
        assert_eq!(
            map_composed_pointer(0.5, 0.5, full, (1080, 2400)),
            Some((540, 1200))
        );
        assert_eq!(
            map_composed_pointer(0.0, 0.0, full, (1080, 2400)),
            Some((0, 0))
        );
        assert_eq!(
            map_composed_pointer(1.0, 1.0, full, (1080, 2400)),
            Some((1079, 2399))
        );
        // With a bezel the screen occupies only the inner rect; bezel clicks map to None.
        let framed = (0.2, 0.2, 0.6, 0.6);
        assert_eq!(
            map_composed_pointer(0.5, 0.5, framed, (100, 200)),
            Some((50, 100))
        );
        assert_eq!(
            map_composed_pointer(0.2, 0.2, framed, (100, 200)),
            Some((0, 0))
        );
        assert_eq!(
            map_composed_pointer(0.8, 0.8, framed, (100, 200)),
            Some((99, 199))
        );
        assert_eq!(map_composed_pointer(0.05, 0.5, framed, (100, 200)), None);
        assert_eq!(map_composed_pointer(0.5, 0.9, framed, (100, 200)), None);
    }

    #[test]
    fn setup_progress_percentages_are_parsed() {
        assert_eq!(percent_in("system image: 64%"), Some(0.64));
        assert_eq!(percent_in("emulator: 100%"), Some(1.0));
        assert_eq!(percent_in("Downloading Android command-line tools…"), None);
        assert_eq!(percent_in("no digits %"), None);
    }

    #[test]
    fn demo_screen_pixels_is_a_valid_rgba_image() {
        let pixels = demo_screen_pixels();
        assert_eq!(pixels.size(), (270, 600));
    }

    #[test]
    fn numeric_fields_validate_ranges() {
        assert_eq!(
            parse_u32_field(&TextEdit::new("4096"), "RAM", 256, 262_144).unwrap(),
            4096
        );
        assert!(parse_u32_field(&TextEdit::new("12x"), "RAM", 256, 262_144).is_err());
        assert!(parse_u32_field(&TextEdit::new("64"), "RAM", 256, 262_144).is_err());
        assert!(parse_u32_field(&TextEdit::new("0"), "cores", 1, 64).is_err());
        assert_eq!(
            parse_u32_field(&TextEdit::new(" 8 "), "disk", 1, 2048).unwrap(),
            8
        );
    }

    #[test]
    fn defaults_pick_google_apis_and_pixel() {
        let images = vec![
            packages::SystemImage {
                package: "system-images;android-34;android-desktop;x86_64".into(),
                api: "android-34".into(),
                tag: "android-desktop".into(),
                abi: "x86_64".into(),
                label: "x".into(),
            },
            packages::SystemImage {
                package: "system-images;android-36;google_apis;x86_64".into(),
                api: "android-36".into(),
                tag: "google_apis".into(),
                abi: "x86_64".into(),
                label: "y".into(),
            },
        ];
        assert_eq!(best_image_index(&images), 1);
        let devices = vec![
            packages::DeviceDef {
                id: "ai_glasses_device".into(),
                name: "AI Glasses".into(),
                oem: "Google".into(),
                tag: Some("ai-glasses".into()),
            },
            packages::DeviceDef {
                id: "pixel_7".into(),
                name: "Pixel 7".into(),
                oem: "Google".into(),
                tag: None,
            },
            packages::DeviceDef {
                id: "pixel_8".into(),
                name: "Pixel 8".into(),
                oem: "Google".into(),
                tag: None,
            },
        ];
        assert_eq!(best_device_index(&devices), 2);
    }

    #[test]
    fn create_form_validates_before_running() {
        let mut state = State::default();
        let mut form = Form {
            mode: FormMode::Create,
            original: String::new(),
            display: String::new(),
            name: TextEdit::new("bad name"),
            ram: TextEdit::new("2048"),
            cores: TextEdit::new("2"),
            disk: TextEdit::new("8"),
            device: 0,
            image: 0,
            device_open: false,
            image_open: false,
            lists_loaded: true,
            submitting: false,
            error: None,
        };
        state.form = Some(form);
        submit_form(&mut state);
        assert!(
            state
                .form
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("Name")
        );
        assert!(!state.form.as_ref().unwrap().submitting);

        form = state.form.take().unwrap();
        form.name = TextEdit::new("Valid_Name");
        form.ram = TextEdit::new("128");
        state.form = Some(form);
        submit_form(&mut state);
        assert!(
            state
                .form
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("RAM")
        );

        let mut form = state.form.take().unwrap();
        form.ram = TextEdit::new("2048");
        state.form = Some(form);
        state.form_images = vec![packages::SystemImage {
            package: "system-images;android-36;google_apis;x86_64".into(),
            api: "android-36".into(),
            tag: "google_apis".into(),
            abi: "x86_64".into(),
            label: "Android 16".into(),
        }];
        submit_form(&mut state);
        let form = state.form.as_ref().unwrap();
        assert!(form.error.is_none());
        assert!(form.submitting);
    }
}
