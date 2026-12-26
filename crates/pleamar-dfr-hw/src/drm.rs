//! Linux DRM/KMS discovery and double-buffered dumb-buffer scanout
//! supporting `appletbdrm` (Intel T1/T2) and `adp` (Apple Silicon Asahi).

use crate::ioctl::{io, ioctl_noarg, ioctl_retry, iowr};
use crate::{HwError, Result};
use pleamar_dfr_hal::{
    DisplayBackend, DisplayGeometry, FrameSlice, HalError, Orientation, PixelFormat,
};
use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const DRM_IOCTL_BASE: u8 = b'd';
const DRM_MODE_CONNECTED: u32 = 1;
const DRM_MODE_TYPE_PREFERRED: u32 = 1 << 3;
const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const DRM_MODE_PAGE_FLIP_EVENT: u32 = 0x01;
const DRM_EVENT_FLIP_COMPLETE: u32 = 0x02;

#[repr(C)]
#[derive(Default)]
struct DrmVersion {
    version_major: i32,
    version_minor: i32,
    version_patchlevel: i32,
    name_len: usize,
    name: *mut libc::c_char,
    date_len: usize,
    date: *mut libc::c_char,
    desc_len: usize,
    desc: *mut libc::c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DrmModeModeInfo {
    clock: u32,
    hdisplay: u16,
    hsync_start: u16,
    hsync_end: u16,
    htotal: u16,
    hskew: u16,
    vdisplay: u16,
    vsync_start: u16,
    vsync_end: u16,
    vtotal: u16,
    vscan: u16,
    vrefresh: u32,
    flags: u32,
    ty: u32,
    name: [libc::c_char; 32],
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCardRes {
    fb_id_ptr: u64,
    crtc_id_ptr: u64,
    connector_id_ptr: u64,
    encoder_id_ptr: u64,
    count_fbs: u32,
    count_crtcs: u32,
    count_connectors: u32,
    count_encoders: u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetEncoder {
    encoder_id: u32,
    encoder_type: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCrtc {
    set_connectors_ptr: u64,
    count_connectors: u32,
    crtc_id: u32,
    fb_id: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    mode_valid: u32,
    mode: DrmModeModeInfo,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeMapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeDestroyDumb {
    handle: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeFbCmd2 {
    fb_id: u32,
    width: u32,
    height: u32,
    pixel_format: u32,
    flags: u32,
    handles: [u32; 4],
    pitches: [u32; 4],
    offsets: [u32; 4],
    modifier: [u64; 4],
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCrtcPageFlip {
    crtc_id: u32,
    fb_id: u32,
    flags: u32,
    reserved: u32,
    user_data: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DrmClipRect {
    x1: u16,
    y1: u16,
    x2: u16,
    y2: u16,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeFbDirtyCmd {
    fb_id: u32,
    flags: u32,
    color: u32,
    num_clips: u32,
    clips_ptr: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DrmEventVblank {
    ty: u32,
    length: u32,
    user_data: u64,
    tv_sec: u32,
    tv_usec: u32,
    sequence: u32,
    crtc_id: u32,
}

/// Summary metadata for the bound Touch Bar DRM connector/mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrmModeInfo {
    pub card_path: PathBuf,
    pub driver_name: String,
    pub connector_id: u32,
    pub crtc_id: u32,
    pub width: u32,
    pub height: u32,
    pub vrefresh: u32,
}

/// Configuration for [`DrmDisplayBackend`].
#[derive(Debug, Clone)]
pub struct DrmConfig {
    /// Explicit `/dev/dri/cardN` path; when `None`, scans `/dev/dri/card*` for matching drivers.
    pub card_path: Option<PathBuf>,
    /// DRM driver names recognized as Touch Bar outputs (case-insensitive).
    pub driver_allowlist: Vec<String>,
    /// Optional explicit orientation override; when `None`, inferred from panel aspect ratio.
    pub orientation_override: Option<Orientation>,
    /// Attempt `DRM_IOCTL_MODE_DIRTYFB` after writing each frame (`true` recommended for `appletbdrm`).
    pub use_dirtyfb: bool,
}

impl Default for DrmConfig {
    fn default() -> Self {
        Self {
            card_path: None,
            driver_allowlist: vec!["appletbdrm".to_owned(), "adp".to_owned()],
            orientation_override: None,
            use_dirtyfb: true,
        }
    }
}

/// Returns `true` if `driver_name` is a known MacBook Touch Bar DRM driver.
#[must_use]
pub fn is_touchbar_drm_driver(driver_name: &str, allowlist: &[String]) -> bool {
    let lower = driver_name.trim().to_ascii_lowercase();
    allowlist.iter().any(|d| d.eq_ignore_ascii_case(&lower))
}

/// Infers the clockwise rotation needed to turn a horizontal logical scene into
/// the DRM panel's native `(mode_w, mode_h)` dimensions.
#[must_use]
pub fn infer_orientation(
    mode_w: u32,
    mode_h: u32,
    override_rot: Option<Orientation>,
) -> Orientation {
    if let Some(rot) = override_rot {
        return rot;
    }
    if mode_w < mode_h {
        // Portrait hardware scanout (e.g. 60x2170 or 64x2008) needs 90° CW rotation.
        Orientation::Deg90
    } else {
        Orientation::Deg0
    }
}

/// Enumerates `/dev/dri/card*` paths sorted numerically by card index.
pub fn enumerate_dri_cards(dri_dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(dri_dir)
        .map_err(|e| HwError::DeviceNotFound(format!("cannot read {}: {e}", dri_dir.display())))?;
    let mut cards: Vec<(u32, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(num_str) = name_str.strip_prefix("card")
            && let Ok(idx) = num_str.parse::<u32>()
        {
            cards.push((idx, entry.path()));
        }
    }
    cards.sort_by_key(|(idx, _)| *idx);
    Ok(cards.into_iter().map(|(_, p)| p).collect())
}

struct DumbBuffer {
    handle: u32,
    fb_id: u32,
    pitch: u32,
    size: usize,
    map_ptr: *mut u8,
}

// SAFETY: `map_ptr` points to a kernel-owned dumb buffer mmap exclusively controlled
// by `DrmDisplayBackend`, which requires `&mut self` for all writes and unmaps on Drop.
unsafe impl Send for DumbBuffer {}

struct DrmActive {
    fd: OwnedFd,
    mode_info: DrmModeInfo,
    raw_mode: DrmModeModeInfo,
    buffers: [DumbBuffer; 2],
    front: usize,
    use_page_flip: bool,
}

impl Drop for DrmActive {
    fn drop(&mut self) {
        let raw_fd = self.fd.as_raw_fd();
        let placeholder = DumbBuffer {
            handle: 0,
            fb_id: 0,
            pitch: 0,
            size: 0,
            map_ptr: std::ptr::null_mut(),
        };
        let b0 = std::mem::replace(&mut self.buffers[0], placeholder);
        let placeholder2 = DumbBuffer {
            handle: 0,
            fb_id: 0,
            pitch: 0,
            size: 0,
            map_ptr: std::ptr::null_mut(),
        };
        let b1 = std::mem::replace(&mut self.buffers[1], placeholder2);
        destroy_dumb_fb(raw_fd, b0);
        destroy_dumb_fb(raw_fd, b1);
        let _ = unsafe { ioctl_noarg(raw_fd, io(DRM_IOCTL_BASE, 0x1f), "DRM_IOCTL_DROP_MASTER") };
    }
}

/// Linux DRM/KMS double-buffered dumb-buffer display backend.
pub struct DrmDisplayBackend {
    config: DrmConfig,
    geometry: DisplayGeometry,
    active: Option<DrmActive>,
}

impl DrmDisplayBackend {
    /// Discovers the Touch Bar DRM device, acquires master, sets the active mode,
    /// and allocates double-buffered XRGB8888 dumb buffers.
    pub fn open(config: DrmConfig) -> Result<Self> {
        let (active, geometry) = Self::open_active(&config)?;
        Ok(Self {
            config,
            geometry,
            active: Some(active),
        })
    }

    /// Creates a dormant [`DrmDisplayBackend`] without failing when the Touch Bar
    /// DRM device has not probed yet; call [`Self::reacquire`] to attach later.
    #[must_use]
    pub fn open_dormant(config: DrmConfig) -> Self {
        let mut geometry = DisplayGeometry::macbook_intel_2170x60();
        if let Some(rot) = config.orientation_override {
            geometry.native_orientation = rot;
        }
        Self {
            config,
            geometry,
            active: None,
        }
    }

    /// Opens the Touch Bar DRM device if present, or returns a dormant backend so
    /// the daemon can recover once the kernel driver finishes probing.
    #[must_use]
    pub fn open_or_dormant(config: DrmConfig) -> Self {
        match Self::open(config.clone()) {
            Ok(backend) => backend,
            Err(_) => Self::open_dormant(config),
        }
    }

    /// Returns `true` if a DRM device and dumb buffers are currently acquired.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Returns metadata for the bound DRM connector and CRTC when active.
    #[must_use]
    pub fn mode_info(&self) -> Option<&DrmModeInfo> {
        self.active.as_ref().map(|a| &a.mode_info)
    }

    /// Releases dumb buffers, drops DRM master, and closes the DRM file descriptor.
    pub fn release_device(&mut self) {
        self.active = None;
    }

    /// Drops current DRM resources and re-discovers/re-initializes the panel
    /// (used after suspend/resume or USB/BCE bus reset).
    pub fn reacquire(&mut self) -> Result<()> {
        self.release_device();
        let (active, geometry) = Self::open_active(&self.config)?;
        self.geometry = geometry;
        self.active = Some(active);
        Ok(())
    }

    fn open_active(config: &DrmConfig) -> Result<(DrmActive, DisplayGeometry)> {
        let candidates = match &config.card_path {
            Some(path) => vec![path.clone()],
            None => enumerate_dri_cards(Path::new("/dev/dri"))?,
        };
        if candidates.is_empty() {
            return Err(HwError::DeviceNotFound(
                "no /dev/dri/card* devices found".into(),
            ));
        }

        for card_path in candidates {
            let Ok(file) = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_CLOEXEC)
                .open(&card_path)
            else {
                continue;
            };
            let owned: OwnedFd = file.into();
            let driver = query_driver_name(owned.as_raw_fd()).unwrap_or_default();
            if config.card_path.is_none()
                && !is_touchbar_drm_driver(&driver, &config.driver_allowlist)
            {
                continue;
            }
            if let Ok(res) = Self::init_on_fd(config, owned, card_path, driver) {
                return Ok(res);
            }
        }

        Err(HwError::DeviceNotFound(format!(
            "no matching Touch Bar DRM card found (drivers: {:?})",
            config.driver_allowlist
        )))
    }

    fn init_on_fd(
        config: &DrmConfig,
        fd: OwnedFd,
        card_path: PathBuf,
        driver_name: String,
    ) -> Result<(DrmActive, DisplayGeometry)> {
        let raw_fd = fd.as_raw_fd();
        unsafe { ioctl_noarg(raw_fd, io(DRM_IOCTL_BASE, 0x1e), "DRM_IOCTL_SET_MASTER") }?;

        let (connector_id, crtc_id, raw_mode) = select_connector_and_crtc(raw_fd)?;
        let phys_w = u32::from(raw_mode.hdisplay);
        let phys_h = u32::from(raw_mode.vdisplay);
        if phys_w == 0 || phys_h == 0 {
            return Err(HwError::DeviceNotFound(
                "DRM mode has zero dimensions".into(),
            ));
        }

        let buf0 = create_dumb_fb(raw_fd, phys_w, phys_h)?;
        let buf1 = match create_dumb_fb(raw_fd, phys_w, phys_h) {
            Ok(b) => b,
            Err(e) => {
                destroy_dumb_fb(raw_fd, buf0);
                return Err(e);
            }
        };

        if let Err(e) = set_crtc(raw_fd, crtc_id, buf0.fb_id, connector_id, raw_mode) {
            destroy_dumb_fb(raw_fd, buf0);
            destroy_dumb_fb(raw_fd, buf1);
            return Err(e);
        }

        let orientation = infer_orientation(phys_w, phys_h, config.orientation_override);
        let (logical_width, logical_height) = if orientation.swaps_axes() {
            (phys_h, phys_w)
        } else {
            (phys_w, phys_h)
        };

        let geometry = DisplayGeometry {
            logical_width,
            logical_height,
            native_orientation: orientation,
            pixel_format: PixelFormat::Xrgb8888,
        };
        let active = DrmActive {
            fd,
            mode_info: DrmModeInfo {
                card_path,
                driver_name,
                connector_id,
                crtc_id,
                width: phys_w,
                height: phys_h,
                vrefresh: raw_mode.vrefresh,
            },
            raw_mode,
            buffers: [buf0, buf1],
            front: 0,
            use_page_flip: true,
        };
        Ok((active, geometry))
    }
}

impl DisplayBackend for DrmDisplayBackend {
    fn geometry(&self) -> DisplayGeometry {
        self.geometry
    }

    fn driver_name(&self) -> Option<&str> {
        self.active
            .as_ref()
            .map(|a| a.mode_info.driver_name.as_str())
    }

    fn is_active(&self) -> bool {
        self.active.is_some()
    }

    fn release_device(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.release_device();
        Ok(())
    }

    fn reacquire(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.reacquire().map_err(HalError::from)
    }

    fn present_frame(&mut self, frame: FrameSlice<'_>) -> pleamar_dfr_hal::Result<()> {
        let (pw, ph) = self.geometry.physical_dimensions();
        if (frame.width, frame.height) != (pw, ph) {
            return Err(HalError::DimensionMismatch {
                expected: (pw, ph),
                actual: (frame.width, frame.height),
            });
        }
        if frame.format != PixelFormat::Xrgb8888 {
            return Err(HalError::InvalidValue(format!(
                "DRM backend requires Xrgb8888, got {:?}",
                frame.format
            )));
        }
        let expected_len = pw as usize * ph as usize * 4;
        if frame.data.len() != expected_len {
            return Err(HalError::InvalidBufferSize {
                expected: expected_len,
                actual: frame.data.len(),
            });
        }

        let Some(active) = self.active.as_mut() else {
            return Err(HalError::Disconnected(
                "DRM display device is not attached".into(),
            ));
        };

        let back_idx = 1 - active.front;
        let back = &mut active.buffers[back_idx];
        let src_stride = pw as usize * 4;
        let dst_stride = back.pitch as usize;

        // SAFETY: `back.map_ptr` is mapped for `back.size >= dst_stride * ph` bytes.
        unsafe {
            if dst_stride == src_stride {
                std::ptr::copy_nonoverlapping(frame.data.as_ptr(), back.map_ptr, expected_len);
            } else {
                for y in 0..ph as usize {
                    std::ptr::copy_nonoverlapping(
                        frame.data.as_ptr().add(y * src_stride),
                        back.map_ptr.add(y * dst_stride),
                        src_stride,
                    );
                }
            }
        }

        let raw_fd = active.fd.as_raw_fd();
        let fb_id = back.fb_id;

        if self.config.use_dirtyfb {
            let clip = match frame.dirty_rect {
                Some([x, y, w, h]) if w > 0 && h > 0 => Some(DrmClipRect {
                    x1: x.min(pw) as u16,
                    y1: y.min(ph) as u16,
                    x2: x.saturating_add(w).min(pw) as u16,
                    y2: y.saturating_add(h).min(ph) as u16,
                }),
                Some(_) => None,
                None => Some(DrmClipRect {
                    x1: 0,
                    y1: 0,
                    x2: pw as u16,
                    y2: ph as u16,
                }),
            };
            if let Some(clip) = clip
                && clip.x1 < clip.x2
                && clip.y1 < clip.y2
                && let Err(e) = dirty_fb(raw_fd, fb_id, clip)
                && e.is_recoverable_disconnect()
            {
                self.active = None;
                return Err(e.into());
            }
        }

        if active.use_page_flip {
            match page_flip(raw_fd, active.mode_info.crtc_id, fb_id) {
                Ok(()) => {
                    wait_flip_complete(raw_fd, fb_id, 100);
                    active.front = back_idx;
                    return Ok(());
                }
                Err(HwError::Os {
                    errno: libc::EINVAL | libc::ENOTSUP | libc::ENOSYS,
                    ..
                }) => {
                    active.use_page_flip = false;
                }
                Err(HwError::Os {
                    errno: libc::EBUSY, ..
                }) => {
                    // A prior page flip may still be in flight after timeout; drain briefly and
                    // retry once before falling back to synchronous SETCRTC for this frame.
                    wait_flip_complete(raw_fd, 0, 25);
                    if page_flip(raw_fd, active.mode_info.crtc_id, fb_id).is_ok() {
                        wait_flip_complete(raw_fd, fb_id, 100);
                        active.front = back_idx;
                        return Ok(());
                    }
                }
                Err(HwError::Os {
                    errno: libc::EACCES | libc::EPERM,
                    ..
                }) => {
                    if unsafe {
                        ioctl_noarg(raw_fd, io(DRM_IOCTL_BASE, 0x1e), "DRM_IOCTL_SET_MASTER")
                    }
                    .is_ok()
                        && page_flip(raw_fd, active.mode_info.crtc_id, fb_id).is_ok()
                    {
                        wait_flip_complete(raw_fd, fb_id, 100);
                        active.front = back_idx;
                        return Ok(());
                    }
                    self.active = None;
                    return Err(HalError::Disconnected(
                        "DRM master lost during page_flip".into(),
                    ));
                }
                Err(e) => {
                    if e.is_recoverable_disconnect() {
                        self.active = None;
                    }
                    return Err(e.into());
                }
            }
        }

        if let Err(e) = set_crtc(
            raw_fd,
            active.mode_info.crtc_id,
            fb_id,
            active.mode_info.connector_id,
            active.raw_mode,
        ) {
            if matches!(
                e,
                HwError::Os {
                    errno: libc::EACCES | libc::EPERM,
                    ..
                }
            ) {
                if unsafe { ioctl_noarg(raw_fd, io(DRM_IOCTL_BASE, 0x1e), "DRM_IOCTL_SET_MASTER") }
                    .is_ok()
                    && set_crtc(
                        raw_fd,
                        active.mode_info.crtc_id,
                        fb_id,
                        active.mode_info.connector_id,
                        active.raw_mode,
                    )
                    .is_ok()
                {
                    active.front = back_idx;
                    return Ok(());
                }
                self.active = None;
                return Err(HalError::Disconnected(
                    "DRM master lost during set_crtc".into(),
                ));
            }
            if e.is_recoverable_disconnect() {
                self.active = None;
            }
            return Err(e.into());
        }
        active.front = back_idx;
        Ok(())
    }
}

fn query_driver_name(fd: RawFd) -> Result<String> {
    let mut ver = DrmVersion::default();
    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmVersion>(DRM_IOCTL_BASE, 0x00),
            &mut ver,
            "DRM_IOCTL_VERSION",
        )
    }?;
    let mut name_buf = vec![0u8; ver.name_len + 1];
    ver.name = name_buf.as_mut_ptr().cast();
    ver.date_len = 0;
    ver.desc_len = 0;
    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmVersion>(DRM_IOCTL_BASE, 0x00),
            &mut ver,
            "DRM_IOCTL_VERSION",
        )
    }?;
    let cstr = CStr::from_bytes_until_nul(&name_buf)
        .map_err(|_| HwError::DeviceNotFound("non-NUL DRM driver name".into()))?;
    Ok(cstr.to_string_lossy().into_owned())
}

fn select_connector_and_crtc(fd: RawFd) -> Result<(u32, u32, DrmModeModeInfo)> {
    let mut res = DrmModeCardRes::default();
    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeCardRes>(DRM_IOCTL_BASE, 0xA0),
            &mut res,
            "DRM_IOCTL_MODE_GETRESOURCES",
        )
    }?;
    let mut crtcs = vec![0u32; res.count_crtcs as usize];
    let mut connectors = vec![0u32; res.count_connectors as usize];
    let mut encoders = vec![0u32; res.count_encoders as usize];
    let mut fbs = vec![0u32; res.count_fbs as usize];
    res.crtc_id_ptr = crtcs.as_mut_ptr() as u64;
    res.connector_id_ptr = connectors.as_mut_ptr() as u64;
    res.encoder_id_ptr = encoders.as_mut_ptr() as u64;
    res.fb_id_ptr = fbs.as_mut_ptr() as u64;

    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeCardRes>(DRM_IOCTL_BASE, 0xA0),
            &mut res,
            "DRM_IOCTL_MODE_GETRESOURCES",
        )
    }?;

