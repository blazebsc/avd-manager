//! Rune view code for AVD Manager: the window, dialogs, package browser and toasts.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use rune::{Cx, Drag, El, Phase, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Dialog, Field, Kit, Progress, Select,
    SelectAppearance, Spinner, TextInput, Toast, ToastRegion,
};

use avd_core::avd::Avd;
use avd_core::device::{AdbDeviceInfo, MdnsService, RunningEmulator};
use avd_core::packages;

use crate::{
    ActionRequest, Confirm, ConfirmKind, Control, ControlCmd, FormMode, InstallJob, PreviewQuality,
    State, WearChoice, cancel_install, cancel_setup, close_control, close_form, close_multi,
    close_packages, close_pair, close_selects, close_wear_pair, control_command_for,
    control_extended_controls, control_extended_controls_for, control_key, control_rotate,
    control_rotate_left, control_screenshot, control_scroll, map_composed_pointer,
    map_composed_pointer_clamped, open_control, open_create, open_edit, open_multi, open_packages,
    open_pair, open_wear_pair, reload_packages, request_action, request_refresh, send_control_text,
    set_device_choice, set_image_choice, start_install, start_setup, submit_form, submit_pair,
    submit_wear_pair, toggle_device_open, toggle_image_open, wear_choices,
};

pub const SDK_MISSING: &str = "Android SDK not found. Set ANDROID_HOME to an SDK folder that has \
emulator/, cmdline-tools/latest/bin and platform-tools, then press Refresh.";

fn title_style() -> TextStyle {
    TextStyle::new(22.0, 650.0).lh(28.0)
}

fn heading_style() -> TextStyle {
    TextStyle::new(17.0, 600.0).lh(24.0)
}

fn row_title_style() -> TextStyle {
    TextStyle::new(16.0, 600.0).lh(22.0)
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = Kit::neutral(cx.system_dark());
    let window_size = cx.window_size();
    let mut layer: Vec<El> = Vec::new();
    let scale = cx.env().scale.max(1.0);
    let body = if let Some(control) = s.active_control() {
        control_page(s, control, &k, window_size, scale)
    } else if s.multi_view {
        multi_page(s, &k, window_size, scale)
    } else {
        main_body(s, &k)
    };
    confirm_dialog(s, &k, &mut layer);
    form_dialog(s, &k, &mut layer);
    packages_dialog(s, &k, &mut layer);
    pair_dialog(s, &k, &mut layer);
    wear_pair_dialog(s, &k, &mut layer);
    form_select_overlays(s, &k, &mut layer);
    toast_layer(s, &k, &mut layer);
    rune_kit::root(body, layer)
}

// ---------------------------------------------------------------- main window

fn main_body(s: &State, k: &Kit) -> El {
    let subtitle = match &s.data {
        None => "Looking for Android Virtual Devices…".to_string(),
        Some(data) => match &data.sdk {
            Some(sdk) => format!(
                "{} · {} running · SDK at {}",
                pluralize(data.avds.len(), "virtual device"),
                data.running.len(),
                sdk.root.display()
            ),
            None => "No Android SDK found".to_string(),
        },
    };
    col()
        .key("app")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(header(s, k, &subtitle))
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .child(content(s, k))
}

fn pluralize(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

fn header(s: &State, k: &Kit, subtitle: &str) -> El {
    let has_sdk = s.data.as_ref().and_then(|d| d.sdk.as_ref()).is_some();
    row()
        .key("header")
        .w_full()
        .px(28.0)
        .py(16.0)
        .gap(10.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text("AVD Manager").font(title_style()).color(k.c.text_base))
                .child(
                    text(subtitle.to_string())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Ghost)
                .help("Reload the AVD list and running state")
                .on_press(|s: &mut State| request_refresh(s))
                .build(k)
                .key("refresh"),
        )
        .child(
            Button::new("All emulators")
                .variant(ButtonVariant::Outline)
                .help("See every AVD at once and use running emulators side by side")
                .disabled(!has_sdk)
                .on_press(|s: &mut State| open_multi(s))
                .build(k)
                .key("multi-view"),
        )
        .child(
            Button::new("Pair Wearable…")
                .variant(ButtonVariant::Ghost)
                .help("Pair a Wear OS emulator or watch with a phone emulator or physical phone")
                .disabled(!has_sdk)
                .on_press(|s: &mut State| open_wear_pair(s))
                .build(k)
                .key("open-wear-pair"),
        )
        .child(
            Button::new("Connect device…")
                .variant(ButtonVariant::Ghost)
                .help("Pair with Wireless debugging or connect to a phone over Wi-Fi (adb connect)")
                .on_press(|s: &mut State| open_pair(s))
                .build(k)
                .key("open-pair"),
        )
        .child(
            Button::new("SDK packages")
                .variant(ButtonVariant::Outline)
                .help("Download system images, the emulator and platform-tools with sdkmanager")
                .on_press(|s: &mut State| open_packages(s))
                .build(k)
                .key("packages-btn"),
        )
        .child(
            Button::new("New AVD")
                .variant(ButtonVariant::Contrast)
                .disabled(!has_sdk)
                .on_press(|s: &mut State| open_create(s))
                .build(k)
                .key("new-avd"),
        )
}

fn content(s: &State, k: &Kit) -> El {
    if s.setup_job.is_some() {
        return centered(k, setup_progress(s, k));
    }
    match &s.data {
        None => centered(
            k,
            col()
                .items_center()
                .gap(12.0)
                .child(Spinner::new().build(k))
                .child(text("Loading virtual devices…").font(k.ty.ui).color(k.c.text_muted)),
        ),
        Some(data) if data.sdk.is_none() => centered(k, setup_onboarding(s, k)),
        Some(data) if data.avds.is_empty() => centered(
            k,
            col()
                .max_w(540.0)
                .items_center()
                .gap(10.0)
                .child(text("No virtual devices yet").font(heading_style()).color(k.c.text_base))
                .child(
                    text("Quick setup installs a system image if needed, creates a Pixel AVD and boots it. Or pick the image and hardware yourself with New AVD.")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(spacer().h(6.0))
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::new("Quick setup")
                                .variant(ButtonVariant::Contrast)
                                .help("Install missing packages, create a Pixel AVD and boot it")
                                .on_press(|s: &mut State| start_setup(s))
                                .build(k)
                                .key("empty-quick-setup"),
                        )
                        .child(
                            Button::new("New AVD")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| open_create(s))
                                .build(k)
                                .key("empty-new-avd"),
                        )
                        .child(
                            Button::new("SDK packages")
                                .variant(ButtonVariant::Ghost)
                                .on_press(|s: &mut State| open_packages(s))
                                .build(k)
                                .key("empty-packages"),
                        ),
                ),
        ),
        Some(data) => {
            let running: HashMap<&str, &RunningEmulator> =
                data.running.iter().map(|r| (r.avd.as_str(), r)).collect();
            let starting = s.starting_avds();
            let rows: Vec<El> = data
                .avds
                .iter()
                .map(|a| {
                    avd_row(
                        a,
                        running.get(a.name.as_str()).copied(),
                        starting.iter().any(|name| name == &a.name),
                        k,
                    )
                })
                .collect();
            let physical: Vec<&AdbDeviceInfo> =
                data.adb.iter().filter(|d| d.kind != "emulator").collect();
            let mut list = col()
                .key("avd-list")
                .w_full()
                .px(28.0)
                .py(18.0)
                .gap(10.0)
                .child(col().w_full().gap(10.0).children(rows));
            if !physical.is_empty() {
                list = list
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .pt(10.0)
                            .child(
                                text("Physical devices")
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_muted),
                            )
                            .child(
                                text(format!(
                                    "{} connected",
                                    physical.len()
                                ))
                                .font(k.ty.text_xsmall)
                                .color(k.c.text_faint),
                            )
                            .child(spacer())
                            .child(
                                Button::new("Pair / Connect…")
                                    .variant(ButtonVariant::Ghost)
                                    .on_press(|s: &mut State| open_pair(s))
                                    .build(k)
                                    .key("open-pair-list"),
                            ),
                    )
                    .child(
                        col()
                            .key("physical-list")
                            .w_full()
                            .gap(10.0)
                            .children(physical.iter().map(|d| physical_row(d, k))),
                    );
            }
            let wireless: Vec<&MdnsService> = data.mdns.iter().collect();
            if !wireless.is_empty() {
                list = list
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .pt(10.0)
                            .child(
                                text("Available for Wi-Fi pairing")
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_muted),
                            )
                            .child(
                                text("discovered on the network")
                                    .font(k.ty.text_xsmall)
                                    .color(k.c.text_faint),
                            ),
                    )
                    .child(
                        col()
                            .key("wireless-list")
                            .w_full()
                            .gap(8.0)
                            .children(wireless.iter().map(|service| mdns_row(service, k))),
                    );
            }
            col()
                .key("list-viewport")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list)
        }
    }
}

