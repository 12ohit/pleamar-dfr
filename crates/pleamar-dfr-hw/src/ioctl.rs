//! Portable Linux `_IO`/`_IOR`/`_IOW`/`_IOWR` ioctl encoding and retry helpers.

use crate::{HwError, Result};
use std::os::fd::RawFd;

const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

#[must_use]
pub const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    let raw = (dir << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | ((size as u32) << IOC_SIZESHIFT);
    raw as libc::Ioctl
}

#[must_use]
pub const fn io(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_NONE, ty, nr, 0)
}

#[must_use]
pub const fn ior<T>(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_READ, ty, nr, std::mem::size_of::<T>())
}

#[must_use]
pub const fn iow<T>(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_WRITE, ty, nr, std::mem::size_of::<T>())
}

#[must_use]
pub const fn iowr<T>(ty: u8, nr: u8) -> libc::Ioctl {
    ioc(IOC_READ | IOC_WRITE, ty, nr, std::mem::size_of::<T>())
}

/// Executes an `ioctl` retrying on `EINTR`.
///
/// # Safety
/// Caller must ensure `fd` is a valid open file descriptor and `arg` matches the
/// kernel ABI expected by `request`.
pub unsafe fn ioctl_retry<T>(
    fd: RawFd,
    request: libc::Ioctl,
    arg: *mut T,
    op: &'static str,
) -> Result<i32> {
    loop {
        let rc = unsafe { libc::ioctl(fd, request, arg) };
        if rc >= 0 {
            return Ok(rc);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(HwError::last_os(op));
    }
}

/// Executes a no-argument `ioctl` retrying on `EINTR`.
///
/// # Safety
/// Caller must ensure `fd` is a valid open file descriptor and `request` takes no pointer argument.
pub unsafe fn ioctl_noarg(fd: RawFd, request: libc::Ioctl, op: &'static str) -> Result<i32> {
    loop {
        let rc = unsafe { libc::ioctl(fd, request) };
        if rc >= 0 {
            return Ok(rc);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(HwError::last_os(op));
    }
}