    let active_crtcs = &crtcs[..(res.count_crtcs as usize).min(crtcs.len())];
    let active_connectors = &connectors[..(res.count_connectors as usize).min(connectors.len())];

    for &conn_id in active_connectors {
        if conn_id == 0 {
            continue;
        }
        let mut conn = DrmModeGetConnector {
            connector_id: conn_id,
            ..Default::default()
        };
        unsafe {
            ioctl_retry(
                fd,
                iowr::<DrmModeGetConnector>(DRM_IOCTL_BASE, 0xA7),
                &mut conn,
                "DRM_IOCTL_MODE_GETCONNECTOR",
            )
        }?;
        if conn.connection != DRM_MODE_CONNECTED || conn.count_modes == 0 {
            continue;
        }
        let mut modes = vec![DrmModeModeInfo::default(); conn.count_modes as usize];
        let mut conn_encoders = vec![0u32; conn.count_encoders as usize];
        let mut props = vec![0u32; conn.count_props as usize];
        let mut prop_vals = vec![0u64; conn.count_props as usize];
        conn.modes_ptr = modes.as_mut_ptr() as u64;
        conn.encoders_ptr = conn_encoders.as_mut_ptr() as u64;
        conn.props_ptr = props.as_mut_ptr() as u64;
        conn.prop_values_ptr = prop_vals.as_mut_ptr() as u64;

        unsafe {
            ioctl_retry(
                fd,
                iowr::<DrmModeGetConnector>(DRM_IOCTL_BASE, 0xA7),
                &mut conn,
                "DRM_IOCTL_MODE_GETCONNECTOR",
            )
        }?;
        let active_modes = &modes[..(conn.count_modes as usize).min(modes.len())];
        let active_encoders =
            &conn_encoders[..(conn.count_encoders as usize).min(conn_encoders.len())];

        let chosen_mode = active_modes
            .iter()
            .copied()
            .find(|m| (m.ty & DRM_MODE_TYPE_PREFERRED) != 0)
            .or_else(|| active_modes.first().copied())
            .ok_or_else(|| HwError::DeviceNotFound("connector reported no modes".into()))?;

        let crtc_id = resolve_crtc(fd, conn.encoder_id, active_encoders, active_crtcs)?;
        return Ok((conn_id, crtc_id, chosen_mode));
    }

