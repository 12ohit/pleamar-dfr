# pleamar-dfr — Technical Architecture (Option A)

## 1. Why Option A (Direct DRM/KMS + Offscreen `wgpu`)

The MacBook Touch Bar is an OLED strip exposed on Linux as a secondary DRM display (`/dev/dri/card*`) alongside a dedicated multitouch `evdev` node and a sysfs backlight node. Running it through a user’s primary Wayland compositor or X11 server has major drawbacks:
- Window managers may try to place windows or workspaces on the 60px-tall strip.
- It stops working in TTYs, display managers (GDM/SDDM/greetd), or lock screens.

Option A keeps Pleamar’s strengths—declarative `.plm` syntax, spring physics animations, Luau scripting, and `wgpu` SDF rendering—while decoupling output from Wayland `layer-shell` so it renders directly to the Touch Bar hardware via DRM.

---

## 2. Proposed Workspace Layout

```text
pleamar-dfr/
├── Cargo.toml                  # Rust workspace
├── crates/
│   ├── pleamar-dfr-hal/        # Display, touch, backlight, and uinput traits + preview simulator
│   ├── pleamar-dfr-render/     # Offscreen wgpu SDF + Pleamar (.plm / Luau / springs) host + rotation
│   ├── pleamar-dfr-hw/         # Linux DRM dumb-buffer scanout, udev/evdev/libinput, sysfs backlight, uinput
│   ├── pleamar-dfr-ipc/        # Shared frame/event/control protocol over Unix socket
│   ├── pleamar-dfrd/           # Privileged hardware daemon (DRM master, uinput, TTY/greeter fallback)
│   └── pleamar-dfr/            # User-session daemon (user ~/.config/pleamar-dfr/*.plm, MPRIS, PipeWire, WM IPC)
├── themes/
│   └── default/                # Default tiny-dfr-inspired .plm + .luau Touch Bar layout
├── systemd/                    # System & user service units + udev rules
└── docs/                       # Hardware guides (Asahi M1/M2, Intel T2, Intel T1)
```

*(Exact crate boundaries confirmed in `M0.2` — see Section 6 for the Pleamar integration strategy.)*

---

## 3. Data & Rendering Pipeline

```text
  ~/.config/pleamar-dfr/*.plm + *.luau
                 │
                 ▼
      [ pleamar-dfr (User Session) ]
        ├── Luau VM + Desktop Providers (MPRIS, PipeWire, Hyprland/Sway/niri/KWin/GNOME)
        ├── Spring Animation Ticker
        └── wgpu Offscreen SDF Renderer (Main GPU: Intel / Asahi AGX / fallback)
                 │
                 │  Logical frame (e.g. 2170x60 RGBA)
                 │  Rotated 90°/270° -> XRGB8888
                 ▼
        Unix Socket / Shared Memory (memfd)
                 │
                 ▼
      [ pleamar-dfrd (Hardware Bridge) ]
        ├── DRM/KMS Dumb Buffer + Page Flip  ──► /dev/dri/card* (appletbdrm / adp)
        ├── Touch Input (evdev/libinput)     ──► Un-rotate coords -> User Session
        ├── Backlight (/sys/class/backlight) ──► Idle dim/blank + wake on activity
        └── Virtual Keyboard (/dev/uinput)   ──► Esc, F1–F12, Media, Shortcuts
```

---

## 4. Hardware Compatibility Details

### A. Apple Silicon (M1 / M2 MacBook Pro on Asahi Linux)
- **Display:** DRM panel driver (`adp`) exposes a `/dev/dri/card*` connector.
- **Touch:** `apple_z2` kernel touchscreen driver exposes multitouch `evdev` events.
- **Backlight:** Standard Linux `/sys/class/backlight/...` sysfs control.

### B. Intel T2 (2018–2020 MacBook Pro on `t2linux` / Mainline 6.12+)
- **Display:** `appletbdrm` over `apple_bce` exposes `/dev/dri/card*`.
- **Touch & Backlight:** `hid_appletb_kbd` / `hid_appletb_bl` provide touch/Fn HID events and sysfs backlight.

### C. Intel T1 / Non-T2 (2016–2017 MacBook Pro, iBridge `05ac:8600`)
- **Prerequisite:** Mainline kernels do not enable the T1 Touch Bar out-of-the-box; users require community drivers (such as `sunplex07/appletbdrm` + T1 iBridge patches / `ibridge-switcher`) that unify T1 behind `appletbdrm` + `hid-multitouch` + backlight.
- **Daemon Behavior:** Once those modules are loaded, `pleamar-dfr-hw` treats T1 identically via DRM + `evdev`, with configurable device-matching and USB suspend/resume re-probe logic.

