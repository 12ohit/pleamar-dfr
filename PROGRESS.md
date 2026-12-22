# pleamar-dfr — Session Progress Tracker

> **How to use this file across sessions:**
> At the start of a new session, read `PROGRESS.md` and `PLAN.md` first, pick up the next unchecked item under **Current Focus**, complete it, run verification checks, update this file, and commit.

---

## Current Status

- **Phase:** Milestone M8 complete (`M8.1`–`M8.4`)
- **Next Up:** On-device hardware verification on Apple Silicon M1/M2 (Asahi) and Intel T1 (`sunplex07/appletbdrm`).
- **GitHub Status:** Published publicly at `https://github.com/12ohit/pleamar-dfr` under `GPL-3.0-or-later`.

---

## Milestone Checklist

| Milestone | Description | Status | Notes |
| :--- | :--- | :--- | :--- |
| **M0** | Repo bootstrap & Pleamar upstream audit | `[x]` Done | Consumes `k4ditano/pleamar` via `Platform` + `gpu::Frames` traits |
| **M1** | HAL traits + desktop preview simulator | `[x]` Done | Zero-dep HAL traits, transforms, PNG encoder & `preview_strip` example |
| **M2** | Pleamar offscreen `wgpu` renderer + `.plm` host | `[x]` Done | Live `.plm` + Luau + `wgpu` SDF strip verified in `SimulatorBackend` |
| **M3** | Linux DRM/KMS + `evdev`/`libinput` + `uinput` | `[x]` Done | UAPI backend verified on Intel T2 (`appletbdrm`); T1 & Asahi runs pending |
| **M4** | Privilege split (`pleamar-dfrd` <-> session IPC) | `[x]` Done | IPC, fallback strip (`Esc`+`Fn`), `udev`/`systemd`, OLED pixel shift & idle power |
| **M5** | Desktop integrations + default `.plm` theme | `[x]` Done | `KEY_FN` layer, adaptive brightness, MPRIS/PipeWire/window + `themes/default/` |
| **M6** | Hardware docs (T1/T2/Asahi) & packaging | `[x]` Done | Docs in `docs/`; Arch, Fedora, and Nix manifests added |
| **M7** | Finalize license & publish to GitHub | `[x]` Done | `GPL-3.0-or-later`, `NOTICE`, CI workflow, preview PNG & `12ohit/pleamar-dfr` |
| **M8** | Self-healing boot, suspend/resume & T2 recovery | `[x]` Done | `M8.1`–`M8.4` complete; T2 `PrepareForSleep` suspend/resume verified & helpers retired |

---

## Hardware & Test Matrix

| Target | Display Driver | Touch Input | Backlight | Status |
| :--- | :--- | :--- | :--- | :--- |
| **Desktop Simulator (Dev)** | Window / PNG offscreen | Simulated mouse/CLI | Simulated | `[x]` Working (M1) |
| **Apple Silicon (M1/M2 Asahi)** | `adp` / DRM | `apple_z2` (`evdev`/`libinput`) | sysfs backlight | `[ ]` Untested |
| **Intel T2 (2018–2020)** | `appletbdrm` (`apple_bce`) | `hid_appletb_kbd` / HID | `hid_appletb_bl` | `[x]` Working (M8) |
| **Intel T1 (2016–2017)** | `appletbdrm` (out-of-tree) | `hid-multitouch` (iBridge) | sysfs / HID feature | `[ ]` Untested |

---

## Session Log

### 2026-12-18 — Session 0 (Planning)
- Evaluated Option A (Pleamar `.plm` + Luau + `wgpu` offscreen rendering -> DRM dumb buffer) vs Option B (dedicated Smithay/Wayland micro-compositor). Selected **Option A**.
- Created planning artifacts in `~/workspace/pleamar-dfr`:
  - `PLAN.md`
  - `PROGRESS.md`
  - `ARCHITECTURE.md`
  - `LICENSING.md`
- **Next Session Handoff:** Run `git init` in `~/workspace/pleamar-dfr`, inspect `k4ditano/pleamar` (`Cargo.toml` and module boundaries) to decide how to embed its `.plm`/Luau/`wgpu` engine, and scaffold the Cargo workspace (`M0`).

