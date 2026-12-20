# Hardware Setup & Troubleshooting Guide

`pleamar-dfr` supports MacBook Touch Bar hardware across **Apple Silicon (Asahi Linux)**, **Intel T2 (`t2linux`)**, and **Intel T1 (2016–2017)** via Linux DRM/KMS (`appletbdrm` / `adp`), `evdev` multitouch, `/sys/class/backlight`, and `/dev/uinput`.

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

When no user session is active (e.g. TTY or GDM/SDDM/greetd login screen), `pleamar-dfrd` automatically renders a built-in fallback strip matching `themes/default/` (`esc` + `F1–F12` by default, switching to `esc` + 12 media controls when hardware `Fn` is held).

---

## 3. OLED Burn-In & Power Options

`pleamar-dfrd` enables OLED protections by default:
- **Idle Dim & Blank (`OledPowerManager`):** Smoothly dims after `45s` (`--dim-after SECS`) and blanks the OLED panel after `60s` (`--blank-after SECS`), staying awake while you type on the keyboard or use a mouse/trackpad (`--no-wake-on-keyboard` and `--no-wake-on-pointer` disable those keep-awake/wake triggers). Waking from a blanked display via Touch Bar touch wakes the screen without triggering a button press.
- **Periodic Pixel Shift (`PixelShiftManager`):** Shifts rendered frames by `±2×1 px` on a `60s` orbital schedule with OLED-black border fill and inverse touch coordinate compensation (`--no-pixel-shift` disables it).
- **Adaptive Brightness:** Scales Touch Bar brightness with the primary display backlight (`--no-adaptive-brightness` disables it).

---

## 4. Hardware-Free Testing & Troubleshooting

### Local Desktop Simulator (No MacBook Required)
Run the two-process stack locally using `--simulator`:
```bash
pleamar-dfrd --simulator --socket /tmp/dfrd.sock --snapshot /tmp/touchbar.png
# In another terminal:
pleamar-dfr --socket /tmp/dfrd.sock --scene themes/default/touchbar.plm
```

### Validate a Custom `.plm` Scene
```bash
pleamar-dfr --check ~/.config/pleamar-dfr/touchbar.plm
```

### Common Issues
- **`failed to open DRM Touch Bar`:** Check `dmesg | grep -iE 'appletbdrm|adp|bce|ibridge'`, ensure another compositor or `tiny-dfr` is not holding DRM master, and verify `/dev/dri/card*` exists.
- **`failed to open /dev/uinput`:** Ensure the `uinput` kernel module is loaded (`sudo modprobe uinput`) and `99-pleamar-dfr.rules` is installed.
- **Touch Bar stops updating after suspend/resume:** Check `journalctl -u pleamar-dfrd -b` for `ENODEV` / USB reconnect messages (common on T1/T2 iBridge/BCE links).
- **User session does not connect:** Verify `/run/pleamar-dfr/dfrd.sock` exists and check `journalctl --user -u pleamar-dfr -b`.
