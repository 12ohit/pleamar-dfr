# pleamar-dfr — Master Implementation Plan

A Rust-based, declarative MacBook Touch Bar customizer for Linux (Intel T1, Intel T2, and Apple Silicon M1/M2) powered by [Pleamar](https://github.com/k4ditano/pleamar) (`.plm` scene language, Luau logic, spring animations, and `wgpu` SDF rendering) via direct DRM/KMS scanout (Option A).

This plan is broken into small, self-contained **Milestones (M0–M8)** designed for incremental, multi-session development. Each milestone ends with a concrete verification gate and a `PROGRESS.md` update so work can pause and resume cleanly at any point.

---

## Guiding Principles

1. **Incremental & Resumable:** Complete one milestone (or sub-task) per session, verify it compiles/passes tests, update `PROGRESS.md`, and commit to git.
2. **Hardware-Independent Development First:** Every rendering, layout, rotation, and input pipeline must be testable on a standard Linux machine (via an offscreen PNG/window preview + simulated touch backend) before requiring physical Touch Bar hardware.
3. **Clean Privilege Separation:** Hardware I/O (DRM master, `evdev`/`libinput`, `/dev/uinput`, `/sys/class/backlight`) stays minimal and isolated from user-session `.plm` + Luau scripts, PipeWire, MPRIS, and Wayland/X11 window-focus integrations.
4. **Pure Rust Tooling:** All binaries, daemons, and helper utilities are written in Rust.
5. **Familiar Out-of-the-Box Experience:** The default shipped Touch Bar theme follows a clean, `tiny-dfr`-inspired OLED monochrome aesthetic so users feel at home immediately without configuration.

---

## Milestones

### M0 — Repository Bootstrap & Pleamar Upstream Audit
**Goal:** Initialize the Rust workspace, git repo, and verify how `k4ditano/pleamar` can be embedded or consumed.
- [x] **M0.1:** `git init` in `~/workspace/pleamar-dfr`, create `.gitignore`, `Cargo.toml` workspace skeleton, and baseline README.
- [x] **M0.2:** Inspect `k4ditano/pleamar` source/crates to determine:
  - Whether `.plm` parser, Luau runtime, spring engine, and `wgpu` SDF renderer are decoupled from Wayland `layer-shell`.
  - Whether to consume `pleamar` as a Cargo git/crate dependency, workspace submodule, or thin library extraction/PR.
- [x] **M0.3:** Record the integration decision in `ARCHITECTURE.md` and `PROGRESS.md`.
- **Gate:** `cargo check` passes on the workspace skeleton; Pleamar integration strategy is locked in.

### M1 — Hardware Abstraction & Preview Simulator (`pleamar-dfr-hal`)
**Goal:** Define traits for display scanout, touch input, backlight, and key injection, plus a desktop preview backend.
- [x] **M1.1:** Define HAL traits:
  - `DisplayBackend` (geometry, native orientation, pixel format, `present_frame(rgba/bgra)`).
  - `TouchInputBackend` (normalized/rotated touch down/move/up events with slot IDs).
  - `BacklightBackend` (get/set brightness, blank/unblank).
  - `KeyEmitter` (emit key press/release for `Esc`, `F1–F12`, media, shortcuts).
- [x] **M1.2:** Implement a **Simulator / Preview backend** (renders the Touch Bar strip into a local desktop window or PNG snapshot + mouse-click/drag as touch input + logged key events) so all UI/logic work can be tested without a MacBook.
- [x] **M1.3:** Unit tests for coordinate rotation (0°, 90°, 180°, 270°) and pixel buffer packing.
- **Gate:** `cargo test` passes; simulator opens/renders a test strip and logs simulated touch/key events.

### M2 — Pleamar Offscreen `wgpu` Renderer & `.plm` Scene Host (`pleamar-dfr-render`)
**Goal:** Render real `.plm` scenes (with Luau + springs + SDF) to an offscreen `wgpu::Texture` and convert to Touch Bar dimensions.
- [x] **M2.1:** Initialize headless/offscreen `wgpu` device & surface-less render target matching logical Touch Bar dimensions (e.g., `2170x60` / `2008x64`, configurable per model).
- [x] **M2.2:** Wire Pleamar’s `.plm` loader, spring ticker, and Luau VM to the offscreen `wgpu` renderer.
- [x] **M2.3:** Implement GPU-side (compute/render pass) or fast CPU pixel rotation (90°/270°) + readback buffer into `DisplayBackend` format (`XRGB8888` / `ARGB8888`).
- [x] **M2.4:** Map pointer/touch hit-testing from `TouchInputBackend` into Pleamar’s widget interaction / Luau callbacks.
- [x] **M2.5:** Hot-reload `.plm` / `.luau` config files on filesystem change (debounced).
- **Gate:** A sample `.plm` strip with animated spring buttons renders live in the M1 preview simulator and reacts to clicks.

### M3 — Linux DRM/KMS + `evdev`/`libinput` + `uinput` Hardware Backend (`pleamar-dfr-hw`)
**Goal:** Run on real Touch Bar hardware across Intel T1, Intel T2, and Apple Silicon.
- [x] **M3.1:** **DRM Discovery & Scanout:** Enumerate `/dev/dri/card*`, identify the Touch Bar connector/driver (`appletbdrm`, `adp`, or configured card/connector), allocate DRM dumb buffers (`DRM_IOCTL_MODE_CREATE_DUMB`), and implement double-buffered `page_flip` / `dirtyfb`.
- [x] **M3.2:** **Touch Input Discovery:** Enumerate `evdev`/`libinput` devices via `udev` / device name / product IDs (supporting Apple Silicon `apple_z2`, T2 HID multitouch, T1 `hid-multitouch`), grab/read multitouch slots without interfering with the main trackpad.
- [x] **M3.3:** **Backlight & OLED Power Management:** Discover `/sys/class/backlight/*`, implement smooth idle dimming, blanking (burn-in protection), and instant wake on touch or keyboard activity.
- [x] **M3.4:** **Virtual Keyboard (`uinput`):** Create a persistent virtual keyboard device emitting `Esc`, `F1–F12`, media, brightness, and custom key combinations.
- [x] **M3.5:** **Suspend/Resume & Hotplug Recovery:** Gracefully re-acquire DRM/input/backlight handles after S3/s2idle sleep (critical on Intel T1/T2 USB/BCE links).
- **Gate:** Tested on at least one physical Touch Bar MacBook (or mocked DRM/evdev integration test suite); displays `.plm` scene on the Touch Bar and injects working `Esc`/media keys.

### M4 — Privilege Split & User-Session IPC (`pleamar-dfrd` + `pleamar-dfr-session`)
**Goal:** Separate root/udev hardware access from user-session widgets and configs.
- [x] **M4.1:** Define a lightweight Unix-socket IPC protocol between:
  - **Hardware bridge (`pleamar-dfrd`):** holds DRM master, `evdev`, `backlight`, `uinput`; accepts frames/brightness commands and streams touch/power events.
  - **User-session agent (`pleamar-dfr`):** runs in the user’s desktop session (`systemd --user`), parses `~/.config/pleamar-dfr/*.plm`, runs Luau + `wgpu`, and sends frames.
- [x] **M4.2:** Fallback behavior: when no user session is connected (e.g., TTY or display manager login screen), `pleamar-dfrd` renders a built-in minimal default `.plm` strip (Esc + Fn + brightness/volume).
- [x] **M4.3:** Provide `udev` rules and `systemd` system + user unit files.
- [x] **M4.4:** **OLED Pixel Shift & Burn-In Protection:** Add configurable periodic pixel shifting (`enable_pixel_shift`, orbital `±1..2 px` offset with OLED-black border fill and inverse touch compensation) in `pleamar-dfr-hal` / `pleamar-dfrd`, plus wire `OledPowerManager` (idle dim/blank + wake on activity) into `pleamar-dfrd` so both user `.plm` scenes and the TTY fallback strip are protected.
- **Gate:** User edits `~/.config/pleamar-dfr/` unprivileged and sees live updates on the Touch Bar; login screen/TTY still shows fallback strip; pixel shift & idle dim/blank verified by unit tests.

### M5 — Desktop Integrations & Built-in Default Touch Bar Theme
**Goal:** Make the Touch Bar genuinely dynamic, app-aware, and aesthetically cohesive out of the box.
- [x] **M5.1:** Expose desktop/system data sources to Luau:
  - `Fn` key state / layer switching (Control Strip <-> F1–F12).
  - Audio volume & mute (PipeWire / `wpctl` or native PipeWire bindings).
  - Media playback & scrubbing (MPRIS over D-Bus).
  - Display & keyboard brightness (including optional adaptive primary-display brightness tracking), battery, clock, Wi-Fi/Bluetooth status.
  - Active window / app-ID watcher (Hyprland, Sway, niri, KDE/KWin, GNOME Shell).
- [x] **M5.2:** Design and ship the default **`tiny-dfr`-inspired `.plm` Touch Bar layout** (`Esc` + `F1–F12` primary layer and `Esc` + 12 equally spaced Media icons while `Fn` is held: brightness, mic mute, search, keyboard backlight, media controls, and volume).
- **Gate:** Touch Bar dynamically updates active app strip, media controls, and sliders in real time.

### M6 — Packaging, Hardware Compatibility Guide & Documentation
**Goal:** Make the project easy for Intel T1, Intel T2, and Asahi M1/M2 Linux users to install and configure.
- [x] **M6.1:** Hardware setup & troubleshooting docs covering:
  - Asahi Linux (M1/M2)
  - `t2linux` (Intel T2 2018–2020)
  - Intel T1 (2016–2017, documenting required `sunplex07/appletbdrm` / `t1-touchbar` / `ibridge-switcher` kernel prerequisites)
- [x] **M6.2:** `.plm` authoring guide for Touch Bar widgets (dimensions, touch gestures, OLED tokens, Luau API).
- [x] **M6.3:** Packaging files (Arch `PKGBUILD` / Fedora COPR spec / Nix flake or Cargo install instructions).

### M7 — License Selection & GitHub Publication
**Goal:** Finalize licensing, clean up repository metadata, and publish to GitHub via `gh`.
- [x] **M7.1:** Review `LICENSING.md` and select final license (ensuring compatibility with `k4ditano/pleamar` BSD-3-Clause and any embedded icons/assets).
- [x] **M7.2:** Add `LICENSE` (and `NOTICE` if needed), CI workflow (`.github/workflows/ci.yml` for `cargo fmt`, `clippy`, `test`), and screenshots/demos.
- [x] **M7.3:** Create GitHub repository and push via `gh`.

### M8 — Self-Healing Boot, Suspend/Resume & T2 Recovery
**Goal:** Make `pleamar-dfrd` completely self-healing in pure Rust across cold boot, S3/s2idle suspend/resume, and T2 USB/BCE disconnects, eliminating external `touchbar-fix`, `touchbar-init.service`, and `touchbar-resume.sh` scripts.
- [ ] **M8.1:** **HAL Lifecycle & Disconnect Propagation (`pleamar-dfr-hal`):**
  - Add `HalError::Disconnected(String)` so `HwError::Disconnected` is preserved across trait boundaries instead of flattened to `HalError::Io`.
  - Add default-implemented lifecycle methods on `DisplayBackend` (`release_device`, `reacquire`), `TouchInputBackend` (`release_device`, `reopen`), and `BacklightBackend` (`reopen`).
- [ ] **M8.2:** **Backend Re-acquisition & Pure-Rust T2 Recovery (`pleamar-dfr-hw`):**
  - Implement `release_device` / `reacquire` / `reopen` in `DrmDisplayBackend`, `EvdevTouchBackend`, and `SysfsBacklightBackend`, allowing dormant initialization if hardware is not ready at boot.
  - Add pure-Rust T2 USB/driver recovery in `recovery.rs` (`05ac:8302` lookup in `/sys/bus/usb/devices/*`, `bInterfaceClass == "10"` / `appletbdrm` bind check, and `bConfigurationValue` `0 -> 2` cycling) with mock-sysfs unit tests.
- [ ] **M8.3:** **Wire `RecoverySupervisor` & `PrepareForSleep` into `pleamar-dfrd`:**
  - Subscribe to `org.freedesktop.login1.Manager.PrepareForSleep(bool)` on system D-Bus via `zbus` (already in `Cargo.lock`), gracefully degrading when D-Bus is absent (e.g. `--simulator`).
  - Replace fatal startup exits in `pleamar-dfrd` with `RecoverySupervisor` retries; on `PrepareForSleep(true)` release DRM master/`evdev`, and on `PrepareForSleep(false)` or `HalError::Disconnected` run recovery, reopen backends + `KeyboardMonitor`, and re-present the cached or fallback frame.
  - Add deterministic unit/integration tests in `dfrd_tests.rs` for suspend teardown, disconnect recovery, and frame re-presentation.
- [ ] **M8.4:** **Systemd Hardening, Docs & Helper Removal:**
  - Update `systemd/pleamar-dfrd.service` `ReadWritePaths=` for `/sys/bus/usb/devices` and `/sys/bus/usb/drivers/appletbdrm`, and document the self-healing behavior in `docs/hardware-setup.md`.
  - Verify cold boot + `systemctl suspend` resume on hardware, then retire `touchbar-init.service`, `/usr/local/bin/touchbar-fix`, and `/usr/lib/systemd/system-sleep/touchbar-resume.sh`.
- **Gate:** `cargo test --workspace` passes including mock-sysfs and disconnect/resume tests; cold boot and suspend/resume recover the Touch Bar cleanly without external shell hooks.
