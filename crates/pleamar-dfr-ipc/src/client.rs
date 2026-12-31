//! User-session IPC client and HAL adapters for `pleamar-dfrd`.

use crate::protocol::{ClientMessage, DaemonMessage, PROTOCOL_VERSION};
use crate::{IpcError, Result};
use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, HalError, KeyAction, KeyCode,
    KeyEmitter, TouchEvent, TouchInputBackend, TouchbarVariant, UserConfig,
};
use std::collections::VecDeque;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type WakeHook = Arc<dyn Fn() + Send + Sync>;

struct IpcSharedState {
    touches: Mutex<VecDeque<TouchEvent>>,
    power: Mutex<(f32, bool)>,
    fn_held: AtomicBool,
    fn_pending: Mutex<Option<bool>>,
    disconnected: AtomicBool,
    wake_hook: Mutex<Option<WakeHook>>,
}

impl IpcSharedState {
    fn notify_wake(&self) {
        if let Ok(guard) = self.wake_hook.lock()
            && let Some(hook) = guard.as_ref()
        {
            hook();
        }
    }
}

/// Connected client session to `pleamar-dfrd`, exposing HAL trait adapters.
pub struct IpcClient {
    geometry: DisplayGeometry,
    variant: TouchbarVariant,
    writer: Mutex<UnixStream>,
    state: Arc<IpcSharedState>,
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        self.state.disconnected.store(true, Ordering::Release);
        if let Ok(stream) = self.writer.lock() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl IpcClient {
    /// Connects to `pleamar-dfrd` at `socket_path` and completes the `Hello` handshake.
    pub fn connect(socket_path: &Path) -> Result<Arc<Self>> {
        let mut stream = UnixStream::connect(socket_path)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let hello = DaemonMessage::read_from(&mut stream)?;
        stream.set_read_timeout(None)?;
        let (version, geometry, brightness, blanked, variant) = match hello {
            DaemonMessage::Hello {
                version,
                geometry,
                brightness,
                blanked,
                variant,
            } => (version, geometry, brightness, blanked, variant),
            other => {
                return Err(IpcError::Protocol(format!(
                    "expected Hello handshake, got {other:?}"
                )));
            }
        };
        if version != PROTOCOL_VERSION {
            return Err(IpcError::Protocol(format!(
                "protocol version mismatch: daemon={version}, client={PROTOCOL_VERSION}"
            )));
        }

        let mut reader = stream.try_clone()?;
        let state = Arc::new(IpcSharedState {
            touches: Mutex::new(VecDeque::new()),
            power: Mutex::new((brightness, blanked)),
            fn_held: AtomicBool::new(false),
            fn_pending: Mutex::new(None),
            disconnected: AtomicBool::new(false),
            wake_hook: Mutex::new(None),
        });

        let rx_state = state.clone();
        let _ = std::thread::Builder::new()
            .name("dfr-ipc-rx".into())
            .spawn(move || {
                loop {
                    match DaemonMessage::read_from(&mut reader) {
                        Ok(DaemonMessage::Touch(ev)) => {
                            if let Ok(mut q) = rx_state.touches.lock() {
                                q.push_back(ev);
                            }
                            rx_state.notify_wake();
                        }
                        Ok(DaemonMessage::PowerState {
                            brightness,
                            blanked,
                        }) => {
                            if brightness.is_finite()
                                && let Ok(mut p) = rx_state.power.lock()
                            {
                                *p = (brightness.clamp(0.0, 1.0), blanked);
                            }
                        }
                        Ok(DaemonMessage::FnState(held)) => {
                            rx_state.fn_held.store(held, Ordering::Release);
                            if let Ok(mut pending) = rx_state.fn_pending.lock() {
                                *pending = Some(held);
                            }
                            rx_state.notify_wake();
                        }
                        Ok(
                            DaemonMessage::Hello { .. }
                            | DaemonMessage::Pong
                            | DaemonMessage::Snapshot { .. },
                        ) => {}
                        Err(_) => {
                            rx_state.disconnected.store(true, Ordering::Release);
                            rx_state.notify_wake();
                            break;
                        }
                    }
                }
            });

        Ok(Arc::new(Self {
            geometry,
            variant,
            writer: Mutex::new(stream),
            state,
        }))
    }

    /// Returns the display geometry advertised by `pleamar-dfrd`.
    #[must_use]
    pub fn geometry(&self) -> DisplayGeometry {
        self.geometry
    }

    /// Returns the Touch Bar hardware variant advertised by `pleamar-dfrd`.
    #[must_use]
    pub fn touchbar_variant(&self) -> TouchbarVariant {
        self.variant
    }

    /// Returns whether the host MacBook has a physical Escape key as advertised by `pleamar-dfrd`.
    #[must_use]
    pub fn has_physical_esc(&self) -> bool {
        self.variant.has_physical_esc()
    }

    /// Returns `true` if the daemon closed the connection.
    #[must_use]
    pub fn is_disconnected(&self) -> bool {
        self.state.disconnected.load(Ordering::Acquire)
    }

    /// Returns the latest hardware `Fn` key state streamed by `pleamar-dfrd`.
    #[must_use]
    pub fn fn_held(&self) -> bool {
        self.state.fn_held.load(Ordering::Acquire)
    }

    /// Takes the latest `Fn` state change if one arrived since the last poll.
    #[must_use]
    pub fn take_fn_changed(&self) -> Option<bool> {
        self.state.fn_pending.lock().ok().and_then(|mut g| g.take())
    }

    /// Sends validated user configuration to `pleamar-dfrd` over IPC.
    pub fn apply_config(&self, config: &UserConfig) -> Result<()> {
        self.send(&ClientMessage::ApplyConfig(config.clone()))
    }

    /// Registers a callback invoked immediately when touch input, `Fn` state,
    /// or socket disconnection arrives on the background IPC reader thread.
    pub fn set_wake_hook(&self, hook: WakeHook) {
        if let Ok(mut guard) = self.state.wake_hook.lock() {
            *guard = Some(hook);
        }
        let has_pending = self.is_disconnected()
            || self.state.touches.lock().is_ok_and(|q| !q.is_empty())
            || self.state.fn_pending.lock().is_ok_and(|p| p.is_some());
        if has_pending {
            self.state.notify_wake();
        }
    }

    /// Sends a borrowed pixel frame directly to `pleamar-dfrd` without cloning `frame.data`.
    pub fn send_frame(&self, frame: FrameSlice<'_>) -> Result<()> {
        if self.is_disconnected() {
            return Err(IpcError::Disconnected);
        }
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| IpcError::Io("ipc writer lock poisoned".into()))?;
        if let Err(err) = ClientMessage::write_frame_to(
            &mut *guard,
            frame.width,
            frame.height,
            frame.format,
            frame.dirty_rect,
            frame.data,
        ) {
            if err == IpcError::Disconnected {
                self.state.disconnected.store(true, Ordering::Release);
                self.state.notify_wake();
            }
            return Err(err);
        }
        Ok(())
    }