fn env_line(k: &Kit, ok: bool, label: &str, detail: &str) -> El {
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            text(if ok { "✓" } else { "✗" })
                .font(k.ty.ui_medium)
                .color(if ok { k.c.success.fg } else { k.c.danger.fg })
                .w(16.0),
        )
        .child(
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .w(170.0),
        )
        .child(
            text(detail.to_string())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn setup_onboarding(s: &State, k: &Kit) -> El {
    let mut panel = col()
        .max_w(660.0)
        .gap(14.0)
        .child(text("Set up Android emulation").font(heading_style()).color(k.c.text_base))
        .child(
            text("AVD Manager can install everything it needs — Google's SDK command-line tools, the emulator, platform-tools and a system image (about 1.5 GB) — then create an AVD and boot it.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        );
    match &s.env {
        Some(env) => {
            let java_ok = env.java.is_some();
            let tools_ok = env.curl;
            let disk_ok = env.disk_free_gb.is_none_or(|gb| gb >= 8.0);
            let mut checks = col()
                .w_full()
                .gap(8.0)
                .padding(14.0)
                .radius(k.radius.md)
                .fill(k.c.bg_base)
                .border(1.0, k.c.border_base)
                .child(env_line(k, true, "SDK folder", &env.sdk_root))
                .child(env_line(
                    k,
                    java_ok,
                    "Java runtime",
                    env.java
                        .as_deref()
                        .unwrap_or("not found — install a JDK (17 or newer)"),
                ))
                .child(env_line(
                    k,
                    env.kvm,
                    "Hardware acceleration",
                    &env.accelerator,
                ))
                .child(env_line(
                    k,
                    tools_ok,
                    "Download tools",
                    if tools_ok {
                        "curl is available (zip extraction is built in)"
                    } else {
                        "curl is needed to download the SDK tools"
                    },
                ));
            if let Some(gb) = env.disk_free_gb {
                checks = checks.child(env_line(
                    k,
                    disk_ok,
                    "Disk space",
                    &format!("{gb:.1} GB free (about 8 GB recommended)"),
                ));
            }
            panel = panel.child(checks);
            if !java_ok || !tools_ok {
                panel = panel.child(
                    Callout::warning()
                        .title("Some requirements are missing")
                        .description(
                            "Install the missing pieces marked above, then press Retry checks.",
                        )
                        .build(k),
                );
            }
            panel = panel.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .child(
                        Button::new("Retry checks")
                            .variant(ButtonVariant::Ghost)
                            .on_press(|s: &mut State| request_refresh(s))
                            .build(k)
                            .key("setup-retry"),
                    )
                    .child(
                        Button::new("Set up automatically")
                            .variant(ButtonVariant::Contrast)
                            .disabled(!java_ok || !tools_ok)
                            .on_press(|s: &mut State| start_setup(s))
                            .build(k)
                            .key("setup-start"),
                    ),
            );
        }
        None => {
            panel = panel.child(
                row().w_full().justify_end().child(
                    Button::new("Check requirements")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut State| request_refresh(s))
                        .build(k)
                        .key("setup-retry"),
                ),
            );
        }
    }
    panel
}

fn setup_progress(s: &State, k: &Kit) -> El {
    let Some(job) = &s.setup_job else {
        return col();
    };
    let percent = job
        .progress
        .map(|p| format!("{}%", (p * 100.0).round() as u32));
    col()
        .max_w(620.0)
        .gap(12.0)
        .child(text("Setting up your Android emulator").font(heading_style()).color(k.c.text_base))
        .child(
            text("Installing the SDK tools, emulator, platform-tools and a system image with sdkmanager, then creating and booting an AVD. The first run downloads about 1.5 GB; later runs reuse what is already installed.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            col()
                .key("setup-card")
                .w_full()
                .gap(8.0)
                .padding(16.0)
                .radius(k.radius.md)
                .fill(k.c.bg_base)
                .border(1.0, k.c.border_base)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(job.status.clone())
                                .font(k.ty.ui_compact)
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(text(percent.unwrap_or_default()).font(k.ty.small).color(k.c.text_muted)),
                )
                .child(Progress::new(job.progress).height(8.0).build(k)),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .disabled(job.cancelling)
                        .on_press(|s: &mut State| cancel_setup(s))
                        .build(k)
                        .key("setup-cancel"),
                ),
        )
}

// ---------------------------------------------------------------- multi-view grid

fn avd_details(a: &Avd) -> String {
    let mut details: Vec<String> = Vec::new();
    if !a.api.is_empty() {
        details.push(packages::image_label(&a.api, &a.tag, &a.abi));
    } else {
        details.push("Unknown system image".to_string());
    }
    if a.ram_mb > 0 {
        details.push(format!("{} MB RAM", a.ram_mb));
    }
    if a.cores > 0 {
        details.push(format!("{} cores", a.cores));
    }
    let disk = pretty_disk(&a.disk);
    if !disk.is_empty() {
        details.push(disk);
    }
    if !a.device.is_empty() {
        details.push(a.device.clone());
    }
    details.join(" · ")
}

fn live_tile(
    control: &Control,
    k: &Kit,
    width: f32,
    height: f32,
    scale: f32,
    quality: PreviewQuality,
) -> El {
    let pad = 12.0;
    let footer_h = 92.0;
    let aspect = control.frame_aspect.clamp(0.2, 3.0);
    let max_w = (width - pad * 2.0).max(40.0);
    let max_h = (height - footer_h - pad * 2.0).max(60.0);
    let preview_h = (max_w / aspect).min(max_h).max(40.0).round();
    let compose_h = (preview_h * quality.factor(scale))
        .round()
        .clamp(preview_h, 2560.0) as u32;
    control.target_height.store(compose_h, Ordering::Relaxed);
    let key = control.avd.clone();
    let key_open = control.avd.clone();
    let key_ext = control.avd.clone();
    let key_stop = control.avd.clone();
    let open_key = key_open.clone();
    let ext_key = key_ext.clone();
    let stop_key = key_stop.clone();
    let display = control.display.clone();
    let live = control.error.is_none();
    col()
        .key(format!("tile-{key}"))
        .w(width)
        .h(height)
        .padding(pad)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_base)
        .child(
            el().key(format!("tile-preview-{key}"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .child(control_preview(control, k, preview_h)),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(display)
                        .font(TextStyle::new(15.0, 600.0).lh(20.0))
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(if live {
                    Badge::new("Live").variant(BadgeVariant::Success).build(k)
                } else {
                    Badge::new("Stopped").variant(BadgeVariant::Subtle).build(k)
                }),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    Button::new("Controls")
                        .variant(ButtonVariant::Contrast)
                        .on_press(move |s: &mut State| open_control(s, &open_key))
                        .build(k)
                        .key(format!("tile-controls-{key_open}"))
                        .grow(1.0),
                )
                .child(
                    Button::new("Ext. Controls")
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut State| control_extended_controls_for(s, &ext_key))
                        .build(k)
                        .key(format!("tile-ext-{key_ext}")),
                )
                .child(
                    Button::new("Stop")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| {
                            request_action(
                                s,
                                ActionRequest::Stop {
                                    name: stop_key.clone(),
                                },
                            )
                        })
                        .build(k)
                        .key(format!("tile-stop-{key_stop}")),
                ),
        )
}

fn stopped_tile(a: &Avd, k: &Kit, width: f32, height: f32, starting: bool) -> El {
    let name_start = a.name.clone();
    let name_cold = a.name.clone();
    let name = a.name.clone();
    col()
        .key(format!("tile-{name}"))
        .w(width)
        .h(height)
        .padding(12.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_base)
        .child(
            el().w_full().grow(1.0).min_h(0.0).center().child(
                col()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text(a.display_name.clone())
                            .font(TextStyle::new(17.0, 600.0).lh(22.0))
                            .color(k.c.text_base),
                    )
                    .child(
                        text(avd_details(a))
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .center(),
                    )
                    .child(if starting {
                        Badge::new("Starting")
                            .variant(BadgeVariant::Warning)
                            .build(k)
                    } else {
                        Badge::new("Stopped").variant(BadgeVariant::Subtle).build(k)
                    })
                    .child(if starting {
                        Spinner::new().build(k)
                    } else {
                        spacer().h(2.0)
                    }),
            ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    Button::new("Start")
                        .variant(ButtonVariant::Contrast)
                        .disabled(starting)
                        .on_press(move |s: &mut State| {
                            request_action(
                                s,
                                ActionRequest::Start {
                                    name: name_start.clone(),
                                    cold: false,
                                },
                            )
                        })
                        .build(k)
                        .key(format!("tile-start-{}", a.name))
                        .grow(1.0),
                )
                .child(
                    Button::new("Cold boot")
                        .variant(ButtonVariant::Outline)
                        .disabled(starting)
                        .on_press(move |s: &mut State| {
                            request_action(
                                s,
                                ActionRequest::Start {
                                    name: name_cold.clone(),
                                    cold: true,
                                },
                            )
                        })
                        .build(k)
                        .key(format!("tile-cold-{}", a.name))
                        .grow(1.0),
                ),
        )
}

fn multi_page(s: &State, k: &Kit, window_size: (f32, f32), scale: f32) -> El {
    let Some(data) = &s.data else {
        return main_body(s, k);
    };
    let running: HashMap<&str, &RunningEmulator> =
        data.running.iter().map(|r| (r.avd.as_str(), r)).collect();
    let starting = s.starting_avds();
    let running_count = data
        .avds
        .iter()
        .filter(|a| running.contains_key(a.name.as_str()))
        .count();
    let header = row()
        .key("multi-header")
        .w_full()
        .px(28.0)
        .py(16.0)
        .gap(10.0)
        .center_y()
        .child(
            Button::new("← Devices")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| close_multi(s))
                .build(k)
                .key("multi-back"),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text("All emulators").font(title_style()).color(k.c.text_base))
                .child(
                    text(format!(
                        "{} running · {} total · click or drag any live tile, or open Controls for keys and text",
                        running_count,
                        data.avds.len()
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate(),
                ),
        )
        .child(
            Button::new("Pair Wearable…")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| open_wear_pair(s))
                .build(k)
                .key("multi-wear-pair"),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| request_refresh(s))
                .build(k)
                .key("multi-refresh"),
        )
        .child(
            Button::new("New AVD")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut State| open_create(s))
                .build(k)
                .key("multi-new-avd"),
        );
    let body = if data.avds.is_empty() {
        centered(
            k,
            col()
                .items_center()
                .gap(10.0)
                .child(
                    text("No virtual devices yet")
                        .font(heading_style())
                        .color(k.c.text_base),
                )
                .child(
                    text("Create an AVD to see it here.")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        )
    } else {
        let n = data.avds.len();
        let gap = 16.0;
        let footer_h = 92.0;
        let pad = 12.0;
        let avail_w = (window_size.0 - 56.0).max(240.0);
        let avail_h = (window_size.1 - 190.0).max(200.0);
        let mut best_cols = 1usize;
        let mut best_score = -1.0f32;
        for cols in 1..=n {
            let rows = n.div_ceil(cols);
            let cell_w = (avail_w - gap * (cols as f32 - 1.0)) / cols as f32;
            let cell_h = (avail_h - gap * (rows as f32 - 1.0)) / rows as f32;
            if cell_w < 140.0 || cell_h < 160.0 {
                continue;
            }
            let mut score = f32::MAX;
            for a in &data.avds {
                let aspect = s
                    .control(&a.name)
                    .map(|c| c.frame_aspect)
                    .unwrap_or(0.5)
                    .clamp(0.2, 3.0);
                let preview_w = ((cell_w - pad * 2.0).max(40.0)) / aspect;
                let preview_h = (cell_h - footer_h - pad * 2.0).max(40.0);
                score = score.min(preview_w.min(preview_h));
            }
            if score > best_score {
                best_score = score;
                best_cols = cols;
            }
        }
        let cols = best_cols;
        let rows = n.div_ceil(cols);
        let cell_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(140.0);
        let cell_h = ((avail_h - gap * (rows as f32 - 1.0)) / rows as f32).clamp(160.0, 1600.0);
        let mut grid = col().key("multi-grid").w_full().gap(gap).px(28.0).py(18.0);
        for chunk in data.avds.chunks(cols) {
            let mut row_el = row().w_full().gap(gap).items_start();
            for a in chunk {
                let is_starting = starting.iter().any(|name| name == &a.name);
                let tile = if let Some(control) = s.control(&a.name)
                    && control.error.is_none()
                {
                    live_tile(control, k, cell_w, cell_h, scale, s.preview_quality)
                } else if is_starting || running.contains_key(a.name.as_str()) {
                    stopped_tile(a, k, cell_w, cell_h, true)
                } else {
                    stopped_tile(a, k, cell_w, cell_h, false)
                };
                row_el = row_el.child(tile);
            }
            grid = grid.child(row_el);
        }
        col()
            .key("multi-viewport")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(grid)
    };
    col()
        .key("multi-page")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(header)
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .child(body)
}