    Err(HwError::DeviceNotFound(
        "no connected DRM connector with valid modes found".into(),
    ))
}

fn resolve_crtc(
    fd: RawFd,
    active_encoder_id: u32,
    conn_encoders: &[u32],
    crtcs: &[u32],
) -> Result<u32> {
    if active_encoder_id != 0 {
        let mut enc = DrmModeGetEncoder {
            encoder_id: active_encoder_id,
            ..Default::default()
        };
        if unsafe {
            ioctl_retry(
                fd,
                iowr::<DrmModeGetEncoder>(DRM_IOCTL_BASE, 0xA6),
                &mut enc,
                "DRM_IOCTL_MODE_GETENCODER",
            )
        }
        .is_ok()
            && enc.crtc_id != 0
        {
            return Ok(enc.crtc_id);
        }
    }

    for &enc_id in conn_encoders {
        let mut enc = DrmModeGetEncoder {
            encoder_id: enc_id,
            ..Default::default()
        };
        if unsafe {
            ioctl_retry(
                fd,
                iowr::<DrmModeGetEncoder>(DRM_IOCTL_BASE, 0xA6),
                &mut enc,
                "DRM_IOCTL_MODE_GETENCODER",
            )
        }
        .is_err()
        {
            continue;
        }
        for (idx, &crtc_id) in crtcs.iter().enumerate() {
            if idx < 32 && (enc.possible_crtcs & (1u32 << idx)) != 0 {
                return Ok(crtc_id);
            }
        }
    }

    Err(HwError::DeviceNotFound(
        "no compatible CRTC for connector".into(),
    ))
}

