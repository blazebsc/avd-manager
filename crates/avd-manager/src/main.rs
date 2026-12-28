//! AVD Manager GUI (Rune): list, create, edit, start, stop, wipe and delete Android Virtual
//! Devices and download system images with sdkmanager — without Android Studio.

#![forbid(unsafe_code)]

mod view;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rune::{App, AppSpec, Latest, Pixels, TextEdit, Tx, Waker};

use avd_core::avd::{self, CreateAvd, LaunchOptions};
use avd_core::device;
use avd_core::packages;
use avd_core::sdk::Sdk;
use avd_core::setup;
use avd_core::skin::{Skin, SkinLayout};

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
                        headless: true,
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
    /// Raw emulator console arguments (`adb emu ...`).
    Console(Vec<String>),
    UiMode(String),
    FontScale(f32),
    Animations(bool),
    SnapshotSave(String),
    SnapshotLoad(String),
    Record {
        seconds: u32,
        path: PathBuf,
    },
    BugReport {
        path: PathBuf,
    },
}

/// Tabs of the Extended Controls dialog (the Android Studio emulator menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtTab {
    Displays,
    Cellular,
    Battery,
    Camera,
    Location,
    Phone,
    DirectionalPad,
    Microphone,
    Fingerprint,
    VirtualSensors,
    BugReport,
    Snapshots,
    Record,
    Settings,
    Help,
}

impl ExtTab {
    pub const ALL: &'static [ExtTab] = &[
        ExtTab::Displays,
        ExtTab::Cellular,
        ExtTab::Battery,
        ExtTab::Camera,
        ExtTab::Location,
        ExtTab::Phone,
        ExtTab::DirectionalPad,
        ExtTab::Microphone,
        ExtTab::Fingerprint,
        ExtTab::VirtualSensors,
        ExtTab::BugReport,
        ExtTab::Snapshots,
        ExtTab::Record,
        ExtTab::Settings,
        ExtTab::Help,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ExtTab::Displays => "Displays",
            ExtTab::Cellular => "Cellular",
            ExtTab::Battery => "Battery",
            ExtTab::Camera => "Camera",
            ExtTab::Location => "Location",
            ExtTab::Phone => "Phone",
            ExtTab::DirectionalPad => "Directional pad",
            ExtTab::Microphone => "Microphone",
            ExtTab::Fingerprint => "Fingerprint",
            ExtTab::VirtualSensors => "Virtual sensors",
            ExtTab::BugReport => "Bug report",
            ExtTab::Snapshots => "Snapshots",
            ExtTab::Record => "Record and Playback",
            ExtTab::Settings => "Settings",
            ExtTab::Help => "Help",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ExtTab::Displays => "displays",
            ExtTab::Cellular => "cellular",
            ExtTab::Battery => "battery",
            ExtTab::Camera => "camera",
            ExtTab::Location => "location",
            ExtTab::Phone => "phone",
            ExtTab::DirectionalPad => "dpad",
            ExtTab::Microphone => "microphone",
            ExtTab::Fingerprint => "fingerprint",
            ExtTab::VirtualSensors => "sensors",
            ExtTab::BugReport => "bugreport",
            ExtTab::Snapshots => "snapshots",
            ExtTab::Record => "record",
            ExtTab::Settings => "settings",
            ExtTab::Help => "help",
        }
    }
}

/// State of the Extended Controls dialog.
pub struct ExtControls {
    pub tab: ExtTab,
    pub latency: TextEdit,
    pub battery_level: TextEdit,
    pub latitude: TextEdit,
    pub longitude: TextEdit,
    pub phone_number: TextEdit,
    pub sms_text: TextEdit,
    pub snapshot_name: TextEdit,
    pub record_seconds: TextEdit,
    pub font_scale: TextEdit,
}

impl Default for ExtControls {
    fn default() -> ExtControls {
        ExtControls {
            tab: ExtTab::Displays,
            latency: TextEdit::new("0"),
            battery_level: TextEdit::new("55"),
            latitude: TextEdit::new("-16.92"),
            longitude: TextEdit::new("145.77"),
            phone_number: TextEdit::new("5551234"),
            sms_text: TextEdit::new("Hello from AVD Manager"),
            snapshot_name: TextEdit::new("quick"),
            record_seconds: TextEdit::new("10"),
            font_scale: TextEdit::new("1.0"),
        }
    }
}