### 2026-12-18 — Session 1 (M0: Bootstrap & Pleamar Upstream Audit)
- Initialized git repository in `~/workspace/pleamar-dfr` and added `.gitignore`, `README.md`, and 6-crate Rust `edition = "2024"` workspace (`pleamar-dfr-hal`, `pleamar-dfr-render`, `pleamar-dfr-hw`, `pleamar-dfr-ipc`, `pleamar-dfrd`, `pleamar-dfr`).
- Audited `k4ditano/pleamar` (`v0.8.16`, BSD-3-Clause, `wgpu = "30"`): confirmed `pleamar::Platform` (`provide_platform`) and `pleamar::Frames` (`gpu::Target::Frames`) already decouple `.plm` / Luau / spring / `wgpu` rendering from Wayland `layer-shell` (same hooks used by `FilmPlatform` and `pleamar-wm`).
- Locked integration strategy in `ARCHITECTURE.md` (Section 6): consume `k4ditano/pleamar` directly as a Cargo git dependency (`default-features = false, features = ["luau"]`) inside `pleamar-dfr-render` with no fork required.
- Verified `cargo check --workspace`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace` pass with zero warnings.
- **Next Session Handoff:** Begin `M1` in `crates/pleamar-dfr-hal` — define HAL traits (`DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`), implement pixel packing + 0°/90°/180°/270° rotation helpers, and build the desktop preview simulator.

### 2026-12-18 — Session 2 (M1: HAL Traits, Transforms & Preview Simulator)
- Implemented `crates/pleamar-dfr-hal`:
  - `traits.rs`: `DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`, `FrameSlice`, `TouchEvent`, `KeyCode`, `KeyAction`.
  - `geometry.rs`: `Orientation` (0°/90°/180°/270°), `PixelFormat` (`Rgba8888`, `Bgra8888`, `Xrgb8888`, `Argb8888`), `DisplayGeometry` (with `macbook_intel_2170x60` & `apple_silicon_2008x64` presets), `transform_frame`, and inverse touch coordinate mapping (`map_physical_to_logical*`).
  - `png.rs`: Zero-dependency pure-Rust 8-bit RGBA PNG encoder (multi-block stored DEFLATE + CRC32 + Adler32).
  - `simulator.rs` & `examples/preview_strip.rs`: `SimulatorBackend` implementing all 4 HAL traits with PNG snapshot export, physical/logical touch queuing, backlight state history, key logging, and an OLED Touch Bar test strip renderer.
- Verified 7 integration tests in `crates/pleamar-dfr-hal/tests/hal_tests.rs`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo run -p pleamar-dfr-hal --example preview_strip`.
- **Next Session Handoff:** Begin `M2` in `crates/pleamar-dfr-render` — add `pleamar` git dependency (`default-features = false, features = ["luau"]`), implement `pleamar::Platform` + `pleamar::Frames` offscreen `wgpu` host, and render a live `.plm` Touch Bar scene into `SimulatorBackend`.

### 2026-12-18 — Session 3 (M2: Offscreen Pleamar `wgpu` Renderer & `.plm` Host)
- Added `pleamar` (`v0.8.16`, `default-features = false, features = ["luau"]`) to `crates/pleamar-dfr-render` and locked 408 crates in `Cargo.lock`.
- Implemented `crates/pleamar-dfr-render`:
  - `DfrPlatform` (`pleamar::Platform`) & `OffscreenFrames` (`pleamar::Frames`) with double-buffered offscreen `wgpu::Texture`s (`Bgra8Unorm`), cached 256-byte-aligned readback staging buffer, `rotate_dirty_rect`, and single-pass rotation/packing into `DisplayBackend`.
  - `TouchBridge` forwarding primary-slot `TouchEvent`s to `ToRender::Pointer` / `ToRender::Button`, plus `spawn_action_watcher` (`watch 0 dfr_`) forwarding `.plm`/Luau `dfr_action` and `dfr_key_*` updates to `KeyEmitter`.
  - Built-in debounced `.plm` + `.luau` hot-reload via `pleamar::run_with` (`scenes::from_file::watch`).
