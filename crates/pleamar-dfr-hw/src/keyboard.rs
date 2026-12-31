//! Read-only Linux `evdev` keyboard and pointer/trackpad watcher for MacBook
//! `Fn` (`KEY_FN`) state and activity keep-awake / wake events (never grabs exclusively).

use crate::evdev::{EvdevConfig, RawInputEvent, enumerate_event_devices};
use crate::ioctl::{ioc, ior};
use crate::{HwError, Result};
use pleamar_dfr_hal::{DisplayGeometry, TouchbarVariant};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const DEFAULT_DMI_PRODUCT_NAME: &str = "/sys/class/dmi/id/product_name";
const DEFAULT_DT_BASE_DIRS: &[&str] = &["/sys/firmware/devicetree/base", "/proc/device-tree"];
const DEFAULT_USB_DEVICES_ROOT: &str = "/sys/bus/usb/devices";

/// Signal source that determined the active [`TouchbarVariant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantSource {
    /// Explicit override (e.g. `pleamar-dfrd --simulator --touchbar-variant ...`).
    Override,
    /// x86 SMBIOS DMI `/sys/class/dmi/id/product_name`.
    Dmi,
    /// ARM/Apple Silicon Device Tree `compatible` or `model`.
    DeviceTree,
    /// Kernel DRM driver (`adp` / `appletbdrm`) and/or USB Touch Bar ID (`05ac:8600` / `05ac:8302`).
    DrmAndUsb,
    /// Fail-safe fallback from logical display dimensions alone.
    GeometryFallback,
}

impl VariantSource {
    /// Short identifier for startup diagnostics and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Dmi => "dmi",
            Self::DeviceTree => "device-tree",
            Self::DrmAndUsb => "drm+usb",
            Self::GeometryFallback => "geometry-fallback",
        }
    }
}

/// Identifies the Touch Bar hardware variant from an x86 DMI `product_name`,
/// returning `None` for non-Touch-Bar or unrecognised machines.
#[must_use]
pub fn detect_touchbar_variant_for_dmi(product_name: &str) -> Option<TouchbarVariant> {
    let trimmed = product_name.trim();
    if let Some(rest) = trimmed.strip_prefix("MacBookPro")
        && let Some((major_s, minor_s)) = rest.split_once(',')
        && let (Ok(major), Ok(minor)) = (major_s.parse::<u32>(), minor_s.parse::<u32>())
    {
        return match major {
            // MacBookPro13,1 & 14,1 lack a Touch Bar; 13,2/13,3/14,2/14,3 are Intel T1 Touch Bar.
            13 | 14 if minor >= 2 => Some(TouchbarVariant::T1),
            15 => Some(TouchbarVariant::T2NoEsc),
            16 => Some(TouchbarVariant::T2Esc),
            17.. => Some(TouchbarVariant::AppleSilicon),
            _ => None,
        };
    }
    if let Some(rest) = trimmed.strip_prefix("Mac")
        && let Some((major_s, minor_s)) = rest.split_once(',')
        && let (Ok(major), Ok(_)) = (major_s.parse::<u32>(), minor_s.parse::<u32>())
        && major >= 14
    {
        return Some(TouchbarVariant::AppleSilicon);
    }
    None
}

/// Identifies the Touch Bar hardware variant from a Linux Device Tree `compatible`
/// (`NUL`-delimited) property.
#[must_use]
pub fn detect_touchbar_variant_for_dt_compatible(compatible_raw: &[u8]) -> Option<TouchbarVariant> {
    for entry in compatible_raw.split(|&b| b == 0) {
        let Ok(s) = std::str::from_utf8(entry) else {
            continue;
        };
        if s.trim().starts_with("apple,") {
            return Some(TouchbarVariant::AppleSilicon);
        }
    }
    None
}

/// Detects the Touch Bar hardware variant at runtime from Linux DMI / Device Tree sysfs.
#[must_use]
pub fn detect_touchbar_variant() -> Option<TouchbarVariant> {
    detect_touchbar_variant_with_source().map(|(v, _)| v)
}

