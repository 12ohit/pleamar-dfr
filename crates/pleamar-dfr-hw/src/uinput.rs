//! Linux `/dev/uinput` persistent virtual keyboard for emitting Touch Bar
//! `Esc`, `F1–F24`, media, brightness, and custom shortcut key events.

use crate::ioctl::{io, iow};
use crate::{HwError, Result};
use pleamar_dfr_hal::{KeyAction, KeyCode, KeyEmitter};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;

const UINPUT_IOCTL_BASE: u8 = b'U';
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const SYN_REPORT: u16 = 0;
const BUS_VIRTUAL: u16 = 0x06;

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [libc::c_char; 80],
    ff_effects_max: u32,
}

/// Maps a HAL [`KeyCode`] to its Linux `KEY_*` evdev code (`input-event-codes.h`).
#[must_use]
pub const fn key_code_to_linux(key: KeyCode) -> u16 {
    match key {
        KeyCode::Esc => 1,
        KeyCode::Function(1) => 59,
        KeyCode::Function(2) => 60,
        KeyCode::Function(3) => 61,
        KeyCode::Function(4) => 62,
        KeyCode::Function(5) => 63,
        KeyCode::Function(6) => 64,
        KeyCode::Function(7) => 65,
        KeyCode::Function(8) => 66,
        KeyCode::Function(9) => 67,
        KeyCode::Function(10) => 68,
        KeyCode::Function(11) => 87,
        KeyCode::Function(12) => 88,
        KeyCode::Function(n @ 13..=24) => 183 + (n - 13) as u16,
        KeyCode::Function(_) => 0,
        KeyCode::LeftCtrl => 29,
        KeyCode::LeftShift => 42,
        KeyCode::LeftAlt => 56,
        KeyCode::Mute => 113,
        KeyCode::VolumeDown => 114,
        KeyCode::VolumeUp => 115,
        KeyCode::LeftMeta => 125,
        KeyCode::NextTrack => 163,
        KeyCode::PlayPause => 164,
        KeyCode::PreviousTrack => 165,
        KeyCode::BrightnessDown => 224,
        KeyCode::BrightnessUp => 225,
        KeyCode::KbdIllumDown => 229,
        KeyCode::KbdIllumUp => 230,
        KeyCode::RawEvdev(code) => code,
    }
}

/// Builds the `(type, code, value)` evdev write sequence for a key action.
#[must_use]
pub fn build_key_sequence(linux_code: u16, action: KeyAction) -> Vec<(u16, u16, i32)> {
    match action {
        KeyAction::Press => vec![(EV_KEY, linux_code, 1), (EV_SYN, SYN_REPORT, 0)],
        KeyAction::Release => vec![(EV_KEY, linux_code, 0), (EV_SYN, SYN_REPORT, 0)],
        KeyAction::Tap => vec![
            (EV_KEY, linux_code, 1),
            (EV_SYN, SYN_REPORT, 0),
            (EV_KEY, linux_code, 0),
            (EV_SYN, SYN_REPORT, 0),
        ],
    }
}

/// Persistent `/dev/uinput` virtual keyboard emitter.
pub struct UinputKeyEmitter {
    file: File,
}

impl UinputKeyEmitter {
    /// Opens `/dev/uinput` and registers a virtual keyboard supporting all Touch Bar keys.
    pub fn open() -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open("/dev/uinput")?;
        let raw_fd = file.as_raw_fd();

        enable_evbit(raw_fd, EV_KEY)?;
        for code in all_supported_keycodes() {
            enable_keybit(raw_fd, code)?;
        }

        let mut setup = UinputSetup {
            id: InputId {
                bustype: BUS_VIRTUAL,
                vendor: 0x05ac,
                product: 0xdf01,
                version: 1,
            },
            name: [0; 80],
            ff_effects_max: 0,
        };
        let label = b"pleamar-dfr virtual keyboard";
        for (dst, &byte) in setup.name.iter_mut().zip(label.iter()) {
            *dst = byte as libc::c_char;
        }