- Added sample scene (`examples/touchbar_sample.plm` + `examples/touchbar_sample.luau`), `examples/live_render.rs`, and 4 unit/validation tests in `tests/render_tests.rs`.
- Verified live Vulkan offscreen rendering (`2170x60` -> rotated `60x2170 Xrgb8888`) and simulated touch reactions (`Esc` and `PlayPause`) in `SimulatorBackend`, visually inspected output PNG.
- **Next Session Handoff:** Begin `M3` in `crates/pleamar-dfr-hw` — implement Linux DRM/KMS discovery & dumb-buffer scanout (`appletbdrm` / `adp`), `evdev` multitouch input, `/sys/class/backlight`, `/dev/uinput` virtual keyboard, and suspend/resume recovery.

### 2026-12-18 — Session 4 (M3: Linux DRM/KMS, `evdev`, Backlight, `uinput`, and Recovery)
- Implemented `crates/pleamar-dfr-hw` using direct Linux kernel UAPI over `libc` (zero extra C library build headers required):
  - `drm.rs`: `/dev/dri/card*` discovery (`appletbdrm`, `adp`), master acquisition, double-buffered `DRM_FORMAT_XRGB8888` dumb buffers (`CREATE_DUMB`/`ADDFB2`/`MAP_DUMB`), `DIRTYFB` damage clipping, `PAGE_FLIP` with `SETCRTC` fallback, and aspect-ratio orientation inference.
  - `evdev.rs`: `/dev/input/event*` Touch Bar matching (protecting MacBook trackpads/mice), optional `EVIOCGRAB`, and Type-B multitouch `MtStateMachine` (`ABS_MT_SLOT`/`TRACKING_ID`/`POSITION_X`/`POSITION_Y`, `SYN_REPORT`, `SYN_DROPPED` -> `Cancel`) with un-rotation.
  - `backlight.rs`: `/sys/class/backlight/*` discovery, brightness/bl_power control, and `OledPowerManager` smooth idle dimming + burn-in blanking + instant activity wake.
  - `uinput.rs`: `/dev/uinput` persistent virtual keyboard (`Esc`, `F1–F24`, media, brightness, modifiers, `RawEvdev`).
  - `recovery.rs`: `RecoverySupervisor` for `PrepareForSleep` suspend/resume and exponential-backoff hotplug re-acquisition.
- Verified 7 mocked hardware integration tests in `crates/pleamar-dfr-hw/tests/hw_tests.rs` and `cargo clippy --workspace --all-targets --offline -- -D warnings`.
- **Next Session Handoff:** Begin `M4` — design `pleamar-dfr-ipc`, implement `pleamar-dfrd` (with TTY/login fallback strip) and `pleamar-dfr` (user-session agent), and add `udev` + `systemd` unit files.

### 2026-12-18 — Session 4b (Plan Update: OLED Pixel Shift Research)
- Surveyed open-source Touch Bar daemons (`AsahiLinux/tiny-dfr` `EnablePixelShift` / `AdaptiveBrightness`, `dev-muhammad-adel/react-drm-for-touchbar` periodic pixel shifting + idle dim/off).
- Added **M4.4** in `PLAN.md` and updated Section 5.4 of `ARCHITECTURE.md` to implement configurable orbital OLED pixel shifting (`±1..2 px` with OLED-black border fill and inverse touch compensation) at the HAL/daemon scanout layer, and added optional adaptive primary-display brightness tracking to **M5.1**.
- **Next Session Handoff:** Begin `M4` (`M4.1`–`M4.4`) — `pleamar-dfr-ipc`, `pleamar-dfrd` (with fallback strip, `OledPowerManager`, and OLED pixel shift), `pleamar-dfr`, and `udev`/`systemd` units.