/// Detects the Touch Bar hardware variant and its [`VariantSource`] from DMI / Device Tree sysfs.
#[must_use]
pub fn detect_touchbar_variant_with_source() -> Option<(TouchbarVariant, VariantSource)> {
    let dt_dirs: Vec<&Path> = DEFAULT_DT_BASE_DIRS.iter().map(Path::new).collect();
    detect_touchbar_variant_in_with_source(Path::new(DEFAULT_DMI_PRODUCT_NAME), &dt_dirs)
}

/// Testable version of [`detect_touchbar_variant`] reading custom DMI and Device Tree paths.
#[must_use]
pub fn detect_touchbar_variant_in(
    dmi_product_path: &Path,
    dt_base_dirs: &[&Path],
) -> Option<TouchbarVariant> {
    detect_touchbar_variant_in_with_source(dmi_product_path, dt_base_dirs).map(|(v, _)| v)
}

/// Testable version of [`detect_touchbar_variant_with_source`].
#[must_use]
pub fn detect_touchbar_variant_in_with_source(
    dmi_product_path: &Path,
    dt_base_dirs: &[&Path],
) -> Option<(TouchbarVariant, VariantSource)> {
    if let Ok(product) = std::fs::read_to_string(dmi_product_path)
        && let Some(variant) = detect_touchbar_variant_for_dmi(&product)
    {
        return Some((variant, VariantSource::Dmi));
    }
    for dir in dt_base_dirs {
        if let Ok(bytes) = std::fs::read(dir.join("compatible"))
            && let Some(variant) = detect_touchbar_variant_for_dt_compatible(&bytes)
        {
            return Some((variant, VariantSource::DeviceTree));
        }
        if let Ok(model) = std::fs::read_to_string(dir.join("model"))
            && let Some(variant) = detect_touchbar_variant_for_dmi(model.trim_end_matches('\0'))
        {
            return Some((variant, VariantSource::DeviceTree));
        }
    }
    None
}

/// Scans `usb_devices_root` (e.g. `/sys/bus/usb/devices`) for Apple iBridge Touch Bar
/// USB IDs (`05ac:8600` T1 or `05ac:8302` T2).
#[must_use]
pub fn detect_usb_touchbar_id_in(usb_devices_root: &Path) -> Option<(u16, u16)> {
    let entries = std::fs::read_dir(usb_devices_root).ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        let Ok(vendor_s) = std::fs::read_to_string(dir.join("idVendor")) else {
            continue;
        };
        let Ok(product_s) = std::fs::read_to_string(dir.join("idProduct")) else {
            continue;
        };
        let Ok(vendor) = u16::from_str_radix(vendor_s.trim(), 16) else {
            continue;
        };
        let Ok(product) = u16::from_str_radix(product_s.trim(), 16) else {
            continue;
        };
        if vendor == 0x05ac && matches!(product, 0x8600 | 0x8302) {
            return Some((vendor, product));
        }
    }
    None
}

/// Resolves the active [`TouchbarVariant`] from an optional override, DMI/DT platform detection,
/// optional DRM driver name (`"adp"` / `"appletbdrm"`), optional USB `(vendor, product)`,
/// and panel geometry fallback (defaulting safely to `T2NoEsc` if all probes fail).
#[must_use]
pub fn resolve_touchbar_variant(
    override_val: Option<TouchbarVariant>,
    platform_detected: Option<TouchbarVariant>,
    drm_driver: Option<&str>,
    geometry: DisplayGeometry,
) -> TouchbarVariant {
    resolve_touchbar_variant_with_source(
        override_val,
        platform_detected.map(|v| (v, VariantSource::Dmi)),
        drm_driver,
        None,
        geometry,
    )
    .0
}

