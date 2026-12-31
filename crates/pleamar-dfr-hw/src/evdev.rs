//! Linux `evdev` Touch Bar multitouch discovery and Type-B MT slot state machine.

use crate::ioctl::{io, ior, iow};
use crate::{HwError, Result};
use pleamar_dfr_hal::{
    DisplayGeometry, HalError, Orientation, TouchEvent, TouchInputBackend, TouchPhase,
    map_physical_to_logical_norm,
};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const EV_SYN: u16 = 0x00;
const EV_ABS: u16 = 0x03;

const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;

const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

const MAX_SLOTS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

/// Raw Linux `input_event` layout (`libc::input_event`).
pub type RawInputEvent = libc::input_event;

/// Physical coordinate axis limits queried from `EVIOCGABS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbsAxisBounds {
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
}

impl AbsAxisBounds {
    /// Normalizes a physical `(raw_x, raw_y)` pair into `0.0..=1.0`.
    #[must_use]
    pub fn normalize(self, raw_x: i32, raw_y: i32) -> (f32, f32) {
        let span_x = (self.max_x - self.min_x).max(1) as f32;
        let span_y = (self.max_y - self.min_y).max(1) as f32;
        let nx = ((raw_x - self.min_x) as f32 / span_x).clamp(0.0, 1.0);
        let ny = ((raw_y - self.min_y) as f32 / span_y).clamp(0.0, 1.0);
        (nx, ny)
    }
}

/// Configuration for [`EvdevTouchBackend`].
#[derive(Debug, Clone)]
pub struct EvdevConfig {
    /// Explicit `/dev/input/eventN` path; when `None`, discovers automatically.
    pub device_path: Option<PathBuf>,
    /// Case-insensitive device name substrings recognized as Touch Bar touchscreens.
    pub name_patterns: Vec<String>,
    /// Known `(vendor, product)` USB/HID IDs for Touch Bar digitizers.
    pub product_ids: Vec<(u16, u16)>,
    /// Grab the `evdev` node exclusively (`EVIOCGRAB`) so main compositors ignore Touch Bar taps.
    pub grab_exclusive: bool,
    /// Display geometry used to un-rotate physical touch coordinates into logical coordinates.
    pub geometry: DisplayGeometry,
    /// Optional explicit rotation for physical touch axes; when `None`, inferred from digitizer bounds.
    pub touch_orientation: Option<Orientation>,
    /// Log raw Linux `input_event` structs read from `evdev` when `true`.
    pub debug_events: bool,
}

impl Default for EvdevConfig {
    fn default() -> Self {
        Self {
            device_path: None,
            name_patterns: vec![
                "touch bar".to_owned(),
                "touchbar".to_owned(),
                "apple_z2".to_owned(),
                "appletb".to_owned(),
                "dfr".to_owned(),
                "ibridge".to_owned(),
            ],
            // Apple Inc. (0x05ac) Touch Bar digitizer / iBridge product IDs (T1/T2).
            product_ids: vec![(0x05ac, 0x8600), (0x05ac, 0x8302)],
            grab_exclusive: true,
            geometry: DisplayGeometry::macbook_intel_2170x60(),
            touch_orientation: None,
            debug_events: false,
        }
    }
}

/// Infers the touch coordinate rotation needed to map physical digitizer axes
/// onto logical Touch Bar coordinates.
///
/// When the digitizer already reports landscape axes (`span_x >= span_y`, as on
/// Intel T2 `hid-multitouch` `05ac:8302` with `0..=32767` x `0..=127`) while the
/// logical display is landscape (`logical_width >= logical_height`), no axis
/// swap is applied (`Orientation::Deg0`). Portrait digitizers (`span_x < span_y`,
/// as on Apple Silicon `apple_z2`) inherit `geometry.native_orientation`.
#[must_use]
pub fn infer_touch_orientation(
    bounds: AbsAxisBounds,
    geometry: DisplayGeometry,
    override_rot: Option<Orientation>,
) -> Orientation {
    if let Some(rot) = override_rot {
        return rot;
    }
    let touch_landscape = (bounds.max_x - bounds.min_x) >= (bounds.max_y - bounds.min_y);
    let logical_landscape = geometry.logical_width >= geometry.logical_height;
    if touch_landscape == logical_landscape {
        Orientation::Deg0
    } else {
        geometry.native_orientation
    }
}

