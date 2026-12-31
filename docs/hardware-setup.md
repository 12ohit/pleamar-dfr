# Hardware Setup & Troubleshooting Guide

`pleamar-dfr` supports MacBook Touch Bar hardware across **Apple Silicon (Asahi Linux)**, **Intel T2 (`t2linux`)**, and **Intel T1 (2016–2017)** via Linux DRM/KMS (`appletbdrm` / `adp`), `evdev` multitouch, `/sys/class/backlight`, and `/dev/uinput`.

> **Hardware Testing Status (Help Wanted):** **Intel T2** is tested and working on hardware, while **Apple Silicon (Asahi M1/M2)** and **Intel T1** support are implemented from kernel interfaces and **remain untested on physical hardware**. If you test on M1/M2, T1, or T2, please report bugs or test results at [github.com/12ohit/pleamar-dfr/issues](https://github.com/12ohit/pleamar-dfr/issues) to help stabilize `pleamar-dfr`.

> **Conflict Notice:** If you previously installed `tiny-dfr` (or another Touch Bar daemon), disable it first so only one daemon claims DRM master and grabs the Touch Bar `evdev` device:
> ```bash
> sudo systemctl disable --now tiny-dfr
> ```

---

## 1. Platform Prerequisites

### A. Apple Silicon (M1 / M2 MacBook Pro on Asahi Linux)
- **DRM Driver:** `adp` (exposes the Touch Bar panel as `/dev/dri/card*` in portrait orientation, typically `64x2008`).
- **Touch Input:** `apple_z2` kernel driver (exposes multitouch `evdev` events under `/dev/input/event*`).
- **Backlight:** Exposed under `/sys/class/backlight/` (primary display backlight is excluded from Touch Bar backlight matching so adaptive brightness reads the main screen without conflict).
- **Notes:** Modern Fedora Asahi Remix and Arch Linux ARM Asahi kernels include `adp` and `apple_z2` out of the box.

### B. Intel T2 (2018–2020 MacBook Pro on `t2linux` / Linux 6.12+)
- **Kernel Drivers:** `apple_bce`, `appletbdrm`, `hid_appletb_kbd`, and `hid_appletb_bl`.
- **Mainline vs `t2linux`:** Linux 6.12+ merged `appletbdrm` / `hid_appletb_*` improvements; on older distro kernels, use a `t2linux` kernel package (`linux-t2` on Arch, `t2linux` COPR on Fedora, or `t2-ubuntu-kernel`).
- **Display & Touch:** `appletbdrm` exposes `/dev/dri/card*` (`60x2170`, automatically rotated `270°` by `pleamar-dfr-render` and `pleamar-dfrd`), and `hid_appletb_kbd` exposes multitouch + `Fn` key events.
- **Backlight:** `hid_appletb_bl` exposes `/sys/class/backlight/appletb_backlight`.

### C. Intel T1 / Non-T2 (2016–2017 MacBook Pro, iBridge `05ac:8600`)
- **Kernel Prerequisite:** Mainline Linux kernels do **not** enable the T1 Touch Bar display and digitizer out of the box.
- **Required Community Drivers:** Install the T1 iBridge & Touch Bar drivers before running `pleamar-dfrd`:
  - `sunplex07/appletbdrm` / `t1-touchbar` / `ibridge-switcher` (or `apple-ibridge` DKMS modules) which unify the T1 Touch Bar behind `appletbdrm` (DRM), `hid-multitouch` (`evdev`), and sysfs backlight.
- **Verification before starting `pleamar-dfrd`:**
  1. Confirm `appletbdrm` is bound to a `/dev/dri/card*` device (`cat /sys/class/drm/card*/device/driver/module/drivers` or `lsmod | grep appletbdrm`).
  2. Confirm `/dev/input/event*` includes the iBridge Touch Bar digitizer (`05ac:8600`) and not only the main trackpad.

---

## 2. Installing `udev` Rules & `systemd` Services

1. Install binaries (`pleamar-dfrd`, `pleamar-dfr`) to `/usr/bin/` and copy `themes/default/` to `/usr/share/pleamar-dfr/themes/default/`.
2. Install `udev` and `systemd` unit files from [systemd/](../systemd/):
   ```bash
   sudo install -Dm644 systemd/99-pleamar-dfr.rules /usr/lib/udev/rules.d/99-pleamar-dfr.rules
   sudo install -Dm644 systemd/pleamar-dfrd.service /usr/lib/systemd/system/pleamar-dfrd.service
   sudo install -Dm644 systemd/pleamar-dfr.service /usr/lib/systemd/user/pleamar-dfr.service
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```
3. Enable the privileged hardware bridge and the user-session renderer:
   ```bash
   sudo systemctl enable --now pleamar-dfrd.service
   systemctl --user enable --now pleamar-dfr.service
   ```

When no user session is active (e.g. TTY or GDM/SDDM/greetd login screen), `pleamar-dfrd` automatically renders a built-in fallback strip matching `themes/default/` (`esc` + `F1–F12` on `t1` / `t2_no_esc`, or `F1–F12` only on `t2_esc` / `apple_silicon` models with a physical Escape key). The fallback strip automatically scales into the active `[pixel_shift]` safe insets so fallback buttons are never cropped during orbital pixel shifting.

---

## 2.5. Self-Healing Boot & Suspend/Resume Recovery

`pleamar-dfrd` includes built-in, pure-Rust hardware lifecycle management so external `touchbar-init` or `systemd-sleep` shell hooks are not needed:

- **Dormant Cold-Boot Recovery (`RecoverySupervisor`):** If `/dev/dri/card*` (`appletbdrm` / `adp`), Touch Bar `evdev`, or `/sys/class/backlight/*` has not finished probing when `pleamar-dfrd` starts, the daemon stays running in a dormant state and retries with exponential backoff (`100ms` up to `2s`) until hardware attaches.
- **Intel T2 (`05ac:8302`) USB & Driver Recovery:** During recovery, `pleamar-dfrd` inspects `/sys/bus/usb/devices/*` for `05ac:8302`, checks whether `appletbdrm` is bound to the `bInterfaceClass == "10"` display interface, attempts `/sys/bus/usb/drivers/appletbdrm/bind` if unbound in configuration `2`, and cycles `bConfigurationValue` `0 -> 2` when needed.
- **D-Bus `PrepareForSleep` & Sleep Inhibitor:** `pleamar-dfrd` subscribes to `org.freedesktop.login1.Manager.PrepareForSleep(bool)` on the system D-Bus with a `"delay"` sleep inhibitor (gracefully degrading when D-Bus is absent, e.g. `--simulator`). Before sleep (`true`), it cancels open touches, releases held keys, blanks the Touch Bar OLED (via sysfs backlight or an all-black DRM frame), and releases DRM master and `evdev` grabs before releasing the sleep inhibitor; on wake (`false`) or mid-stream `HalError::Disconnected`, it runs recovery (releasing any active DRM handle before forcing a T2 USB config cycle), re-attaches `KeyboardMonitor` and resyncs `KEY_FN` via `EVIOCGKEY`, and re-presents the cached user frame (or fallback strip) at the current adaptive brightness.
- **Lid-Closed (Clamshell) & Multi-User Handling:** `pleamar-dfrd` tracks `org.freedesktop.login1.Manager.LidClosed` (with `/proc/acpi/button/lid/*/state` fallback) to blank the Touch Bar OLED and suppress wake-on-activity while the lid is shut, waking automatically when opened. When `seat0` switches to another user or display-manager greeter, background user sessions are suspended to the fallback strip and restored automatically when their session becomes active again.

---

## 3. OLED Burn-In & Power Options

`pleamar-dfrd` enables OLED protections by default and loads optional TOML settings from `/etc/pleamar-dfr/config.toml` (system/TTY fallback defaults) overridden dynamically by your user config at `~/.config/pleamar-dfr/config.toml` (`$XDG_CONFIG_HOME/pleamar-dfr/config.toml`, hot-reloaded automatically via `inotify`):

- **Idle Dim & Blank (`OledPowerManager`):** Smoothly dims the **Touch Bar OLED backlight** after `45s` (`[oled].dim_after_secs`, `0` or `5..=3600`, fade `[oled].fade_duration_ms` `0..=5000`, target `[oled].dim_brightness` `0.02..=0.80`) and blanks the Touch Bar OLED panel after `60s` (`[oled].blank_after_secs`, `0` or `10..=7200`), staying awake while you type on the keyboard (`[oled].wake_on_keyboard`) or use a mouse/trackpad (`[oled].wake_on_pointer`). Waking from a blanked Touch Bar via touch swallows the waking tap by default (`[oled].suppress_wake_touch = true`).
- **Periodic Pixel Shift (`PixelShiftManager`):** Shifts rendered frames by `±2×1 px` (`[pixel_shift].max_shift_x_px` `0..=8`, `max_shift_y_px` `0..=4`) on a `60s` orbital schedule (`[pixel_shift].step_interval_secs` `5..=3600`) with OLED-black border fill and inverse touch coordinate compensation (`[pixel_shift].enabled = false` disables it). `pleamar-dfr` also pushes live safe-area facts (`pixel_shift_enabled`, `safe_inset_x`, `safe_inset_y`, `safe_width`, `safe_height`) to `.plm` / `.luau` scenes so layouts adapt immediately when `[pixel_shift]` settings change.
- **Adaptive Brightness:** Scales the **Touch Bar OLED backlight** with the **primary display backlight** (`[oled].adaptive_brightness`, floor `[oled].min_adaptive_brightness` `0.05..=1.0`, ceiling `[oled].active_brightness` `0.05..=1.0`).

Manage and validate `config.toml` with `pleamar-dfr` (edits hot-reload automatically; syntax errors keep the last-known-good config):
```bash
pleamar-dfr --init-config
pleamar-dfr --check-config
pleamar-dfr config get oled.dim_after_secs
pleamar-dfr config set oled.dim_after_secs 30
```

### Configuration Reference (`config.toml`)

| Section & Key | Default | Allowed / Clamping Bounds | Description |
| :--- | :--- | :--- | :--- |
| `[oled].dim_after_secs` | `45` | `0` or `5..=3600` (`1..=4` -> `5`, `>3600` -> `3600`) | Idle seconds before dimming (`0` disables dimming) |
| `[oled].blank_after_secs` | `60` | `0` or `10..=7200` (`1..=9` -> `10`, `>7200` -> `7200`) | Idle seconds before blanking (`0` disables auto-blank + burn-in warning) |
| `[oled].fade_duration_ms` | `1500` | `0..=5000` (`>5000` -> `5000`) | Smooth dim fade duration in milliseconds (`0` = instant) |
| `[oled].dim_brightness` | `0.15` | `0.02..=0.80` (runtime capped to `active_brightness`) | Normalized OLED brightness when dimmed |
| `[oled].active_brightness` | `1.0` | `0.05..=1.0` | Active OLED brightness (ceiling when `adaptive_brightness = true`) |
| `[oled].adaptive_brightness` | `true` | `true` / `false` | Scale OLED brightness dynamically with the primary laptop display |
| `[oled].min_adaptive_brightness` | `0.25` | `0.05..=1.0` (runtime capped to `active_brightness`) | Minimum OLED brightness floor under adaptive brightness |
| `[oled].wake_on_keyboard` | `true` | `true` / `false` | Keep OLED awake / wake on physical key press (including `KEY_FN`) |
| `[oled].wake_on_pointer` | `true` | `true` / `false` | Keep OLED awake / wake on mouse or trackpad pointer activity |
| `[oled].suppress_wake_touch` | `true` | `true` / `false` | Swallow the first tap that wakes a blanked OLED |
| `[pixel_shift].enabled` | `true` | `true` / `false` | Enable periodic orbital OLED pixel shifting (burn-in warning when `false`) |
| `[pixel_shift].max_shift_x_px` | `2` | `0..=8` | Maximum horizontal pixel shift in logical pixels |
| `[pixel_shift].max_shift_y_px` | `1` | `0..=4` | Maximum vertical pixel shift in logical pixels |
| `[pixel_shift].step_interval_secs` | `60` | `5..=3600` (`<5` -> `5`, `>3600` -> `3600`) | Seconds between 1-pixel shifts |

### CLI Flags & Environment Variables

- **`pleamar-dfr` flags:** `--scene PATH`, `--socket PATH`, `--check PATH`, `--grammar`, `--docs [TOPIC]`, `--install-skill`, `--fps N`, `--seconds SECS`, `--reduced-motion`, `--no-permissions`, `--init-config`, `--check-config [PATH]`, `config get KEY`, `config set KEY VAL`, `snapshot PATH`, `-h`/`--help`, `-V`/`--version`.
  - Running `pleamar-dfr --scene PATH` while `pleamar-dfr.service` is already running temporarily takes foreground focus in `pleamar-dfrd` (holding earlier clients in standby) and restores the background session automatically when the `--scene` process exits.
- **`pleamar-dfrd` flags:** `--socket PATH`, `--socket-mode OCTAL`, `--simulator`, `--snapshot PATH`, `--touchbar-variant auto|t1|t2_no_esc|t2_esc|apple_silicon` (requires `--simulator`), `--orientation 0|90|180|270`, `--touch-orientation 0|90|180|270`, `--debug-touch`, `-h`/`--help`, `-V`/`--version`.
- **Environment variables:**
  - `PLEAMAR_DFR_SCENE`: overrides default `.plm` scene path (below `--scene`).
  - `PLEAMAR_DFR_SOCKET`: overrides IPC Unix socket path for both `pleamar-dfr` and `pleamar-dfrd` (default `/run/pleamar-dfr/dfrd.sock`, below `--socket`).
  - `PLEAMAR_DFR_DEBUG_TOUCH`: when set, logs incoming touch events in `pleamar-dfr-render`.
  - `PLEAMAR_DFRD_DEBUG_TOUCH`: when set, logs touch events, `KEY_FN` changes, and IPC delivery in `pleamar-dfrd`.
  - `PLEAMAR_SOCKETS`: overrides upstream Pleamar's internal command-socket directory (defaults to `$XDG_RUNTIME_DIR/pleamar` or `/tmp/pleamar`).
  - `XDG_CONFIG_HOME` / `HOME`: resolves `~/.config/pleamar-dfr/` (`touchbar.plm`, `touchbar.luau`, `config.toml`) and skill targets.
  - `XDG_RUNTIME_DIR`: fallback socket base directory when `PLEAMAR_SOCKETS` is unset.

---

## 4. Hardware-Free Testing & Troubleshooting

### Local Desktop Simulator (No MacBook Required)
Run the two-process stack locally using `--simulator` (pass `--touchbar-variant t1|t2_no_esc|t2_esc|apple_silicon` to preview a specific MacBook Touch Bar size and Escape-key layout; defaults to host detection or `t2_no_esc` `2170×60` on non-Apple hardware):
```bash
pleamar-dfrd --simulator --touchbar-variant apple_silicon --socket /tmp/dfrd.sock --snapshot /tmp/touchbar.png
# In another terminal:
pleamar-dfr --socket /tmp/dfrd.sock --scene themes/default/touchbar.plm
```

### Validate a Custom `.plm` Scene & Capture Live Snapshots
```bash
pleamar-dfr --check ~/.config/pleamar-dfr/touchbar.plm
pleamar-dfr snapshot /tmp/touchbar-live.png
```
`pleamar-dfr snapshot <PATH>` captures the currently displayed logical `RGBA8888` frame from `pleamar-dfrd` (active user scene or fallback strip) without disrupting or disconnecting the running session.

### Common Issues
- **`failed to open DRM Touch Bar`:** Check `dmesg | grep -iE 'appletbdrm|adp|bce|ibridge'`, ensure another compositor or `tiny-dfr` is not holding DRM master, and verify `/dev/dri/card*` exists.
- **`failed to open /dev/uinput`:** Ensure the `uinput` kernel module is loaded (`sudo modprobe uinput`) and `99-pleamar-dfr.rules` is installed.
- **Touch Bar stops updating after suspend/resume:** `pleamar-dfrd` automatically handles `PrepareForSleep` and `HalError::Disconnected` recovery; check `journalctl -u pleamar-dfrd -b` for `PrepareForSleep`, `t2 usb recovery`, or `reacquire` messages, and confirm no leftover external `touchbar-resume.sh` / `touchbar-init.service` scripts are stopping or conflicting with `pleamar-dfrd.service`.
- **User session does not connect:** Verify `/run/pleamar-dfr/dfrd.sock` exists and check `journalctl --user -u pleamar-dfr -b`.
