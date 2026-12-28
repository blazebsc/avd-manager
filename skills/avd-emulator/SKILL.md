---
name: avd-emulator
description: Drive Android emulators (AVDs) and physical Android phones (USB or Wi-Fi debugging) with the avd-mcp MCP tools or CLI - set up the SDK from scratch, create/start/stop AVDs, download system images with sdkmanager, pair/connect/disconnect devices, install and launch APKs, inspect APKs, read the screen as text with @eN refs, tap/type/fill/scroll/drag, wait for UI, read logcat/crashes, manage device files and take screenshots. Use for Android QA, UI automation, crash triage, reproduction steps, or running Android apps on Linux, macOS or Windows without Android Studio.
---

# Driving Android emulators (avd-mcp)

`avd-mcp` manages Android Virtual Devices (AVDs), physical Android phones (USB or Wi-Fi) and
the Android SDK through the official tools (`emulator`, `avdmanager`, `adb`, `sdkmanager`,
`apkanalyzer`). It is the same tool set over MCP (stdio) and as a plain shell command, so every
tool below can also be run as `avd-mcp call <tool> '<json>'`.

**Always pass `avd`** when more than one device is connected. `avd` accepts either a **running AVD
name** (`Pixel_8_API_36`) or **any adb serial**: `emulator-5554`, a USB phone serial such as
`38241FDJH01234`, or a Wi-Fi `host:port` from `adb_connect`. When omitted, device tools use
`$AVD_MCP_AVD` if set, otherwise the only ready device. Never assume a device is yours when
several are connected.

Every tool's exact arguments are in `tools/list`; this file teaches the loop.

## 0. First-time setup (new machine or missing SDK)

```jsonc
env_check {}                                    // JSON: SDK tools, Java, hardware acceleration, curl, disk, next_step
sdk_bootstrap {"root": "/optional/sdk/root"}    // download Google's cmdline-tools (default $ANDROID_HOME or ~/Android/Sdk)
sdk_licenses {}                                 // accept pending SDK licenses
quickstart {}                                   // ONE CALL: bootstrap + emulator + platform-tools + image + AVD + boot
```

- `env_check {}` is read-only and tells you what is missing (`next_step`: `bootstrap_sdk`,
  `install_runtime`, `install_image`, `create_avd` or `ready`) and whether hardware acceleration
  (KVM on Linux, Hypervisor.framework on macOS, WHPX/AEHD on Windows), Java, `curl` and enough disk
  are available. `accelerator` carries the human-readable acceleration detail.
- `quickstart` is the lazy path and is idempotent: `quickstart {"name": "Pixel_8_API_36",
  "headless": true, "timeout_s": 240}` installs whatever is missing (first run downloads about
  1.5 GB), creates the AVD from the `pixel_8` profile (or an existing AVD with that name) and boots
  it. Optional arguments: `image` (sdkmanager image path), `device`, `ram_mb`, `cores`, `disk_gb`,
  `start: false` (set up without booting), `root` (non-default SDK folder). It blocks for the
  downloads and the boot; the result has `schema`, `avd`, `created`, `started`, `serial`,
  `boot_ms`, `image`, `root` and the `log`/`tail` lines.
- Needs Java 17+ on `PATH`; `sdk_bootstrap` needs `curl` (zip extraction is built in and the
  right Linux/macOS/Windows archive is chosen automatically). Without hardware acceleration the
  emulator still runs but is very slow, say so if `env_check.kvm` is false.
- Already have an SDK? Skip to section 1; use `sdk_install` for extra packages and `sdk_uninstall`
  to remove them.

## 1. Get an emulator

Tools that manage AVDs return JSON (with `"schema": 1`). Typical start:

```jsonc
avd_status {}                                             // what is running, adb devices
avd_list {}                                               // every AVD: image, ram_mb, cores, disk, running
system_images {}                                          // installed system images (package paths)
sdk_list_packages {"query": "android-36", "system_images_only": true}   // downloadable images (network, slow)
sdk_install {"package": "system-images;android-36;google_apis;x86_64"}  // downloads + accepts licenses, blocks
device_profiles {}                                        // device ids for avd_create (pixel_8, ...)
avd_create {"name": "qa", "image": "system-images;android-36;google_apis;x86_64", "device": "pixel_8", "ram_mb": 2048, "cores": 2, "disk_gb": 8}
avd_start {"name": "qa", "headless": true}                // waits for boot by default; returns serial, booted, elapsed_ms
```

