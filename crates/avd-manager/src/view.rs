//! Rune view code for AVD Manager: the window, dialogs, package browser and toasts.

use std::collections::HashMap;

use rune::{Cx, El, ScrollSpec, TextStyle, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Dialog, Field, Kit, Progress, Select,
    SelectAppearance, Spinner, TextInput, Toast, ToastRegion,
};

use avd_core::avd::Avd;
use avd_core::device::RunningEmulator;
use avd_core::packages;

use crate::{
    ActionRequest, Confirm, ConfirmKind, FormMode, InstallJob, State, cancel_install, close_form,
    close_packages, close_selects, open_create, open_edit, open_packages, reload_packages,
    request_action, request_refresh, set_device_choice, set_image_choice, start_install,
    submit_form, toggle_device_open, toggle_image_open,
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
    let mut layer: Vec<El> = Vec::new();
    let body = main_body(s, &k);
    confirm_dialog(s, &k, &mut layer);
    form_dialog(s, &k, &mut layer);
    packages_dialog(s, &k, &mut layer);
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
    match &s.data {
        None => centered(
            k,
            col()
                .items_center()
                .gap(12.0)
                .child(Spinner::new().build(k))
                .child(text("Loading virtual devices…").font(k.ty.ui).color(k.c.text_muted)),
        ),
        Some(data) if data.sdk.is_none() => centered(
            k,
            col()
                .max_w(640.0)
                .gap(12.0)
                .child(Callout::warning().title("No Android SDK found").description(SDK_MISSING).build(k))
                .child(
                    row()
                        .w_full()
                        .justify_end()
                        .child(
                            Button::new("Refresh")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| request_refresh(s))
                                .build(k),
                        ),
                ),
        ),
        Some(data) if data.avds.is_empty() => centered(
            k,
            col()
                .max_w(520.0)
                .items_center()
                .gap(10.0)
                .child(text("No virtual devices yet").font(heading_style()).color(k.c.text_base))
                .child(
                    text("Create an AVD from a system image, or download a system image first under SDK packages.")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(spacer().h(6.0))
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::new("SDK packages")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut State| open_packages(s))
                                .build(k)
                                .key("empty-packages"),
                        )
                        .child(
                            Button::new("New AVD")
                                .variant(ButtonVariant::Contrast)
                                .on_press(|s: &mut State| open_create(s))
                                .build(k)
                                .key("empty-new-avd"),
                        ),
                ),
        ),
        Some(data) => {
            let running: HashMap<&str, &RunningEmulator> =
                data.running.iter().map(|r| (r.avd.as_str(), r)).collect();
            let rows: Vec<El> = data
                .avds
                .iter()
                .map(|a| avd_row(a, running.get(a.name.as_str()).copied(), k))
                .collect();
            col()
                .key("list-viewport")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(col().key("avd-list").w_full().px(28.0).py(18.0).gap(10.0).children(rows))
        }
    }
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

fn avd_row(a: &Avd, running: Option<&RunningEmulator>, k: &Kit) -> El {
    let display = a.display_name.clone();
    let name_edit = a.name.clone();
    let name_wipe = a.name.clone();
    let name_delete = a.name.clone();
    let display_wipe = a.display_name.clone();
    let display_delete = a.display_name.clone();

    let mut actions = row().gap(6.0).center_y();
    match running {
        Some(_) => {
            let name_stop = a.name.clone();
            actions = actions.child(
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
        }
        None => {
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
                    Button::new("Cold")
                        .variant(ButtonVariant::Outline)
                        .help("Cold boot: ignore the saved snapshot")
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
    }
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

    let status = match running {
        Some(r) => row()
            .gap(8.0)
            .center_y()
            .child(
                Badge::new("Running")
                    .variant(BadgeVariant::Success)
                    .build(k),
            )
            .child(
                text(r.serial.clone())
                    .font(k.ty.small)
                    .color(k.c.text_faint),
            ),
        None => row().child(Badge::new("Stopped").variant(BadgeVariant::Subtle).build(k)),
    };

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
    if !a.disk.is_empty() {
        details.push(format!("{} disk", a.disk));
    }
    if !a.device.is_empty() {
        details.push(a.device.clone());
    }

    col()
        .key(format!("avd-{}", a.name))
        .w_full()
        .gap(6.0)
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
        .child(
            text(format!("{} · {}", a.name, a.dir.display()))
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint)
                .truncate(),
        )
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
        body = body.child(text(error.clone()).font(k.ty.small).color(k.c.danger.fg));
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
}