/// Wireless debugging pairing / connecting form.
pub struct PairForm {
    pub address: TextEdit,
    pub code: TextEdit,
    pub error: Option<String>,
    pub busy: bool,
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

    pub control: Option<Control>,
    /// The Extended Controls dialog, when open on the control page.
    pub ext: Option<ExtControls>,
    /// AVDs we asked to start and have not seen finish booting yet: (name, when requested).
    pub starting: Vec<(String, std::time::Instant)>,
    /// AVD to open the control page for once it finishes booting.
    pub pending_control: Option<String>,

    pub pair: Option<PairForm>,
    pub pair_action: Latest<Result<String, String>>,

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
            control: None,
            ext: None,
            starting: Vec::new(),
            pending_control: None,
            pair: None,
            pair_action: Latest::default(),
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

pub fn open_control(s: &mut State, key: &str) {
    let Some(sdk) = Sdk::discover() else {
        toast(
            s,
            "Android SDK not found",
            Some(view::SDK_MISSING.to_string()),
            true,
        );
        return;
    };
    let Some(data) = s.data.as_ref() else { return };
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
            return;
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
        return;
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
    let (tx, rx) = mpsc::channel::<FrameMsg>();
    let (cmd_tx, cmd_rx) = mpsc::channel::<ControlCmd>();
    let stop = Arc::new(AtomicBool::new(false));
    let target_height = Arc::new(AtomicU32::new(520));
    let nudge: Arc<(Mutex<bool>, Condvar)> = Arc::new((Mutex::new(false), Condvar::new()));
    let waker = s.waker.clone();

    // Capture thread: raw screenshots, composited into the device bezel (when available).
    {
        let stop = stop.clone();
        let waker = waker.clone();
        let tx = tx.clone();
        let sdk = sdk.clone();
        let serial = serial.clone();
        let target_height = target_height.clone();
        let nudge = nudge.clone();
        let skin_dir = skin_dir.clone();
        std::thread::spawn(move || {
            let mut skin: Option<Skin> = None;
            let mut skin_device: (u32, u32) = (0, 0);
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                match device::screenshot_raw(&sdk, &serial) {
                    Ok(raw) => {
                        let height = target_height.load(Ordering::Relaxed).max(120);
                        let composed = if let Some(dir) = &skin_dir {
                            let orientation_changed = skin_device != (0, 0)
                                && ((skin_device.0 > skin_device.1) != (raw.width > raw.height));
                            if skin.is_none() || orientation_changed {
                                skin = Skin::load(dir, (raw.width, raw.height)).ok();
                                skin_device = (raw.width, raw.height);
                            }
                            match &skin {
                                Some(skin) => skin
                                    .compose(&raw, height)
                                    .map(|c| (c.width, c.height, c.rgba, c.screen_rect)),
                                None => fallback_compose(&raw, height),
                            }
                        } else {
                            fallback_compose(&raw, height)
                        };
                        match composed {
                            Ok((width, height, rgba, screen_rect)) => {
                                let message = FrameMsg::Frame {
                                    width,
                                    height,
                                    rgba,
                                    device: (raw.width, raw.height),
                                    screen_rect,
                                };
                                if tx.send(message).is_err() {
                                    break;
                                }
                                if let Some(wake) = &waker {
                                    wake();
                                }
                            }
                            Err(error) => {
                                let _ = tx.send(FrameMsg::Error(error));
                                if let Some(wake) = &waker {
                                    wake();
                                }
                                break;
                            }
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
                // Rest briefly; an input command nudges the capture to start a fresh frame at once.
                let (lock, cv) = &*nudge;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                let (mut guard, _) = cv
                    .wait_timeout(guard, Duration::from_millis(110))
                    .unwrap_or_else(|e| e.into_inner());
                if *guard {
                    *guard = false;
                }
            }
        });
    }

    // Input thread: one persistent adb shell for low-latency input, processed in order.
    {
        let sdk = sdk.clone();
        let serial = serial.clone();
        let stop = stop.clone();
        let tx = tx.clone();
        let nudge = nudge.clone();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let mut session: Option<device::InputSession> = None;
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
                    ControlCmd::Console(args) => match device::emu_command(&sdk, &serial, args) {
                        Ok(output) => {
                            let text = output.trim();
                            notice = Some((
                                format!(
                                    "Emulator console: {}",
                                    if text.is_empty() { "OK" } else { text }
                                ),
                                false,
                            ));
                        }
                        Err(error) => {
                            notice = Some((format!("Emulator console error: {error}"), true))
                        }
                    },
                    ControlCmd::UiMode(mode) => {
                        match device::set_night_mode(&sdk, &serial, mode) {
                            Ok(()) => notice = Some((format!("Night mode set to {mode}"), false)),
                            Err(error) => {
                                notice = Some((format!("Night mode failed: {error}"), true))
                            }
                        }
                        capture_now = true;
                    }
                    ControlCmd::FontScale(scale) => {
                        match device::set_font_scale(&sdk, &serial, *scale) {
                            Ok(()) => notice = Some((format!("Font scale set to {scale}"), false)),
                            Err(error) => {
                                notice = Some((format!("Font scale failed: {error}"), true))
                            }
                        }
                        capture_now = true;
                    }
                    ControlCmd::Animations(enabled) => {
                        match device::set_animations(&sdk, &serial, *enabled) {
                            Ok(()) => {
                                notice = Some((
                                    format!(
                                        "Animations {}",
                                        if *enabled { "enabled" } else { "disabled" }
                                    ),
                                    false,
                                ))
                            }
                            Err(error) => {
                                notice = Some((format!("Animations failed: {error}"), true))
                            }
                        }
                    }
                    ControlCmd::SnapshotSave(name) => {
                        match device::emu_command(
                            &sdk,
                            &serial,
                            &["avd".into(), "snapshot".into(), "save".into(), name.clone()],
                        ) {
                            Ok(_) => notice = Some((format!("Snapshot \"{name}\" saved"), false)),
                            Err(error) => {
                                notice = Some((format!("Snapshot save failed: {error}"), true))
                            }
                        }
                        capture_now = true;
                    }
                    ControlCmd::SnapshotLoad(name) => {
                        match device::emu_command(
                            &sdk,
                            &serial,
                            &["avd".into(), "snapshot".into(), "load".into(), name.clone()],
                        ) {
                            Ok(_) => notice = Some((format!("Snapshot \"{name}\" loaded"), false)),
                            Err(error) => {
                                notice = Some((format!("Snapshot load failed: {error}"), true))
                            }
                        }
                    }
                    ControlCmd::Record { seconds, path } => {
                        let tx = tx.clone();
                        let waker = waker.clone();
                        let sdk = sdk.clone();
                        let serial = serial.clone();
                        let seconds = *seconds;
                        let path = path.clone();
                        std::thread::spawn(move || {
                            let (message, error) =
                                match device::record_screen(&sdk, &serial, seconds, &path) {
                                    Ok(saved) => {
                                        (format!("Recording saved to {}", saved.display()), false)
                                    }
                                    Err(error) => (format!("Recording failed: {error}"), true),
                                };
                            let _ = tx.send(FrameMsg::Notice { message, error });
                            if let Some(wake) = &waker {
                                wake();
                            }
                        });
                    }
                    ControlCmd::BugReport { path } => {
                        let tx = tx.clone();
                        let waker = waker.clone();
                        let sdk = sdk.clone();
                        let serial = serial.clone();
                        let path = path.clone();
                        std::thread::spawn(move || {
                            let (message, error) = match device::bug_report(&sdk, &serial, &path) {
                                Ok(saved) => {
                                    (format!("Bug report saved to {}", saved.display()), false)
                                }
                                Err(error) => (format!("Bug report failed: {error}"), true),
                            };
                            let _ = tx.send(FrameMsg::Notice { message, error });
                            if let Some(wake) = &waker {
                                wake();
                            }
                        });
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

    s.control = Some(Control {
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
}

pub fn close_control(s: &mut State) {
    if let Some(control) = s.control.take() {
        control.stop.store(true, Ordering::Relaxed);
    }
    request_refresh(s);
}

/// Queue an input command for the control page's input worker (processed in order).
pub fn control_command(s: &mut State, cmd: ControlCmd) {
    if let Some(control) = &s.control {
        let _ = control.commands.send(cmd);
    }
}

pub fn control_rotate(s: &mut State) {
    control_command(s, ControlCmd::Rotate);
}

pub fn control_screenshot(s: &mut State) {
    let Some(control) = &s.control else { return };
    let key: String = control
        .avd
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = std::env::temp_dir().join(format!("avd-{key}-screen.png"));
    control_command(s, ControlCmd::Screenshot { path });
}

pub fn control_rotate_left(s: &mut State) {
    control_command(s, ControlCmd::RotateLeft);
}

// ---------------------------------------------------------------- Extended Controls actions

pub fn open_ext(s: &mut State) {
    if s.control.is_some() {
        s.ext = Some(ExtControls::default());
    }
}

pub fn close_ext(s: &mut State) {
    s.ext = None;
}

fn ext_console(s: &mut State, args: &[&str]) {
    control_command(
        s,
        ControlCmd::Console(args.iter().map(|arg| arg.to_string()).collect()),
    );
}

pub fn ext_network_profile(s: &mut State, profile: &str) {
    let speed = profile.to_ascii_lowercase();
    let delay = if speed == "full" {
        "none"
    } else {
        speed.as_str()
    };
    ext_console(s, &["network", "speed", speed.as_str()]);
    ext_console(s, &["network", "delay", delay]);
}

pub fn ext_apply_latency(s: &mut State) {
    let Some(ext) = s.ext.as_ref() else { return };
    let Ok(ms) = ext.latency.text.trim().parse::<u32>() else {
        toast(
            s,
            "Latency must be a whole number of milliseconds (0 to 60000)",
            None,
            true,
        );
        return;
    };
    if ms > 60_000 {
        toast(s, "Latency must be at most 60000 ms", None, true);
        return;
    }
    ext_console(s, &["network", "delay", &ms.to_string()]);
}

pub fn ext_apply_battery(s: &mut State) {
    let Some(ext) = s.ext.as_ref() else { return };
    let Ok(level) = ext.battery_level.text.trim().parse::<u32>() else {
        toast(
            s,
            "Battery level must be a whole number from 0 to 100",
            None,
            true,
        );
        return;
    };
    if level > 100 {
        toast(s, "Battery level must be from 0 to 100", None, true);
        return;
    }
    ext_console(s, &["power", "capacity", &level.to_string()]);
}

pub fn ext_battery_charging(s: &mut State, charging: bool) {
    ext_console(
        s,
        &[
            "power",
            "status",
            if charging { "charging" } else { "discharging" },
        ],
    );
}

pub fn ext_apply_location(s: &mut State) {
    let Some(ext) = s.ext.as_ref() else { return };
    let (Ok(lat), Ok(lon)) = (
        ext.latitude.text.trim().parse::<f64>(),
        ext.longitude.text.trim().parse::<f64>(),
    ) else {
        toast(
            s,
            "Latitude and longitude must be decimal numbers",
            None,
            true,
        );
        return;
    };
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        toast(
            s,
            "Latitude must be -90 to 90 and longitude -180 to 180",
            None,
            true,
        );
        return;
    }
    let lon_text = format!("{lon:.6}");
    let lat_text = format!("{lat:.6}");
    ext_console(s, &["geo", "fix", &lon_text, &lat_text]);
}

fn valid_phone(number: &str) -> bool {
    !number.is_empty()
        && !number.starts_with('-')
        && number.chars().all(|c| c.is_ascii_digit() || c == '+')
}

pub fn ext_phone(s: &mut State, end: bool) {
    let Some(ext) = s.ext.as_ref() else { return };
    let number = ext.phone_number.text.trim().to_string();
    if !valid_phone(&number) {
        toast(
            s,
            "Phone number must be digits with an optional leading +",
            None,
            true,
        );
        return;
    }
    ext_console(
        s,
        &["gsm", if end { "cancel" } else { "call" }, number.as_str()],
    );
}

pub fn ext_send_sms(s: &mut State) {
    let Some(ext) = s.ext.as_ref() else { return };
    let number = ext.phone_number.text.trim().to_string();
    let text = ext.sms_text.text.trim().to_string();
    if !valid_phone(&number) {
        toast(
            s,
            "Phone number must be digits with an optional leading +",
            None,
            true,
        );
        return;
    }
    if text.is_empty() {
        toast(s, "SMS text is empty", None, true);
        return;
    }
    ext_console(s, &["sms", "send", number.as_str(), text.as_str()]);
}

pub fn ext_finger(s: &mut State, id: u32) {
    ext_console(s, &["finger", "touch", &id.to_string()]);
}

pub fn ext_snapshot(s: &mut State, load: bool) {
    let Some(ext) = s.ext.as_ref() else { return };
    let name = ext.snapshot_name.text.trim().to_string();
    if name.is_empty()
        || name.starts_with('.')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        toast(
            s,
            "Snapshot name may only use letters, digits, '_', '-' and '.'",
            None,
            true,
        );
        return;
    }
    control_command(
        s,
        if load {
            ControlCmd::SnapshotLoad(name)
        } else {
            ControlCmd::SnapshotSave(name)
        },
    );
}

fn file_key(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn ext_record(s: &mut State) {
    let Some(ext) = s.ext.as_ref() else { return };
    let Ok(seconds) = ext.record_seconds.text.trim().parse::<u32>() else {
        toast(
            s,
            "Record seconds must be a whole number from 1 to 180",
            None,
            true,
        );
        return;
    };
    if !(1..=180).contains(&seconds) {
        toast(s, "Record seconds must be from 1 to 180", None, true);
        return;
    }
    let key = s
        .control
        .as_ref()
        .map(|c| file_key(&c.avd))
        .unwrap_or_default();
    let path = std::env::temp_dir().join(format!("avd-{key}-recording.mp4"));
    control_command(s, ControlCmd::Record { seconds, path });
}

pub fn ext_bug_report(s: &mut State) {
    let Some(control) = &s.control else { return };
    let key = file_key(&control.avd);
    let path = std::env::temp_dir().join(format!("avd-{key}-bugreport.zip"));
    control_command(s, ControlCmd::BugReport { path });
}

pub fn ext_ui_mode(s: &mut State, mode: &str) {
    control_command(s, ControlCmd::UiMode(mode.to_string()));
}

pub fn ext_font_scale(s: &mut State) {
    let Some(ext) = s.ext.as_ref() else { return };
    let Ok(scale) = ext.font_scale.text.trim().parse::<f32>() else {
        toast(s, "Font scale must be a number from 0.5 to 3.0", None, true);
        return;
    };
    if !(0.5..=3.0).contains(&scale) {
        toast(s, "Font scale must be from 0.5 to 3.0", None, true);
        return;
    }
    control_command(s, ControlCmd::FontScale(scale));
}

pub fn ext_animations(s: &mut State, enabled: bool) {
    control_command(s, ControlCmd::Animations(enabled));
}

pub fn control_key(s: &mut State, key: &str) {
    control_command(s, ControlCmd::Key(key.to_string()));
}

pub fn control_scroll(s: &mut State, down: bool) {
    let Some(control) = &s.control else { return };
    let (dw, dh) = control.device_size;
    if dw == 0 || dh == 0 {
        return;
    }
    let cx = (dw / 2) as i32;
    let upper = (dh as f32 * 0.28) as i32;
    let lower = (dh as f32 * 0.72) as i32;
    let (y1, y2) = if down { (lower, upper) } else { (upper, lower) };
    control_command(
        s,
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
    let Some(control) = s.control.as_mut() else {
        return;
    };
    let text = control.text.text.clone();
    if text.is_empty() && !enter {
        return;
    }
    control.text = TextEdit::default();
    if text.is_empty() {
        control_command(s, ControlCmd::Key("enter".into()));
    } else {
        control_command(s, ControlCmd::Type { text, enter });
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
            headless: true,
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
        if let Some(control) = s.control.as_mut() {
            let still_connected = s.data.as_ref().is_some_and(|d| {
                d.adb
                    .iter()
                    .any(|x| x.serial == control.serial && x.state == "device")
            });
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
        // Open the control page once a requested start has finished booting.
        if let Some(pending) = s.pending_control.clone() {
            let ready = s
                .data
                .as_ref()
                .is_some_and(|d| d.booted.iter().any(|name| name == &pending));
            if ready {
                s.pending_control = None;
                open_control(s, &pending);
            }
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

    // Live preview frames and input notices.
    let mut frame_received = false;
    let mut frame_error: Option<String> = None;
    let mut notices: Vec<(String, bool)> = Vec::new();
    if let Some(control) = s.control.as_mut() {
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
                    frame_received = true;
                }
                Ok(FrameMsg::Notice { message, error }) => notices.push((message, error)),
                Ok(FrameMsg::Error(error)) => {
                    frame_error = Some(error);
                    break;
                }
                Err(mpsc::TryRecvError::Empty) | Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
    }
    if frame_received {
        changed = true;
    }
    if let Some(error) = frame_error {
        if let Some(control) = s.control.as_mut() {
            control.error = Some(error);
            control.stop.store(true, Ordering::Relaxed);
        }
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
    let mut images: Vec<packages::SystemImage> = rows
        .iter()
        .map(|(api, tag)| packages::SystemImage {
            package: format!("system-images;{api};{tag};x86_64"),
            api: api.to_string(),
            tag: tag.to_string(),
            abi: "x86_64".to_string(),
            label: packages::image_label(api, tag, "x86_64"),
        })
        .collect();
    images.sort_by(|a, b| a.package.cmp(&b.package));
    images
}

pub fn demo_packages() -> Vec<packages::Package> {
    let mk = |path: &str, version: &str, description: &str, installed: bool, kind: &str| {
        packages::Package {
            path: path.to_string(),
            version: version.to_string(),
            description: description.to_string(),
            installed,
            kind: kind.to_string(),
        }
    };
    vec![
        mk("emulator", "37.2.12", "Android Emulator", true, "emulator"),
        mk(
            "platform-tools",
            "37.0.1",
            "Android SDK Platform-Tools",
            true,
            "platform-tools",
        ),
        mk(
            "system-images;android-36;google_apis_playstore;x86_64",
            "9",
            "Google Play Intel x86_64 Atom System Image",
            false,
            "system-images",
        ),
        mk(
            "system-images;android-36;google_apis;x86_64",
            "8",
            "Google APIs Intel x86_64 Atom System Image",
            true,
            "system-images",
        ),
        mk(
            "system-images;android-36;default;x86_64",
            "4",
            "Intel x86_64 Atom System Image",
            false,
            "system-images",
        ),
        mk(
            "system-images;android-35;google_apis;x86_64",
            "8",
            "Google APIs Intel x86_64 Atom System Image",
            false,
            "system-images",
        ),
        mk(
            "system-images;android-35;google_apis_playstore;x86_64",
            "9",
            "Google Play Intel x86_64 Atom System Image",
            true,
            "system-images",
        ),
        mk(
            "system-images;android-34;google_apis;x86_64",
            "7",
            "Google APIs Intel x86_64 Atom System Image",
            false,
            "system-images",
        ),
    ]
}

fn demo_create_form() -> Form {
    let images = demo_images();
    let image = images
        .iter()
        .position(|img| img.package == "system-images;android-37.0;google_apis;x86_64")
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
    s.control = Some(Control {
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
    });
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

fn scene_ext(s: &mut State) {
    *s = demo_state();
    // Reuse scene_control's framed preview, then open the Extended Controls dialog on Battery.
    scene_control(s);
    s.ext = Some(ExtControls {
        tab: ExtTab::Cellular,
        ..ExtControls::default()
    });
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
    ("extended-controls", scene_ext),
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