fn create_dumb_fb(fd: RawFd, width: u32, height: u32) -> Result<DumbBuffer> {
    let mut create = DrmModeCreateDumb {
        width,
        height,
        bpp: 32,
        ..Default::default()
    };
    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeCreateDumb>(DRM_IOCTL_BASE, 0xB2),
            &mut create,
            "DRM_IOCTL_MODE_CREATE_DUMB",
        )
    }?;

    let min_pitch = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| HwError::DeviceNotFound("DRM dumb buffer pitch overflow".into()))?;
    let required_size = (create.pitch as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| HwError::DeviceNotFound("DRM dumb buffer size overflow".into()))?;
    if (create.pitch as usize) < min_pitch || (create.size as usize) < required_size {
        let mut destroy = DrmModeDestroyDumb {
            handle: create.handle,
        };
        let _ = unsafe {
            ioctl_retry(
                fd,
                iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4),
                &mut destroy,
                "DRM_IOCTL_MODE_DESTROY_DUMB",
            )
        };
        return Err(HwError::DeviceNotFound(
            "DRM dumb buffer pitch/size smaller than requested dimensions".into(),
        ));
    }

    let mut fb_cmd = DrmModeFbCmd2 {
        width,
        height,
        pixel_format: DRM_FORMAT_XRGB8888,
        handles: [create.handle, 0, 0, 0],
        pitches: [create.pitch, 0, 0, 0],
        ..Default::default()
    };
    if let Err(e) = unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeFbCmd2>(DRM_IOCTL_BASE, 0xB8),
            &mut fb_cmd,
            "DRM_IOCTL_MODE_ADDFB2",
        )
    } {
        let mut destroy = DrmModeDestroyDumb {
            handle: create.handle,
        };
        let _ = unsafe {
            ioctl_retry(
                fd,
                iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4),
                &mut destroy,
                "DRM_IOCTL_MODE_DESTROY_DUMB",
            )
        };
        return Err(e);
    }

    let mut map_cmd = DrmModeMapDumb {
        handle: create.handle,
        ..Default::default()
    };
    if let Err(e) = unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeMapDumb>(DRM_IOCTL_BASE, 0xB3),
            &mut map_cmd,
            "DRM_IOCTL_MODE_MAP_DUMB",
        )
    } {
        destroy_dumb_fb(
            fd,
            DumbBuffer {
                handle: create.handle,
                fb_id: fb_cmd.fb_id,
                pitch: create.pitch,
                size: create.size as usize,
                map_ptr: std::ptr::null_mut(),
            },
        );
        return Err(e);
    }

    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            create.size as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            map_cmd.offset as libc::off_t,
        )
    };
    if ptr == libc::MAP_FAILED || ptr.is_null() {
        let err = HwError::last_os("mmap(dumb_buffer)");
        destroy_dumb_fb(
            fd,
            DumbBuffer {
                handle: create.handle,
                fb_id: fb_cmd.fb_id,
                pitch: create.pitch,
                size: create.size as usize,
                map_ptr: std::ptr::null_mut(),
            },
        );
        return Err(err);
    }

    Ok(DumbBuffer {
        handle: create.handle,
        fb_id: fb_cmd.fb_id,
        pitch: create.pitch,
        size: create.size as usize,
        map_ptr: ptr.cast(),
    })
}