// ---------------------------------------------------------------- live emulator control page

fn control_page(s: &State, control: &Control, k: &Kit, window_size: (f32, f32), scale: f32) -> El {
    let running = s.data.as_ref().is_some_and(|d| {
        d.adb
            .iter()
            .any(|x| x.serial == control.serial && x.state == "device")
    });
    let live = running && control.error.is_none();
    let connecting = control.frame.is_none() && control.error.is_none();
    let is_avd = s
        .data
        .as_ref()
        .is_some_and(|d| d.avds.iter().any(|a| a.name == control.avd));
    let is_network = s.data.as_ref().is_some_and(|d| {
        d.adb
            .iter()
            .any(|x| x.serial == control.serial && x.kind == "network")
    });
    // Size the framed preview to the window: as tall as fits, less when the window is narrow.
    let aspect = control.frame_aspect.clamp(0.2, 3.0);
    let avail_h = (window_size.1 - 172.0).max(200.0);
    let avail_w = (window_size.0 - 372.0 - 30.0 - 76.0).max(140.0);
    let preview_h = (avail_w / aspect).min(avail_h).max(180.0).round();
    // Compose at the display's physical pixel density (or the chosen quality) so the preview
    // stays sharp on HiDPI screens and changes resolution dynamically as the window resizes.
    let compose_h = (preview_h * s.preview_quality.factor(scale))
        .round()
        .clamp(preview_h.round(), 2560.0) as u32;
    control.target_height.store(compose_h, Ordering::Relaxed);
    let header = row()
        .key("control-header")
        .w_full()
        .px(28.0)
        .py(16.0)
        .gap(10.0)
        .center_y()
        .child(
            Button::new(if s.multi_view {
                "← All emulators"
            } else {
                "← Devices"
            })
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut State| close_control(s))
            .build(k)
            .key("control-back"),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .child(
                            text(control.display.clone())
                                .font(title_style())
                                .color(k.c.text_base),
                        )
                        .child(if live {
                            Badge::new("Live").variant(BadgeVariant::Success).build(k)
                        } else if connecting {
                            Badge::new("Starting")
                                .variant(BadgeVariant::Warning)
                                .build(k)
                        } else {
                            Badge::new("Stopped").variant(BadgeVariant::Subtle).build(k)
                        })
                        .child(
                            text(control.serial.clone())
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                        ),
                )
                .child(
                    text("Click or drag the screen · keys and text are on the right")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        )
        .child(if is_avd {
            let name = control.avd.clone();
            Button::new("Stop emulator")
                .variant(ButtonVariant::Outline)
                .disabled(control.error.is_some())
                .on_press(move |s: &mut State| {
                    request_action(s, ActionRequest::Stop { name: name.clone() });
                })
                .build(k)
                .key("control-stop")
        } else if is_network {
            let serial = control.serial.clone();
            Button::new("Disconnect")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut State| {
                    request_action(
                        s,
                        ActionRequest::Disconnect {
                            serial: serial.clone(),
                        },
                    );
                })
                .build(k)
                .key("control-disconnect")
        } else {
            el().key("control-trailing-empty")
        });
    col()
        .key("control-page")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(header)
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .child(control_toolbar(k, is_avd))
        .child(el().w_full().h(1.0).fill(k.c.border_base))
        .child(
            el().w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .padding(20.0)
                .child(
                    row()
                        .key("control-layout")
                        .gap(30.0)
                        .center_y()
                        .child(control_preview(control, k, preview_h))
                        .child(control_panel(control, k, s.preview_quality, compose_h)),
                ),
        )
}

fn control_preview(control: &Control, k: &Kit, preview_h: f32) -> El {
    let aspect = control.frame_aspect.clamp(0.2, 3.0);
    let framed = control.screen_rect.0 > 0.001
        || control.screen_rect.1 > 0.001
        || control.screen_rect.2 < 0.999
        || control.screen_rect.3 < 0.999;
    let key_for_pointer = control.avd.clone();
    let screen = match &control.frame {
        Some(pixels) => el()
            .key("device-screen")
            .w((preview_h * aspect).round())
            .h(preview_h)
            .pixels(pixels)
            .on_drag(move |s: &mut State, d: &mut Drag, _tx: &mut Tx| {
                let key = key_for_pointer.as_str();
                let mapped = {
                    let Some(control) = s.control(key) else {
                        return;
                    };
                    if control.frame.is_none()
                        || control.error.is_some()
                        || d.w <= 0.0
                        || d.h <= 0.0
                    {
                        return;
                    }
                    let (nx, ny) = (d.x / d.w, d.y / d.h);
                    match d.phase {
                        Phase::Down => {
                            map_composed_pointer(nx, ny, control.screen_rect, control.device_size)
                        }
                        Phase::Move | Phase::Up => {
                            if s.preview_touch.as_deref() != Some(key) {
                                return;
                            }
                            map_composed_pointer_clamped(
                                nx,
                                ny,
                                control.screen_rect,
                                control.device_size,
                            )
                        }
                    }
                };
                let Some((x, y)) = mapped else {
                    return;
                };
                match d.phase {
                    Phase::Down => {
                        s.preview_touch = Some(key.to_string());
                        control_command_for(s, key, ControlCmd::TouchDown(x, y));
                    }
                    Phase::Move => control_command_for(s, key, ControlCmd::TouchMove(x, y)),
                    Phase::Up => {
                        if s.preview_touch.as_deref() == Some(key) {
                            s.preview_touch = None;
                            control_command_for(s, key, ControlCmd::TouchUp(x, y));
                        }
                    }
                }
            }),
        None => el()
            .key("device-placeholder")
            .w((preview_h * aspect).round())
            .h(preview_h)
            .radius(18.0)
            .fill(k.c.layer_02)
            .center()
            .child(
                col()
                    .items_center()
                    .gap(10.0)
                    .child(Spinner::new().build(k))
                    .child(
                        text("Connecting to the emulator…")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
            ),
    };
    if framed {
        // The composited skin already includes the device bezel and transparent corners.
        el().key("device-bezel").child(screen)
    } else {
        el().key("device-bezel")
            .padding(10.0)
            .radius(26.0)
            .fill(k.c.bg_base)
            .border(1.0, k.c.border_base)
            .child(screen.radius(18.0))
    }
}

fn control_section(k: &Kit, title: &str, content: El) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(
            text(title.to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(content)
}

fn control_key_button(label: &str, key: &'static str, element_key: &'static str, k: &Kit) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .on_press(move |s: &mut State| control_key(s, key))
        .build(k)
        .key(element_key)
        .grow(1.0)
}

fn quality_button(
    label: &str,
    quality: PreviewQuality,
    current: PreviewQuality,
    element_key: &'static str,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(if quality == current {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Outline
        })
        .on_press(move |s: &mut State| s.preview_quality = quality)
        .build(k)
        .key(element_key)
        .grow(1.0)
}

fn control_panel(control: &Control, k: &Kit, quality: PreviewQuality, compose_h: u32) -> El {
    let mut panel = col().key("control-panel").w(372.0).gap(14.0);
    if let Some(error) = &control.error {
        panel = panel.child(
            Callout::danger()
                .title("Emulator stopped")
                .description(format!(
                    "{error}. Go back to the device list and start the AVD again."
                ))
                .build(k),
        );
    }
    panel = panel.child(control_section(
        k,
        "Keys and scrolling",
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(control_key_button("Enter", "enter", "nav-enter", k))
                    .child(control_key_button("Delete", "delete", "nav-delete", k))
                    .child(control_key_button("Tab", "tab", "nav-tab", k))
                    .child(control_key_button("Esc", "escape", "nav-escape", k)),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        Button::new("Scroll up")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut State| control_scroll(s, false))
                            .build(k)
                            .key("nav-scroll-up")
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Scroll down")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut State| control_scroll(s, true))
                            .build(k)
                            .key("nav-scroll-down")
                            .grow(1.0),
                    ),
            ),
    ));
    let text_field = Field::new()
        .label("Type text")
        .control(
            TextInput::new(&control.text)
                .placeholder("Text for the focused field on the device")
                .width(None)
                .on_edit(|s: &mut State| &mut s.active_control_mut().expect("control open").text)
                .on_submit(|s: &mut State, _tx: &mut Tx| send_control_text(s, false))
                .build(k),
        )
        .build(k);
    panel = panel.child(control_section(
        k,
        "Text",
        col().w_full().gap(8.0).child(text_field).child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    Button::new("Type")
                        .variant(ButtonVariant::Contrast)
                        .on_press(|s: &mut State| send_control_text(s, false))
                        .build(k)
                        .key("control-type")
                        .grow(1.0),
                )
                .child(
                    Button::new("Type + Enter")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut State| send_control_text(s, true))
                        .build(k)
                        .key("control-type-enter")
                        .grow(1.0),
                ),
        ),
    ));
    panel = panel.child(control_section(
        k,
        "Preview resolution",
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(quality_button(
                        "Auto",
                        PreviewQuality::Auto,
                        quality,
                        "quality-auto",
                        k,
                    ))
                    .child(quality_button(
                        "1×",
                        PreviewQuality::One,
                        quality,
                        "quality-1",
                        k,
                    ))
                    .child(quality_button(
                        "1.5×",
                        PreviewQuality::OneHalf,
                        quality,
                        "quality-1_5",
                        k,
                    ))
                    .child(quality_button(
                        "2×",
                        PreviewQuality::Two,
                        quality,
                        "quality-2",
                        k,
                    )),
            )
            .child(
                text(format!(
                    "{compose_h} px tall · follows the window; Auto matches the display scale"
                ))
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint),
            ),
    ));
    let (dw, dh) = control.device_size;
    let status = if dw > 0 {
        format!("{dw} × {dh} px")
    } else {
        "waiting for the first frame…".to_string()
    };
    panel = panel.child(
        row()
            .gap(8.0)
            .center_y()
            .child(
                text("Device screen")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(text(status).font(k.ty.small).color(k.c.text_faint))
            .child(spacer())
            .child(
                text("Live over emulator gRPC")
                    .font(k.ty.text_xsmall)
                    .color(k.c.text_faint),
            ),
    );
    panel
}