/// Resolves the active [`TouchbarVariant`] along with the [`VariantSource`] that identified it.
#[must_use]
pub fn resolve_touchbar_variant_with_source(
    override_val: Option<TouchbarVariant>,
    platform_detected: Option<(TouchbarVariant, VariantSource)>,
    drm_driver: Option<&str>,
    usb_id: Option<(u16, u16)>,
    geometry: DisplayGeometry,
) -> (TouchbarVariant, VariantSource) {
    if let Some(v) = override_val {
        return (v, VariantSource::Override);
    }
    if let Some((v, src)) = platform_detected {
        return (v, src);
    }
    if drm_driver.is_some_and(|d| d.trim().eq_ignore_ascii_case("adp")) {
        return (TouchbarVariant::AppleSilicon, VariantSource::DrmAndUsb);
    }
    let effective_usb =
        usb_id.or_else(|| detect_usb_touchbar_id_in(Path::new(DEFAULT_USB_DEVICES_ROOT)));
    if let Some((0x05ac, product)) = effective_usb {
        let variant = match product {
            0x8600 => Some(TouchbarVariant::T1),
            0x8302 if geometry.logical_width < 2170 => Some(TouchbarVariant::T2Esc),
            0x8302 => Some(TouchbarVariant::T2NoEsc),
            _ => None,
        };
        if let Some(variant) = variant {
            return (variant, VariantSource::DrmAndUsb);
        }
    }
    let variant = if geometry.logical_width < 2170 {
        if geometry.logical_height >= 64 {
            TouchbarVariant::AppleSilicon
        } else {
            TouchbarVariant::T2Esc
        }
    } else {
        // Fail-safe default when all probes fail: keep virtual Esc visible so the user
        // is never left without an Escape key on models that lack a physical one.
        TouchbarVariant::T2NoEsc
    };
    (variant, VariantSource::GeometryFallback)
}

/// Determines whether an x86 DMI `product_name` belongs to a MacBook model with (`Some(true)`)
/// or without (`Some(false)`) a physical Escape key, returning `None` for unrecognised machines.
#[must_use]
pub fn has_physical_esc_for_dmi(product_name: &str) -> Option<bool> {
    if let Some(variant) = detect_touchbar_variant_for_dmi(product_name) {
        return Some(variant.has_physical_esc());
    }
    let trimmed = product_name.trim();
    if matches!(trimmed, "MacBookPro13,1" | "MacBookPro14,1") {
        return Some(true);
    }
    None
}

/// Determines whether a Linux Device Tree `compatible` property (`NUL`-delimited) identifies
/// an Apple Silicon Mac (all of which have a physical Escape key).
#[must_use]
pub fn has_physical_esc_for_dt_compatible(compatible_raw: &[u8]) -> Option<bool> {
    detect_touchbar_variant_for_dt_compatible(compatible_raw).map(TouchbarVariant::has_physical_esc)
}

/// Detects at runtime from Linux DMI / Device Tree sysfs whether this machine has a physical
/// Escape key (`Some(true)`), lacks one (`Some(false)`), or cannot be identified (`None`).
#[must_use]
pub fn detect_physical_esc() -> Option<bool> {
    let dt_dirs: Vec<&Path> = DEFAULT_DT_BASE_DIRS.iter().map(Path::new).collect();
    detect_physical_esc_in(Path::new(DEFAULT_DMI_PRODUCT_NAME), &dt_dirs)
}

/// Testable version of [`detect_physical_esc`] reading custom DMI and Device Tree paths.
#[must_use]
pub fn detect_physical_esc_in(dmi_product_path: &Path, dt_base_dirs: &[&Path]) -> Option<bool> {
    detect_touchbar_variant_in(dmi_product_path, dt_base_dirs)
        .map(TouchbarVariant::has_physical_esc)
}

/// Resolves whether the host machine has a physical Escape key by combining an optional explicit
/// override, runtime DMI/DT platform detection, and DRM panel geometry fallback.
#[must_use]
pub fn resolve_has_physical_esc(
    override_val: Option<bool>,
    platform_detected: Option<bool>,
    geometry: DisplayGeometry,
) -> bool {
    if let Some(v) = override_val {
        return v;
    }
    if let Some(v) = platform_detected {
        return v;
    }
    resolve_touchbar_variant(None, None, None, geometry).has_physical_esc()
}

