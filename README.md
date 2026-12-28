# AVD Manager

An end-to-end Android emulator manager and setuper for Linux — without Android Studio. It installs
the Android SDK tools, emulator, platform-tools and system images, creates and boots AVDs, and lets
you watch and control the running emulator — with a native GUI for humans and an MCP server for
coding agents.

| Binary | What it is |
| --- | --- |
| **`avd-manager`** | A native desktop app (Rust + [Rune](https://github.com/anomalyco/rune)) that sets up the SDK from scratch, manages AVDs (create, clone, edit, start, stop, wipe, delete, snapshots), downloads system images / `emulator` / `platform-tools` with `sdkmanager`, and shows a live screen preview of a running emulator with tap, keys, scroll and text controls. |
| **`avd-mcp`** | An MCP server (stdio) plus CLI with 65 tools: full setup (`env_check`, `sdk_bootstrap`, `sdk_licenses`, `quickstart`), AVD and snapshot lifecycle, app install/launch/state/logs/crashes, screen snapshots with stable `@eN` refs, tap/type/fill/drag/scroll_to/checks, device settings, recording, shell and emulator-console escape hatches. |

Both share one UI-free crate (`avd-core`) that talks to the official Android SDK tools
(`avdmanager`, `emulator`, `adb`, `sdkmanager`) and to the plain-text AVD files, so it works
alongside AVDs created by Android Studio.

![AVD Manager](docs/overview.png)

| Live emulator control | One-call setup |
| --- | --- |
| ![Control page](docs/control.png) | ![Setup](docs/setup.png) |

| New virtual device | SDK packages |
| --- | --- |
| ![Create dialog](docs/create.png) | ![SDK packages](docs/packages.png) |

## Features

**GUI (`avd-manager`)**

- Lists every AVD in `~/.android/avd` (or `$ANDROID_AVD_HOME`) with its image, API, ABI, RAM, cores,
  disk and device profile; running state refreshes every 2 seconds via `adb`.
- **Start / Cold boot / Stop** — spawns `emulator -avd <name>` detached (`-no-snapshot-load` for a
  cold boot); stops with `adb emu kill`.
- **New AVD** — pick a device profile (from `avdmanager list device`), an installed system image,
  RAM, cores and storage; creates the AVD with `avdmanager` and patches `config.ini`.
- **Edit** — change RAM, CPU cores and internal storage in place.
- **Wipe / Delete** — with a confirmation dialog. Wipe removes userdata, cache and snapshots while
  the AVD is stopped; delete removes the AVD through `avdmanager`.
- **Control** — click **Control** on a running AVD to open a live view of the emulator screen
  (refreshed about once a second): click the preview to tap the device, use Back / Home / Recents /
  Power / Enter / Delete / Tab / Esc, scroll up/down, and type text or text + Enter into the focused
  field. **Stop emulator** and **← Devices** are in the header.
- **SDK packages** — a Device-Manager-style downloader: browse system images for this machine's ABI
  and the `emulator` / `platform-tools` runtime tools, install them with `sdkmanager` (licenses are
  accepted automatically), with a progress bar and Cancel. Downloaded images appear in the New AVD
  dialog immediately.
- **Automatic setup** — when no SDK is found, the app checks Java, `/dev/kvm`, `curl`, `unzip` and
  free disk space, then **Set up automatically** downloads Google's command-line tools, installs the
  emulator, platform-tools and a system image, creates a Pixel AVD and boots it, with a progress
  bar and Cancel. When an SDK exists but no AVDs do, **Quick setup** does the same in one click.

**Agents (`avd-mcp`)**

- 65 tools covering environment bootstrap, AVD/snapshot lifecycle, SDK packages, apps, screen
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

- Linux with Wayland or X11 (Wayland recommended) and a Vulkan-capable GPU or software Vulkan
  (llvmpipe) for the GUI.
- [Rust](https://rustup.rs) 1.99 or newer (the Rune framework's minimum).
- An Android SDK with `emulator`, `cmdline-tools` (`avdmanager`, `sdkmanager`) and
  `platform-tools` (`adb`), plus a system image per AVD you want to boot — or let the built-in
  setup install all of that for you. Java is needed by the SDK's `sdkmanager`/`avdmanager`
  (OpenJDK 17+); `curl` and `unzip` are needed only for the initial command-line-tools download.
- `/dev/kvm` for hardware-accelerated emulators (recommended; the emulator is very slow without it).

The SDK is found through `ANDROID_HOME`, `ANDROID_SDK_ROOT`, an `emulator` on `PATH`, or
`~/Android/Sdk` (plus `/opt/android-sdk`). A folder counts only if it contains `emulator/emulator`.

## Build, run, install

```sh
cargo build --release --workspace     # target/release/avd-manager, target/release/avd-mcp
cargo run -p avd-manager              # launch the GUI
make install                          # installs both binaries, .desktop entry and icon to ~/.local
make uninstall
```

`make install` respects `PREFIX` (`~/.local` by default) and `DESTDIR`. After installing, start
**AVD Manager** from your launcher or run `avd-manager`. If your AVDs are not appearing, set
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
| SDK / packages | `sdk_status`, `device_profiles`, `system_images`, `sdk_list_packages`, `sdk_install`, `sdk_uninstall` |
| Apps and files | `app_install`, `app_uninstall`, `app_launch`, `app_terminate`, `app_list`, `app_state`, `app_foreground`, `app_clear_data`, `app_permission`, `open_url`, `logcat`, `crashes`, `push_file`, `pull_file` |
| Screen and input | `snapshot`, `screenshot`, `tap`, `long_press`, `double_tap`, `drag`, `swipe`, `scroll`, `scroll_to`, `type_text`, `fill`, `key` |
| Checks and batching | `wait_for`, `expect`, `wait_idle`, `wait`, `batch` |
| Device settings | `device_info`, `device_rotate`, `device_ui_mode`, `device_font_scale`, `device_animations`, `device_power`, `device_location`, `emulator_console`, `shell` |
| Media | `screen_record` |

- Device tools take `avd` (AVD name). Omit it when exactly one emulator is running, or set
  `AVD_MCP_AVD`.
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
  interactive/resource-id attributes. WebViews, games and custom canvases may show few nodes — take
  a `screenshot` then. Snapshots take about 1–3 seconds on a typical emulator (longer right after a
  screen transition, where an empty dump is retried automatically).
- **Refs**: a `@eN` ref stays with an element while it is on screen with the same text/resource-id;
  editable fields key on their resource-id so typing keeps the ref. Leaving the screen frees the
  ref, and a new screen gets new refs even when resource-ids repeat (e.g. `android:id/title`).
- **Setup** lives in `avd-core/src/setup.rs`: `environment_report` checks the SDK paths, Java,
  `/dev/kvm`, `curl`, `unzip`, free disk space and the next step; `bootstrap_cmdline_tools` reads
  Google's `repository2-3.xml`, picks the Linux archive of `cmdline-tools;latest`, verifies its
  SHA-1 and unpacks it into `<root>/cmdline-tools/latest`; `quick_setup` then installs the
  emulator, platform-tools and an image, creates the AVD and boots it, reporting progress. A
  partial `Sdk` (`Sdk::partial`) lets `sdkmanager` run before `emulator/` exists.
- **Live control** uses `adb exec-out screencap` raw frames (parsed and area-downscaled to 270 px
  wide in `avd-core`), refreshed about once a second while the control page is open. Pointer
  positions on the preview map proportionally to device pixels for `input tap`; keys, scroll and
  text go through the same `avd-core` input functions as the MCP tools.
- **Rune** is pinned to an exact `dev` revision in the workspace `Cargo.toml`; all Rune
  dependencies (`rune`, `rune-kit`) must share that same URL and `rev` (see "Bumping Rune" below).

## Repository layout

```
crates/
  avd-core/      SDK discovery, setup + bootstrap, AVD ini model, sdkmanager, adb, uiautomator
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
buttons by key and assert on state — no display required. The MCP tests spawn the built binary and
speak JSON-RPC over pipes — no Android SDK required.

### Bumping Rune

Rune is pre-release; this repo pins one `dev` revision. To update, change the `rev` on both lines
under `[workspace.dependencies]` in `Cargo.toml` (same URL and `rev` for `rune` and `rune-kit`),
run `cargo update -p rune -p rune-kit`, then `cargo test --workspace`. Check Rune's
`rust-toolchain.toml` / `rust-version` for the minimum toolchain.

## Notes and limitations

- Linux only (Wayland/X11) for the GUI; it is not tested on macOS or Windows.
- The live preview refreshes about once a second (`adb exec-out screencap` takes ~1 s on a typical
  emulator); it is for watching and simple interaction, not for 60 fps mirroring (use `scrcpy` for
  that). Taps, keys, scrolls and typing are sent immediately regardless of the preview frame rate.
- The device profile list comes from `avdmanager list device`, which lags newer Google hardware; the
  newest Pixel profiles bundled inside Android Studio (such as `pixel_10`) may not be offered when
  creating an AVD. Pick the closest profile or edit an existing AVD.
- `type_text` sends ASCII through `adb shell input text` (spaces work, `clear` uses Ctrl+A + Delete
  on API 31+); non-ASCII text is not supported by `input text`.
- One emulator per AVD; `avd_start` refuses an AVD that is already running. The GUI starts windowed
  emulators; use `avd-mcp` (or `emulator -avd NAME -no-window`) for headless ones.
- `sdk_list_packages` and `sdk_install` need network access and use `sdkmanager`.

## License

[MIT](LICENSE) © 2026 BlazeBSC