fn centered(k: &Kit, child: El) -> El {
    el().w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .padding(32.0)
        .fill(k.c.page)
        .child(child)
}

fn pretty_disk(disk: &str) -> String {
    let disk = disk.trim();
    if let Some(gb) = disk.strip_suffix(['G', 'g']) {
        format!("{gb} GB")
    } else if let Some(mb) = disk.strip_suffix(['M', 'm']) {
        format!("{mb} MB")
    } else {
        disk.to_string()
    }
}

fn avd_row(a: &Avd, running: Option<&RunningEmulator>, starting: bool, k: &Kit) -> El {
    let display = a.display_name.clone();
    let id_label = (a.display_name != a.name).then(|| a.name.clone());
    let name_edit = a.name.clone();
    let name_wipe = a.name.clone();
    let name_delete = a.name.clone();
    let display_wipe = a.display_name.clone();
    let display_delete = a.display_name.clone();
    let name_stop = a.name.clone();

    let mut actions = row().gap(6.0).center_y();
    if starting {
        actions = actions
            .child(
                Button::new("Stop")
                    .variant(ButtonVariant::Outline)
                    .disabled(running.is_none())
                    .on_press(move |s: &mut State| {
                        request_action(
                            s,
                            ActionRequest::Stop {
                                name: name_stop.clone(),
                            },
                        );
                    })
                    .build(k)
                    .key(format!("stop-{}", a.name)),
            )
            .child(
                Button::new("Edit")
                    .variant(ButtonVariant::Ghost)
                    .disabled(true)
                    .build(k),
            )
            .child(
                Button::new("Wipe")
                    .variant(ButtonVariant::Ghost)
                    .disabled(true)
                    .build(k),
            )
            .child(
                Button::new("Delete")
                    .variant(ButtonVariant::Ghost)
                    .disabled(true)
                    .build(k),
            );
    } else if running.is_some() {
        let name_control = a.name.clone();
        actions = actions
            .child(
                Button::new("Control")
                    .variant(ButtonVariant::Contrast)
                    .help("View the screen and tap, type and press keys")
                    .on_press(move |s: &mut State| open_control(s, &name_control))
                    .build(k)
                    .key(format!("control-{}", a.name)),
            )
            .child(
                Button::new("Stop")
                    .variant(ButtonVariant::Outline)
                    .on_press(move |s: &mut State| {
                        request_action(
                            s,
                            ActionRequest::Stop {
                                name: name_stop.clone(),
                            },
                        );
                    })
                    .build(k)
                    .key(format!("stop-{}", a.name)),
            );
    } else {
        let name_start = a.name.clone();
        let name_cold = a.name.clone();
        actions = actions
            .child(
                Button::new("Start")
                    .variant(ButtonVariant::Contrast)
                    .help("Boot the emulator")
                    .on_press(move |s: &mut State| {
                        request_action(
                            s,
                            ActionRequest::Start {
                                name: name_start.clone(),
                                cold: false,
                            },
                        );
                    })
                    .build(k)
                    .key(format!("start-{}", a.name)),
            )
            .child(
                Button::new("Cold boot")
                    .variant(ButtonVariant::Outline)
                    .help("Ignore the saved snapshot and boot from scratch")
                    .on_press(move |s: &mut State| {
                        request_action(
                            s,
                            ActionRequest::Start {
                                name: name_cold.clone(),
                                cold: true,
                            },
                        );
                    })
                    .build(k)
                    .key(format!("cold-{}", a.name)),
            );
    }
    if !starting {
        actions = actions
            .child(
                Button::new("Edit")
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| open_edit(s, &name_edit))
                    .build(k)
                    .key(format!("edit-{}", a.name)),
            )
            .child(
                Button::new("Wipe")
                    .variant(ButtonVariant::Ghost)
                    .help("Delete user data and snapshots")
                    .on_press(move |s: &mut State| {
                        s.confirm = Some(Confirm {
                            kind: ConfirmKind::Wipe,
                            name: name_wipe.clone(),
                            display: display_wipe.clone(),
                        });
                    })
                    .build(k)
                    .key(format!("wipe-{}", a.name)),
            )
            .child(
                Button::new("Delete")
                    .variant(ButtonVariant::Ghost)
                    .help("Delete this virtual device and its disk data")
                    .on_press(move |s: &mut State| {
                        s.confirm = Some(Confirm {
                            kind: ConfirmKind::Delete,
                            name: name_delete.clone(),
                            display: display_delete.clone(),
                        });
                    })
                    .build(k)
                    .key(format!("delete-{}", a.name)),
            );
    }

    let status = if starting {
        let mut row = row().gap(8.0).center_y().child(
            Badge::new("Starting")
                .variant(BadgeVariant::Warning)
                .build(k),
        );
        if let Some(emulator) = running {
            row = row.child(
                text(emulator.serial.clone())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            );
        }
        row
    } else if let Some(emulator) = running {
        row()
            .gap(8.0)
            .center_y()
            .child(
                Badge::new("Running")
                    .variant(BadgeVariant::Success)
                    .build(k),
            )
            .child(
                text(emulator.serial.clone())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            )
    } else {
        row().child(Badge::new("Stopped").variant(BadgeVariant::Subtle).build(k))
    }
    .key(format!("state-{}", a.name));

    let mut details: Vec<String> = Vec::new();
    if !a.api.is_empty() {
        details.push(packages::image_label(&a.api, &a.tag, &a.abi));
    } else {
        details.push("Unknown system image".to_string());
    }
    if a.ram_mb > 0 {
        details.push(format!("{} MB RAM", a.ram_mb));
    }
    if a.cores > 0 {
        details.push(format!("{} cores", a.cores));
    }
    let disk = pretty_disk(&a.disk);
    if !disk.is_empty() {
        details.push(disk);
    }
    if !a.device.is_empty() {
        details.push(a.device.clone());
    }

    let mut title_row = row()
        .gap(10.0)
        .center_y()
        .child(text(display).font(row_title_style()).color(k.c.text_base));
    if let Some(id) = id_label {
        title_row = title_row.child(text(id).font(k.ty.small).color(k.c.text_faint));
    }
    title_row = title_row.child(status);

    col()
        .key(format!("avd-{}", a.name))
        .w_full()
        .gap(8.0)
        .padding(16.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_base)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    col().grow(1.0).min_w(0.0).gap(4.0).child(title_row).child(
                        text(details.join(" · "))
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .truncate(),
                    ),
                )
                .child(actions),
        )
}

fn use_mdns(s: &mut State, address: &str, pairing: bool) {
    open_pair(s);
    if let Some(form) = s.pair.as_mut() {
        form.address = TextEdit::new(address.to_string());
        if !pairing {
            form.code = TextEdit::default();
        }
    }
}

fn mdns_row(d: &MdnsService, k: &Kit) -> El {
    let pairing = d.service.contains("pairing");
    let address = d.address.clone();
    let action = if pairing {
        Button::new("Pair…")
    } else {
        Button::new("Connect…")
    };
    col()
        .key(format!("mdns-{}", d.address))
        .w_full()
        .gap(4.0)
        .padding(12.0)
        .radius(k.radius.md)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_base)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(d.name.clone())
                                .font(k.ty.ui_compact)
                                .color(k.c.text_muted)
                                .truncate(),
                        )
                        .child(
                            text(format!(
                                "{} · {} pairing",
                                d.address,
                                if pairing { "needs a code" } else { "direct" }
                            ))
                            .font(k.ty.text_xsmall)
                            .color(k.c.text_faint)
                            .truncate(),
                        ),
                )
                .child(
                    action
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| use_mdns(s, &address, pairing))
                        .build(k)
                        .key(format!("mdns-use-{}", d.address)),
                ),
        )
}

fn physical_row(d: &AdbDeviceInfo, k: &Kit) -> El {
    let serial = d.serial.clone();
    let display = d
        .model
        .as_ref()
        .map(|m| m.replace('_', " "))
        .unwrap_or_else(|| d.serial.clone());
    let ready = d.state == "device";
    let transport = if d.kind == "network" { "Wi-Fi" } else { "USB" };
    let status = if ready {
        Badge::new("Connected")
            .variant(BadgeVariant::Success)
            .build(k)
    } else {
        Badge::new(d.state.clone())
            .variant(BadgeVariant::Warning)
            .build(k)
    };
    let mut actions = row().gap(6.0).center_y();
    if ready {
        let key = serial.clone();
        actions = actions.child(
            Button::new("Control")
                .variant(ButtonVariant::Contrast)
                .help("View and control this phone's screen")
                .on_press(move |s: &mut State| open_control(s, &key))
                .build(k)
                .key(format!("control-device-{}", d.serial)),
        );
    }
    if d.kind == "network" {
        let key = serial.clone();
        actions = actions.child(
            Button::new("Disconnect")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut State| {
                    request_action(
                        s,
                        ActionRequest::Disconnect {
                            serial: key.clone(),
                        },
                    );
                })
                .build(k)
                .key(format!("disconnect-{}", d.serial)),
        );
    }
    let mut details = vec![d.serial.clone(), transport.to_string()];
    if let Some(product) = &d.product {
        details.push(product.clone());
    }
    if !ready {
        details.push("authorize USB debugging on the phone".to_string());
    }
    col()
        .key(format!("device-{}", d.serial))
        .w_full()
        .gap(8.0)
        .padding(16.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_base)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            row()
                                .gap(10.0)
                                .center_y()
                                .child(text(display).font(row_title_style()).color(k.c.text_base))
                                .child(status),
                        )
                        .child(
                            text(details.join(" · "))
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .truncate(),
                        ),
                )
                .child(actions),
        )
}