### 2026-12-18 — Session 5 (M4: Privilege Split, IPC, Fallback Strip, OLED Pixel Shift & Systemd/Udev)
- Implemented `crates/pleamar-dfr-hal/src/pixel_shift.rs` (`PixelShiftConfig`, `PixelShiftManager` 1px adjacent orbital schedule, `compensate_touch`, `apply_pixel_shift` with OLED-black border fill).
- Implemented `crates/pleamar-dfr-ipc` (`protocol.rs` length-prefixed binary framing + `FrameAccumulator` for non-blocking partial reads of 520 KB frames, `client.rs` `IpcClient` + `IpcDisplay`/`IpcTouch`/`IpcKeys`/`IpcBacklight` HAL adapters).
- Implemented `crates/pleamar-dfrd` (`DaemonEngine`, built-in `FallbackStrip` with `Esc` + `Fn` `F1–F12` toggle + `Br-/Br+/Play/Mute/Vol-/Vol+`, `PixelShiftManager`, `OledPowerManager`, and `--simulator` mode).
- Implemented `crates/pleamar-dfr` (user-session daemon resolving `~/.config/pleamar-dfr/touchbar.plm` and running `pleamar-dfr-render` over IPC) plus `systemd/99-pleamar-dfr.rules`, `systemd/pleamar-dfrd.service`, and `systemd/pleamar-dfr.service`.
- Verified **25** workspace tests (`hal_tests`, `hw_tests`, `ipc_tests`, `render_tests`, `dfrd_tests`), `cargo clippy -- -D warnings`, and a live two-process `pleamar-dfrd` <-> `pleamar-dfr` smoke run over Unix socket.
- **Next Session Handoff:** Begin `M5` — design and implement `themes/default/` (`touchbar.plm` + `touchbar.luau`) wired to Pleamar's desktop services (`audio`, `media`, `battery`, `brightness`, `network`, `bluetooth`, `clock`, `window`, plus `Fn` key state and optional adaptive brightness).

### 2026-12-18 — Session 6 (M5: Desktop Integrations & Default `.plm` Theme)
- Implemented hardware `Fn` (`KEY_FN`) & wake-on-key monitor (`pleamar-dfr-hw/src/keyboard.rs`), primary-display backlight discovery for adaptive brightness (`discover_primary_backlight_dir`), `DaemonMessage::FnState` IPC streaming, and `fn_state_source` -> `ToRender::ExternalFact("fn_held", ...)` + modifier shortcut parsing (`ctrl+t`, `alt+left`, etc.) in `pleamar-dfr-render`.
- Implemented the default Touch Bar theme in `themes/default/touchbar.plm` and `themes/default/touchbar.luau`:
  - Primary layer (`Esc` + `F1–F12`) and `Fn`-held Media layer (`Esc` + 12 equally spaced buttons: brightness, mic mute, search, keyboard backlight, previous/play-pause/next, mute, volume down/up).
- Updated `pleamar-dfr` to fall back cleanly to `/usr/share/pleamar-dfr/themes/default/touchbar.plm` / `./themes/default/touchbar.plm`.
- Verified **27** workspace tests (`cargo test --workspace --offline`), `cargo clippy -- -D warnings`, and rendered `themes/default/touchbar.plm` live into `SimulatorBackend`.
- **Next Session Handoff:** Begin `M6` — write hardware setup docs (`docs/` for Asahi M1/M2, Intel T2, Intel T1), `.plm` Touch Bar widget authoring guide, and packaging manifests (`PKGBUILD`, Nix flake, etc.).

### Session 7 — M6 Complete (Hardware Docs, Authoring Guide & Packaging)
- **What changed:**
  - Added hardware setup and troubleshooting guide (`docs/hardware-setup.md`) covering Asahi M1/M2 (`adp`/`apple_z2`), `t2linux` Intel T2 (`apple_bce`/`appletbdrm`/`hid_appletb_kbd`/`hid_appletb_bl`), Intel T1 (`sunplex07/appletbdrm`/`t1-touchbar`/`ibridge-switcher`), `udev`/`systemd` setup, OLED burn-in mitigation flags, and `--simulator`/`--check` diagnostics (`M6.1`).
  - Added `.plm` Touch Bar authoring guide (`docs/authoring-plm.md`) covering `2170x60` & `2008x64` sizing, OLED palette tokens, `zone box` touch targets & sliders, `fact fn_held`, `dfr_action` key/shortcut emission, and Luau `sys.watch`/`sys.call` providers (`M6.2`).
  - Added packaging files for Arch (`packaging/arch/PKGBUILD`), Fedora RPM (`packaging/fedora/pleamar-dfr.spec`), and Nix (`flake.nix`), plus updated `README.md` with Cargo build/install and service enablement instructions (`M6.3`).