const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;

const KEY_ESC: u16 = 1;
const KEY_FN: u16 = 0x1d0; // 464 in input-event-codes.h
const BTN_LEFT: u16 = 0x110;
const BTN_TOOL_FINGER: u16 = 0x145;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

/// Summary of events observed on a non-grabbed input `poll()` pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyboardActivity {
    /// `true` if any keyboard key press or repeat was observed.
    pub any_key_activity: bool,
    /// `true` if any mouse/trackpad motion, scroll, or button/touch was observed.
    pub any_pointer_activity: bool,
    /// `Some(true/false)` if `KEY_FN` transitioned between released and held.
    pub fn_state_changed: Option<bool>,
}

/// Evaluates whether an `evdev` device is a physical keyboard suitable for `Fn`
/// and activity monitoring (excluding our own virtual keyboard and touchscreens).
#[must_use]
pub fn matches_keyboard_input(name: &str, has_esc_or_fn: bool) -> bool {
    if !has_esc_or_fn {
        return false;
    }
    let lower = name.trim().to_ascii_lowercase();
    !lower.contains("pleamar-dfr") && !lower.contains("virtual")
}

/// Evaluates whether an `evdev` device is a mouse or trackpad suitable for
/// activity keep-awake / wake monitoring (excluding Touch Bar digitizers and virtual devices).
#[must_use]
pub fn matches_pointer_input(
    name: &str,
    vendor: u16,
    product: u16,
    has_pointer_caps: bool,
) -> bool {
    if !has_pointer_caps {
        return false;
    }
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("pleamar-dfr") || lower.contains("virtual") {
        return false;
    }
    let touchbar_cfg = EvdevConfig::default();
    !(touchbar_cfg
        .name_patterns
        .iter()
        .any(|pat| lower.contains(&pat.to_ascii_lowercase()))
        || touchbar_cfg.product_ids.contains(&(vendor, product)))
}

/// Stateful parser tracking `KEY_FN` transitions and key/pointer activity across `input_event`s.
#[derive(Debug, Default)]
pub struct KeyboardStateTracker {
    fn_held: bool,
}

impl KeyboardStateTracker {
    /// Returns the current `Fn` key state.
    #[must_use]
    pub fn is_fn_held(&self) -> bool {
        self.fn_held
    }

    /// Synchronizes `fn_held` directly with a kernel `EVIOCGKEY` probe.
    pub fn set_fn_held(&mut self, held: bool) {
        self.fn_held = held;
    }

    /// Processes a batch of raw keyboard `input_event`s and returns aggregated [`KeyboardActivity`].
    pub fn process_events(&mut self, events: &[RawInputEvent]) -> KeyboardActivity {
        let mut out = KeyboardActivity::default();
        for ev in events {
            if ev.type_ != EV_KEY {
                continue;
            }
            // Ignore pointer/gamepad BTN_* codes (`0x100..0x160`) on combo keyboard+trackpad devices.
            let is_pointer_btn = (0x100..0x160).contains(&ev.code);
            if ev.value > 0 && !is_pointer_btn {
                out.any_key_activity = true;
            }
            if ev.code == KEY_FN && (ev.value == 0 || ev.value == 1) {
                let held = ev.value == 1;
                if held != self.fn_held {
                    self.fn_held = held;
                    out.fn_state_changed = Some(held);
                }
            }
        }
        out
    }

    /// Processes a batch of raw mouse/trackpad `input_event`s for pointer activity.
    #[must_use]
    pub fn process_pointer_events(events: &[RawInputEvent]) -> KeyboardActivity {
        let mut out = KeyboardActivity::default();
        for ev in events {
            let active = match ev.type_ {
                EV_REL => ev.value != 0,
                // Only treat pointer/touchpad BTN_* codes (`0x110..0x160`) as pointer activity.
                EV_KEY => ev.value > 0 && (0x110..0x160).contains(&ev.code),
                EV_ABS => matches!(
                    ev.code,
                    ABS_X | ABS_Y | ABS_MT_POSITION_X | ABS_MT_POSITION_Y | ABS_MT_TRACKING_ID
                ),
                _ => false,
            };
            if active {
                out.any_pointer_activity = true;
                break;
            }
        }
        out
    }
}