fn destroy_dumb_fb(fd: RawFd, buf: DumbBuffer) {
    if !buf.map_ptr.is_null() && buf.size > 0 {
        unsafe { libc::munmap(buf.map_ptr.cast(), buf.size) };
    }
    if buf.fb_id != 0 {
        let mut fb_id = buf.fb_id;
        let _ = unsafe {
            ioctl_retry(
                fd,
                iowr::<u32>(DRM_IOCTL_BASE, 0xAF),
                &mut fb_id,
                "DRM_IOCTL_MODE_RMFB",
            )
        };
    }
    if buf.handle != 0 {
        let mut destroy = DrmModeDestroyDumb { handle: buf.handle };
        let _ = unsafe {
            ioctl_retry(
                fd,
                iowr::<DrmModeDestroyDumb>(DRM_IOCTL_BASE, 0xB4),
                &mut destroy,
                "DRM_IOCTL_MODE_DESTROY_DUMB",
            )
        };
    }
}

fn set_crtc(
    fd: RawFd,
    crtc_id: u32,
    fb_id: u32,
    connector_id: u32,
    mode: DrmModeModeInfo,
) -> Result<()> {
    let mut conns = [connector_id];
    let mut crtc = DrmModeCrtc {
        set_connectors_ptr: conns.as_mut_ptr() as u64,
        count_connectors: 1,
        crtc_id,
        fb_id,
        mode_valid: 1,
        mode,
        ..Default::default()
    };
    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeCrtc>(DRM_IOCTL_BASE, 0xA2),
            &mut crtc,
            "DRM_IOCTL_MODE_SETCRTC",
        )
    }?;
    Ok(())
}