- `sdk_install` streams no progress to MCP; large system images (1-2 GB) take minutes and the call
  blocks until `sdkmanager` exits. It accepts licenses automatically. `sdk_list_packages` is also
  network-bound (5-20 s).
- `avd_start` starts a **detached** emulator process and waits for `sys.boot_completed=1` (default
  timeout 180 s; cold boots on a fresh AVD can take 1-3 minutes). Options: `cold: true` (ignore
  snapshot), `headless: true` (no window, use this for agent work), `wipe: true` (wipe data first,
  implies cold). Starting an AVD that is already running is an error. The GUI starts emulators
  headless too (`headless: true`) and opens its control page once boot completes, so no separate
  emulator window appears. Agents can only tell a device is still booting with `avd_status`
  (`booted: false`) or `avd_wait_boot`.
- `avd_wait_boot {"name": "qa", "timeout_s": 180}` when you started with `wait_boot: false`.
- `avd_stop {"name": "qa"}`; `avd_wipe {"name": "qa"}` wipes userdata/cache/snapshots without
  booting (the AVD must be stopped); `avd_delete {"name": "qa"}` (refuses while running unless
  `stop: true`); `avd_edit {"name": "qa", "ram_mb": 4096, "cores": 4, "disk_gb": 16}`.
- `avd_status {"avd": "qa"}` gives running/serial/booted/foreground/screen `[w,h]`. With no
  arguments it lists all running emulators and adb devices.
- `avd_clone {"name": "qa", "new_name": "qa2"}` copies the configuration into a fresh AVD (no user
  data or snapshots); `avd_snapshots {"name": "qa"}` lists saved snapshots; while running,
  `snapshot_save {"snapshot": "clean"}` and `snapshot_load {"snapshot": "clean"}` freeze/restore the
  device state; `snapshot_delete {"name": "qa", "snapshot": "clean"}` removes one (AVD stopped).
- `sdk_uninstall {"package": "system-images;android-34;..."}` removes an SDK package.
- `sdk_status {}` reports SDK root, tool paths, AVD home and host ABI (`x86_64` or `arm64-v8a`).
  Only system images matching the host ABI can boot with hardware acceleration.
- SDK environment: `sdk_*` and `avd_*` management tools work without a running emulator. Device
  tools need one running. If no SDK is found (`sdk_status.found == false`), tell the user to set
  `ANDROID_HOME` to an SDK root that has `emulator/`, `cmdline-tools/latest/bin` and
  `platform-tools`.

## 1b. Physical phones (USB and Wi-Fi debugging)

```jsonc
devices_list {}                                         // adb devices (serial, state, kind, model, avd) + wireless_discovered (mDNS)
adb_pair {"address": "192.168.1.42:37123", "code": "482913"}   // Wireless debugging "Pair device with pairing code"
adb_connect {"address": "192.168.1.42:37000"}          // IP:port on the main Wireless debugging screen
adb_disconnect {"address": "192.168.1.42:37000"}       // omit address to disconnect every network device
adb_restart {}                                          // adb kill-server + start-server (like Studio's Restart ADB)
```

- `devices_list.wireless_discovered` lists devices advertising Wireless debugging on the local
  network (from `adb mdns services`); their address can go straight to `adb_connect` (or `adb_pair`
  when the service is `_adb-tls-pairing._tcp`).
- **Wear OS pairing**: `wear_pair {"phone": "Pixel_10", "wear": "Wear_OS_Small_Round"}` bridges a
  Wear OS emulator/watch to a phone emulator or physical phone the way Android Studio's Pair
  Wearable does (adb forward/reverse on port 5601, GMS refresh, companion app pairing prompt).
  Both arguments can be adb serials or running AVD names. `wear_unpair` removes the bridge. If the
  phone lacks the Wear companion app (for example the Pixel Watch app), `wear_pair` downloads the
  Google-signed APK, verifies its size and MD5, and installs it (`AVD_WEAR_COMPANION_APK` can point
  to a local APK instead). After pairing it closes the companion app so no Google sign-in prompt
  stays open.