struct WatchedInput {
    path: PathBuf,
    name: String,
    is_keyboard: bool,
    is_pointer: bool,
    tracker: KeyboardStateTracker,
    fd: OwnedFd,
}

/// Non-blocking, read-only watcher across local keyboard and mouse/trackpad `evdev` devices.
///
/// Tracks opened paths and automatically drops disconnected FDs (`ENODEV` / EOF)
/// so [`Self::rescan`] can re-attach USB/BCE devices after suspend/resume or late boot.
pub struct KeyboardMonitor {
    input_dir: PathBuf,
    watch_pointer: bool,
    fds: Vec<WatchedInput>,
    fn_held: bool,
    needs_rescan: bool,
}

impl KeyboardMonitor {
    /// Discovers physical keyboard and pointer `/dev/input/event*` nodes (read-only, no `EVIOCGRAB`).
    pub fn open_all() -> Result<Self> {
        Self::open_with_options(true)
    }

    /// Discovers physical keyboard nodes, and optionally mouse/trackpad nodes when `watch_pointer` is `true`.
    pub fn open_with_options(watch_pointer: bool) -> Result<Self> {
        Self::open_in_with(Path::new("/dev/input"), watch_pointer)
    }

    /// Discovers physical keyboard `event*` nodes inside `input_dir`.
    pub fn open_in(input_dir: &Path) -> Result<Self> {
        Self::open_in_with(input_dir, true)
    }

    /// Discovers physical keyboard (and optionally pointer) `event*` nodes inside `input_dir`.
    pub fn open_in_with(input_dir: &Path, watch_pointer: bool) -> Result<Self> {
        if !input_dir.is_dir() {
            return Err(HwError::DeviceNotFound(format!(
                "input directory does not exist: {}",
                input_dir.display()
            )));
        }
        let mut monitor = Self {
            input_dir: input_dir.to_path_buf(),
            watch_pointer,
            fds: Vec::new(),
            fn_held: false,
            needs_rescan: false,
        };
        let _ = monitor.rescan();
        monitor.needs_rescan = !monitor.has_keyboard();
        Ok(monitor)
    }

    /// Returns currently attached `(path, device_name)` descriptors.
    #[must_use]
    pub fn devices(&self) -> Vec<(PathBuf, String)> {
        self.fds
            .iter()
            .map(|d| (d.path.clone(), d.name.clone()))
            .collect()
    }

    /// Returns `true` when at least one keyboard is attached.
    #[must_use]
    pub fn has_keyboard(&self) -> bool {
        self.fds.iter().any(|d| d.is_keyboard)
    }

    /// Returns `true` when no keyboards are attached or a device disconnected since the last rescan.
    #[must_use]
    pub fn needs_rescan(&self) -> bool {
        self.needs_rescan || !self.has_keyboard()
    }

    /// Dynamically enables or disables watching pointer (`mouse`/`trackpad`) nodes.
    pub fn set_watch_pointer(&mut self, watch_pointer: bool) -> Vec<(PathBuf, String)> {
        if self.watch_pointer == watch_pointer {
            return Vec::new();
        }
        self.watch_pointer = watch_pointer;
        if !watch_pointer {
            self.fds.retain(|d| d.is_keyboard);
            for dev in &mut self.fds {
                dev.is_pointer = false;
            }
            return Vec::new();
        }
        for dev in &mut self.fds {
            let raw_fd = dev.fd.as_raw_fd();
            let (vendor, product) = query_id(raw_fd).unwrap_or((0, 0));
            dev.is_pointer =
                matches_pointer_input(&dev.name, vendor, product, has_pointer_capability(raw_fd));
        }
        self.rescan()
    }

