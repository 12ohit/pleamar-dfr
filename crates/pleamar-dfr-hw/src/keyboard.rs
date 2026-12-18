//! Read-only Linux `evdev` keyboard watcher for MacBook `Fn` (`KEY_FN`) state
//! and keyboard-activity wake events (never grabs the keyboard exclusively).

use crate::evdev::{RawInputEvent, enumerate_event_devices};
use crate::ioctl::ioc;
use crate::{HwError, Result};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const EV_KEY: u16 = 0x01;
const KEY_ESC: u16 = 1;
const KEY_FN: u16 = 0x1d0; // 464 in input-event-codes.h

/// Summary of events observed on a non-grabbed keyboard `poll()` pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyboardActivity {
    /// `true` if any key press or repeat was observed (used to wake OLED backlight).
    pub any_key_activity: bool,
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

/// Stateful parser tracking `KEY_FN` transitions and key activity across `input_event`s.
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

    /// Processes a batch of raw `input_event`s and returns aggregated [`KeyboardActivity`].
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
}

/// Non-blocking, read-only watcher across local keyboard `evdev` devices.
pub struct KeyboardMonitor {
    fds: Vec<(PathBuf, OwnedFd)>,
    tracker: KeyboardStateTracker,
}

impl KeyboardMonitor {
    /// Discovers physical keyboard `/dev/input/event*` nodes (read-only, no `EVIOCGRAB`).
    pub fn open_all() -> Result<Self> {
        let candidates = enumerate_event_devices(Path::new("/dev/input"))?;
        let mut fds = Vec::new();
        for path in candidates {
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
            if matches_keyboard_input(&name, has_key_capability(raw_fd)) {
                fds.push((path, fd));
            }
        }
        if fds.is_empty() {
            return Err(HwError::DeviceNotFound(
                "no physical keyboard evdev nodes found".into(),
            ));
        }
        Ok(Self {
            fds,
            tracker: KeyboardStateTracker::default(),
        })
    }

    /// Returns whether `KEY_FN` is currently held.
    #[must_use]
    pub fn is_fn_held(&self) -> bool {
        self.tracker.is_fn_held()
    }

    /// Polls all watched keyboards for `KEY_FN` changes and general key activity.
    pub fn poll(&mut self) -> KeyboardActivity {
        let ev_size = std::mem::size_of::<RawInputEvent>();
        let mut buf = [0u8; 32 * std::mem::size_of::<RawInputEvent>()];
        let mut combined = KeyboardActivity::default();

        for (_, fd) in &self.fds {
            let mut file = std::mem::ManuallyDrop::new(unsafe {
                <File as FromRawFd>::from_raw_fd(fd.as_raw_fd())
            });
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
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
                        let act = self.tracker.process_events(&parsed);
                        combined.any_key_activity |= act.any_key_activity;
                        if act.fn_state_changed.is_some() {
                            combined.fn_state_changed = act.fn_state_changed;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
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

fn has_key_capability(fd: RawFd) -> bool {
    let mut ev_bits = [0u8; 8];
    let rc = unsafe { libc::ioctl(fd, ioc(2, b'E', 0x20, ev_bits.len()), ev_bits.as_mut_ptr()) };
    if rc < 0 || (ev_bits[EV_KEY as usize / 8] & (1 << (EV_KEY as usize % 8))) == 0 {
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
    let has_esc = (key_bits[KEY_ESC as usize / 8] & (1 << (KEY_ESC as usize % 8))) != 0;
    let has_fn = (key_bits[KEY_FN as usize / 8] & (1 << (KEY_FN as usize % 8))) != 0;
    has_esc || has_fn
}