- **USB phone**: on the phone enable Developer options -> USB debugging, plug it in and accept
  the "Allow USB debugging" prompt. It then shows in `devices_list` with `kind: "usb"` and
  `state: "device"`. State `unauthorized` means the prompt was not accepted; `offline` means
  reconnect / `adb_restart`. Device tools use the USB serial as `avd`, e.g.
  `snapshot {"avd": "38241FDJH01234"}` or `tap {"avd": "38241FDJH01234", "target": "Allow"}`.
- **Wi-Fi (Android 11+)**: Developer options -> Wireless debugging. Tap "Pair device with pairing
  code" and pass that dialog's IP:port + 6-digit code to `adb_pair`; then pass the IP:port shown on
  the main Wireless debugging screen to `adb_connect` (pairing and connecting ports are
  different). The device appears with `kind: "network"` and its `host:port` is the `avd` value.
- Physical devices run the same screen/input/app/file/log commands as emulators, but emulator-only
  calls (`device_battery` set, `device_network`, `device_call`, `device_sms`, `device_location`,
  `emulator_console`) only work on emulators; on a phone use `device_power`/`key`/`shell` instead.
- `avd_status {"avd": "<serial>"}` reports a physical device's state, booted flag, foreground app,
  screen size and full `device_info`.

## 2. Install and launch apps

```jsonc
app_install {"apk": "/abs/path/app-debug.apk"}             // adb install -r -g (grants runtime permissions)
app_list {}                                                // third-party packages; all=true for system apps
app_launch {"app": "com.example.app"}                     // package name or package/.Activity; returns the next screen
app_launch {"app": "com.example.app/.MainActivity"}
app_terminate {"package": "com.example.app"}               // force-stop; returns the next screen
app_uninstall {"package": "com.example.app"}
```

`app_launch` resolves the launcher activity and waits with `am start -W`, then answers with the
next screen (or the action line only with `after: "none"`).

More app tools:

- `app_state {"package": "com.example.app"}`, JSON: installed `version_name`/`version_code`,
  `running`/`pid`, `foreground`.
- `app_foreground {}`, JSON with the component and package in front.
- `app_clear_data {"package": "..."}`, `pm clear` (fresh install state, stops the app).
- `app_permission {"package": "...", "permission": "android.permission.CAMERA", "action": "grant"|"revoke"}`.
- `open_url {"url": "myapp://settings", "package": "com.example.app"}`, ACTION_VIEW intent
  (optional package), answers with the next screen.
- `apk_info {"path": "/abs/path/app.apk"}`, inspect a local APK like Android Studio's APK
  Analyzer (no device needed): `package`, `version_name`, `version_code`, `min_sdk`,
  `target_sdk`, `debuggable`, `permissions`, `bytes`.

## 3. The loop: snapshot, act, read the answer

**The screen is text.** `snapshot` returns the `uiautomator` hierarchy as one line per element with
a stable reference, role, label, resource-id, states and the tap point in **screen pixels**:

```
device Pixel_10 · 1080x2424 · com.android.settings/.Settings
@e1 text "Settings" id=com.android.settings:id/home (540,120)
@e2 text "Network & internet" id=com.android.settings:id/dashboard_tile [clickable] (540,420)
@e3 textfield desc="Search settings" id=com.android.settings:id/search (540,260) [focused]
@e4 button "Sign in" id=com.example.app:id/sign_in (540,2060)
```

- **Refs are stable within a session**: an element seen on screen keeps its `@eN` across snapshots
  and tool calls while it stays on screen with the same text and resource-id. A text field keeps
  its ref while you type into it (fields key on their resource-id). Moving to another screen gives
  its elements new refs even if they reuse the same resource-id (e.g. `android:id/title`), and an
  element that leaves the screen gets a fresh ref if it comes back. Refs persist across calls in
  one MCP server session; each `avd-mcp call` invocation is a fresh process, so in the shell
  fallback target by text or `id:` (or coordinates) instead of `@eN`.
