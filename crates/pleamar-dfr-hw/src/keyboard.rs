//! Read-only Linux `evdev` keyboard and pointer/trackpad watcher for MacBook
//! `Fn` (`KEY_FN`) state and activity keep-awake / wake events (never grabs exclusively).

use crate::evdev::{EvdevConfig, RawInputEvent, enumerate_event_devices};
use crate::ioctl::{ioc, ior};
use crate::{HwError, Result};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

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

    /// Processes a batch of raw keyboard `input_event`s and returns aggregated [`KeyboardActivity`].
    pub fn process_events(&mut self, events: &[RawInputEvent]) -> KeyboardActivity {
        let mut out = KeyboardActivity::default();
        for ev in events {
            if ev.type_ != EV_KEY {
                continue;
            }
            if ev.value > 0 {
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
                EV_KEY => ev.value > 0,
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
    tracker: KeyboardStateTracker,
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
            tracker: KeyboardStateTracker::default(),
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

    /// Scans `input_dir` for newly attached matching keyboards/pointers, returning newly opened devices.
    pub fn rescan(&mut self) -> Vec<(PathBuf, String)> {
        let Ok(candidates) = enumerate_event_devices(&self.input_dir) else {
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
                added.push((path.clone(), name.clone()));
                self.fds.push(WatchedInput {
                    path,
                    name,
                    is_keyboard,
                    is_pointer,
                    fd,
                });
            }
        }
        self.needs_rescan = !self.has_keyboard();
        added
    }

    /// Returns whether `KEY_FN` is currently held.
    #[must_use]
    pub fn is_fn_held(&self) -> bool {
        self.tracker.is_fn_held()
    }

    /// Polls all watched keyboards and pointers for `KEY_FN` changes and activity.
    pub fn poll(&mut self) -> KeyboardActivity {
        let ev_size = std::mem::size_of::<RawInputEvent>();
        let mut buf = [0u8; 32 * std::mem::size_of::<RawInputEvent>()];
        let mut combined = KeyboardActivity::default();
        let mut disconnected_any = false;

        let tracker = &mut self.tracker;
        self.fds.retain(|dev| {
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
                        let mut parsed = Vec::with_capacity(count);
                        for idx in 0..count {
                            let ev = unsafe {
                                std::ptr::read_unaligned(
                                    buf.as_ptr().add(idx * ev_size).cast::<RawInputEvent>(),
                                )
                            };
                            parsed.push(ev);
                        }
                        if dev.is_keyboard {
                            let act = tracker.process_events(&parsed);
                            combined.any_key_activity |= act.any_key_activity;
                            if act.fn_state_changed.is_some() {
                                combined.fn_state_changed = act.fn_state_changed;
                            }
                        }
                        if dev.is_pointer {
                            let act = KeyboardStateTracker::process_pointer_events(&parsed);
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

        if disconnected_any {
            self.needs_rescan = true;
            if !self.has_keyboard() && self.tracker.fn_held {
                self.tracker.fn_held = false;
                combined.fn_state_changed = Some(false);
            }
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