fn pair_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(form) = &s.pair else { return };
    let body = col()
        .key("pair-body")
        .w_full()
        .gap(12.0)
        .child(
            text("USB phones appear in the list as soon as you accept the \"Allow USB debugging\" prompt. For Wi-Fi, turn on Wireless debugging in Developer options, then Pair with the pairing address and code, and Connect with the address on the main Wireless debugging screen.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            Field::new()
                .label("IP address and port")
                .control(
                    TextInput::new(&form.address)
                        .placeholder("192.168.1.42:37000")
                        .width(None)
                        .disabled(form.busy)
                        .on_edit(|s: &mut State| &mut s.pair.as_mut().expect("pair open").address)
                        .build(k),
                )
                .build(k),
        )
        .child(
            Field::new()
                .label("Pairing code (for Pair)")
                .control(
                    TextInput::new(&form.code)
                        .placeholder("6-digit code from \"Pair device with pairing code\"")
                        .width(None)
                        .disabled(form.busy)
                        .on_edit(|s: &mut State| &mut s.pair.as_mut().expect("pair open").code)
                        .build(k),
                )
                .build(k),
        )
        .child(
            text("Pairing uses the pairing port and code; connecting uses the IP:port on the main Wireless debugging screen (they are different).")
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint)
                .wrap(),
        );
    let mut body = body;
    if let Some(error) = &form.error {
        body = body.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    let footer = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .disabled(form.busy)
                .on_press(|s: &mut State| close_pair(s))
                .build(k)
                .key("pair-cancel"),
        )
        .child(
            Button::new("Pair")
                .variant(ButtonVariant::Outline)
                .disabled(form.busy)
                .help("adb pair <address> <code>")
                .on_press(|s: &mut State| submit_pair(s, true))
                .build(k)
                .key("pair-pair"),
        )
        .child(
            Button::new("Connect")
                .variant(ButtonVariant::Contrast)
                .disabled(form.busy)
                .help("adb connect <address>")
                .on_press(|s: &mut State| submit_pair(s, false))
                .build(k)
                .key("pair-connect"),
        );
    Dialog::new("pair-dialog", "Pair or connect a device")
        .description("Wireless debugging and Wi-Fi devices")
        .width(560.0)
        .fit()
        .open(true)
        .on_close(|s: &mut State| close_pair(s))
        .child(body)
        .footer(footer)
        .build(k, layer);
}

fn wear_choice_list(
    title: &str,
    hint: &str,
    items: &[&WearChoice],
    selected: Option<&str>,
    is_wear: bool,
    busy: bool,
    k: &Kit,
) -> El {
    let mut list = col()
        .key(if is_wear {
            "wear-devices"
        } else {
            "wear-phones"
        })
        .w_full()
        .gap(8.0)
        .child(
            text(title.to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(
            text(hint.to_string())
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint)
                .wrap(),
        );
    if items.is_empty() {
        list = list.child(
            text(if is_wear {
                "No Wear OS AVDs or watches found. Create a Wear OS AVD first."
            } else {
                "No phones found. Connect a phone or create a phone AVD."
            })
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
        );
    }
    for item in items {
        let key = item.key.clone();
        let action_key = key.clone();
        let label = format!("{} · {}", item.label, item.detail);
        list = list.child(
            Button::new(label)
                .variant(if selected == Some(key.as_str()) {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                })
                .disabled(busy)
                .on_press(move |s: &mut State| {
                    if let Some(form) = s.wear_pair.as_mut() {
                        if is_wear {
                            form.wear = Some(action_key.clone());
                            form.error = None;
                        } else {
                            form.phone = Some(action_key.clone());
                            form.error = None;
                        }
                    }
                })
                .build(k)
                .key(format!(
                    "wear-{}-{}",
                    if is_wear { "device" } else { "phone" },
                    key
                ))
                .w_full(),
        );
    }
    list
}

fn wear_pair_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(form) = &s.wear_pair else { return };
    let choices = wear_choices(s);
    let phones: Vec<&WearChoice> = choices.iter().filter(|choice| !choice.is_wear).collect();
    let wears: Vec<&WearChoice> = choices.iter().filter(|choice| choice.is_wear).collect();
    let mut body = col()
        .key("wear-pair-body")
        .w_full()
        .gap(12.0)
        .child(
            text("Pair a Wear OS emulator or watch with a phone emulator or physical phone. Stopped AVDs start automatically when you press Pair. Pairing uses the Wear companion app on the phone (for example the Pixel Watch app); if it is missing, the phone opens its store page.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(
            row()
                .key("wear-pair-columns")
                .w_full()
                .gap(16.0)
                .items_start()
                .child(
                    col().grow(1.0).min_w(0.0).child(wear_choice_list(
                        "Phone",
                        "Physical phone or phone emulator",
                        &phones,
                        form.phone.as_deref(),
                        false,
                        form.busy,
                        k,
                    )),
                )
                .child(
                    col().grow(1.0).min_w(0.0).child(wear_choice_list(
                        "Wearable",
                        "Wear OS emulator or watch",
                        &wears,
                        form.wear.as_deref(),
                        true,
                        form.busy,
                        k,
                    )),
                ),
        );
    if form.busy || form.status.is_some() {
        body = body.child(
            row()
                .key("wear-pair-status")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(if form.busy {
                    Spinner::new().build(k)
                } else {
                    Badge::new("Pairing")
                        .variant(BadgeVariant::Success)
                        .build(k)
                })
                .child(
                    text(form.status.clone().unwrap_or_default())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        );
    }
    if let Some(error) = &form.error {
        body = body.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    let footer = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .disabled(form.busy)
                .on_press(|s: &mut State| close_wear_pair(s))
                .build(k)
                .key("wear-pair-cancel"),
        )
        .child(
            Button::new("Pair")
                .variant(ButtonVariant::Contrast)
                .disabled(form.busy || form.phone.is_none() || form.wear.is_none())
                .help("Set up the ADB bridge and open the phone's Wear pairing prompt")
                .on_press(|s: &mut State| submit_wear_pair(s))
                .build(k)
                .key("wear-pair-submit"),
        );
    Dialog::new("wear-pair-dialog", "Pair Wearable")
        .description("Android Studio-style Wear OS emulator and watch pairing")
        .width(820.0)
        .fit()
        .open(true)
        .on_close(|s: &mut State| close_wear_pair(s))
        .child(body)
        .footer(footer)
        .build(k, layer);
}

// ---------------------------------------------------------------- toolbar and Extended Controls

fn toolbar_button(label: &str, key: &'static str, k: &Kit, action: fn(&mut State)) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut State| action(s))
        .build(k)
        .key(key)
}

fn control_toolbar(k: &Kit, is_avd: bool) -> El {
    let mut bar = row()
        .key("control-toolbar")
        .w_full()
        .px(18.0)
        .py(6.0)
        .gap(2.0)
        .center_y()
        .child(toolbar_button("Power", "tb-power", k, |s| {
            control_key(s, "power")
        }))
        .child(toolbar_button("Vol −", "tb-volume-down", k, |s| {
            control_key(s, "volume_down")
        }))
        .child(toolbar_button("Vol +", "tb-volume-up", k, |s| {
            control_key(s, "volume_up")
        }))
        .child(toolbar_button(
            "Rotate L",
            "tb-rotate-left",
            k,
            control_rotate_left,
        ))
        .child(toolbar_button(
            "Rotate R",
            "tb-rotate-right",
            k,
            control_rotate,
        ))
        .child(toolbar_button("Back", "tb-back", k, |s| {
            control_key(s, "back")
        }))
        .child(toolbar_button("Home", "tb-home", k, |s| {
            control_key(s, "home")
        }))
        .child(toolbar_button("Recents", "tb-recents", k, |s| {
            control_key(s, "app_switch")
        }))
        .child(toolbar_button(
            "Screenshot",
            "tb-screenshot",
            k,
            control_screenshot,
        ))
        .child(spacer());
    if is_avd {
        bar = bar.child(toolbar_button(
            "Extended Controls",
            "tb-extended-controls",
            k,
            control_extended_controls,
        ));
    }
    bar
}

// ---------------------------------------------------------------- confirm dialog

fn confirm_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(confirm) = &s.confirm else { return };
    let (title, description, action_label) = match confirm.kind {
        ConfirmKind::Wipe => (
            "Wipe data?",
            format!(
                "Delete all user data and snapshots for \"{}\"? Apps and accounts on it will be gone; the next boot starts fresh. The AVD must be stopped.",
                confirm.display
            ),
            "Wipe data",
        ),
        ConfirmKind::Delete => (
            "Delete virtual device?",
            format!(
                "Delete \"{}\" and its disk data? This cannot be undone. The AVD must be stopped.",
                confirm.display
            ),
            "Delete",
        ),
    };
    let actions = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.confirm = None)
                .build(k)
                .key("confirm-cancel"),
        )
        .child(
            Button::new(action_label)
                .variant(ButtonVariant::Danger)
                .on_press(|s: &mut State| {
                    let Some(confirm) = s.confirm.take() else {
                        return;
                    };
                    let request = match confirm.kind {
                        ConfirmKind::Wipe => ActionRequest::Wipe { name: confirm.name },
                        ConfirmKind::Delete => ActionRequest::Delete { name: confirm.name },
                    };
                    request_action(s, request);
                })
                .build(k)
                .key("confirm-ok"),
        );
    Dialog::new("confirm-dialog", title)
        .description(description)
        .width(460.0)
        .fit()
        .open(true)
        .on_close(|s: &mut State| s.confirm = None)
        .footer(actions)
        .build(k, layer);
}

// ---------------------------------------------------------------- create / edit form

fn device_labels(s: &State) -> Vec<String> {
    s.form_devices
        .iter()
        .map(|d| format!("{} ({})", d.name, d.id))
        .collect()
}

fn image_labels(s: &State) -> Vec<String> {
    s.form_images.iter().map(|i| i.label.clone()).collect()
}

fn device_select(s: &State) -> Select {
    let labels = device_labels(s);
    let form = s.form.as_ref();
    let current = form.and_then(|f| labels.get(f.device)).map(String::as_str);
    let open = form.is_some_and(|f| f.device_open);
    let empty = labels.is_empty();
    Select::new("device-select", &labels)
        .label("Device profile")
        .placeholder(if s.loading_devices {
            "Loading device profiles…"
        } else if empty {
            "No device profiles found"
        } else {
            "Choose a device"
        })
        .appearance(SelectAppearance::Field)
        .fill()
        .current(current)
        .open(open)
        .disabled(s.loading_devices || empty)
        .on_toggle(|s: &mut State| toggle_device_open(s))
        .on_close(|s: &mut State| close_selects(s))
        .on_choose(|s: &mut State, value: &str, _: &mut Tx| set_device_choice(s, value))
}