- **Next Session Handoff:** Begin `M7` — confirm license choice from `LICENSING.md`, add `LICENSE` and CI checks, and publish to GitHub via `gh`.

### Session 8 — M7 Complete (GPL-3.0-or-later, CI, Screenshot & GitHub Publication)
- **What changed:**
  - Selected **GPL-3.0-or-later** (`M7.1`), added canonical GNU GPL v3 text in `LICENSE`, added third-party attribution in `NOTICE`, and set `license = "GPL-3.0-or-later"` / `repository = "https://github.com/12ohit/pleamar-dfr"` in `Cargo.toml`, `crates/*/Cargo.toml`, `packaging/arch/PKGBUILD`, `packaging/fedora/pleamar-dfr.spec`, and `flake.nix`.
  - Added GitHub Actions CI workflow (`.github/workflows/ci.yml`) running `cargo fmt --check`, `cargo clippy -- -D warnings`, and `cargo test --workspace` (`M7.2`).
  - Captured live default Touch Bar screenshots (`docs/assets/default-preview.png` and `docs/assets/default-media-preview.png`) and linked them in `README.md`.
  - Scrubbed commit authorship to `12ohit <53574579+12ohit@users.noreply.github.com>`, audited the repository for personal data, and published publicly to `https://github.com/12ohit/pleamar-dfr` (`M7.3`).
- **Next Session Handoff:** Hardware testing on Asahi Linux (M1/M2), `t2linux` (Intel T2), and Intel T1 (`sunplex07/appletbdrm`).

### Session 9 — M8 Complete (Self-Healing Boot, Suspend/Resume & T2 Recovery)
- **What changed:**
  - **`M8.1` (`pleamar-dfr-hal`, `pleamar-dfr-hw`):** Added `HalError::Disconnected(String)` and preserved `HwError::Disconnected` / recoverable disconnect errnos across trait boundaries; added default `is_active`, `release_device`, `reacquire` / `reopen`, and `set_display_geometry` lifecycle hooks to HAL traits.
  - **`M8.2` (`pleamar-dfr-hw`):** Refactored `DrmDisplayBackend`, `EvdevTouchBackend`, and `SysfsBacklightBackend` for dormant initialization (`open_dormant` / `open_or_dormant`), clean release, and re-acquisition; added pure-Rust T2 (`05ac:8302`) sysfs lookup, `bInterfaceClass == "10"` / `appletbdrm/bind` probing, and `bConfigurationValue` `0 -> 2` cycling in `recovery.rs` (`recover_t2_touchbar`) with mock-sysfs unit tests.
  - **`M8.3` (`pleamar-dfrd`):** Added `zbus` system D-Bus `org.freedesktop.login1.Manager.PrepareForSleep` listener (`sleep.rs`, gracefully degrading when D-Bus is absent), replaced fatal startup exits with dormant init + `RecoverySupervisor` backoff retries, wired `PrepareForSleep` teardown/re-acquire, `HalError::Disconnected` recovery, `KeyboardMonitor` rescan, and cached/fallback frame re-presentation in `DaemonEngine`, plus deterministic integration tests in `dfrd_tests.rs`.
  - **`M8.4` (systemd, docs & host verification):** Updated `systemd/pleamar-dfrd.service` `ReadWritePaths=` with `-/sys/bus/usb/devices` and `-/sys/bus/usb/drivers/appletbdrm`, documented self-healing boot/suspend recovery in `docs/hardware-setup.md`, installed updated `pleamar-dfrd` + service unit on T2 hardware, retired `/etc/systemd/system/touchbar-init.service`, `/usr/local/bin/touchbar-fix`, and `/usr/lib/systemd/system-sleep/touchbar-resume.sh`, and verified live `PrepareForSleep(true)` / `PrepareForSleep(false)` suspend/resume recovery via `journalctl`.
- **Next Session Handoff:** Hardware testing on Asahi Linux (M1/M2) and Intel T1 (`sunplex07/appletbdrm`), plus optional commit/push of M8 changes.