- **Actions answer with the next screen.** `tap`, `long_press`, `swipe`, `scroll`, `type_text`,
  `key`, `app_launch` and `app_terminate` sleep `settle_ms` (default 450 ms), take a fresh snapshot
  and answer with an action line plus the screen, or `The screen did not change.` when the
  snapshot is identical to the previous one (saves tokens). `after: "diff"` answers only changed
  lines (`+` new, `-` gone); `after: "none"` answers just the action line. Pass `after: "none"` and
  call `snapshot` yourself if you prefer.
- **Targets** work for `tap`, `long_press` and `type_text.target`:
  - `@e3`, ref from the last snapshot
  - `id:sign_in` or `id:com.example.app:id/sign_in`, resource-id exact or suffix after `/`
  - visible text or content description: exact match first, then prefix, then substring
    (case-insensitive), preferring tappable/editable elements.
  - or pass numeric pixel coordinates as `x` and `y` (with no `target`).
  If nothing matches, the error lists visible labels.
- **More gestures**: `double_tap {"target": "item"}`; `drag {"from": "row title", "to": "x,y"}`
  (press, hold 600 ms, move, release; `hold_ms`/`duration_ms`); `scroll_to {"target": "Battery"}`
  scrolls down (or `direction` up/left/right) until the target is visible, it does not tap it, so
  follow with `tap {"target": "Battery"}`. `fill` types a whole form in one call:
  `fill {"fields": [{"target": "Email", "text": "me@example.com"}, {"target": "Password", "text": "secret"}], "submit": "Sign In"}` , 
  each field is tapped, cleared (`clear: false` keeps its text) and typed; `submit` optionally taps
  a final target, `submit_enter: true` presses Enter. It stops at the first failing field and names
  it plus the visible labels.
- **Key chords**: `key {"key": "ctrl+a"}`, `shift+tab`, `alt+back` run `input keycombination`
  (API 31+); single names like `back`/`home`/`enter` work everywhere.
- **Typing**: `type_text {"text": "me@example.com"}` types into the focused field; add
  `"target": "Email"` to tap a field first, `"clear": true` to empty it (select all + delete; needs
  API 31+ for `input keycombination`), `"submit": true` to press Enter (IME action) afterwards.
  `type_text` sends ASCII through `adb shell input text` (spaces are handled); non-ASCII text and
  characters like emoji do not work through `input text`.
- **Keys**: `key {"key": "back"}`, names: `back`, `home`, `enter`, `tab`, `delete`, `escape`,
  `up`, `down`, `left`, `right`, `menu`, `app_switch`, `power`, `volume_up`, `volume_down`,
  `space`, `move_end`, `move_home`, `camera`; also `KEYCODE_*`, numeric keycodes, or one letter/digit.
- **Scrolling**: `scroll {"direction": "down"}` reveals content further down (finger swipes up);
  `up`/`left`/`right` likewise. `amount` is the fraction of the screen (default 0.5); `at: "x,y"`
  picks the start point. `swipe {"x1":..,"y1":..,"x2":..,"y2":..,"duration_ms":300}` for arbitrary
  drags; `long_press {"target": "row"}` holds 700 ms by default (`duration_ms`).
- **Coordinates are device pixels** (the same units as `snapshot` `(x,y)` and the `wm size` in the
  header), not dp. On a 1080x2424 Pixel profile, dp×2.625 = px.
- Setting `after: "diff"` on an action diffs against the last snapshot this session saw on that
  AVD (any `snapshot`, action, `wait_for`, `expect` or `batch` step updates it).

## 4. Checks and batches

```jsonc
wait_for {"target": "Welcome", "timeout_s": 15}    // PASS + screen, or FAIL (isError) + screen
wait_for {"target": "Loading", "gone": true}      // wait until something disappears
expect {"target": "Sign in", "contains": "Sign"}   // immediate check, PASS/FAIL with the screen
expect {"target": "Error", "gone": true}
wait {"seconds": 2}                                // let something load between steps (max 30)
```