/// Evaluates whether an input device metadata tuple belongs to a MacBook Touch Bar
/// digitizer while excluding trackpads, mice, and non-MT keyboards.
#[must_use]
pub fn matches_touchbar_input(
    name: &str,
    vendor: u16,
    product: u16,
    has_mt_abs: bool,
    config: &EvdevConfig,
) -> bool {
    if !has_mt_abs {
        return false;
    }
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("trackpad") || lower.contains("mouse") {
        return false;
    }
    if config
        .name_patterns
        .iter()
        .any(|pat| lower.contains(&pat.to_ascii_lowercase()))
    {
        return true;
    }
    config.product_ids.contains(&(vendor, product))
}

/// Enumerates `/dev/input/event*` paths sorted numerically.
pub fn enumerate_event_devices(input_dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(input_dir).map_err(|e| {
        HwError::DeviceNotFound(format!("cannot read {}: {e}", input_dir.display()))
    })?;
    let mut devs: Vec<(u32, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(num_str) = name_str.strip_prefix("event")
            && let Ok(idx) = num_str.parse::<u32>()
        {
            devs.push((idx, entry.path()));
        }
    }
    devs.sort_by_key(|(idx, _)| *idx);
    Ok(devs.into_iter().map(|(_, p)| p).collect())
}

#[derive(Debug, Clone, Copy, Default)]
struct MtSlotState {
    active: bool,
    pending_down: bool,
    pending_up: bool,
    moved: bool,
    has_y: bool,
    raw_x: i32,
    raw_y: i32,
}

/// Stateful parser turning Linux Type-B `EV_ABS` multitouch streams into [`TouchEvent`]s.
#[derive(Debug)]
pub struct MtStateMachine {
    bounds: AbsAxisBounds,
    geometry: DisplayGeometry,
    touch_orientation: Orientation,
    current_slot: usize,
    slots: [MtSlotState; MAX_SLOTS],
}

impl MtStateMachine {
    /// Creates a new state machine for `bounds` and target `geometry`, inferring touch orientation.
    #[must_use]
    pub fn new(bounds: AbsAxisBounds, geometry: DisplayGeometry) -> Self {
        let touch_orientation = infer_touch_orientation(bounds, geometry, None);
        Self::with_orientation(bounds, geometry, touch_orientation)
    }

    /// Creates a new state machine with an explicit `touch_orientation`.
    #[must_use]
    pub fn with_orientation(
        bounds: AbsAxisBounds,
        geometry: DisplayGeometry,
        touch_orientation: Orientation,
    ) -> Self {
        let slot_default = MtSlotState {
            raw_y: bounds.min_y,
            ..Default::default()
        };
        Self {
            bounds,
            geometry,
            touch_orientation,
            current_slot: 0,
            slots: [slot_default; MAX_SLOTS],
        }
    }

    /// Feeds one `input_event` and appends any completed [`TouchEvent`]s at `SYN_REPORT`.
    pub fn push_event(&mut self, ev: &RawInputEvent, out: &mut Vec<TouchEvent>) {
        let ts_ms = (ev.time.tv_sec.max(0) as u64)
            .saturating_mul(1000)
            .saturating_add((ev.time.tv_usec.max(0) as u64) / 1000);

        match ev.type_ {
            EV_ABS => self.handle_abs(ev.code, ev.value),
            EV_SYN if ev.code == SYN_REPORT => self.flush_report(ts_ms, out),
            EV_SYN if ev.code == SYN_DROPPED => self.cancel_all(ts_ms, out),
            _ => {}
        }
    }

    fn handle_abs(&mut self, code: u16, value: i32) {
        match code {
            ABS_MT_SLOT => {
                if (0..MAX_SLOTS as i32).contains(&value) {
                    self.current_slot = value as usize;
                }
            }
            ABS_MT_TRACKING_ID => {
                let slot = &mut self.slots[self.current_slot];
                if value >= 0 {
                    if !slot.active {
                        slot.active = true;
                        slot.pending_down = true;
                        slot.pending_up = false;
                    }
                } else if slot.active {
                    slot.active = false;
                    slot.pending_up = true;
                    slot.pending_down = false;
                }
            }
            ABS_MT_POSITION_X => {
                let slot = &mut self.slots[self.current_slot];
                if slot.raw_x != value {
                    slot.raw_x = value;
                    slot.moved = true;
                }
            }
            ABS_MT_POSITION_Y => {
                let slot = &mut self.slots[self.current_slot];
                if value != self.bounds.min_y && value != 0 {
                    slot.has_y = true;
                }
                if slot.raw_y != value {
                    slot.raw_y = value;
                    slot.moved = true;
                }
            }
            _ => {}
        }
    }