    /// Scans `input_dir` for newly attached matching keyboards/pointers, pruning
    /// any stale FDs whose kernel node disconnected, and returns newly opened devices.
    pub fn rescan(&mut self) -> Vec<(PathBuf, String)> {
        // Prune FDs whose kernel evdev node has gone away (even if poll() hasn't read ENODEV yet)
        // so recreated devices at the same `/dev/input/eventN` path can be reopened immediately.
        self.fds
            .retain(|dev| query_name(dev.fd.as_raw_fd()).is_some());

        let Ok(candidates) = enumerate_event_devices(&self.input_dir) else {
            self.fn_held = self
                .fds
                .iter()
                .any(|d| d.is_keyboard && d.tracker.is_fn_held());
            self.needs_rescan = !self.has_keyboard();
            return Vec::new();
        };
        let mut added = Vec::new();
        for path in candidates {
            if self.fds.iter().any(|existing| existing.path == path) {
                continue;
            }
            let Ok(file) = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&path)
            else {
                continue;
            };
            let fd: OwnedFd = file.into();
            let raw_fd = fd.as_raw_fd();
            let name = query_name(raw_fd).unwrap_or_default();
            let is_keyboard = matches_keyboard_input(&name, has_key_capability(raw_fd));
            let is_pointer = if self.watch_pointer {
                let (vendor, product) = query_id(raw_fd).unwrap_or((0, 0));
                matches_pointer_input(&name, vendor, product, has_pointer_capability(raw_fd))
            } else {
                false
            };
            if is_keyboard || is_pointer {
                let mut tracker = KeyboardStateTracker::default();
                if is_keyboard && let Some(held) = query_fn_held(raw_fd) {
                    tracker.set_fn_held(held);
                }
                added.push((path.clone(), name.clone()));
                self.fds.push(WatchedInput {
                    path,
                    name,
                    is_keyboard,
                    is_pointer,
                    tracker,
                    fd,
                });
            }
        }
        self.fn_held = self
            .fds
            .iter()
            .any(|d| d.is_keyboard && d.tracker.is_fn_held());
        self.needs_rescan = !self.has_keyboard();
        added
    }

    /// Re-synchronizes `KEY_FN` held state against kernel `EVIOCGKEY` bitmaps on all
    /// attached keyboards (e.g. after `PrepareForSleep(false)`), returning `Some(held)`
    /// if the aggregate state changed.
    pub fn sync_fn_from_kernel(&mut self) -> Option<bool> {
        self.fds
            .retain(|dev| query_name(dev.fd.as_raw_fd()).is_some());
        for dev in &mut self.fds {
            if dev.is_keyboard
                && let Some(held) = query_fn_held(dev.fd.as_raw_fd())
            {
                dev.tracker.set_fn_held(held);
            }
        }
        self.needs_rescan = !self.has_keyboard();
        let next_fn = self
            .fds
            .iter()
            .any(|d| d.is_keyboard && d.tracker.is_fn_held());
        if next_fn != self.fn_held {
            self.fn_held = next_fn;
            Some(next_fn)
        } else {
            None
        }
    }

    /// Returns whether `KEY_FN` is currently held.
    #[must_use]
    pub fn is_fn_held(&self) -> bool {
        self.fn_held
    }

    /// Appends raw file descriptors for all currently watched input devices (for `poll(2)`).
    pub fn poll_fds(&self, out: &mut Vec<RawFd>) {
        out.extend(self.fds.iter().map(|d| d.fd.as_raw_fd()));
    }

    /// Polls all watched keyboards and pointers for `KEY_FN` changes and activity.
    pub fn poll(&mut self) -> KeyboardActivity {
        let ev_size = std::mem::size_of::<RawInputEvent>();
        let mut buf = [0u8; 32 * std::mem::size_of::<RawInputEvent>()];
        let mut combined = KeyboardActivity::default();
        let mut disconnected_any = false;

        self.fds.retain_mut(|dev| {
            let mut file = std::mem::ManuallyDrop::new(unsafe {
                <File as FromRawFd>::from_raw_fd(dev.fd.as_raw_fd())
            });
            loop {
                match file.read(&mut buf) {
                    Ok(0) => {
                        disconnected_any = true;
                        return false;
                    }
                    Ok(n) => {
                        let count = n / ev_size;
                        let mut parsed = [unsafe { std::mem::zeroed::<RawInputEvent>() }; 32];
                        for (idx, dst) in parsed.iter_mut().enumerate().take(count) {
                            *dst = unsafe {
                                std::ptr::read_unaligned(
                                    buf.as_ptr().add(idx * ev_size).cast::<RawInputEvent>(),
                                )
                            };
                        }
                        let batch = &parsed[..count];
                        if dev.is_keyboard {
                            let act = dev.tracker.process_events(batch);
                            combined.any_key_activity |= act.any_key_activity;
                        }
                        if dev.is_pointer {
                            let act = KeyboardStateTracker::process_pointer_events(batch);
                            combined.any_pointer_activity |= act.any_pointer_activity;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        disconnected_any = true;
                        return false;
                    }
                }
            }
        });

        let next_fn = self
            .fds
            .iter()
            .any(|d| d.is_keyboard && d.tracker.is_fn_held());
        if next_fn != self.fn_held {
            self.fn_held = next_fn;
            combined.fn_state_changed = Some(next_fn);
        }
        if disconnected_any {
            self.needs_rescan = true;
        }
        combined
    }
}

