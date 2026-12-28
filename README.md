# AVD Manager

An end-to-end Android emulator manager and setuper for Linux, macOS and Windows, without Android
Studio. It installs the Android SDK tools, emulator, platform-tools and system images, creates and
boots AVDs, and lets you watch and control the running emulator, with a native GUI for humans and
an MCP server for coding agents.

| Binary | What it is |
| --- | --- |
| **`avd-manager`** | A native desktop app (Rust + [Rune](https://github.com/anomalyco/rune)) that sets up the SDK from scratch, manages AVDs (create, clone, edit, start, stop, wipe, delete, snapshots), downloads system images / `emulator` / `platform-tools` with `sdkmanager`, lists physical phones over USB and Wi-Fi (pair/connect dialog), pairs Wear OS devices with phones, and shows live interactive previews (single control page or an all-emulators multi-view grid) with tap, drag, rotate, screenshot, volume, keys, scroll and text controls for emulators and physical devices. |
| **`avd-mcp`** | An MCP server (stdio) plus CLI with 82 tools: full setup (`env_check`, `sdk_bootstrap`, `sdk_licenses`, `quickstart`), AVD and snapshot lifecycle, physical devices and wireless ADB (`devices_list`, `adb_pair`, `adb_connect`, `adb_disconnect`, `adb_restart`), app install/launch/state/logs/crashes, device files, APK inspection, screen snapshots with stable `@eN` refs, tap/type/fill/drag/scroll_to/checks, extended emulator controls (battery, network, calls, SMS), device settings, recording, shell and emulator-console escape hatches. Every device tool accepts a running AVD name **or** any adb serial (USB phone, Wi-Fi `host:port`, `emulator-5554`). |

Both share one UI-free crate (`avd-core`) that talks to the official Android SDK tools
(`avdmanager`, `emulator`, `adb`, `sdkmanager`) and to the plain-text AVD files, so it works
alongside AVDs created by Android Studio.

![AVD Manager](docs/overview.png)

| Live device control | One-call setup |
| --- | --- |
| ![Control page](docs/control.png) | ![Setup](docs/setup.png) |

| New virtual device | SDK packages |
| --- | --- |
| ![Create dialog](docs/create.png) | ![SDK packages](docs/packages.png) |

Pair a phone over Wi-Fi (Wireless debugging) or connect by IP:port. USB phones appear automatically once USB debugging is authorized, and phones advertising Wireless debugging on the network are listed under "Available for Wi-Fi pairing" (from `adb mdns services`):

![Pair or connect](docs/pair.png)

## Features

**GUI (`avd-manager`)**

- Lists every AVD in `~/.android/avd` (or `$ANDROID_AVD_HOME`) with its image, API, ABI, RAM, cores,
  disk and device profile; running state refreshes every 2 seconds via `adb`.
- **Start / Cold boot / Stop**: spawns `emulator -avd <name>` headless inside the app
  (`-no-snapshot-load` for a cold boot), so no separate emulator window opens; stops with
  `adb emu kill`. A booting AVD shows a **Starting** badge (with **Stop**, no duplicate Start);
  when it reports `sys.boot_completed=1` the live device view opens automatically.
- **New AVD**: pick a device profile (from `avdmanager list device`), an installed system image,
  RAM, cores and storage; creates the AVD with `avdmanager` and patches `config.ini`.
- **Edit**: change RAM, CPU cores and internal storage in place.
- **Wipe / Delete**: with a confirmation dialog. Wipe removes userdata, cache and snapshots while
  the AVD is stopped; delete removes the AVD through `avdmanager`.
- **Control**: click **Control** on a running AVD or a connected phone to open a live view of its
  screen. Emulators are drawn inside their Android SDK device bezel (`<sdk>/skins/<device>`:
  Pixel 10, Pixel Tablet, TV, Wear, ...) including the camera cutout and glass overlay; devices
  without a skin (physical phones) use a simple rounded bezel. The preview resizes with the window:
  it is as tall as the window allows and shrinks to fit narrow windows. Clicks on the bezel are
  ignored and clicks on the screen map through the frame geometry to device pixels; dragging on
  the preview sends touch down/move/up events (swipe, scroll, map pan). The top toolbar mirrors
  the Android Studio emulator window: Power, Vol −, Vol +, Rotate L / Rotate R, Back, Home,
  Recents, Screenshot and **Extended Controls**. The side panel adds Enter, Delete, Tab, Esc,
  Scroll up/down, and text or text + Enter. **Stop emulator** (or **Disconnect** for a Wi-Fi
  device) and **← Devices** are in the header.
- **Preview resolution**: the preview composes at the window's height times the display's
  physical pixel scale (`Cx::env().scale`), so it stays crisp on HiDPI screens and recomposes
  whenever the window is resized. The **Preview resolution** buttons on the control page let you
  override it: **Auto** (display scale), **1×** (fastest), **1.5×** or **2×** (sharpest).
- **Native Extended Controls (same as Android Studio)**: GUI-started emulators run with their Qt
  window hidden and a loopback gRPC endpoint (`-qt-hide-window -grpc <port> -grpc-use-token`).
  **Extended Controls** calls `UiController/ShowExtendedControls` over that endpoint, exactly like
  Android Studio's Running Devices window, so the emulator's own dialog opens with every page it
  ships with: Displays, Cellular, Battery, Camera, Location, Phone, Directional pad, Microphone,
  Fingerprint, Virtual sensors, Bug report, Snapshots, Record and Playback, Settings and Help.
- **Live preview and touch (like Android Studio)**: GUI-started emulators expose the emulator's
  built-in gRPC endpoint. The control page polls RGBA frames with `getScreenshot` and sends taps
  and drags with `sendTouch`, so the preview runs at roughly 25 fps when the screen changes and
  reacts to input immediately (the capture loop is woken by every touch); the bezel is cached
  and only the screen pixels are rescaled per frame with a box filter. Frames are composed at
  the window height times the display scale (or the chosen preview quality), capped at 2560 px. Keys, text and scroll
  buttons still go through one persistent `adb shell` per device, with one-shot adb commands as
  fallback. Physical phones and emulators without the gRPC endpoint fall back to
  `adb exec-out screencap` (about once a second) and `input tap` / `input swipe`.
- **All emulators (multi-view)**: the **All emulators** button opens a grid of every AVD.
  Running emulators appear as live, interactive tiles in their SDK bezels: click or drag any
  tile to touch that device, open its own Extended Controls, or jump to its full Controls page
  without leaving the session. Stopped AVDs show Start / Cold boot buttons, and starting one
  keeps you in the grid as its tile goes live. Each live session is independent, so several
  emulators can run and be controlled at the same time.
- **Watch previews**: Wear OS round skins (for example `wearos_small_round` and
  `wearos_large_round`) are drawn as a circular watch. Their opaque dark square plate is trimmed
  away and the display is clipped to the circle, so the watch preview is round instead of a dark
  box. Square/rectangular Wear skins keep their own bezel.
- **Pair Wearable**: **Pair Wearable…** opens an Android Studio-style pairing dialog listing
  phone candidates (physical phones and phone emulators, including stopped AVDs that start
  automatically) and Wear OS candidates (Wear emulators and watches). **Pair** sets up the adb
  bridge (`adb forward tcp:<port> tcp:5601` on the phone plus `adb reverse tcp:5601 tcp:<port>`
  on the watch), refreshes Google Play services on the watch, grants `BLUETOOTH_CONNECT` and
  launches the phone's companion pairing activity (Pixel Watch app's `EmulatorActivity` for a
  Wear emulator, or the companion app launcher for a physical watch), then waits for the
  pairing status. If the companion app is missing it downloads the Google-signed APK (from the
  Aptoide mirror, with size and MD5 checks, cached under `~/.cache/avd-manager/apks`), installs
  it with `adb install -r`, and falls back to the store page only if that fails; set
  `AVD_WEAR_COMPANION_APK` to use a local APK file instead. After silent pairing the companion
  app is closed and the phone returns to its home screen, so its optional Google sign-in screen
  is not left in front of you.
- **Physical devices**: USB phones/tablets appear in a **Physical devices** list (with model,
  serial, USB/Wi-Fi and ready state; unauthorized devices show the state and the USB-debugging
  hint). Network devices have **Disconnect**; all ready devices have **Control**.
  **Connect device…** opens a dialog to *Pair* (`adb pair` with the Wireless debugging pairing
  address + code) or *Connect* (`adb connect` to the IP:port). **Refresh** rescans adb.
- **Available for Wi-Fi pairing**: devices advertising Wireless debugging on the local network
  (`adb mdns services`) are listed below the physical devices; **Connect…** / **Pair…** prefills
  the address in the dialog so one click connects or starts pairing.
- **SDK packages**: a Device-Manager-style downloader: browse system images for this machine's ABI
  and the `emulator` / `platform-tools` runtime tools, install them with `sdkmanager` (licenses are
  accepted automatically), with a progress bar and Cancel. Downloaded images appear in the New AVD
  dialog immediately.
- **Automatic setup**: when no SDK is found, the app checks Java, hardware acceleration (KVM,
  Hypervisor.framework or WHPX/AEHD), `curl` and free disk space, then **Set up automatically**
  downloads the command-line tools for the current OS (zip extraction is built in), installs the
  emulator, platform-tools and a system image, creates a Pixel AVD and boots it, with a progress
  bar and Cancel. When an SDK exists but no AVDs do, **Quick setup** does the same in one click.

**Agents (`avd-mcp`)**

- 82 tools covering environment bootstrap, AVD/snapshot lifecycle, SDK packages, apps, screen
  reading, input, checks, batching, device settings, recording and logs (see below and
  [`skills/avd-emulator/SKILL.md`](skills/avd-emulator/SKILL.md)).
- `snapshot` renders the `uiautomator` hierarchy as one line per element with a stable `@eN` ref,
  role, text, resource-id, states and pixel tap point. Actions (`tap`, `type_text`, `scroll`, …)
  accept `@eN`, `id:…`, visible text or pixel coordinates and answer with the next screen (or only
  its diff).
- MCP **prompts** (`qa_audit`, `crash_triage`, `explore_flow`), **resources** (`avd://devices`,
  `avd://device/{avd}/snapshot`) and an installable **skill** for agent CLIs.
- Same tools from a shell: `avd-mcp call <tool> '<json>'`.

## Requirements

- **Linux** (Wayland or X11, Vulkan GPU or llvmpipe), **macOS** (Metal) or **Windows** (DX12) for
  the GUI. On Debian/Ubuntu the Rune build needs `libxkbcommon-dev libwayland-dev libvulkan-dev`.
- [Rust](https://rustup.rs) 1.99 or newer when building from source (the Rune framework's minimum).
- An Android SDK with `emulator`, `cmdline-tools` (`avdmanager`, `sdkmanager`) and
  `platform-tools` (`adb`), plus a system image per AVD you want to boot, or let the built-in
  setup install all of that for you. Java is needed by the SDK's `sdkmanager`/`avdmanager`
  (OpenJDK 17+); `curl` is needed only for the initial command-line-tools download (zip extraction
  is built in).
- Hardware acceleration for emulators: KVM on Linux (`/dev/kvm`), Hypervisor.framework on macOS,
  or WHPX/AEHD on Windows (recommended; the emulator is very slow without it).

The SDK is found through `ANDROID_HOME`, `ANDROID_SDK_ROOT`, an `emulator` on `PATH`, or the
platform's default folder: `~/Android/Sdk` (plus `/opt/android-sdk`) on Linux,
`~/Library/Android/sdk` on macOS, `%LOCALAPPDATA%\Android\Sdk` on Windows. A folder counts only if
it contains the emulator binary (`emulator/emulator` or `emulator/emulator.exe`).

## Download

Prebuilt archives for Linux x86_64/arm64, macOS Intel/Apple Silicon and Windows x86_64 are attached
to [GitHub Releases](https://github.com/blazebsc/avd-manager/releases). Extract the archive for your
platform and run `avd-manager` (`avd-manager.exe` on Windows); put the folder on `PATH` to use
`avd-mcp` from a shell. The macOS binaries are unsigned, so the first launch may need
right-click -> Open or `xattr -dr com.apple.quarantine avd-manager`.

## Build, run, install

```sh
cargo build --release --workspace     # target/release/avd-manager, target/release/avd-mcp
cargo run -p avd-manager              # launch the GUI
make install                          # Linux/macOS: installs both binaries to ~/.local/bin
make uninstall
```

`make install` respects `PREFIX` (`~/.local` by default) and `DESTDIR`; on Linux it also installs
the `.desktop` entry and icon. On Windows copy `target\release\avd-manager.exe` and
`avd-mcp.exe` wherever you like and add that folder to `PATH` if you want the CLI. After installing,
start **AVD Manager** from your launcher or run `avd-manager`. If your AVDs are not appearing, set
`ANDROID_HOME` (for example in your shell profile) and press **Refresh**.

### From zero to a booted emulator

**In the GUI:** start `avd-manager`. With no SDK installed it shows the setup checklist and a
**Set up automatically** button; with an SDK but no AVDs it offers **Quick setup**; otherwise use
**New AVD** or **SDK packages**.

**From an agent or shell (one call):**

```sh
avd-mcp call quickstart '{"name": "Pixel_8_API_36"}'         # install everything, create + boot
avd-mcp call quickstart '{"name": "Pixel_8_API_36", "headless": true, "start": true}'
```

`quickstart` is idempotent: it bootstraps `cmdline-tools` when missing, installs the `emulator`,
`platform-tools` and a system image for this host's ABI (licenses accepted), creates the AVD with
the `pixel_8` device profile when available and boots it (headless by default). Pieces already
installed are skipped. For a step-by-step path use `env_check` → `sdk_bootstrap` → `sdk_licenses`
→ `sdk_install` → `avd_create` → `avd_start`.

Headless snapshots (useful for docs and CI) are available in debug builds, or enable Rune's
tooling feature in release: `cargo build -p avd-manager --release --features tooling`.

```sh
cargo run -p avd-manager -- --scene create --snap create.png --size 940x680 --scale 1 --theme dark
cargo run -p avd-manager -- --list-scenes
```

## Using it with AI agents

### MCP server

`avd-mcp` speaks MCP over stdio (newline-delimited JSON-RPC 2.0). Point any MCP client at it:

**OpenCode** (`~/.config/opencode/opencode.json`):

```json
{
  "mcp": {
    "avd": { "type": "local", "command": ["avd-mcp"] }
  }
}
```

**Claude Code:**

```sh
claude mcp add avd -- avd-mcp
```

**Any MCP client:**

```json
{ "mcpServers": { "avd": { "command": "/path/to/avd-mcp" } } }
```

### Skill

[`skills/avd-emulator/SKILL.md`](skills/avd-emulator/SKILL.md) teaches an agent the loop: find or
create an AVD, start it headless, snapshot the screen, act by ref/text/id, check results, read
logcat.

```sh
avd-mcp skill                      # print the skill
avd-mcp skill install              # ~/.config/opencode/skills, ~/.claude/skills, ~/.agents/skills
avd-mcp skill install --scope project   # ./.opencode, ./.claude, ./.agents in the current folder
avd-mcp skill install --dir ./my-skills # one folder
```

### Tools

| Group | Tools |
| --- | --- |
| Setup | `env_check`, `sdk_bootstrap`, `sdk_licenses`, `quickstart` |
| AVD lifecycle | `avd_list`, `avd_status`, `avd_create`, `avd_clone`, `avd_edit`, `avd_delete`, `avd_wipe`, `avd_start`, `avd_wait_boot`, `avd_stop`, `avd_snapshots`, `snapshot_save`, `snapshot_load`, `snapshot_delete` |
| Physical devices / ADB | `devices_list`, `adb_pair`, `adb_connect`, `adb_disconnect`, `adb_restart` |
| Wear OS pairing | `wear_pair`, `wear_unpair` |
| SDK / packages | `sdk_status`, `device_profiles`, `system_images`, `sdk_list_packages`, `sdk_install`, `sdk_uninstall` |
| Apps | `app_install`, `app_uninstall`, `app_launch`, `app_terminate`, `app_list`, `app_state`, `app_foreground`, `app_clear_data`, `app_permission`, `open_url`, `logcat`, `crashes`, `apk_info` |
| Device files | `files_list`, `read_file`, `delete_file`, `make_dir`, `push_file`, `pull_file` |
| Screen and input | `snapshot`, `screenshot`, `tap`, `long_press`, `double_tap`, `drag`, `swipe`, `scroll`, `scroll_to`, `type_text`, `fill`, `key` |
| Checks and batching | `wait_for`, `expect`, `wait_idle`, `wait`, `batch` |
| Device settings | `device_info`, `device_rotate`, `device_ui_mode`, `device_font_scale`, `device_animations`, `device_power`, `device_location`, `device_battery`, `device_network`, `device_call`, `device_end_call`, `device_sms`, `emulator_console`, `shell` |
| Media | `screen_record` |

- Device tools take `avd`: a running AVD name **or** any adb serial (`emulator-5554`, a USB phone
  serial from `devices_list`, or a Wi-Fi `host:port` from `adb_connect`). Omit it when exactly one
  device is connected, or set `AVD_MCP_AVD`. `devices_list` also returns `wireless_discovered`
  (mDNS services advertising Wireless debugging on the network).
- Physical phones: enable Developer options → USB debugging (accept the RSA prompt) or Wireless
  debugging; `adb_pair` with the pairing address + code, then `adb_connect` with the IP:port from
  the main Wireless debugging screen. Unauthorized or offline devices are named with their state
  in errors, and `adb_restart` restarts the local adb server.
- Tools that modify state return JSON (`"schema": 1`); screen tools return text. Failures are
  tool results with `isError: true` and a human-readable explanation (for example the labels that
  are visible instead).
- `sdk_install` blocks until `sdkmanager` exits and accepts licenses automatically; system images
  are 1–2 GB and take a few minutes.
- Prompts: `qa_audit` (`avd?`, `app?`), `crash_triage` (`avd?`, `package`), `explore_flow`
  (`avd?`, `goal`), `smoke_test` (`avd?`, `app`, `apk?`), `form_test` (`avd?`, `fields?`).
  Resources: `avd://devices`, `avd://device/{avd}/snapshot`, `avd://device/{avd}/info`,
  `avd://device/{avd}/screenshot` (PNG blob). `screenshot` also accepts `inline: true` to return
  the PNG as MCP image content.

### Shell fallback

```sh
avd-mcp call quickstart '{"name":"Pixel_8_API_36"}'        # set up + create + boot
avd-mcp call avd_list
avd-mcp call snapshot '{"avd":"Pixel_8_API_36"}'
avd-mcp call tap '{"avd":"Pixel_8_API_36","target":"Network & internet"}'
avd-mcp call fill '{"avd":"Pixel_8_API_36","fields":[{"target":"Search Settings","text":"battery"}],"submit_enter":true}'
avd-mcp call scroll_to '{"avd":"Pixel_8_API_36","target":"Battery"}'
avd-mcp call batch '{"steps":[{"tool":"key","args":{"avd":"Pixel_8_API_36","key":"home","after":"none"}},{"tool":"expect","args":{"avd":"Pixel_8_API_36","target":"Search"}}]}'
```

Each `avd-mcp call` is a fresh process, so `@eN` refs from an earlier call do not carry over in the
shell fallback; target by text, `id:` or coordinates there. Within one MCP session refs persist.

## How it works

- **AVDs are files.** `avd_list` reads `<avd_home>/<name>.ini` and `<name>.avd/config.ini`. Creating
  an AVD runs `avdmanager create avd -n NAME -k system-images;… [-d PROFILE]` and patches
  `hw.ramSize`, `hw.cpu.ncore` and `disk.dataPartition.size` into `config.ini`; editing patches the
  same keys and preserves every other line.
- **Wipe** deletes `userdata-qemu.img*`, `cache.img*`, `encryptionkey.img*`, `hardware-qemu.ini`,
  `bootcompleted.ini` and `snapshots/` while the AVD is stopped; the next boot starts fresh.
- **Running state** comes from `adb devices` plus `adb -s emulator-NNNN emu avd name`, so it also
  sees emulators started outside the app (including from Android Studio).
- **Screen snapshots** run `uiautomator dump` and render nodes with text, content descriptions, or
  interactive/resource-id attributes. WebViews, games and custom canvases may show few nodes; take
  a `screenshot` then. Snapshots take about 1–3 seconds on a typical emulator (longer right after a
  screen transition, where an empty dump is retried automatically).
- **Refs**: a `@eN` ref stays with an element while it is on screen with the same text/resource-id;
  editable fields key on their resource-id so typing keeps the ref. Leaving the screen frees the
  ref, and a new screen gets new refs even when resource-ids repeat (e.g. `android:id/title`).
- **Setup** lives in `avd-core/src/setup.rs`: `environment_report` checks the SDK paths, Java,
  hardware acceleration (`emulator -accel-check`, with KVM/HVF/WHPX fallbacks), `curl`, free disk
  space (via `df` on Unix and `GetDiskFreeSpaceExW` on Windows) and the next step;
  `bootstrap_cmdline_tools` reads Google's `repository2-3.xml`, picks the archive of
  `cmdline-tools;latest` for this OS and architecture (Linux, Windows, macOS x64 or macOS arm64),
  verifies its SHA-1 and unpacks it into `<root>/cmdline-tools/latest` with the built-in zip
  extractor; `quick_setup` then installs the emulator, platform-tools and an image, creates the AVD
  and boots it, reporting progress. A partial `Sdk` (`Sdk::partial`) lets `sdkmanager` run before
  the emulator is installed.
- **Platforms**: SDK discovery knows the macOS and Windows SDK folders and executable names
  (`emulator.exe`, `adb.exe`, `avdmanager.bat`, `sdkmanager.bat`); `which` honours `PATHEXT` on
  Windows; emulator processes are detached per platform (process group on Unix, detached process
  flags on Windows) and reaped by a waiter thread so a stopped emulator never stays a zombie. The
  emulator gRPC discovery files are read from each platform's runtime folder
  (`$XDG_RUNTIME_DIR/avd/running`, `~/Library/Caches/TemporaryItems/avd/running`,
  `%LOCALAPPDATA%\Temp\avd\running`).
- **Native Extended Controls**: `avd-core/src/emulator_grpc.rs` finds the running emulator's
  `pid_*.ini` discovery file (matching the adb serial/console port or AVD name), reads
  `grpc.port` and the per-launch `grpc.token`, and calls `UiController/ShowExtendedControls` with
  a bearer token over HTTP/2 (tonic + prost). GUI launches pass `-qt-hide-window -grpc <free port>
  -grpc-use-token`, so the emulator keeps its Qt UI available but invisible until the native
  Extended Controls window is requested. Physical devices and emulators started without that
  endpoint do not show the button.
- **Stale emulator locks**: before starting an AVD, `hardware-qemu.ini.lock` is checked; a lock
  whose pid is alive and not a zombie refuses the start with a clear message, while a lock left by
  a dead process is removed together with `multiinstance.lock`. This also fixes restarts after a
  crash or forced stop.
- **Live control and device bezels**: `avd-core/src/skin.rs` parses the SDK skin `layout` files
  (background/foreground art, display rectangle, offsets, landscape/portrait layouts), decodes the
  WebP/PNG frame art with the `image` crate, draws the raw screen frame through the frame art
  (rotating the frame when the device orientation differs from the layout) and returns the
  normalized screen rectangle. Pointer positions over the preview map through that rectangle to
  device pixels, so bezel clicks do nothing. The capture worker composes at the window-dependent
  `target_height`; the view recomputes it from `Cx::window_size()` on every render, so the framed
  device grows and shrinks with the window. Without a skin (physical phones, unknown devices) it
  falls back to a plain rounded bezel with direct area-downscaled frames.
- **Live preview over gRPC**: `emulator_grpc::EmulatorClient` keeps one tonic channel to the
  emulator (`EmulatorController/getScreenshot` at RGBA8888 native resolution, `sendTouch`, and
  `UiController/ShowExtendedControls`). The capture thread polls `getScreenshot` about every
  35 ms while the frame changes (55 ms when idle), skips composition when the frame and preview
  height are unchanged, and falls back to `adb exec-out screencap` for physical devices or
  emulators started without gRPC. `skin::SkinRenderer` caches the resized bezel background and
  foreground mask per preview height and uses a box-filter downscale for the screen, cutting
  per-frame composition from about 50 ms to about 9 ms.
- **Low-latency input**: the control page keeps a dedicated input thread with an ordered queue
  (`ControlCmd`). Touches are sent as gRPC `sendTouch` down/move/up events (falling back to
  `adb input tap` / `input swipe` for physical devices); key chords and text go through a
  persistent `adb shell` (`device::InputSession`). Every touch or command signals a condvar that
  wakes the capture thread for an immediate fresh frame. If the persistent shell dies it restarts,
  then falls back to one-shot adb commands.
- **Rune** is pinned to an exact `dev` revision in the workspace `Cargo.toml`; all Rune
  dependencies (`rune`, `rune-kit`) must share that same URL and `rev` (see "Bumping Rune" below).

## Repository layout

```
crates/
  avd-core/      SDK discovery, setup + bootstrap, AVD ini model, sdkmanager, adb, uiautomator, skins, emulator gRPC
  avd-manager/   Rune GUI (main.rs: state, workers, poll; view.rs: list, control page, setup, dialogs)
  avd-mcp/       MCP stdio server, CLI (`call`, `skill`), tool schemas/dispatch, protocol tests
skills/avd-emulator/SKILL.md   agent skill installed by `avd-mcp skill install`
data/            .desktop entry and application icon
docs/            README screenshots
```

## Development

```sh
cargo test --workspace          # core parsers, GUI headless Runtime tests, MCP protocol tests
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
make screenshots                # regenerate docs/*.png from the demo scenes
```

The GUI tests drive the real Rune element tree headlessly (`App::headless_runtime`): they click
buttons by key and assert on state, with no display required. The MCP tests spawn the built binary and
speak JSON-RPC over pipes, with no Android SDK required.

### Bumping Rune

Rune is pre-release; this repo pins one `dev` revision. To update, change the `rev` on both lines
under `[workspace.dependencies]` in `Cargo.toml` (same URL and `rev` for `rune` and `rune-kit`),
run `cargo update -p rune -p rune-kit`, then `cargo test --workspace`. Check Rune's
`rust-toolchain.toml` / `rust-version` for the minimum toolchain.

## Android Studio feature coverage

| Android Studio area | Here |
| --- | --- |
| Device Manager (AVD list/create/edit/clone/wipe/delete/cold boot/stop/start, on-disk state, snapshots) | GUI + MCP (`avd_*`, `avd_snapshots`, `snapshot_*`) |
| SDK Manager (platforms/tools/images list, install, uninstall, licenses, details) | GUI **SDK packages** + MCP (`sdk_list_packages`, `sdk_install`, `sdk_uninstall`, `sdk_licenses`, `system_images`) |
| SDK setup / first-run | GUI setup checklist + **Set up automatically** / **Quick setup**; MCP `env_check`, `sdk_bootstrap`, `quickstart` |
| Running Devices (screen mirror, tap/drag, rotate, volume, back/home/recents, keyboard input, screenshots, native Extended Controls, multiple devices at once) | GUI **Control** page and **All emulators** multi-view grid (native emulator Extended Controls window over gRPC); MCP `snapshot`, `screenshot`, `tap`, `drag`, `swipe`, `type_text`, `fill`, `key`, `device_rotate`, `device_power`, `device_battery`, `device_network`, `device_call`, `device_sms`, `device_location`, `emulator_console`, `screen_record` |
| Physical devices / Device Manager wireless pairing | GUI **Physical devices** + **Connect device…**; MCP `devices_list`, `adb_pair`, `adb_connect`, `adb_disconnect`, `adb_restart` |
| Wear OS emulator/device pairing (Pair Wearable) | GUI **Pair Wearable…** dialog; MCP `wear_pair`, `wear_unpair` |
| Logcat | MCP `logcat` (lines, package pid, substring, level, tag, clear) and `crashes` |
| Device Explorer / file transfer | MCP `files_list`, `read_file`, `delete_file`, `make_dir`, `push_file`, `pull_file` |
| APK Analyzer (manifest, versions, SDKs, permissions, size) + install | MCP `apk_info`, `app_install` |
| App management (launch, force stop, clear data, permissions, deep links) | MCP `app_*`, `open_url` |
| Code editor, Gradle builds, debugger, CPU/memory profilers, Layout Inspector, Compose previews, test runner | Out of scope: this is a device/emulator/SDK manager, not an IDE |

## Notes and limitations

- The GUI runs on Linux, macOS and Windows; release archives are built by
  `.github/workflows/release.yml` for all three platforms.
- Emulators started from AVD Manager stream through the emulator's gRPC endpoint at about
  25 to 30 fps while the screen changes, with instant touch input. Physical phones and emulators started
  with `-no-window` fall back to `adb exec-out screencap` (about once a second); use `scrcpy` for
  60 fps mirroring of physical phones. Taps, keys, scrolls and typing are sent immediately
  regardless of the preview frame rate.
- The device profile list comes from `avdmanager list device`, which lags newer Google hardware; the
  newest Pixel profiles bundled inside Android Studio (such as `pixel_10`) may not be offered when
  creating an AVD. Pick the closest profile or edit an existing AVD.
- `type_text` sends ASCII through `adb shell input text` (spaces work, `clear` uses Ctrl+A + Delete
  on API 31+); non-ASCII text is not supported by `input text`.
- One emulator per AVD; `avd_start` refuses an AVD that is already running. The GUI starts
  emulators with the Qt window hidden and gRPC enabled (so the native Extended Controls window
  works); use `avd-mcp` (or `emulator -avd NAME -no-window`) for pure headless ones without the
  Extended Controls window. Emulators started outside the app without `-grpc` cannot open the
  native window until restarted from AVD Manager.
- `sdk_list_packages` and `sdk_install` need network access and use `sdkmanager`.

## License

[MIT](LICENSE) © 2026 BlazeBSC