fn image_select(s: &State) -> Select {
    let labels = image_labels(s);
    let form = s.form.as_ref();
    let current = form.and_then(|f| labels.get(f.image)).map(String::as_str);
    let open = form.is_some_and(|f| f.image_open);
    let empty = labels.is_empty();
    Select::new("image-select", &labels)
        .label("System image")
        .placeholder(if s.loading_images {
            "Loading system images…"
        } else if empty {
            "No system images installed"
        } else {
            "Choose a system image"
        })
        .appearance(SelectAppearance::Field)
        .fill()
        .current(current)
        .open(open)
        .disabled(s.loading_images || empty)
        .on_toggle(|s: &mut State| toggle_image_open(s))
        .on_close(|s: &mut State| close_selects(s))
        .on_choose(|s: &mut State, value: &str, _: &mut Tx| set_image_choice(s, value))
}

fn number_field(
    label: &str,
    edit: &rune::TextEdit,
    pick: fn(&mut State) -> &mut rune::TextEdit,
    placeholder: &str,
    k: &Kit,
) -> El {
    Field::new()
        .label(label)
        .control(
            TextInput::new(edit)
                .placeholder(placeholder)
                .width(None)
                .on_edit_opt(move |s: &mut State| Some(pick(s)))
                .build(k),
        )
        .build(k)
        .grow(1.0)
        .min_w(0.0)
}

fn form_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(f) = &s.form else { return };
    let is_create = f.mode == FormMode::Create;
    let mut body = col().w_full().gap(12.0);

    if is_create {
        let name_invalid = f
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("Name") || e.contains("already exists"));
        body = body.child(
            Field::new()
                .label("Name")
                .control(
                    TextInput::new(&f.name)
                        .placeholder("Pixel_API_36")
                        .width(None)
                        .invalid(name_invalid)
                        .on_edit_opt(|s: &mut State| Some(&mut s.form.as_mut()?.name))
                        .build(k),
                )
                .build(k),
        );
        let device_field = Field::new()
            .label("Device profile")
            .control(device_select(s).build_trigger(k))
            .error_opt(s.lists_error.clone())
            .build(k);
        body = body.child(device_field);
        body = body.child(
            Field::new()
                .label("System image")
                .control(image_select(s).build_trigger(k))
                .build(k),
        );
        let mut hint = row().w_full().gap(8.0).center_y();
        hint = hint.child(
            text(if s.form_images.is_empty() && !s.loading_images {
                "No system images installed yet — download one first."
            } else {
                "Images are downloaded with sdkmanager (licenses are accepted automatically)."
            })
            .font(k.ty.small)
            .color(k.c.text_muted)
            .grow(1.0)
            .min_w(0.0),
        );
        hint = hint.child(
            Button::new("Download images…")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| open_packages(s))
                .build(k),
        );
        body = body.child(hint);
    } else {
        body = body.child(
            text(format!("{}\"{}\" ({})", "Editing ", f.display, f.original))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }

    body = body.child(
        row()
            .w_full()
            .gap(12.0)
            .child(number_field(
                "RAM (MB)",
                &f.ram,
                |s| &mut s.form.as_mut().expect("form open").ram,
                "2048",
                k,
            ))
            .child(number_field(
                "CPU cores",
                &f.cores,
                |s| &mut s.form.as_mut().expect("form open").cores,
                "2",
                k,
            ))
            .child(number_field(
                "Internal storage (GB)",
                &f.disk,
                |s| &mut s.form.as_mut().expect("form open").disk,
                "8",
                k,
            )),
    );

    if is_create {
        body = body.child(
            text(
                "RAM 2048 MB and 2 cores is a good default; raise RAM to 4096 MB for heavier apps.",
            )
            .font(k.ty.text_xsmall)
            .color(k.c.text_faint),
        );
    }

    if let Some(error) = &f.error {
        body = body.child(
            text(error.clone())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| close_form(s))
                .build(k)
                .key("form-cancel"),
        )
        .child(
            Button::new(if is_create {
                "Create AVD"
            } else {
                "Save changes"
            })
            .variant(ButtonVariant::Contrast)
            .disabled(f.submitting || (is_create && !f.lists_loaded))
            .on_press(|s: &mut State| submit_form(s))
            .build(k)
            .key("form-save"),
        );

    let title = if is_create {
        "New virtual device"
    } else {
        "Edit virtual device"
    };
    let description = if is_create {
        "Pick a device profile and a system image, then tune the hardware."
    } else {
        "Hardware settings are written to the AVD's config.ini."
    };
    Dialog::new("avd-form", title)
        .description(description)
        .width(600.0)
        .fit()
        .open(true)
        .on_close(|s: &mut State| close_form(s))
        .child(body)
        .footer(footer)
        .build(k, layer);
}

fn form_select_overlays(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(f) = &s.form else { return };
    if f.mode != FormMode::Create {
        return;
    }
    if f.device_open {
        device_select(s).build_overlay(k, layer);
    }
    if f.image_open {
        image_select(s).build_overlay(k, layer);
    }
}

// ---------------------------------------------------------------- SDK packages

fn package_label(p: &packages::Package) -> String {
    if p.kind == "system-images" {
        let parts = packages::package_parts(&p.path);
        if parts.len() >= 4 {
            return packages::image_label(parts[1], parts[2], parts[3]);
        }
    }
    if p.description.trim().is_empty() {
        p.path.clone()
    } else {
        p.description.clone()
    }
}

fn visible_packages(s: &State) -> Vec<&packages::Package> {
    let query = s.packages_query.text.trim().to_lowercase();
    let mut list: Vec<&packages::Package> = s
        .packages
        .iter()
        .filter(|p| {
            p.path == "emulator"
                || p.path == "platform-tools"
                || packages::is_host_system_image(&p.path)
        })
        .collect();
    list.sort_by(|a, b| {
        let (sa, sb) = (a.kind == "system-images", b.kind == "system-images");
        sa.cmp(&sb).then_with(|| {
            if sa {
                b.path.cmp(&a.path)
            } else {
                a.path.cmp(&b.path)
            }
        })
    });
    if !query.is_empty() {
        list.retain(|p| {
            p.path.to_lowercase().contains(&query)
                || p.description.to_lowercase().contains(&query)
                || package_label(p).to_lowercase().contains(&query)
        });
    }
    // Hide the emulator / platform-tools rows once installed and not searched for, unless the
    // user is looking at everything.
    list
}

fn package_row(p: &packages::Package, busy: bool, k: &Kit) -> El {
    let label = package_label(p);
    let pkg = p.path.clone();
    let right = if p.installed {
        Badge::new("Installed")
            .variant(BadgeVariant::Success)
            .build(k)
    } else {
        Button::new("Install")
            .variant(ButtonVariant::Outline)
            .disabled(busy)
            .on_press(move |s: &mut State| start_install(s, &pkg))
            .build(k)
            .key(format!("install-{}", p.path))
    };
    row()
        .w_full()
        .gap(12.0)
        .center_y()
        .padding(10.0)
        .radius(k.radius.sm)
        .fill(k.c.surface_base)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(label)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text(p.path.clone())
                        .font(k.ty.text_xsmall)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        )
        .child(right)
}

fn install_box(job: &InstallJob, k: &Kit) -> El {
    let percent = job
        .progress
        .map(|p| format!("{}%", (p * 100.0).round() as u32));
    let mut top = row().w_full().gap(8.0).center_y().child(
        text(format!("Installing {}", job.package))
            .font(k.ty.ui_compact)
            .color(k.c.text_base)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    );
    if let Some(percent) = percent {
        top = top.child(text(percent).font(k.ty.small).color(k.c.text_muted));
    }
    top = top.child(
        Button::new("Cancel")
            .variant(ButtonVariant::Ghost)
            .disabled(job.cancelling)
            .on_press(|s: &mut State| cancel_install(s))
            .build(k),
    );
    col()
        .key("install-job")
        .w_full()
        .gap(6.0)
        .padding(10.0)
        .radius(k.radius.sm)
        .fill(k.c.surface_base)
        .border(1.0, k.c.border_base)
        .child(top)
        .child(Progress::new(job.progress).height(6.0).build(k))
        .child(
            text(job.status.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
}

fn packages_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    if !s.packages_open {
        return;
    }
    let mut body = col().w_full().gap(10.0);
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                TextInput::new(&s.packages_query)
                    .placeholder("Filter system images and tools…")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.packages_query)
                    .build(k)
                    .grow(1.0),
            )
            .child(
                Button::new("Reload")
                    .variant(ButtonVariant::Outline)
                    .disabled(s.packages_loading)
                    .on_press(|s: &mut State| reload_packages(s))
                    .build(k)
                    .key("packages-reload"),
            ),
    );
    if let Some(job) = &s.install {
        body = body.child(install_box(job, k));
    }
    let list: El = if s.packages_loading && s.packages.is_empty() {
        row()
            .w_full()
            .h(360.0)
            .center()
            .gap(10.0)
            .child(Spinner::new().build(k))
            .child(
                text("Reading the package list from sdkmanager…")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            )
    } else if let Some(error) = &s.packages_error {
        col().w_full().h(360.0).center().child(
            Callout::danger()
                .title("Could not list SDK packages")
                .description(error.clone())
                .build(k),
        )
    } else {
        let visible = visible_packages(s);
        if visible.is_empty() {
            el().w_full().h(360.0).center().child(
                text("No packages match the filter.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            )
        } else {
            let busy = s.install.is_some();
            col()
                .key("packages-scroll")
                .w_full()
                .h(360.0)
                .gap(4.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key("packages-list")
                        .w_full()
                        .gap(4.0)
                        .children(visible.iter().map(|p| package_row(p, busy, k))),
                )
        }
    };
    body = body.child(list);
    body = body.child(
        text("System images for this computer's ABI. Licenses are accepted automatically.")
            .font(k.ty.text_xsmall)
            .color(k.c.text_faint),
    );
    let footer = row().w_full().gap(8.0).justify_end().child(
        Button::new("Close")
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut State| close_packages(s))
            .build(k)
            .key("packages-close"),
    );
    Dialog::new("sdk-packages", "SDK packages")
        .description(
            "Download system images and runtime tools — like Android Studio's SDK Manager.",
        )
        .width(720.0)
        .fit()
        .open(true)
        .on_close(|s: &mut State| close_packages(s))
        .child(body)
        .footer(footer)
        .build(k, layer);
}