fn query_name(fd: RawFd) -> Option<String> {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::ioctl(fd, ioc(2, b'E', 0x06, buf.len()), buf.as_mut_ptr()) };
    if rc < 0 {
        return None;
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..len]).into_owned())
}

fn query_id(fd: RawFd) -> Option<(u16, u16)> {
    let mut id = InputId::default();
    let rc = unsafe { libc::ioctl(fd, ior::<InputId>(b'E', 0x02), &mut id) };
    if rc < 0 {
        return None;
    }
    Some((id.vendor, id.product))
}

fn query_fn_held(fd: RawFd) -> Option<bool> {
    let mut key_bits = [0u8; 96];
    let rc = unsafe {
        libc::ioctl(
            fd,
            ioc(2, b'E', 0x18, key_bits.len()),
            key_bits.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return None;
    }
    Some(has_bit(&key_bits, KEY_FN))
}

fn has_bit(bits: &[u8], code: u16) -> bool {
    let idx = code as usize / 8;
    let bit = 1u8 << (code as usize % 8);
    bits.get(idx).is_some_and(|&b| (b & bit) != 0)
}

fn has_key_capability(fd: RawFd) -> bool {
    let mut ev_bits = [0u8; 8];
    let rc = unsafe { libc::ioctl(fd, ioc(2, b'E', 0x20, ev_bits.len()), ev_bits.as_mut_ptr()) };
    if rc < 0 || !has_bit(&ev_bits, EV_KEY) {
        return false;
    }
    let mut key_bits = [0u8; 96]; // covers up to keycode 767 (> KEY_FN 464)
    let rc = unsafe {
        libc::ioctl(
            fd,
            ioc(2, b'E', 0x20 + EV_KEY as u8, key_bits.len()),
            key_bits.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return false;
    }
    has_bit(&key_bits, KEY_ESC) || has_bit(&key_bits, KEY_FN)
}

fn has_pointer_capability(fd: RawFd) -> bool {
    let mut ev_bits = [0u8; 8];
    let rc = unsafe { libc::ioctl(fd, ioc(2, b'E', 0x20, ev_bits.len()), ev_bits.as_mut_ptr()) };
    if rc < 0 {
        return false;
    }
    if has_bit(&ev_bits, EV_REL) {
        return true;
    }
    if has_bit(&ev_bits, EV_KEY) {
        let mut key_bits = [0u8; 96];
        let rc = unsafe {
            libc::ioctl(
                fd,
                ioc(2, b'E', 0x20 + EV_KEY as u8, key_bits.len()),
                key_bits.as_mut_ptr(),
            )
        };
        if rc >= 0 && (has_bit(&key_bits, BTN_LEFT) || has_bit(&key_bits, BTN_TOOL_FINGER)) {
            return true;
        }
    }
    false
}