        let rc = unsafe { libc::ioctl(raw_fd, iow::<UinputSetup>(UINPUT_IOCTL_BASE, 3), &setup) };
        if rc < 0 {
            return Err(HwError::last_os("UI_DEV_SETUP"));
        }

        let rc = unsafe { libc::ioctl(raw_fd, io(UINPUT_IOCTL_BASE, 1)) };
        if rc < 0 {
            return Err(HwError::last_os("UI_DEV_CREATE"));
        }

        Ok(Self { file })
    }

    fn write_events(&mut self, events: &[(u16, u16, i32)]) -> Result<()> {
        let mut bytes = Vec::with_capacity(events.len() * std::mem::size_of::<libc::input_event>());
        for &(ty, code, value) in events {
            let ev = libc::input_event {
                time: libc::timeval {
                    tv_sec: 0,
                    tv_usec: 0,
                },
                type_: ty,
                code,
                value,
            };
            let slice = unsafe {
                std::slice::from_raw_parts(
                    (&raw const ev).cast::<u8>(),
                    std::mem::size_of::<libc::input_event>(),
                )
            };
            bytes.extend_from_slice(slice);
        }
        self.file.write_all(&bytes)?;
        Ok(())
    }
}

impl Drop for UinputKeyEmitter {
    fn drop(&mut self) {
        let _ = unsafe { libc::ioctl(self.file.as_raw_fd(), io(UINPUT_IOCTL_BASE, 2)) };
    }
}

impl KeyEmitter for UinputKeyEmitter {
    fn emit_key(&mut self, key: KeyCode, action: KeyAction) -> pleamar_dfr_hal::Result<()> {
        let code = key_code_to_linux(key);
        if code == 0 {
            return Err(pleamar_dfr_hal::HalError::InvalidValue(format!(
                "unsupported KeyCode: {key:?}"
            )));
        }
        let seq = build_key_sequence(code, action);
        self.write_events(&seq)?;
        Ok(())
    }
}

fn enable_evbit(fd: RawFd, bit: u16) -> Result<()> {
    let rc = unsafe {
        libc::ioctl(
            fd,
            iow::<libc::c_int>(UINPUT_IOCTL_BASE, 100),
            libc::c_int::from(bit),
        )
    };
    if rc < 0 {
        return Err(HwError::last_os("UI_SET_EVBIT"));
    }
    Ok(())
}

fn enable_keybit(fd: RawFd, key: u16) -> Result<()> {
    let rc = unsafe {
        libc::ioctl(
            fd,
            iow::<libc::c_int>(UINPUT_IOCTL_BASE, 101),
            libc::c_int::from(key),
        )
    };
    if rc < 0 {
        return Err(HwError::last_os("UI_SET_KEYBIT"));
    }
    Ok(())
}

fn all_supported_keycodes() -> Vec<u16> {
    let mut keys = vec![
        key_code_to_linux(KeyCode::Esc),
        key_code_to_linux(KeyCode::LeftCtrl),
        key_code_to_linux(KeyCode::LeftShift),
        key_code_to_linux(KeyCode::LeftAlt),
        key_code_to_linux(KeyCode::LeftMeta),
        key_code_to_linux(KeyCode::Mute),
        key_code_to_linux(KeyCode::VolumeDown),
        key_code_to_linux(KeyCode::VolumeUp),
        key_code_to_linux(KeyCode::PreviousTrack),
        key_code_to_linux(KeyCode::PlayPause),
        key_code_to_linux(KeyCode::NextTrack),
        key_code_to_linux(KeyCode::BrightnessDown),
        key_code_to_linux(KeyCode::BrightnessUp),
        key_code_to_linux(KeyCode::KbdIllumDown),
        key_code_to_linux(KeyCode::KbdIllumUp),
    ];
    for f in 1..=24 {
        keys.push(key_code_to_linux(KeyCode::Function(f)));
    }
    // Also register standard printable/shortcut keys (1..=248) so `RawEvdev` works out-of-the-box.
    for code in 1u16..=248 {
        if !keys.contains(&code) {
            keys.push(code);
        }
    }
    keys
}