// ---------------------------------------------------------------- toasts

fn toast_layer(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(t) = &s.toast else { return };
    let mut toast = Toast::new(format!("toast-{}", t.id), t.title.clone())
        .closable()
        .on_close(|s: &mut State| s.toast = None);
    if let Some(description) = &t.description {
        toast = toast.description(description.clone());
    }
    if t.error {
        toast = toast.progress(1.0).progress_color(k.c.danger.fg);
    }
    layer.push(ToastRegion::new().toast(toast.build(k)).build(k));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_app, scene_confirm, scene_create, scene_packages};
    use rune::{Env, Runtime, TextEdit};

    fn click<S>(rt: &mut Runtime<S>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing element {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn overview_offers_start_for_stopped_and_stop_for_running_avds() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| *s = crate::demo_state());
        rt.frame(0.0);
        assert!(
            rt.find("stop-Pixel_8_API_36").is_some(),
            "running AVD gets Stop"
        );
        assert!(
            rt.find("start-Pixel_8_API_36").is_none(),
            "running AVD has no Start"
        );
        assert!(
            rt.find("start-Pixel_Tablet_API_36").is_some(),
            "stopped AVD gets Start"
        );
        assert!(rt.find("cold-Pixel_Tablet_API_36").is_some());
        assert!(rt.find("new-avd").is_some());
        assert!(rt.find("packages-btn").is_some());
        assert!(
            rt.find("control-Pixel_8_API_36").is_some(),
            "running AVD offers Control"
        );
        assert!(
            rt.find("open-pair").is_some(),
            "header offers pairing / connecting devices"
        );
        assert!(
            rt.find("control-device-38241FDJH01234").is_some(),
            "USB phone gets a Control button"
        );
        assert!(
            rt.find("disconnect-192.168.1.42:37000").is_some(),
            "Wi-Fi device gets a Disconnect button"
        );
        assert!(rt.find("control-device-192.168.1.42:37000").is_some());
        assert!(
            rt.find("wireless-list").is_some(),
            "mDNS devices appear for Wi-Fi pairing"
        );
        assert!(rt.find("mdns-use-192.168.68.223:44433").is_some());

        // "Connect…" on a discovered service prefills the pairing dialog address.
        click(&mut rt, "mdns-use-192.168.68.223:44433");
        rt.frame(0.0);
        let pair = rt.state.pair.as_ref().expect("pair dialog opened");
        assert_eq!(pair.address.text, "192.168.68.223:44433");
        assert_eq!(pair.code.text, "");
    }

    #[test]
    fn edit_button_opens_the_form_and_cancel_closes_it() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| *s = crate::demo_state());
        rt.frame(0.0);
        click(&mut rt, "edit-Pixel_Tablet_API_36");
        rt.frame(0.0);
        let form = rt.state.form.as_ref().expect("edit form opened");
        assert_eq!(form.mode, FormMode::Edit);
        assert_eq!(form.original, "Pixel_Tablet_API_36");
        assert_eq!(form.ram.text, "2048");
        assert!(rt.find("form-save").is_some());
        click(&mut rt, "form-cancel");
        rt.frame(0.0);
        assert!(rt.state.form.is_none(), "Cancel closes the form");
    }

    #[test]
    fn create_form_blocks_submit_on_invalid_name_without_side_effects() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| scene_create(s));
        rt.update(|s, _| {
            s.form.as_mut().unwrap().name = TextEdit::new("bad name");
        });
        rt.frame(0.0);
        click(&mut rt, "form-save");
        rt.frame(0.0);
        let form = rt.state.form.as_ref().expect("form stays open");
        assert!(
            !form.submitting,
            "must not start a create when validation fails"
        );
        let error = form.error.as_deref().expect("validation error shown");
        assert!(error.starts_with("Name:"), "{error}");
    }

    #[test]
    fn create_form_blocks_submit_on_bad_ram() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| scene_create(s));
        rt.update(|s, _| {
            s.form.as_mut().unwrap().ram = TextEdit::new("12");
        });
        rt.frame(0.0);
        click(&mut rt, "form-save");
        rt.frame(0.0);
        let form = rt.state.form.as_ref().expect("form stays open");
        assert!(!form.submitting);
        assert!(form.error.as_deref().is_some_and(|e| e.contains("RAM")));
    }

    #[test]
    fn confirm_dialog_cancel_dismisses_without_action() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| scene_confirm(s));
        rt.frame(0.0);
        assert!(rt.find("confirm-ok").is_some());
        click(&mut rt, "confirm-cancel");
        rt.frame(0.0);
        assert!(rt.state.confirm.is_none());
    }

    #[test]
    fn packages_panel_lists_downloadable_images_and_closes() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| scene_packages(s));
        rt.frame(0.0);
        assert!(
            rt.find(&format!(
                "install-system-images;android-36;google_apis_playstore;{}",
                packages::host_abi()
            ))
            .is_some(),
            "downloadable image has an Install button"
        );
        assert!(
            rt.find("install-emulator").is_none(),
            "installed runtime tool shows a badge, not an Install button"
        );
        click(&mut rt, "packages-close");
        rt.frame(0.0);
        assert!(!rt.state.packages_open);
    }

    #[test]
    fn empty_and_no_sdk_states_render() {
        for scene in ["empty", "no-sdk"] {
            let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
            rt.update(|s, _| {
                *s = crate::demo_state();
                if scene == "no-sdk" {
                    if let Some(data) = s.data.as_mut() {
                        data.sdk = None;
                        data.avds.clear();
                        data.running.clear();
                    }
                } else if let Some(data) = s.data.as_mut() {
                    data.avds.clear();
                    data.running.clear();
                }
            });
            rt.frame(0.0);
            assert!(rt.find("new-avd").is_some(), "{scene} header still renders");
            assert!(rt.find("refresh").is_some());
        }
    }

    #[test]
    fn preview_pointer_sends_touch_down_move_up_commands() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        rt.update(move |s, _| {
            crate::scene_control(s);
            s.active_control_mut().unwrap().commands = cmd_tx;
        });
        rt.frame(0.0);
        let (x, y) = rt.find("device-screen").unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.0);
        rt.pointer_move(x + 12.0, y + 6.0);
        rt.frame(0.0);
        rt.pointer_up(x + 12.0, y + 6.0);
        rt.frame(0.0);
        let commands: Vec<ControlCmd> = cmd_rx.try_iter().collect();
        assert!(
            matches!(commands.first(), Some(ControlCmd::TouchDown(..))),
            "press starts a touch: {} commands",
            commands.len()
        );
        assert!(
            commands
                .iter()
                .any(|cmd| matches!(cmd, ControlCmd::TouchMove(..))),
            "drag sends a touch move"
        );
        assert!(
            matches!(commands.last(), Some(ControlCmd::TouchUp(..))),
            "release ends the touch"
        );
    }

    #[test]
    fn bezel_press_does_not_start_a_touch() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        rt.update(move |s, _| {
            crate::scene_control(s);
            let control = s.active_control_mut().unwrap();
            control.commands = cmd_tx;
            // A device frame whose screen sits away from the preview centre.
            control.screen_rect = (0.9, 0.9, 0.05, 0.05);
        });
        rt.frame(0.0);
        let (x, y) = rt.find("device-screen").unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.0);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(
            cmd_rx.try_iter().next().is_none(),
            "clicks on the bezel produce no touch commands"
        );
    }

    #[test]
    fn control_page_taps_sends_text_and_returns_to_the_list() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            crate::scene_control(s);
            if let Some(control) = s.active_control_mut() {
                // Point at a serial that does not exist so test clicks never touch a device.
                control.serial = "emulator-9999".to_string();
            }
        });
        rt.frame(0.0);
        assert!(rt.find("device-screen").is_some(), "preview pixels render");
        assert!(rt.find("device-bezel").is_some());
        assert!(rt.find("nav-enter").is_some());
        assert!(rt.find("nav-scroll-down").is_some());
        assert!(rt.find("control-type").is_some());
        assert!(
            rt.find("nav-back").is_none(),
            "toolbar controls are not duplicated in the side panel"
        );
        assert!(rt.find("nav-rotate").is_none());
        assert!(rt.find("nav-screenshot").is_none());
        assert!(rt.find("nav-volume-down").is_none());
        assert!(rt.find("quality-auto").is_some());
        assert!(rt.find("quality-2").is_some());
        assert!(rt.find("tb-power").is_some());
        assert!(rt.find("tb-rotate-left").is_some());
        assert!(
            rt.find("tb-extended-controls").is_some(),
            "emulators offer the native Extended Controls window"
        );

        // Tapping the preview queues a tap command without panicking.
        let (x, y) = rt.find("device-screen").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);

        // Typing clears the field immediately and queues the text command.
        rt.update(|s, _| {
            s.active_control_mut().unwrap().text = TextEdit::new("hello");
        });
        rt.frame(0.0);
        click(&mut rt, "control-type");
        assert_eq!(rt.state.active_control().unwrap().text.text, "");

        // Back returns to the device list.
        click(&mut rt, "control-back");
        rt.frame(0.0);
        assert!(rt.state.active_control().is_none());
        assert!(rt.find("new-avd").is_some());
    }

    #[test]
    fn preview_quality_controls_change_the_compose_height() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.5));
        rt.update(|s, _| crate::scene_control(s));
        rt.frame(0.0);
        let auto = rt
            .state
            .active_control()
            .unwrap()
            .target_height
            .load(Ordering::Relaxed);
        assert!(auto > 508, "Auto follows the 1.5 display scale: {auto}");
        click(&mut rt, "quality-2");
        rt.frame(0.0);
        assert_eq!(rt.state.preview_quality, crate::PreviewQuality::Two);
        let two = rt
            .state
            .active_control()
            .unwrap()
            .target_height
            .load(Ordering::Relaxed);
        assert!(
            two > auto,
            "2× is sharper than Auto at 1.5 scale: {two} vs {auto}"
        );
        click(&mut rt, "quality-1");
        rt.frame(0.0);
        let one = rt
            .state
            .active_control()
            .unwrap()
            .target_height
            .load(Ordering::Relaxed);
        assert!(one < auto, "1× is faster than Auto: {one} vs {auto}");
    }

    #[test]
    fn control_page_shows_placeholder_before_the_first_frame_and_error_when_stopped() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            crate::scene_control(s);
            let control = s.active_control_mut().unwrap();
            control.frame = None;
            control.device_size = (0, 0);
        });
        rt.frame(0.0);
        assert!(rt.find("device-placeholder").is_some());
        assert!(rt.find("device-screen").is_none());

        rt.update(|s, _| {
            let control = s.active_control_mut().unwrap();
            control.error = Some("device offline".to_string());
        });
        rt.frame(0.0);
        assert!(rt.find("control-stop").is_some());
    }

    #[test]
    fn setup_scenes_render_onboarding_and_progress() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| crate::scene_setup(s));
        rt.frame(0.0);
        assert!(rt.find("setup-start").is_some());
        assert!(rt.find("setup-retry").is_some());
        assert!(rt.find("new-avd").is_some(), "header remains visible");

        rt.update(|s, _| crate::scene_setup_progress(s));
        rt.frame(0.0);
        assert!(rt.find("setup-card").is_some());
        assert!(rt.find("setup-cancel").is_some());
        assert!(rt.find("setup-start").is_none());
    }

    #[test]
    fn empty_state_offers_quick_setup() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            *s = crate::demo_state();
            if let Some(data) = s.data.as_mut() {
                data.avds.clear();
                data.running.clear();
            }
        });
        rt.frame(0.0);
        assert!(rt.find("empty-quick-setup").is_some());
        assert!(rt.find("empty-new-avd").is_some());
        assert!(rt.find("empty-packages").is_some());
    }

    #[test]
    fn physical_device_opens_the_control_page_and_back_returns() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| *s = crate::demo_state());
        rt.frame(0.0);
        click(&mut rt, "control-device-38241FDJH01234");
        rt.frame(0.0);
        let control = rt
            .state
            .active_control()
            .expect("control opened for the USB phone");
        assert_eq!(control.serial, "38241FDJH01234");
        assert_eq!(control.display, "Pixel 8 Pro");
        assert!(
            rt.find("device-placeholder").is_some(),
            "no frame yet for a fake serial"
        );
        click(&mut rt, "control-back");
        rt.frame(0.0);
        assert!(rt.state.active_control().is_none());
    }

    #[test]
    fn wear_pair_dialog_lists_devices_and_validates_selection() {
        let mut rt = build_app().headless_runtime((1200.0, 800.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            *s = crate::demo_state();
            if let Some(data) = s.data.as_mut() {
                data.avds.push(Avd {
                    name: "Wear_OS_Small_Round".to_string(),
                    display_name: "Wear OS Small Round".to_string(),
                    dir: std::path::PathBuf::from("/tmp/Wear_OS_Small_Round.avd"),
                    api: "android-37.0".to_string(),
                    tag: "android-wear-signed".to_string(),
                    abi: "x86_64".to_string(),
                    ram_mb: 2048,
                    cores: 4,
                    disk: "4G".to_string(),
                    device: "wearos_small_round".to_string(),
                });
            }
            crate::open_wear_pair(s);
        });
        rt.frame(0.0);
        assert!(rt.find("wear-pair-body").is_some());
        assert!(rt.find("wear-phone-emulator-5554").is_some());
        assert!(rt.find("wear-device-Wear_OS_Small_Round").is_some());
        assert!(rt.find("wear-pair-submit").is_some());

        // Pair without selecting anything reports a validation message.
        rt.update(|s, _| crate::submit_wear_pair(s));
        rt.frame(0.0);
        assert!(
            rt.state
                .wear_pair
                .as_ref()
                .and_then(|form| form.error.as_deref())
                .is_some_and(|error| error.contains("Choose a phone"))
        );

        // Select a phone and a Wear device; cancel closes without starting a worker.
        click(&mut rt, "wear-phone-emulator-5554");
        click(&mut rt, "wear-device-Wear_OS_Small_Round");
        rt.frame(0.0);
        let form = rt.state.wear_pair.as_ref().unwrap();
        assert_eq!(form.phone.as_deref(), Some("emulator-5554"));
        assert_eq!(form.wear.as_deref(), Some("Wear_OS_Small_Round"));
        click(&mut rt, "wear-pair-cancel");
        rt.frame(0.0);
        assert!(rt.state.wear_pair.is_none());
    }

    #[test]
    fn pair_dialog_renders_and_validates_before_calling_adb() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| crate::scene_pair(s));
        rt.frame(0.0);
        assert!(rt.find("pair-pair").is_some());
        assert!(rt.find("pair-connect").is_some());
        assert!(rt.find("pair-cancel").is_some());

        // Empty address is rejected without starting a worker.
        rt.update(|s, _| {
            s.pair.as_mut().unwrap().address = TextEdit::default();
            crate::submit_pair(s, false);
        });
        let form = rt.state.pair.as_ref().unwrap();
        assert!(form.error.as_deref().unwrap_or("").contains("IP address"));
        assert!(!form.busy);

        // Pair mode requires a code.
        rt.update(|s, _| {
            let form = s.pair.as_mut().unwrap();
            form.address = TextEdit::new("192.168.1.42:37000");
            form.code = TextEdit::default();
            crate::submit_pair(s, true);
        });
        let form = rt.state.pair.as_ref().unwrap();
        assert!(form.error.as_deref().unwrap_or("").contains("pairing code"));
        assert!(!form.busy);

        // Cancel closes the dialog.
        click(&mut rt, "pair-cancel");
        rt.frame(0.0);
        assert!(rt.state.pair.is_none());
    }

    #[test]
    fn starting_state_shows_starting_badge_instead_of_start() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            *s = crate::demo_state();
            if let Some(data) = s.data.as_mut() {
                // The emulator is attached but has not finished booting yet.
                data.booted.clear();
            }
        });
        rt.frame(0.0);
        assert!(rt.find("state-Pixel_8_API_36").is_some());
        assert!(
            rt.find("start-Pixel_8_API_36").is_none(),
            "a starting AVD must not offer Start"
        );
        assert!(rt.find("stop-Pixel_8_API_36").is_some());

        // A requested start that is not attached to adb yet is also "Starting".
        rt.update(|s, _| {
            *s = crate::demo_state();
            if let Some(data) = s.data.as_mut() {
                data.running.clear();
            }
            s.starting
                .push(("Pixel_Tablet_API_36".to_string(), std::time::Instant::now()));
        });
        rt.frame(0.0);
        assert!(rt.find("state-Pixel_Tablet_API_36").is_some());
        assert!(rt.find("start-Pixel_Tablet_API_36").is_none());
        assert!(
            rt.find("start-AOSP_API_35").is_some(),
            "other stopped AVDs still offer Start"
        );
    }

    #[test]
    fn multi_view_shows_all_avds_with_live_and_stopped_tiles() {
        let mut rt = build_app().headless_runtime((1500.0, 1000.0), Env::new(true, 1.0));
        rt.update(|s, _| crate::scene_multi(s));
        rt.frame(0.0);
        assert!(rt.find("multi-page").is_some());
        assert!(rt.find("tile-Pixel_8_API_36").is_some());
        assert!(rt.find("tile-controls-Pixel_8_API_36").is_some());
        assert!(rt.find("tile-ext-Pixel_8_API_36").is_some());
        assert!(rt.find("tile-stop-Pixel_8_API_36").is_some());
        assert!(rt.find("tile-start-Pixel_Tablet_API_36").is_some());
        assert!(rt.find("tile-start-AOSP_API_35").is_some());

        // Opening Controls keeps multi-view as the return target.
        click(&mut rt, "tile-controls-Pixel_8_API_36");
        rt.frame(0.0);
        assert!(rt.state.active_control().is_some());
        assert!(rt.state.multi_view);
        click(&mut rt, "control-back");
        rt.frame(0.0);
        assert!(rt.state.active_control().is_none());
        assert!(rt.find("multi-page").is_some());

        click(&mut rt, "multi-back");
        rt.frame(0.0);
        assert!(!rt.state.multi_view);
        assert!(rt.state.controls.is_empty());
        assert!(rt.find("new-avd").is_some());
    }

    #[test]
    fn live_tile_preview_is_interactive() {
        let mut rt = build_app().headless_runtime((1500.0, 1000.0), Env::new(true, 1.0));
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        rt.update(move |s, _| {
            crate::scene_multi(s);
            s.control_mut("Pixel_8_API_36").unwrap().commands = cmd_tx;
        });
        rt.frame(0.0);
        let (x, y) = rt.find("device-screen").unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.0);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let commands: Vec<ControlCmd> = cmd_rx.try_iter().collect();
        assert!(matches!(commands.first(), Some(ControlCmd::TouchDown(..))));
        assert!(matches!(commands.last(), Some(ControlCmd::TouchUp(..))));
    }

    #[test]
    fn all_emulators_button_opens_multi_view_and_sessions_start() {
        let mut rt = build_app().headless_runtime((1500.0, 1000.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            *s = crate::demo_state();
            if let Some(data) = s.data.as_mut() {
                for running in &mut data.running {
                    // Avoid touching a real emulator while the capture worker starts.
                    running.serial = "emulator-9999".to_string();
                }
            }
        });
        rt.frame(0.0);
        click(&mut rt, "multi-view");
        rt.frame(0.0);
        assert!(rt.state.multi_view);
        assert!(rt.find("multi-page").is_some());
        assert!(
            rt.state.control("Pixel_8_API_36").is_some(),
            "running AVD gets a live session in multi-view"
        );
        assert!(rt.find("tile-Pixel_8_API_36").is_some());
        click(&mut rt, "multi-back");
        rt.frame(0.0);
        assert!(!rt.state.multi_view);
        assert!(rt.state.controls.is_empty());
        assert!(rt.find("multi-view").is_some());
    }

    #[test]
    fn physical_device_control_has_no_emulator_extended_controls() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            crate::scene_control(s);
            {
                let control = s.active_control_mut().unwrap();
                control.avd = "RFCW80JVHKP".to_string();
                control.display = "Samsung SM-S911B".to_string();
                control.serial = "RFCW80JVHKP".to_string();
            }
            s.open_control = Some("RFCW80JVHKP".to_string());
        });
        rt.frame(0.0);
        assert!(rt.find("tb-power").is_some());
        assert!(
            rt.find("tb-extended-controls").is_none(),
            "physical phones have no emulator Extended Controls window"
        );
    }
}