- `wait_idle {}` polls snapshots until two in a row are identical, use it after launching an app
  or opening a heavy screen instead of `wait {"seconds": 2}` (default timeout 8 s).
- `wait_for` polls a fresh snapshot every ~350 ms until the target matches (or is absent with
  `gone: true`) and at least `timeout_s` (default 10) elapses, then returns `FAIL (isError)` with
  the screen as it was. `expect` is the same check with timeout 0 unless `timeout_s` is given.
  `contains` additionally requires the matched element's text/description to contain a substring.
  A missing target's error lists visible labels, read it before guessing another selector.
- `batch` runs several tools in one call:
  `batch {"steps": [{"tool": "tap", "args": {"target": "Sign in"}}, {"tool": "type_text", "args": {"text": "hi"}}, {"tool": "expect", "args": {"target": "Home", "timeout_s": 10}}]}`
  Every step is validated (known tool, required arguments) before the first one runs; the batch
  stops at the first failing step unless `stop_on_error: false`; `batch` cannot be nested; max 50
  steps. Each step's result is printed in order.

## 5. Screenshots (only when pixels matter)

`snapshot` reads accessibility nodes. WebViews, games, video surfaces, custom canvases and some
Flutter/Compose elements may show few or no nodes, if a snapshot is empty or thin, take
`screenshot {"path": "/tmp/screen.png"}` (default path: system temp dir `avd-<name>-screen.png`).
It returns the saved path. Add `"inline": true` to also get the PNG as image content in the MCP
result (for vision-capable clients). Look at layout, colours, images or rendering there; use
snapshot for everything else. `screen_record {"seconds": 5}` records an MP4 with `screenrecord`
(blocking) and returns its local path. Use `files_list`, `read_file`, `delete_file`, `make_dir`,
`push_file` and `pull_file` for device storage (e.g. `/sdcard/Download`); `read_file` is capped at
`max_bytes` (default 64 KB) and refuses binary files, use `pull_file` for those.

## 6. Logs

```jsonc
logcat {}                                          // last 100 lines of the ring buffer
logcat {"package": "com.example.app", "lines": 300, "filter": "FATAL EXCEPTION"}
logcat {"package": "com.example.app", "clear": true}   // clear buffer before reproducing
```

`crashes {"lines": 400}` scans logcat and returns the crash/ANR blocks (FATAL EXCEPTION, ANR in,
Fatal signal, process died) with their stack traces, or says none were found. `logcat` also takes
`level` (minimum V/D/I/W/E/F) and `tag` (substring) to narrow noise, e.g.
`logcat {"package": "com.example.app", "level": "W", "tag": "OkHttp"}`.

When `package` is given, logcat is restricted to the app's current pid (`pidof`). `filter` keeps
only lines containing the text (case-insensitive). Crash traces look like:
`FATAL EXCEPTION: main`, `Process: com.example.app, PID: 1234`, `java.lang.NullPointerException: ...`
followed by `at com.example.app...` frames. `ANR in com.example.app` marks a hang.

## 7. Files between computer and device

```jsonc
files_list {"path": "/sdcard/Download"}                 // JSON entries: name, kind (dir/file/link), size, mode
read_file {"path": "/sdcard/Download/log.txt"}          // text file (max_bytes default 64 KB; binary refused)
make_dir {"path": "/sdcard/Download/seed"}              // mkdir -p
push_file {"local": "/tmp/seed.db", "remote": "/sdcard/Download/seed.db"}
pull_file {"remote": "/sdcard/Download/report.txt", "local": "/tmp/report.txt"}
delete_file {"path": "/sdcard/Download/seed", "recursive": true}   // refuses / and /sdcard roots
```

## 7b. Device info, settings and escape hatches