    fn send(&self, msg: &ClientMessage) -> Result<()> {
        if self.is_disconnected() {
            return Err(IpcError::Disconnected);
        }
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| IpcError::Io("ipc writer lock poisoned".into()))?;
        if let Err(err) = msg.write_to(&mut *guard) {
            if err == IpcError::Disconnected {
                self.state.disconnected.store(true, Ordering::Release);
            }
            return Err(err);
        }
        Ok(())
    }
}

/// Requests a one-shot logical `RGBA8888` Touch Bar frame snapshot from `pleamar-dfrd`.
pub fn request_snapshot(socket_path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let mut stream = UnixStream::connect(socket_path)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let hello = DaemonMessage::read_from(&mut stream)?;
    let version = match hello {
        DaemonMessage::Hello { version, .. } => version,
        other => {
            return Err(IpcError::Protocol(format!(
                "expected Hello handshake, got {other:?}"
            )));
        }
    };
    if version != PROTOCOL_VERSION {
        return Err(IpcError::Protocol(format!(
            "protocol version mismatch: daemon={version}, client={PROTOCOL_VERSION}"
        )));
    }

    ClientMessage::RequestSnapshot.write_to(&mut stream)?;
    loop {
        match DaemonMessage::read_from(&mut stream)? {
            DaemonMessage::Snapshot {
                width,
                height,
                pixels,
            } => return Ok((width, height, pixels)),
            DaemonMessage::FnState(_) | DaemonMessage::PowerState { .. } | DaemonMessage::Pong => {}
            other => {
                return Err(IpcError::Protocol(format!(
                    "expected Snapshot response, got {other:?}"
                )));
            }
        }
    }
}