    fn map_slot_logical_norm(&self, slot: &MtSlotState) -> (f32, f32) {
        let (norm_px, norm_py) = self.bounds.normalize(slot.raw_x, slot.raw_y);
        let (norm_lx, mut norm_ly) =
            map_physical_to_logical_norm(norm_px, norm_py, self.touch_orientation);
        // Apple T2 Touch Bar digitizers (05ac:8302) report ABS_MT_POSITION_Y=0 for touches
        // without vertical telemetry despite declaring 0..=127; center per-contact at 0.5
        // when no non-zero Y was reported for that contact, and keep edge touches inside strip.
        if matches!(
            self.touch_orientation,
            Orientation::Deg0 | Orientation::Deg180
        ) {
            if !slot.has_y && slot.raw_y == self.bounds.min_y {
                norm_ly = 0.5;
            } else if self.geometry.logical_height <= 80 {
                norm_ly = norm_ly.clamp(0.08, 0.92);
            }
        }
        (norm_lx, norm_ly)
    }

    fn flush_report(&mut self, ts_ms: u64, out: &mut Vec<TouchEvent>) {
        let mut emitted = Vec::new();
        for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
            let phase = if slot.pending_down {
                slot.pending_down = false;
                slot.moved = false;
                Some(TouchPhase::Down)
            } else if slot.pending_up {
                slot.pending_up = false;
                slot.moved = false;
                let snapshot = *slot;
                // Preserve `raw_y` across Up to match Linux Type-B MT kernel slot state
                // when a 2D digitizer omits an unchanged ABS_MT_POSITION_Y on the next Down.
                slot.has_y = false;
                emitted.push((slot_idx as u32, TouchPhase::Up, snapshot));
                None
            } else if slot.active && slot.moved {
                slot.moved = false;
                Some(TouchPhase::Move)
            } else {
                None
            };

            if let Some(phase) = phase {
                emitted.push((slot_idx as u32, phase, *slot));
            }
        }
        for (slot_idx, phase, slot) in emitted {
            let (norm_lx, norm_ly) = self.map_slot_logical_norm(&slot);
            out.push(TouchEvent::from_normalized(
                slot_idx,
                phase,
                norm_lx,
                norm_ly,
                self.geometry,
                ts_ms,
            ));
        }
    }

    fn cancel_all(&mut self, ts_ms: u64, out: &mut Vec<TouchEvent>) {
        let mut canceled = Vec::new();
        let min_y = self.bounds.min_y;
        for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.active || slot.pending_down {
                canceled.push((slot_idx as u32, *slot));
            }
            *slot = MtSlotState {
                raw_y: min_y,
                ..MtSlotState::default()
            };
        }
        for (slot_idx, slot) in canceled {
            let (norm_lx, norm_ly) = self.map_slot_logical_norm(&slot);
            out.push(TouchEvent::from_normalized(
                slot_idx,
                TouchPhase::Cancel,
                norm_lx,
                norm_ly,
                self.geometry,
                ts_ms,
            ));
        }
    }
}

struct EvdevActive {
    device_path: PathBuf,
    device_name: String,
    product_id: (u16, u16),
    fd: OwnedFd,
    grabbed: bool,
    mt: MtStateMachine,
}

impl Drop for EvdevActive {
    fn drop(&mut self) {
        if self.grabbed {
            let _ = set_grab(self.fd.as_raw_fd(), false);
        }
    }
}

/// Linux `evdev` multitouch input backend.
pub struct EvdevTouchBackend {
    config: EvdevConfig,
    active: Option<EvdevActive>,
}

impl EvdevTouchBackend {
    /// Discovers and opens the Touch Bar `evdev` device.
    pub fn open(config: EvdevConfig) -> Result<Self> {
        let active = Self::open_active(&config)?;
        Ok(Self {
            config,
            active: Some(active),
        })
    }

    /// Creates a dormant [`EvdevTouchBackend`] without failing when the Touch Bar
    /// digitizer has not probed yet; call [`Self::reopen`] to attach later.
    #[must_use]
    pub fn open_dormant(config: EvdevConfig) -> Self {
        Self {
            config,
            active: None,
        }
    }

    /// Opens the Touch Bar `evdev` device if present, or returns a dormant backend.
    #[must_use]
    pub fn open_or_dormant(config: EvdevConfig) -> Self {
        match Self::open(config.clone()) {
            Ok(backend) => backend,
            Err(_) => Self::open_dormant(config),
        }
    }