---

## 5. Key Technical Considerations

1. **Orientation Mismatch:**
   MacBook Touch Bar DRM modes are commonly portrait-oriented (e.g., `60x2170` or `64x2008`), whereas `.plm` scenes are authored horizontally (`2170x60`). Rotation must be handled once in `pleamar-dfr-render` for pixels and in inverse for touch coordinates.
2. **Display-Only DRM Device (`appletbdrm`):**
   `appletbdrm` does not expose a 3D GPU render node. `wgpu` renders on the host GPU (or CPU adapter) to a staging texture, then copies bytes into a DRM dumb buffer mapped in `pleamar-dfr-hw`. At ~60×2170 (~520 KB per frame), CPU readback + dumb-buffer copy at 60 fps is ~31 MB/s—very lightweight.
3. **Zero-Copy Optimization (Future):**
   Use a `memfd` / shared ring buffer over the Unix socket between `pleamar-dfr` and `pleamar-dfrd` so frame transfer doesn't serialize large payloads over stream sockets.
4. **OLED Burn-in & Battery:**
   - Configurable idle dim timeout (`dim_after` + smooth fade) and full OLED blank timeout (`blank_after` via `bl_power` + `brightness = 0`).
   - Configurable periodic **OLED Pixel Shift** at the HAL/scanout layer (default `±2×1 px`, configurable up to `±8×4 px` on a `5..=3600s` orbital schedule, with OLED-black border fill and inverse touch compensation, protecting both user `.plm` scenes via live safe-area facts `safe_width`/`safe_height`/`safe_inset_x`/`safe_inset_y`/`pixel_shift_enabled` and the TTY/greeter fallback strip; cf. `tiny-dfr`'s `EnablePixelShift` and `react-drm-for-touchbar`).
   - Wake immediately on Touch Bar touch or main keyboard/trackpad activity (configurable), plus optional adaptive primary-display brightness tracking.
   - Clean teardown/re-initialization on `systemd-logind` `PrepareForSleep` D-Bus signals.
5. **Pleamar Upstream Coupling Check (`M0.2` — Resolved):**
   Audited `k4ditano/pleamar` (`v0.8.16`, BSD-3-Clause, Rust `edition = "2024"`, `wgpu = "30"`). Pleamar is a single library+binary crate that **already decouples** its `.plm` parser, Luau runtime, spring ticker, and `wgpu` SDF renderer from Wayland `layer-shell` via two public traits:
   - `pleamar::Platform` (registered before `pleamar::run_with(...)` via `pleamar::provide_platform(...)`)
   - `pleamar::Frames` (passed via `gpu::NewSheet { target: gpu::Target::Frames(...), ... }` over `ToRender::Sheet`)

---

## 6. Pleamar Integration Decision (`M0.2` / `M0.3`)

- **Strategy:** Consume `k4ditano/pleamar` directly as a Cargo git dependency in `pleamar-dfr-render` (with `default-features = false, features = ["luau"]` to avoid forcing `mimalloc` or `accessibility` when embedding, pinned via `Cargo.lock`). No fork is required for `M0`–`M2`.
- **Rendering Hook (`pleamar::Frames`):** `pleamar-dfr-render` implements `pleamar::Platform` + `pleamar::Frames`. `Frames::acquire` supplies an offscreen `wgpu::Texture` (`Bgra8Unorm`), and `Frames::present` / `Frames::present_pieces` provides the `wgpu::SubmissionIndex`, `wgpu::Device`, `wgpu::Queue`, and dirty-rect hints (`changed: Option<[u32; 4]>`) for staging readback and rotation into `DisplayBackend`.
- **Input & Data Hook (`Sender<pleamar::scene::ToRender>`):** Touch events from `TouchInputBackend` and session updates (Fn state, audio, MPRIS, active app) map directly to `ToRender::Pointer`, `ToRender::Button`, `ToRender::ExternalSignal`, and `ToRender::ExternalFact`.
- **Lifecycle Caveat:** `pleamar::run_with` spawns its `render` and `logic` threads and exits via `libc::_exit` on shutdown (invoking `pleamar::provide_before_quit` hooks first). `pleamar-dfr` will register cleanup via `provide_before_quit`, while `pleamar-dfr-hal`, `pleamar-dfr-hw`, `pleamar-dfr-ipc`, and `pleamar-dfrd` remain free of `pleamar` / `wgpu` dependencies. If in-process restartable engine lifetimes are later needed, a minimal non-exiting handle can be proposed upstream to `k4ditano/pleamar`.