```jsonc
device_info {}                                             // JSON: model, Android/SDK, ABI, screen, density, rotation, battery
device_rotate {"rotation": "landscape"}                    // 0-3, portrait, landscape
device_ui_mode {"night": "yes"}                            // yes (dark) / no (light) / auto
device_font_scale {"scale": 1.3}                           // 0.5-3.0
device_animations {"enabled": false}                       // off = faster, steadier UI automation
device_power {"action": "unlock"}                          // wake / sleep / unlock (no PIN/pattern)
device_location {"lat": -16.92, "lon": 145.77}             // emulator GPS fix
device_battery {}                                          // read virtual battery; {"level": 25, "charging": false} sets it
device_network {}                                          // read network speed/latency; {"profile": "edge"} or {"latency_ms": 800}
device_call {"number": "5551234"}                          // incoming call; device_end_call {"number": "5551234"}
device_sms {"number": "5551234", "text": "hello"}          // deliver an SMS
emulator_console {"command": "power capacity 50"}          // any `adb emu` console command
shell {"command": "dumpsys meminfo com.example.app"}       // raw `adb shell` escape hatch
```

`emulator_console` examples: `power capacity 30`, `power status charging`, `network delay gprs`,
`network speed edge`, `network status`, `avd snapshot list`, `geo fix <lon> <lat>`,
`sms send 5551234 "hello"`, `gsm call 5551234`. Both `emulator_console` and `shell` return text;
prefer the dedicated tools when one exists.

## 8. MCP setup

- **OpenCode** (`~/.config/opencode/opencode.json`):
  `"mcp": { "avd": { "type": "local", "command": ["avd-mcp"] } }`
- **Claude Code**: `claude mcp add avd -- avd-mcp`
- Any MCP client: `{ "mcpServers": { "avd": { "command": "/path/to/avd-mcp" } } }`
- Install this skill for agents: `avd-mcp skill install` (writes to `~/.config/opencode/skills`,
  `~/.claude/skills` and `~/.agents/skills`; `--scope project` for `./.opencode`, `./.claude`,
  `./.agents`; `--dir DIR` for one folder). `avd-mcp skill` prints it.
- Setup tools: `env_check`, `sdk_bootstrap`, `sdk_licenses`, `quickstart` (see section 0).
- Ready-made prompts (`prompts/list`): `qa_audit`, `crash_triage`, `explore_flow`, `smoke_test`
  (`app`, optional `apk`), `form_test` (optional `fields`).
- Resources: `avd://devices` (JSON list), `avd://device/{avd}/snapshot` (text screen),
  `avd://device/{avd}/info` (JSON device info), `avd://device/{avd}/screenshot` (PNG blob).
- Shell fallback: `avd-mcp call avd_list '{}'`, `avd-mcp call snapshot '{"avd":"qa"}'`.

## Gotchas

- **Boot is slow**: a cold boot or first boot of a new image can take 1-3 minutes; warm boots
  15-45 s. `avd_start` blocks until booted by default. If boot times out, check
  `avd_status`/`logcat`, the process may have exited (KVM missing, no disk space, wrong ABI).
- **The lock screen can block snapshots**: if `snapshot` shows a PIN/pattern/lock screen, swipe up
  and use `key {"key": "enter"}` or the lock-screen elements; headless launches usually boot
  already unlocked when no lock is set.
- **`uiautomator` dumps what is on screen**: offscreen list items are absent; scroll, then
  snapshot. Animations mid-flight change bounds, wait and snapshot again.
- **Destructive tools**: `avd_delete`, `avd_wipe` and `avd_edit` change the user's AVDs. Never
  delete or wipe an AVD you did not create unless the user asked. `avd_wipe` refuses while running.
- **One emulator per AVD**: `avd_start` fails for an already-running AVD; use `avd_status` first.
- **Multiple emulators**: pass `avd` every time. `adb` serials look like `emulator-5554`.
- **Text entry is ASCII** via `input text`; for unicode use the on-screen keyboard/clipboard via
  the app, or a custom IME installed by the user.
- **`sdk_install` and `sdk_list_packages` need network** and can be slow; `sdk_install` accepts
  SDK licenses automatically. Do not run two `sdk_install` calls at once.
- **Headless emulators still run a full Android system**: stop the ones you started (`avd_stop`)
  when you are done so they do not keep CPU and RAM busy.
