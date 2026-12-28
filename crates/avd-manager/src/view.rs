//! Rune view code for AVD Manager: the window, dialogs, package browser and toasts.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use rune::{
    Cx, El, PointerButton, PointerEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, spacer,
    text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Dialog, Field, Kit, Progress, Select,
    SelectAppearance, Spinner, TextInput, Toast, ToastRegion,
};

use avd_core::avd::{self, Avd};
use avd_core::device::{AdbDeviceInfo, MdnsService, RunningEmulator};
use avd_core::packages;

use crate::{
    ActionRequest, Confirm, ConfirmKind, Control, ControlCmd, ExtControls, ExtTab, FormMode,
    InstallJob, State, cancel_install, cancel_setup, close_control, close_ext, close_form,
    close_packages, close_pair, close_selects, control_command, control_key, control_rotate,
    control_rotate_left, control_screenshot, control_scroll, ext_animations, ext_apply_battery,
    ext_apply_latency, ext_apply_location, ext_battery_charging, ext_bug_report, ext_finger,
    ext_font_scale, ext_network_profile, ext_phone, ext_record, ext_send_sms, ext_snapshot,
    ext_ui_mode, map_composed_pointer, open_control, open_create, open_edit, open_ext,
    open_packages, open_pair, reload_packages, request_action, request_refresh, send_control_text,
    set_device_choice, set_image_choice, start_install, start_setup, submit_form, submit_pair,
    toggle_device_open, toggle_image_open,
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
    let body = if s.control.is_some() {
        control_page(s, &k, window_size)
    } else {
        main_body(s, &k)
    };
    confirm_dialog(s, &k, &mut layer);
    form_dialog(s, &k, &mut layer);
    packages_dialog(s, &k, &mut layer);
    pair_dialog(s, &k, &mut layer);
    form_select_overlays(s, &k, &mut layer);
    ext_dialog(s, &k, &mut layer);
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
            let tools_ok = env.curl && env.unzip;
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
                    if env.kvm {
                        "/dev/kvm is available"
                    } else {
                        "/dev/kvm is missing — emulators will be very slow"
                    },
                ))
                .child(env_line(
                    k,
                    tools_ok,
                    "Download tools",
                    if tools_ok {
                        "curl and unzip are available"
                    } else {
                        "curl and unzip are needed to download the SDK tools"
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

// ---------------------------------------------------------------- live emulator control page

fn control_page(s: &State, k: &Kit, window_size: (f32, f32)) -> El {
    let Some(control) = &s.control else {
        return main_body(s, k);
    };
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
    control
        .target_height
        .store(preview_h as u32, Ordering::Relaxed);
    let header = row()
        .key("control-header")
        .w_full()
        .px(28.0)
        .py(16.0)
        .gap(10.0)
        .center_y()
        .child(
            Button::new("← Devices")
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
                    text("Click the screen to tap · type and press keys from the panel")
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
        .child(control_toolbar(k))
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
                        .child(control_panel(control, k)),
                ),
        )
}

fn control_preview(control: &Control, k: &Kit, preview_h: f32) -> El {
    let aspect = control.frame_aspect.clamp(0.2, 3.0);
    let framed = control.screen_rect.0 > 0.001
        || control.screen_rect.1 > 0.001
        || control.screen_rect.2 < 0.999
        || control.screen_rect.3 < 0.999;
    let screen = match &control.frame {
        Some(pixels) => el()
            .key("device-screen")
            .h(preview_h)
            .pixels(pixels)
            .on_any_press(
                |s: &mut State, button: PointerButton, p: PointerEvent, _tx: &mut Tx| {
                    if button != PointerButton::Primary {
                        return;
                    }
                    let Some(control) = s.control.as_ref() else {
                        return;
                    };
                    if control.frame.is_none() || control.error.is_some() {
                        return;
                    }
                    let (nx, ny) = if p.w > 0.0 && p.h > 0.0 {
                        (p.x / p.w, p.y / p.h)
                    } else {
                        return;
                    };
                    if let Some((x, y)) =
                        map_composed_pointer(nx, ny, control.screen_rect, control.device_size)
                    {
                        control_command(s, ControlCmd::Tap(x, y));
                    }
                },
            ),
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

fn control_action_button(
    label: &str,
    element_key: &'static str,
    k: &Kit,
    action: fn(&mut State),
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .on_press(move |s: &mut State| action(s))
        .build(k)
        .key(element_key)
        .grow(1.0)
}

fn control_panel(control: &Control, k: &Kit) -> El {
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
        "Device",
        row()
            .w_full()
            .gap(8.0)
            .child(control_action_button(
                "Rotate",
                "nav-rotate",
                k,
                control_rotate,
            ))
            .child(control_action_button(
                "Screenshot",
                "nav-screenshot",
                k,
                control_screenshot,
            ))
            .child(control_key_button(
                "Vol −",
                "volume_down",
                "nav-volume-down",
                k,
            ))
            .child(control_key_button("Vol +", "volume_up", "nav-volume-up", k)),
    ));
    panel = panel.child(control_section(
        k,
        "Navigation",
        row()
            .w_full()
            .gap(8.0)
            .child(control_key_button("Back", "back", "nav-back", k))
            .child(control_key_button("Home", "home", "nav-home", k))
            .child(control_key_button(
                "Recents",
                "app_switch",
                "nav-recents",
                k,
            ))
            .child(control_key_button("Power", "power", "nav-power", k)),
    ));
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
                .on_edit(|s: &mut State| &mut s.control.as_mut().expect("control open").text)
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
            .child(text("Screen").font(k.ty.small_medium).color(k.c.text_muted))
            .child(text(status).font(k.ty.small).color(k.c.text_faint))
            .child(spacer())
            .child(
                text("Preview refreshes about once a second")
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

// ---------------------------------------------------------------- toolbar and Extended Controls

fn toolbar_button(label: &str, key: &'static str, k: &Kit, action: fn(&mut State)) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut State| action(s))
        .build(k)
        .key(key)
}

fn control_toolbar(k: &Kit) -> El {
    row()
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
        .child(spacer())
        .child(toolbar_button("More…", "tb-more", k, open_ext))
}

fn ext_title(k: &Kit, title: &str) -> El {
    text(title.to_string())
        .font(TextStyle::new(16.0, 600.0).lh(22.0))
        .color(k.c.text_base)
}

fn ext_text(k: &Kit, body: &str) -> El {
    text(body.to_string())
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap()
}

fn ext_field(
    k: &Kit,
    label: &str,
    edit: &TextEdit,
    key: &'static str,
    pick: fn(&mut ExtControls) -> &mut TextEdit,
) -> El {
    Field::new()
        .label(label)
        .control(
            TextInput::new(edit)
                .width(None)
                .on_edit(move |s: &mut State| pick(s.ext.as_mut().expect("ext open")))
                .build(k),
        )
        .build(k)
        .key(key)
}

fn ext_button(k: &Kit, label: &str, key: &'static str, action: fn(&mut State)) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .on_press(move |s: &mut State| action(s))
        .build(k)
        .key(key)
}

fn ext_panel(s: &State, ext: &ExtControls, control: &Control, k: &Kit) -> El {
    let mut panel = col().key("ext-panel").w_full().gap(12.0);
    match ext.tab {
        ExtTab::Displays => {
            panel = panel
                .child(ext_title(k, "Displays"))
                .child(ext_text(k, "Primary display"))
                .child(
                    text(format!(
                        "{} × {} px · layout profile from the device skin",
                        control.device_size.0, control.device_size.1
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_base),
                )
                .child(ext_text(
                    k,
                    "Rotation is controlled from the toolbar. Secondary displays are not configurable from the emulator console.",
                ));
        }
        ExtTab::Cellular => {
            panel = panel
                .child(ext_title(k, "Cellular"))
                .child(ext_text(
                    k,
                    "Network profile (download/upload speed and latency):",
                ))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            Button::new("Full")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_network_profile(s, "full"))
                                .build(k)
                                .key("ext-net-full"),
                        )
                        .child(
                            Button::new("LTE")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_network_profile(s, "lte"))
                                .build(k)
                                .key("ext-net-lte"),
                        )
                        .child(
                            Button::new("HSDPA")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_network_profile(s, "hsdpa"))
                                .build(k)
                                .key("ext-net-hsdpa"),
                        )
                        .child(
                            Button::new("UMTS")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_network_profile(s, "umts"))
                                .build(k)
                                .key("ext-net-umts"),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            Button::new("Edge")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_network_profile(s, "edge"))
                                .build(k)
                                .key("ext-net-edge"),
                        )
                        .child(
                            Button::new("GPRS")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_network_profile(s, "gprs"))
                                .build(k)
                                .key("ext-net-gprs"),
                        )
                        .child(
                            Button::new("GSM")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_network_profile(s, "gsm"))
                                .build(k)
                                .key("ext-net-gsm"),
                        ),
                )
                .child(ext_field(
                    k,
                    "Latency (ms)",
                    &ext.latency,
                    "ext-latency",
                    |e| &mut e.latency,
                ))
                .child(ext_button(
                    k,
                    "Apply latency",
                    "ext-latency-apply",
                    ext_apply_latency,
                ));
        }
        ExtTab::Battery => {
            panel = panel
                .child(ext_title(k, "Battery"))
                .child(ext_field(
                    k,
                    "Battery level (0-100)",
                    &ext.battery_level,
                    "ext-battery-level",
                    |e| &mut e.battery_level,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(ext_button(
                            k,
                            "Set level",
                            "ext-battery-set",
                            ext_apply_battery,
                        ))
                        .child(
                            Button::new("Charging")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_battery_charging(s, true))
                                .build(k)
                                .key("ext-battery-charging"),
                        )
                        .child(
                            Button::new("Discharging")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_battery_charging(s, false))
                                .build(k)
                                .key("ext-battery-discharging"),
                        ),
                );
        }
        ExtTab::Camera => {
            panel = panel
                .child(ext_title(k, "Camera"))
                .child(ext_text(k, "Camera uses the emulator's configured virtual scene or host webcam. The emulator console does not expose a camera switch, so this panel is informational."));
        }
        ExtTab::Location => {
            panel = panel
                .child(ext_title(k, "Location"))
                .child(ext_field(
                    k,
                    "Latitude",
                    &ext.latitude,
                    "ext-latitude",
                    |e| &mut e.latitude,
                ))
                .child(ext_field(
                    k,
                    "Longitude",
                    &ext.longitude,
                    "ext-longitude",
                    |e| &mut e.longitude,
                ))
                .child(ext_button(
                    k,
                    "Apply location",
                    "ext-location-apply",
                    ext_apply_location,
                ));
        }
        ExtTab::Phone => {
            panel = panel
                .child(ext_title(k, "Phone"))
                .child(ext_field(
                    k,
                    "Phone number",
                    &ext.phone_number,
                    "ext-phone-number",
                    |e| &mut e.phone_number,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            Button::new("Call")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_phone(s, false))
                                .build(k)
                                .key("ext-call"),
                        )
                        .child(
                            Button::new("End call")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_phone(s, true))
                                .build(k)
                                .key("ext-end-call"),
                        ),
                )
                .child(ext_field(
                    k,
                    "SMS text",
                    &ext.sms_text,
                    "ext-sms-text",
                    |e| &mut e.sms_text,
                ))
                .child(ext_button(k, "Send SMS", "ext-sms-send", ext_send_sms));
        }
        ExtTab::DirectionalPad => {
            panel = panel
                .child(ext_title(k, "Directional pad"))
                .child(ext_text(
                    k,
                    "Sends hardware D-pad key events to the device.",
                ))
                .child(
                    col()
                        .w_full()
                        .items_center()
                        .gap(6.0)
                        .child(
                            row().gap(6.0).child(
                                Button::new("Up")
                                    .variant(ButtonVariant::Outline)
                                    .on_press(|s: &mut State| control_key(s, "up"))
                                    .build(k)
                                    .key("dpad-up")
                                    .w(96.0),
                            ),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    Button::new("Left")
                                        .variant(ButtonVariant::Outline)
                                        .on_press(|s: &mut State| control_key(s, "left"))
                                        .build(k)
                                        .key("dpad-left")
                                        .w(96.0),
                                )
                                .child(
                                    Button::new("OK")
                                        .variant(ButtonVariant::Contrast)
                                        .on_press(|s: &mut State| control_key(s, "center"))
                                        .build(k)
                                        .key("dpad-ok")
                                        .w(96.0),
                                )
                                .child(
                                    Button::new("Right")
                                        .variant(ButtonVariant::Outline)
                                        .on_press(|s: &mut State| control_key(s, "right"))
                                        .build(k)
                                        .key("dpad-right")
                                        .w(96.0),
                                ),
                        )
                        .child(
                            row().gap(6.0).child(
                                Button::new("Down")
                                    .variant(ButtonVariant::Outline)
                                    .on_press(|s: &mut State| control_key(s, "down"))
                                    .build(k)
                                    .key("dpad-down")
                                    .w(96.0),
                            ),
                        ),
                );
        }
        ExtTab::Microphone => {
            panel = panel
                .child(ext_title(k, "Microphone"))
                .child(ext_text(k, "Host microphone input follows the emulator audio flags at launch. There is no emulator console toggle."));
        }
        ExtTab::Fingerprint => {
            panel = panel
                .child(ext_title(k, "Fingerprint"))
                .child(ext_text(k, "Touches a fingerprint sensor id. Enroll a fingerprint in Android's security settings first."))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(Button::new("Finger 1").variant(ButtonVariant::Outline).on_press(|s: &mut State| ext_finger(s, 1)).build(k).key("ext-finger-1"))
                        .child(Button::new("Finger 2").variant(ButtonVariant::Outline).on_press(|s: &mut State| ext_finger(s, 2)).build(k).key("ext-finger-2"))
                        .child(Button::new("Finger 3").variant(ButtonVariant::Outline).on_press(|s: &mut State| ext_finger(s, 3)).build(k).key("ext-finger-3")),
                );
        }
        ExtTab::VirtualSensors => {
            panel = panel
                .child(ext_title(k, "Virtual sensors"))
                .child(ext_text(k, "Accelerometer, gyroscope and magnetometer follow the emulator's rotation state. Rotate the device with the buttons below or the toolbar."))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(ext_button(k, "Rotate left", "ext-sensor-rotate-left", control_rotate_left))
                        .child(ext_button(k, "Rotate right", "ext-sensor-rotate-right", control_rotate)),
                );
        }
        ExtTab::BugReport => {
            panel = panel
                .child(ext_title(k, "Bug report"))
                .child(ext_text(k, "Collects a full Android bug report (system info, logs, dumpsys). It runs in the background and can take a minute; the saved zip path appears in a toast."))
                .child(ext_button(k, "Save bug report", "ext-bugreport", ext_bug_report));
        }
        ExtTab::Snapshots => {
            let is_avd = s
                .data
                .as_ref()
                .is_some_and(|d| d.avds.iter().any(|a| a.name == control.avd));
            let names: Vec<String> = if is_avd {
                s.data
                    .as_ref()
                    .and_then(|d| d.sdk.as_ref())
                    .map(|sdk| {
                        avd::avd_snapshots(sdk, &control.avd)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|snap| snap.name)
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            panel = panel
                .child(ext_title(k, "Snapshots"))
                .child(if is_avd {
                    ext_text(
                        k,
                        &format!(
                            "Saved snapshots: {}",
                            if names.is_empty() {
                                "none yet".to_string()
                            } else {
                                names.join(", ")
                            }
                        ),
                    )
                } else {
                    ext_text(
                        k,
                        "Snapshots are only available for emulators, not physical devices.",
                    )
                })
                .child(ext_field(
                    k,
                    "Snapshot name",
                    &ext.snapshot_name,
                    "ext-snapshot-name",
                    |e| &mut e.snapshot_name,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            Button::new("Save snapshot")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_snapshot(s, false))
                                .build(k)
                                .key("ext-snapshot-save"),
                        )
                        .child(
                            Button::new("Load snapshot")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_snapshot(s, true))
                                .build(k)
                                .key("ext-snapshot-load"),
                        ),
                );
        }
        ExtTab::Record => {
            panel = panel
                .child(ext_title(k, "Record and Playback"))
                .child(ext_text(k, "Records the screen with adb screenrecord for the chosen number of seconds and saves an MP4 in the system temp folder."))
                .child(ext_field(k, "Seconds (1-180)", &ext.record_seconds, "ext-record-seconds", |e| &mut e.record_seconds))
                .child(ext_button(k, "Start recording", "ext-record-start", ext_record));
        }
        ExtTab::Settings => {
            panel = panel
                .child(ext_title(k, "Settings"))
                .child(ext_text(k, "Dark mode"))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            Button::new("Dark")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_ui_mode(s, "yes"))
                                .build(k)
                                .key("ext-night-yes"),
                        )
                        .child(
                            Button::new("Light")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_ui_mode(s, "no"))
                                .build(k)
                                .key("ext-night-no"),
                        )
                        .child(
                            Button::new("Auto")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_ui_mode(s, "auto"))
                                .build(k)
                                .key("ext-night-auto"),
                        ),
                )
                .child(ext_field(
                    k,
                    "Font scale (0.5-3.0)",
                    &ext.font_scale,
                    "ext-font-scale",
                    |e| &mut e.font_scale,
                ))
                .child(ext_button(
                    k,
                    "Apply font scale",
                    "ext-font-apply",
                    ext_font_scale,
                ))
                .child(ext_text(k, "Animations"))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            Button::new("On")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_animations(s, true))
                                .build(k)
                                .key("ext-anim-on"),
                        )
                        .child(
                            Button::new("Off")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| ext_animations(s, false))
                                .build(k)
                                .key("ext-anim-off"),
                        ),
                );
        }
        ExtTab::Help => {
            panel = panel
                .child(ext_title(k, "Help"))
                .child(ext_text(k, "The emulator runs without its own window and is drawn inside this app with its device bezel. Click the preview to tap, or use the toolbar for power, volume, rotation, keyboard navigation, screenshots and more. Type text from the Text box on the right, or use keys like Back, Home, Enter, Escape and the directional pad here."));
        }
    }
    panel
}