    /// Returns `true` if an `evdev` touch device is currently opened.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Returns the opened `/dev/input/event*` path when active.
    #[must_use]
    pub fn device_path(&self) -> Option<&Path> {
        self.active.as_ref().map(|a| a.device_path.as_path())
    }

    /// Returns the kernel device name when active.
    #[must_use]
    pub fn device_name(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.device_name.as_str())
    }

    /// Returns the queried digitizer `ABS_MT_POSITION` axis bounds when active.
    #[must_use]
    pub fn bounds(&self) -> Option<AbsAxisBounds> {
        self.active.as_ref().map(|a| a.mt.bounds)
    }

    /// Returns the effective touch-to-logical orientation applied to events when active.
    #[must_use]
    pub fn touch_orientation(&self) -> Option<Orientation> {
        self.active.as_ref().map(|a| a.mt.touch_orientation)
    }

    /// Returns the USB/HID `(vendor, product)` ID when active.
    #[must_use]
    pub fn product_id(&self) -> Option<(u16, u16)> {
        self.active.as_ref().map(|a| a.product_id)
    }

    /// Returns whether `EVIOCGRAB` is currently acquired on the input device.
    #[must_use]
    pub fn is_grabbed(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.grabbed)
    }

    /// Updates the display geometry used for touch un-rotation (e.g. if DRM probed after dormant start).
    pub fn set_display_geometry(&mut self, geometry: DisplayGeometry) {
        self.config.geometry = geometry;
        if let Some(active) = self.active.as_mut() {
            let touch_orientation =
                infer_touch_orientation(active.mt.bounds, geometry, self.config.touch_orientation);
            active.mt.geometry = geometry;
            active.mt.touch_orientation = touch_orientation;
        }
    }

    /// Releases `EVIOCGRAB` and closes the `evdev` file descriptor.
    pub fn release_device(&mut self) {
        self.active = None;
    }

    /// Re-discovers and re-opens the Touch Bar input device after sleep/hotplug.
    pub fn reopen(&mut self) -> Result<()> {
        self.release_device();
        let active = Self::open_active(&self.config)?;
        self.active = Some(active);
        Ok(())
    }

    fn open_active(config: &EvdevConfig) -> Result<EvdevActive> {
        let candidates = match &config.device_path {
            Some(path) => vec![path.clone()],
            None => enumerate_event_devices(Path::new("/dev/input"))?,
        };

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

            let name = query_device_name(raw_fd).unwrap_or_default();
            let id = query_device_id(raw_fd).unwrap_or_default();
            let has_mt = has_mt_abs_axes(raw_fd);

            if config.device_path.is_none()
                && !matches_touchbar_input(&name, id.vendor, id.product, has_mt, config)
            {
                continue;
            }

            let bounds = query_mt_bounds(raw_fd)?;
            let touch_orientation =
                infer_touch_orientation(bounds, config.geometry, config.touch_orientation);
            let mut grabbed = false;
            if config.grab_exclusive {
                grabbed = set_grab(raw_fd, true).is_ok();
            }
            return Ok(EvdevActive {
                mt: MtStateMachine::with_orientation(bounds, config.geometry, touch_orientation),
                device_path: path,
                device_name: name,
                product_id: (id.vendor, id.product),
                fd,
                grabbed,
            });
        }

        Err(HwError::DeviceNotFound(
            "no matching Touch Bar evdev multitouch device found".into(),
        ))
    }
}

impl TouchInputBackend for EvdevTouchBackend {
    fn is_active(&self) -> bool {
        self.is_active()
    }

    fn event_fd(&self) -> Option<RawFd> {
        self.active.as_ref().map(|a| a.fd.as_raw_fd())
    }

    fn release_device(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.release_device();
        Ok(())
    }

    fn reopen(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.reopen().map_err(HalError::from)
    }

    fn set_display_geometry(&mut self, geometry: DisplayGeometry) {
        self.set_display_geometry(geometry);
    }

    fn product_id(&self) -> Option<(u16, u16)> {
        self.product_id()
    }

