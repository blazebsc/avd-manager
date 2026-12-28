//! AVD Manager GUI (Rune): list, create, edit, start, stop, wipe and delete Android Virtual
//! Devices and download system images with sdkmanager — without Android Studio.

#![forbid(unsafe_code)]

mod view;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use rune::{App, AppSpec, Latest, TextEdit, Tx, Waker};

use avd_core::avd::{self, CreateAvd, LaunchOptions};
use avd_core::device;
use avd_core::packages;
use avd_core::sdk::Sdk;

pub const REFRESH_SECS: f64 = 2.0;

#[derive(Clone)]
pub struct Data {
    pub sdk: Option<Sdk>,
    pub avds: Vec<avd::Avd>,
    pub running: Vec<device::RunningEmulator>,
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
        }
    }
}

pub struct ActionDone {
    pub kind: ActionKind,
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

pub struct State {
    /// When true, `poll` does not refresh from the live SDK (demo scenes and tests).
    pub frozen: bool,
    pub data: Option<Data>,
    pub refresh: Latest<Data>,
    pub next_refresh: f64,
    pub waker: Option<Waker>,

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

impl Default for State {
    fn default() -> State {
        State {
            frozen: false,
            data: None,
            refresh: Latest::default(),
            next_refresh: 0.0,
            waker: None,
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
            Data {
                sdk: Some(sdk),
                avds,
                running,
            }
        }
        None => Data {
            sdk: None,
            avds: Vec::new(),
            running: Vec::new(),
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
    s.action.request(request, move |request| ActionDone {
        kind,
        result: request.run(),
    });
}

pub fn request_refresh(s: &mut State) {
    s.refresh.request((), |_| load_data());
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
        s.data = Some(data);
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

    changed
}

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker.clone());
    s.refresh.set_waker(waker.clone());
    s.action.set_waker(waker.clone());
    s.devices_loader.set_waker(waker.clone());
    s.images_loader.set_waker(waker.clone());
    s.packages_loader.set_waker(waker);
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
    State {
        frozen: true,
        data: Some(Data {
            sdk: Some(demo_sdk()),
            avds,
            running,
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

pub type Scene = (&'static str, fn(&mut State));

pub const SCENES: &[Scene] = &[
    ("overview", scene_overview),
    ("no-sdk", scene_no_sdk),
    ("empty", scene_empty),
    ("create", scene_create),
    ("create-image-select", scene_create_image_select),
    ("edit", scene_edit),
    ("confirm", scene_confirm),
    ("packages", scene_packages),
    ("toast", scene_toast),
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