fn ext_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(ext) = &s.ext else { return };
    let Some(control) = &s.control else { return };
    let mut sidebar = col().key("ext-sidebar").w(176.0).gap(2.0);
    for tab in ExtTab::ALL {
        let tab = *tab;
        sidebar = sidebar.child(
            Button::new(tab.label())
                .variant(if ext.tab == tab {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .on_press(move |s: &mut State| {
                    if let Some(ext) = s.ext.as_mut() {
                        ext.tab = tab;
                    }
                    if let Some(control) = s.control.as_ref() {
                        let _ = control;
                    }
                })
                .build(k)
                .key(format!("ext-tab-{}", tab.key()))
                .w_full(),
        );
    }
    let body = row()
        .key("ext-body")
        .w_full()
        .h(466.0)
        .gap(14.0)
        .child(sidebar)
        .child(el().w(1.0).h_full().fill(k.c.border_base))
        .child(
            col()
                .key("ext-content")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .padding(4.0)
                .child(ext_panel(s, ext, control, k)),
        );
    let footer = row().w_full().justify_end().child(
        Button::new("Close")
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut State| close_ext(s))
            .build(k)
            .key("ext-close"),
    );
    Dialog::new("ext-dialog", "Extended Controls")
        .description(format!("{} · {}", control.display, control.serial))
        .width(880.0)
        .fit()
        .open(true)
        .on_close(|s: &mut State| close_ext(s))
        .child(body)
        .footer(footer)
        .build(k, layer);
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
            rt.find("install-system-images;android-36;google_apis_playstore;x86_64")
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
    fn control_page_taps_sends_text_and_returns_to_the_list() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            crate::scene_control(s);
            if let Some(control) = s.control.as_mut() {
                // Point at a serial that does not exist so test clicks never touch a device.
                control.serial = "emulator-9999".to_string();
            }
        });
        rt.frame(0.0);
        assert!(rt.find("device-screen").is_some(), "preview pixels render");
        assert!(rt.find("device-bezel").is_some());
        assert!(rt.find("nav-back").is_some());
        assert!(rt.find("nav-scroll-down").is_some());
        assert!(rt.find("control-type").is_some());
        assert!(rt.find("nav-rotate").is_some());
        assert!(rt.find("nav-screenshot").is_some());
        assert!(rt.find("nav-volume-down").is_some());
        assert!(rt.find("nav-volume-up").is_some());
        assert!(rt.find("tb-power").is_some());
        assert!(rt.find("tb-rotate-left").is_some());
        assert!(rt.find("tb-more").is_some());

        // "More…" opens the Extended Controls dialog.
        click(&mut rt, "tb-more");
        rt.frame(0.0);
        assert!(rt.state.ext.is_some(), "extended controls dialog opened");
        click(&mut rt, "ext-close");
        rt.frame(0.0);
        assert!(rt.state.ext.is_none(), "dialog closed again");

        // Tapping the preview queues a tap command without panicking.
        let (x, y) = rt.find("device-screen").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);

        // Typing clears the field immediately and queues the text command.
        rt.update(|s, _| {
            s.control.as_mut().unwrap().text = TextEdit::new("hello");
        });
        rt.frame(0.0);
        click(&mut rt, "control-type");
        assert_eq!(rt.state.control.as_ref().unwrap().text.text, "");

        // Back returns to the device list.
        click(&mut rt, "control-back");
        rt.frame(0.0);
        assert!(rt.state.control.is_none());
        assert!(rt.find("new-avd").is_some());
    }

    #[test]
    fn control_page_shows_placeholder_before_the_first_frame_and_error_when_stopped() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            crate::scene_control(s);
            let control = s.control.as_mut().unwrap();
            control.frame = None;
            control.device_size = (0, 0);
        });
        rt.frame(0.0);
        assert!(rt.find("device-placeholder").is_some());
        assert!(rt.find("device-screen").is_none());

        rt.update(|s, _| {
            let control = s.control.as_mut().unwrap();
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
            .control
            .as_ref()
            .expect("control opened for the USB phone");
        assert_eq!(control.serial, "38241FDJH01234");
        assert_eq!(control.display, "Pixel 8 Pro");
        assert!(
            rt.find("device-placeholder").is_some(),
            "no frame yet for a fake serial"
        );
        click(&mut rt, "control-back");
        rt.frame(0.0);
        assert!(rt.state.control.is_none());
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
    fn extended_controls_dialog_switches_tabs_and_validates_input() {
        let mut rt = build_app().headless_runtime((940.0, 680.0), Env::new(true, 1.0));
        rt.update(|s, _| crate::scene_ext(s));
        rt.frame(0.0);
        assert!(rt.find("ext-dialog").is_some() || rt.find("ext-body").is_some());
        assert!(rt.find("ext-tab-battery").is_some());
        assert!(
            rt.find("ext-net-edge").is_some(),
            "Cellular tab is active in the scene"
        );

        // Switch to Battery and check its controls.
        click(&mut rt, "ext-tab-battery");
        rt.frame(0.0);
        assert!(rt.find("ext-battery-level").is_some());
        assert!(rt.find("ext-battery-set").is_some());
        assert!(rt.find("ext-battery-charging").is_some());

        // Switch to Phone and check its controls.
        click(&mut rt, "ext-tab-phone");
        rt.frame(0.0);
        assert!(rt.find("ext-call").is_some());
        assert!(rt.find("ext-sms-send").is_some());

        // Switch to Directional pad.
        click(&mut rt, "ext-tab-dpad");
        rt.frame(0.0);
        assert!(rt.find("dpad-up").is_some());
        assert!(rt.find("dpad-ok").is_some());

        // Invalid location input shows an error toast instead of sending a command.
        click(&mut rt, "ext-tab-location");
        rt.frame(0.0);
        rt.update(|s, _| {
            let ext = s.ext.as_mut().unwrap();
            ext.latitude = TextEdit::new("not-a-number");
            crate::ext_apply_location(s);
        });
        let toast = rt.state.toast.as_ref().expect("validation toast");
        assert!(toast.error);
        assert!(toast.title.contains("Latitude"));

        // Close returns to the control page.
        click(&mut rt, "ext-close");
        rt.frame(0.0);
        assert!(rt.state.ext.is_none());
        assert!(rt.find("device-screen").is_some());
    }
}