/// [`DisplayBackend`] forwarding frames over IPC to `pleamar-dfrd`.
pub struct IpcDisplay(pub Arc<IpcClient>);

impl DisplayBackend for IpcDisplay {
    fn geometry(&self) -> DisplayGeometry {
        self.0.geometry()
    }

    fn present_frame(&mut self, frame: FrameSlice<'_>) -> pleamar_dfr_hal::Result<()> {
        self.0.send_frame(frame).map_err(HalError::from)
    }
}

/// [`TouchInputBackend`] draining touch events streamed from `pleamar-dfrd`.
pub struct IpcTouch(pub Arc<IpcClient>);

impl TouchInputBackend for IpcTouch {
    fn poll_events(&mut self, out: &mut Vec<TouchEvent>) -> pleamar_dfr_hal::Result<usize> {
        let mut q = self
            .0
            .state
            .touches
            .lock()
            .map_err(|_| HalError::Io("ipc touch lock poisoned".into()))?;
        let count = q.len();
        if count > 0 {
            out.extend(q.drain(..));
            return Ok(count);
        }
        drop(q);
        if self.0.is_disconnected() {
            return Err(IpcError::Disconnected.into());
        }
        Ok(0)
    }
}

/// [`KeyEmitter`] forwarding key events over IPC to `pleamar-dfrd`'s `uinput` sink.
pub struct IpcKeys(pub Arc<IpcClient>);

impl KeyEmitter for IpcKeys {
    fn emit_key(&mut self, key: KeyCode, action: KeyAction) -> pleamar_dfr_hal::Result<()> {
        self.0
            .send(&ClientMessage::EmitKey { key, action })
            .map_err(HalError::from)
    }
}

/// [`BacklightBackend`] querying/updating `pleamar-dfrd` Touch Bar OLED backlight state over IPC
/// (distinct from the primary laptop display backlight).
pub struct IpcBacklight(pub Arc<IpcClient>);

impl BacklightBackend for IpcBacklight {
    fn brightness(&self) -> pleamar_dfr_hal::Result<f32> {
        let p = self
            .0
            .state
            .power
            .lock()
            .map_err(|_| HalError::Io("ipc power lock poisoned".into()))?;
        Ok(p.0)
    }

    fn set_brightness(&mut self, level: f32) -> pleamar_dfr_hal::Result<()> {
        if !level.is_finite() || !(0.0..=1.0).contains(&level) {
            return Err(HalError::InvalidValue(format!(
                "brightness {level} must be within 0.0..=1.0"
            )));
        }
        self.0
            .send(&ClientMessage::SetBrightness(level))
            .map_err(HalError::from)?;
        if let Ok(mut p) = self.0.state.power.lock() {
            p.0 = level;
        }
        Ok(())
    }

    fn is_blanked(&self) -> pleamar_dfr_hal::Result<bool> {
        let p = self
            .0
            .state
            .power
            .lock()
            .map_err(|_| HalError::Io("ipc power lock poisoned".into()))?;
        Ok(p.1)
    }

    fn set_blanked(&mut self, blanked: bool) -> pleamar_dfr_hal::Result<()> {
        self.0
            .send(&ClientMessage::SetBlanked(blanked))
            .map_err(HalError::from)?;
        if let Ok(mut p) = self.0.state.power.lock() {
            p.1 = blanked;
        }
        Ok(())
    }
}