fn dirty_fb(fd: RawFd, fb_id: u32, clip: DrmClipRect) -> Result<()> {
    let clips = [clip];
    let mut cmd = DrmModeFbDirtyCmd {
        fb_id,
        flags: 0,
        color: 0,
        num_clips: 1,
        clips_ptr: clips.as_ptr() as u64,
    };
    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeFbDirtyCmd>(DRM_IOCTL_BASE, 0xB1),
            &mut cmd,
            "DRM_IOCTL_MODE_DIRTYFB",
        )
    }?;
    Ok(())
}

fn page_flip(fd: RawFd, crtc_id: u32, fb_id: u32) -> Result<()> {
    let mut flip = DrmModeCrtcPageFlip {
        crtc_id,
        fb_id,
        flags: DRM_MODE_PAGE_FLIP_EVENT,
        reserved: 0,
        user_data: u64::from(fb_id),
    };
    unsafe {
        ioctl_retry(
            fd,
            iowr::<DrmModeCrtcPageFlip>(DRM_IOCTL_BASE, 0xB0),
            &mut flip,
            "DRM_IOCTL_MODE_PAGE_FLIP",
        )
    }?;
    Ok(())
}

fn wait_flip_complete(fd: RawFd, expected_fb_id: u32, timeout_ms: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut buf = [0u8; 256];
    let mut file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });

    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return;
        }
        let rem_ms = deadline
            .saturating_duration_since(now)
            .as_millis()
            .min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, rem_ms.max(1)) };
        if rc <= 0 || (pfd.revents & libc::POLLIN) == 0 {
            return;
        }
        let Ok(n) = std::io::Read::read(&mut *file, &mut buf) else {
            return;
        };
        if n == 0 {
            return;
        }
        let mut off = 0usize;
        while off + std::mem::size_of::<DrmEventVblank>() <= n {
            let ev =
                unsafe { std::ptr::read_unaligned(buf.as_ptr().add(off).cast::<DrmEventVblank>()) };
            if ev.ty == DRM_EVENT_FLIP_COMPLETE
                && (expected_fb_id == 0 || ev.user_data == u64::from(expected_fb_id))
            {
                return;
            }
            off += (ev.length as usize).max(8);
        }
    }
}