    fn poll_events(&mut self, out: &mut Vec<TouchEvent>) -> pleamar_dfr_hal::Result<usize> {
        let Some(active) = self.active.as_mut() else {
            return Ok(0);
        };
        let start_len = out.len();
        let ev_size = std::mem::size_of::<RawInputEvent>();
        let mut buf = [0u8; 64 * std::mem::size_of::<RawInputEvent>()];
        let mut file = std::mem::ManuallyDrop::new(unsafe {
            <File as std::os::fd::FromRawFd>::from_raw_fd(active.fd.as_raw_fd())
        });

        loop {
            match file.read(&mut buf) {
                Ok(0) => {
                    self.active = None;
                    return Err(HwError::Disconnected("evdev device reached EOF".into()).into());
                }
                Ok(n) => {
                    let count = n / ev_size;
                    for idx in 0..count {
                        let ev = unsafe {
                            std::ptr::read_unaligned(
                                buf.as_ptr().add(idx * ev_size).cast::<RawInputEvent>(),
                            )
                        };
                        if self.config.debug_events {
                            eprintln!(
                                "evdev-raw · type={:#x} code={:#x} value={}",
                                ev.type_, ev.code, ev.value
                            );
                        }
                        active.mt.push_event(&ev, out);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let hw_err = HwError::from(e);
                    if hw_err.is_recoverable_disconnect() {
                        self.active = None;
                    }
                    return Err(hw_err.into());
                }
            }
        }

        Ok(out.len() - start_len)
    }
}

fn query_device_name(fd: RawFd) -> Result<String> {
    let mut buf = [0u8; 256];
    let rc = unsafe {
        libc::ioctl(
            fd,
            crate::ioctl::ioc(2, b'E', 0x06, buf.len()),
            buf.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return Err(HwError::last_os("EVIOCGNAME"));
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Ok(String::from_utf8_lossy(&buf[..len]).into_owned())
}

fn query_device_id(fd: RawFd) -> Result<InputId> {
    let mut id = InputId::default();
    let rc = unsafe { libc::ioctl(fd, ior::<InputId>(b'E', 0x02), &mut id) };
    if rc < 0 {
        return Err(HwError::last_os("EVIOCGID"));
    }
    Ok(id)
}

fn has_mt_abs_axes(fd: RawFd) -> bool {
    let mut ev_bits = [0u8; 8];
    let rc = unsafe {
        libc::ioctl(
            fd,
            crate::ioctl::ioc(2, b'E', 0x20, ev_bits.len()),
            ev_bits.as_mut_ptr(),
        )
    };
    if rc < 0 || (ev_bits[EV_ABS as usize / 8] & (1 << (EV_ABS as usize % 8))) == 0 {
        return false;
    }

    let mut abs_bits = [0u8; 16];
    let rc = unsafe {
        libc::ioctl(
            fd,
            crate::ioctl::ioc(2, b'E', 0x20 + EV_ABS as u8, abs_bits.len()),
            abs_bits.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return false;
    }
    let has_x =
        (abs_bits[ABS_MT_POSITION_X as usize / 8] & (1 << (ABS_MT_POSITION_X as usize % 8))) != 0;
    let has_y =
        (abs_bits[ABS_MT_POSITION_Y as usize / 8] & (1 << (ABS_MT_POSITION_Y as usize % 8))) != 0;
    has_x && has_y
}

fn query_mt_bounds(fd: RawFd) -> Result<AbsAxisBounds> {
    let mut abs_x = InputAbsInfo::default();
    let mut abs_y = InputAbsInfo::default();
    let rx = unsafe {
        libc::ioctl(
            fd,
            ior::<InputAbsInfo>(b'E', 0x40 + ABS_MT_POSITION_X as u8),
            &mut abs_x,
        )
    };
    let ry = unsafe {
        libc::ioctl(
            fd,
            ior::<InputAbsInfo>(b'E', 0x40 + ABS_MT_POSITION_Y as u8),
            &mut abs_y,
        )
    };
    if rx < 0 || ry < 0 {
        return Err(HwError::last_os("EVIOCGABS(ABS_MT_POSITION)"));
    }
    Ok(AbsAxisBounds {
        min_x: abs_x.minimum,
        max_x: abs_x.maximum,
        min_y: abs_y.minimum,
        max_y: abs_y.maximum,
    })
}

fn set_grab(fd: RawFd, grab: bool) -> Result<()> {
    let mut flag: libc::c_int = i32::from(grab);
    let rc = unsafe { libc::ioctl(fd, iow::<libc::c_int>(b'E', 0x90), &mut flag) };
    if rc < 0 {
        return Err(HwError::last_os("EVIOCGRAB"));
    }
    Ok(())
}

// Keep unused `io` import clean if needed; avoid warning.
#[allow(dead_code)]
fn _keep_io_unused_clean() -> libc::Ioctl {
    io(b'E', 0)
}
