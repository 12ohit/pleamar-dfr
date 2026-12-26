use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, HalError, KeyAction, KeyCode,
    KeyEmitter, LoggedKeyEvent, OledSettings, Orientation, PixelFormat, PixelShiftConfig,
    PixelShiftManager, PixelShiftSettings, SimulatorBackend, SimulatorConfig, TouchEvent,
    TouchInputBackend, TouchPhase, TouchbarVariant, UserConfig, apply_pixel_shift,
    render_default_test_strip, transform_frame_to_vec,
};
use pleamar_dfr_hw::{HardwareState, OledPowerConfig, RecoveryConfig, T2RecoveryConfig};
use pleamar_dfr_ipc::{IpcClient, IpcDisplay, IpcKeys, IpcTouch};
use pleamar_dfrd::{
    DaemonConfig, DaemonEngine, FallbackStrip, SystemPowerEvent, is_peer_uid_authorized_in,
    read_acpi_lid_closed_in,
};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

struct SharedSim(Arc<Mutex<SimulatorBackend>>);
impl DisplayBackend for SharedSim {
    fn geometry(&self) -> DisplayGeometry {
        self.0.lock().unwrap().geometry()
    }
    fn present_frame(&mut self, frame: FrameSlice<'_>) -> pleamar_dfr_hal::Result<()> {
        self.0.lock().unwrap().present_frame(frame)
    }
    fn flush(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.0.lock().unwrap().flush()
    }
}
impl TouchInputBackend for SharedSim {
    fn poll_events(&mut self, out: &mut Vec<TouchEvent>) -> pleamar_dfr_hal::Result<usize> {
        self.0.lock().unwrap().poll_events(out)
    }
}
impl BacklightBackend for SharedSim {
    fn brightness(&self) -> pleamar_dfr_hal::Result<f32> {
        self.0.lock().unwrap().brightness()
    }
    fn set_brightness(&mut self, level: f32) -> pleamar_dfr_hal::Result<()> {
        self.0.lock().unwrap().set_brightness(level)
    }
    fn is_blanked(&self) -> pleamar_dfr_hal::Result<bool> {
        self.0.lock().unwrap().is_blanked()
    }
    fn set_blanked(&mut self, blanked: bool) -> pleamar_dfr_hal::Result<()> {
        self.0.lock().unwrap().set_blanked(blanked)
    }
}
impl KeyEmitter for SharedSim {
    fn emit_key(&mut self, key: KeyCode, action: KeyAction) -> pleamar_dfr_hal::Result<()> {
        self.0.lock().unwrap().emit_key(key, action)
    }
}

#[test]
fn fallback_strip_matches_default_theme_and_emits_keys() {
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    let mut strip = FallbackStrip::new(geom.logical_width, geom.logical_height);
    let rendered = strip.render_rgba();
    assert_eq!(rendered.len(), geom.logical_byte_len());

    let mut keys = SharedSim(sim.clone());
    let tap = |strip: &mut FallbackStrip, keys: &mut SharedSim, cx: f32| {
        let nx = cx / geom.logical_width as f32;
        assert!(strip.handle_touch(
            TouchEvent::from_normalized(0, TouchPhase::Down, nx, 0.5, geom, 10),
            keys,
            None,
        ));
        assert!(strip.handle_touch(
            TouchEvent::from_normalized(0, TouchPhase::Up, nx, 0.5, geom, 20),
            keys,
            None,
        ));
    };

    // Single layer: Esc + F1..F12
    tap(&mut strip, &mut keys, 89.0);
    for k in 0..12 {
        tap(&mut strip, &mut keys, 255.0 + k as f32 * 166.0);
    }

    let expected: Vec<LoggedKeyEvent> = std::iter::once(KeyCode::Esc)
        .chain((1..=12).map(KeyCode::Function))
        .map(|key| LoggedKeyEvent {
            key,
            action: KeyAction::Tap,
        })
        .collect();
    assert_eq!(sim.lock().unwrap().key_log(), expected.as_slice());
}

#[test]
fn fallback_strip_hides_esc_when_physical_esc_present() {
    let asahi = DisplayGeometry::apple_silicon_2008x64();
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: asahi,
            ..Default::default()
        })
        .unwrap(),
    ));
    let mut strip = FallbackStrip::new(asahi.logical_width, asahi.logical_height);
    assert!(!strip.show_esc());
    let rendered = strip.render_rgba();
    assert_eq!(rendered.len(), asahi.logical_byte_len());

    let mut keys = SharedSim(sim.clone());
    for k in 0..12 {
        let cx = 91.0 + k as f32 * 166.0;
        let nx = cx / asahi.logical_width as f32;
        assert!(strip.handle_touch(
            TouchEvent::from_normalized(0, TouchPhase::Down, nx, 0.5, asahi, 10),
            &mut keys,
            None,
        ));
        assert!(strip.handle_touch(
            TouchEvent::from_normalized(0, TouchPhase::Up, nx, 0.5, asahi, 20),
            &mut keys,
            None,
        ));
    }

    let expected: Vec<LoggedKeyEvent> = (1..=12)
        .map(KeyCode::Function)
        .map(|key| LoggedKeyEvent {
            key,
            action: KeyAction::Tap,
        })
        .collect();
    assert_eq!(sim.lock().unwrap().key_log(), expected.as_slice());

    // Explicit `show_esc = false` on 2170x60 (e.g. MacBookPro16,x) also omits Esc cleanly.
    let intel = DisplayGeometry::macbook_intel_2170x60();
    let mut strip_2170 = FallbackStrip::with_esc(intel.logical_width, intel.logical_height, false);
    assert!(!strip_2170.show_esc());
    let sx = 2170.0 / 2008.0;
    let nx0 = (91.0 * sx) / 2170.0;
    assert!(strip_2170.handle_touch(
        TouchEvent::from_normalized(0, TouchPhase::Down, nx0, 0.5, intel, 30),
        &mut keys,
        None,
    ));
    assert!(strip_2170.handle_touch(
        TouchEvent::from_normalized(0, TouchPhase::Up, nx0, 0.5, intel, 40),
        &mut keys,
        None,
    ));
    assert_eq!(
        sim.lock().unwrap().key_log().last().copied(),
        Some(LoggedKeyEvent {
            key: KeyCode::Function(1),
            action: KeyAction::Tap
        })
    );
}

#[test]
fn daemon_engine_fallback_ipc_pixel_shift_and_oled_power() {
    let sock = std::env::temp_dir().join(format!("pleamar-dfrd-test-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);

    let geom = DisplayGeometry {
        logical_width: 2170,
        logical_height: 60,
        native_orientation: Orientation::Deg270,
        pixel_format: PixelFormat::Xrgb8888,
    };

    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            snapshot_path: None,
            auto_snapshot: false,
            initial_brightness: 1.0,
            verbose: false,
        })
        .unwrap(),
    ));

    // Simulate a display left blanked by a previous daemon instance; DaemonEngine::new must unblank it.
    sim.lock().unwrap().set_blanked(true).unwrap();

    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            socket_mode: 0o660,
            pixel_shift: PixelShiftConfig {
                enabled: true,
                max_shift_x: 2,
                max_shift_y: 1,
                step_interval: Duration::from_secs(1),
            },
            oled_power: OledPowerConfig {
                dim_after: Duration::from_secs(5),
                fade_duration: Duration::from_secs(1),
                blank_after: Duration::from_secs(8),
                dim_brightness: 0.2,
                active_brightness: 1.0,
            },
            poll_interval: Duration::from_millis(2),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        Some(Box::new(SharedSim(sim.clone()))),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();
    assert!(!sim.lock().unwrap().is_blanked().unwrap());

    // Fallback strip presented at startup.
    assert_eq!(sim.lock().unwrap().frame_count(), 1);
    assert!(!engine.has_client());

    // Tap Esc on fallback strip before any client connects.
    {
        let mut s = sim.lock().unwrap();
        s.push_logical_touch(0, TouchPhase::Down, 65.0, 30.0, 10);
        s.push_logical_touch(0, TouchPhase::Up, 65.0, 30.0, 20);
    }
    let t0 = Instant::now();
    engine.step(t0);
    assert_eq!(
        sim.lock().unwrap().key_log(),
        &[LoggedKeyEvent {
            key: KeyCode::Esc,
            action: KeyAction::Tap
        }]
    );

    // Connect user-session client over Unix socket while engine accepts & sends Hello.
    let client = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !engine.has_client() {
            engine.step(t0 + Duration::from_millis(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    assert!(engine.has_client());

    // Submit a frame from client -> engine presents it.
    let logical = render_default_test_strip(geom.logical_width, geom.logical_height, Some(0));
    let (pw, ph, phys) = transform_frame_to_vec(
        &logical,
        geom.logical_width,
        geom.logical_height,
        PixelFormat::Rgba8888,
        geom.pixel_format,
        geom.native_orientation,
    )
    .unwrap();
    let mut disp = IpcDisplay(client.clone());
    let frames_before = sim.lock().unwrap().frame_count();
    let phys_clone = phys.clone();
    std::thread::scope(|s| {
        s.spawn(|| {
            disp.present_frame(FrameSlice {
                width: pw,
                height: ph,
                format: geom.pixel_format,
                data: &phys_clone,
                dirty_rect: None,
            })
            .unwrap();
        });
        for _ in 0..50 {
            engine.step(t0 + Duration::from_millis(20));
            if sim.lock().unwrap().frame_count() > frames_before {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    assert!(sim.lock().unwrap().frame_count() > frames_before);

    // Advance >= 1s -> pixel shift moves to (1, 0) and re-presents shifted frame.
    let before_shift = sim.lock().unwrap().frame_count();
    engine.step(t0 + Duration::from_secs(1) + Duration::from_millis(50));
    assert_eq!(engine.current_pixel_shift(), (1, 0));
    assert_eq!(sim.lock().unwrap().frame_count(), before_shift + 1);

    // Advance >= 8s -> OLED blanks.
    engine.step(t0 + Duration::from_secs(11));
    assert!(sim.lock().unwrap().is_blanked().unwrap());

    // Touch while blanked wakes OLED immediately, but suppresses that waking gesture (Down/Move/Up)
    // so it does not trigger an accidental button press.
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 101.0, 30.0, 5000);
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Up, 101.0, 30.0, 5020);
    engine.step(t0 + Duration::from_secs(12));
    assert!(!sim.lock().unwrap().is_blanked().unwrap());

    let mut touch_rx = IpcTouch(client.clone());
    let mut received = Vec::new();
    std::thread::sleep(Duration::from_millis(15));
    touch_rx.poll_events(&mut received).unwrap();
    assert!(received.is_empty());

    // Subsequent touch while awake forwards shift-compensated touch to IPC client!
    let (sx, _sy) = engine.current_pixel_shift();
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 101.0, 30.0, 5100);
    engine.step(t0 + Duration::from_secs(12) + Duration::from_millis(100));
    for _ in 0..20 {
        touch_rx.poll_events(&mut received).unwrap();
        if !received.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(received.len(), 1);
    assert!((received[0].x - (101.0 - sx as f32)).abs() < 1e-3);

    // Drop client -> engine detects disconnect and reverts to fallback strip.
    drop(touch_rx);
    drop(disp);
    drop(client);
    let before_fallback = sim.lock().unwrap().frame_count();
    for _ in 0..20 {
        engine.step(t0 + Duration::from_secs(13));
        if !engine.has_client() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!engine.has_client());
    assert!(sim.lock().unwrap().frame_count() > before_fallback);
}

#[derive(Default)]
struct MockLifecycleState {
    display_active: bool,
    touch_active: bool,
    backlight_active: bool,
    fail_display_reacquire: u32,
    fail_touch_reopen: u32,
    inject_touch_disconnect: bool,
    inject_display_disconnect: bool,
    display_releases: u32,
    display_reacquires: u32,
    touch_releases: u32,
    touch_reopens: u32,
    backlight_reopens: u32,
}

struct MockRecoveryBackend {
    sim: Arc<Mutex<SimulatorBackend>>,
    state: Arc<Mutex<MockLifecycleState>>,
}

impl DisplayBackend for MockRecoveryBackend {
    fn geometry(&self) -> DisplayGeometry {
        self.sim.lock().unwrap().geometry()
    }

    fn is_active(&self) -> bool {
        self.state.lock().unwrap().display_active
    }

    fn release_device(&mut self) -> pleamar_dfr_hal::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.display_active = false;
        st.display_releases += 1;
        Ok(())
    }

    fn reacquire(&mut self) -> pleamar_dfr_hal::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.fail_display_reacquire > 0 {
            st.fail_display_reacquire -= 1;
            return Err(HalError::Io("drm card still probing".into()));
        }
        st.display_active = true;
        st.display_reacquires += 1;
        Ok(())
    }

    fn present_frame(&mut self, frame: FrameSlice<'_>) -> pleamar_dfr_hal::Result<()> {
        {
            let mut st = self.state.lock().unwrap();
            if st.inject_display_disconnect {
                st.inject_display_disconnect = false;
                st.display_active = false;
                return Err(HalError::Disconnected("DRM EIO on dirtyfb".into()));
            }
            if !st.display_active {
                return Err(HalError::Disconnected("DRM inactive".into()));
            }
        }
        self.sim.lock().unwrap().present_frame(frame)
    }

    fn flush(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.sim.lock().unwrap().flush()
    }
}

impl TouchInputBackend for MockRecoveryBackend {
    fn is_active(&self) -> bool {
        self.state.lock().unwrap().touch_active
    }

    fn release_device(&mut self) -> pleamar_dfr_hal::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.touch_active = false;
        st.touch_releases += 1;
        Ok(())
    }

    fn reopen(&mut self) -> pleamar_dfr_hal::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.fail_touch_reopen > 0 {
            st.fail_touch_reopen -= 1;
            return Err(HalError::Io("evdev node still probing".into()));
        }
        st.touch_active = true;
        st.touch_reopens += 1;
        Ok(())
    }

    fn poll_events(&mut self, out: &mut Vec<TouchEvent>) -> pleamar_dfr_hal::Result<usize> {
        {
            let mut st = self.state.lock().unwrap();
            if st.inject_touch_disconnect {
                st.inject_touch_disconnect = false;
                st.touch_active = false;
                return Err(HalError::Disconnected("evdev ENODEV".into()));
            }
            if !st.touch_active {
                return Ok(0);
            }
        }
        self.sim.lock().unwrap().poll_events(out)
    }
}

impl BacklightBackend for MockRecoveryBackend {
    fn is_active(&self) -> bool {
        self.state.lock().unwrap().backlight_active
    }

    fn reopen(&mut self) -> pleamar_dfr_hal::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.backlight_active = true;
        st.backlight_reopens += 1;
        Ok(())
    }

    fn brightness(&self) -> pleamar_dfr_hal::Result<f32> {
        if !self.state.lock().unwrap().backlight_active {
            return Err(HalError::Disconnected("backlight inactive".into()));
        }
        self.sim.lock().unwrap().brightness()
    }

    fn set_brightness(&mut self, level: f32) -> pleamar_dfr_hal::Result<()> {
        if !self.state.lock().unwrap().backlight_active {
            return Err(HalError::Disconnected("backlight inactive".into()));
        }
        self.sim.lock().unwrap().set_brightness(level)
    }

    fn is_blanked(&self) -> pleamar_dfr_hal::Result<bool> {
        if !self.state.lock().unwrap().backlight_active {
            return Err(HalError::Disconnected("backlight inactive".into()));
        }
        self.sim.lock().unwrap().is_blanked()
    }

    fn set_blanked(&mut self, blanked: bool) -> pleamar_dfr_hal::Result<()> {
        if !self.state.lock().unwrap().backlight_active {
            return Err(HalError::Disconnected("backlight inactive".into()));
        }
        self.sim.lock().unwrap().set_blanked(blanked)
    }
}

#[test]
fn daemon_engine_handles_dormant_boot_prepare_for_sleep_and_disconnect_recovery() {
    let pid = std::process::id();
    let sock = std::env::temp_dir().join(format!("pleamar-dfrd-rec-{pid}.sock"));
    let sysfs_root = std::env::temp_dir().join(format!("pleamar-dfrd-sysfs-{pid}"));
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_dir_all(&sysfs_root);

    let usb_devs = sysfs_root.join("bus/usb/devices");
    let drv_dir = sysfs_root.join("bus/usb/drivers/appletbdrm");
    let t2_dev = usb_devs.join("7-6");
    std::fs::create_dir_all(&t2_dev).unwrap();
    std::fs::create_dir_all(&drv_dir).unwrap();
    std::fs::write(t2_dev.join("idVendor"), "05ac\n").unwrap();
    std::fs::write(t2_dev.join("idProduct"), "8302\n").unwrap();
    std::fs::write(t2_dev.join("bConfigurationValue"), "1\n").unwrap();

    let geom = DisplayGeometry {
        logical_width: 2170,
        logical_height: 60,
        native_orientation: Orientation::Deg270,
        pixel_format: PixelFormat::Xrgb8888,
    };
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            snapshot_path: None,
            auto_snapshot: false,
            initial_brightness: 1.0,
            verbose: false,
        })
        .unwrap(),
    ));

    // Start dormant: DRM/evdev/backlight not ready yet and first DRM reacquire fails once.
    let lifecycle = Arc::new(Mutex::new(MockLifecycleState {
        display_active: false,
        touch_active: false,
        backlight_active: false,
        fail_display_reacquire: 1,
        fail_touch_reopen: 0,
        ..Default::default()
    }));

    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            socket_mode: 0o660,
            pixel_shift: PixelShiftConfig {
                enabled: false,
                ..Default::default()
            },
            recovery: RecoveryConfig {
                initial_backoff: Duration::from_millis(50),
                max_backoff: Duration::from_millis(200),
                max_attempts: None,
            },
            t2_recovery: Some(T2RecoveryConfig {
                usb_devices_root: usb_devs,
                appletbdrm_driver_dir: drv_dir,
                config_settle_delay: Duration::ZERO,
                ..Default::default()
            }),
            ..Default::default()
        },
        Box::new(MockRecoveryBackend {
            sim: sim.clone(),
            state: lifecycle.clone(),
        }),
        Box::new(MockRecoveryBackend {
            sim: sim.clone(),
            state: lifecycle.clone(),
        }),
        Some(Box::new(MockRecoveryBackend {
            sim: sim.clone(),
            state: lifecycle.clone(),
        })),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let (sleep_tx, sleep_rx) = mpsc::channel();
    engine.set_sleep_receiver(sleep_rx);

    // Dormant startup begins in Recovering without presenting to an inactive display.
    assert!(matches!(
        engine.hardware_state(),
        HardwareState::Recovering { .. }
    ));
    assert_eq!(sim.lock().unwrap().frame_count(), 0);

    // First step: T2 USB recovery cycles 0 -> 2, DRM reacquire fails once -> backoff.
    let t0 = Instant::now();
    engine.step(t0);
    assert_eq!(
        std::fs::read_to_string(t2_dev.join("bConfigurationValue"))
            .unwrap()
            .trim(),
        "2"
    );
    assert!(matches!(
        engine.hardware_state(),
        HardwareState::Recovering { attempt: 1, .. }
    ));

    // Advance past backoff -> DRM, evdev, backlight reacquire and fallback strip renders.
    engine.step(t0 + Duration::from_millis(60));
    assert_eq!(engine.hardware_state(), HardwareState::Healthy);
    assert_eq!(sim.lock().unwrap().frame_count(), 1);
    assert_eq!(lifecycle.lock().unwrap().display_reacquires, 1);
    assert_eq!(lifecycle.lock().unwrap().touch_reopens, 1);
    assert_eq!(lifecycle.lock().unwrap().backlight_reopens, 1);

    // Connect a user-session client and submit a distinct custom frame.
    let client = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !engine.has_client() {
            engine.step(t0 + Duration::from_millis(70));
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    let logical = render_default_test_strip(geom.logical_width, geom.logical_height, Some(3));
    let (pw, ph, phys) = transform_frame_to_vec(
        &logical,
        geom.logical_width,
        geom.logical_height,
        PixelFormat::Rgba8888,
        geom.pixel_format,
        geom.native_orientation,
    )
    .unwrap();
    let mut disp = IpcDisplay(client.clone());
    let frames_before_client = sim.lock().unwrap().frame_count();
    let phys_clone = phys.clone();
    std::thread::scope(|s| {
        s.spawn(|| {
            disp.present_frame(FrameSlice {
                width: pw,
                height: ph,
                format: geom.pixel_format,
                data: &phys_clone,
                dirty_rect: None,
            })
            .unwrap();
        });
        for _ in 0..50 {
            engine.step(t0 + Duration::from_millis(80));
            if sim.lock().unwrap().frame_count() > frames_before_client {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let frames_after_client = sim.lock().unwrap().frame_count();
    assert!(frames_after_client > frames_before_client);
    let expected_rgba = sim.lock().unwrap().logical_rgba().to_vec();

    // PrepareForSleep(true) -> releases DRM and evdev, enters Suspended, presents nothing.
    sleep_tx.send(true).unwrap();
    engine.step(t0 + Duration::from_millis(100));
    assert_eq!(engine.hardware_state(), HardwareState::Suspended);
    assert_eq!(lifecycle.lock().unwrap().display_releases, 1);
    assert_eq!(lifecycle.lock().unwrap().touch_releases, 1);
    assert!(!lifecycle.lock().unwrap().display_active);
    assert!(!lifecycle.lock().unwrap().touch_active);
    assert_eq!(sim.lock().unwrap().frame_count(), frames_after_client);

    // PrepareForSleep(false) -> reacquires backends and re-presents cached client frame!
    sleep_tx.send(false).unwrap();
    engine.step(t0 + Duration::from_millis(500));
    assert_eq!(engine.hardware_state(), HardwareState::Healthy);
    assert_eq!(lifecycle.lock().unwrap().display_reacquires, 2);
    assert_eq!(lifecycle.lock().unwrap().touch_reopens, 2);
    assert_eq!(sim.lock().unwrap().frame_count(), frames_after_client + 1);
    assert_eq!(sim.lock().unwrap().logical_rgba(), expected_rgba.as_slice());

    // Mid-stream HalError::Disconnected on evdev -> releases, recovers, and re-presents frame!
    lifecycle.lock().unwrap().inject_touch_disconnect = true;
    engine.step(t0 + Duration::from_millis(600));
    assert_eq!(engine.hardware_state(), HardwareState::Healthy);
    assert_eq!(lifecycle.lock().unwrap().display_releases, 2);
    assert_eq!(lifecycle.lock().unwrap().touch_releases, 2);
    assert_eq!(lifecycle.lock().unwrap().display_reacquires, 3);
    assert_eq!(lifecycle.lock().unwrap().touch_reopens, 3);
    assert_eq!(sim.lock().unwrap().frame_count(), frames_after_client + 2);
    assert_eq!(sim.lock().unwrap().logical_rgba(), expected_rgba.as_slice());

    let _ = std::fs::remove_dir_all(&sysfs_root);
}

#[test]
fn daemon_engine_hides_esc_and_advertises_physical_esc_when_present() {
    let sock =
        std::env::temp_dir().join(format!("pleamar-dfrd-phys-esc-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);

    let geom = DisplayGeometry::apple_silicon_2008x64();
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            snapshot_path: None,
            auto_snapshot: false,
            initial_brightness: 1.0,
            verbose: false,
        })
        .unwrap(),
    ));

    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            socket_mode: 0o660,
            pixel_shift: PixelShiftConfig {
                enabled: false,
                ..Default::default()
            },
            poll_interval: Duration::from_millis(2),
            touchbar_variant: Some(TouchbarVariant::AppleSilicon),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        Some(Box::new(SharedSim(sim.clone()))),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();
    assert_eq!(engine.touchbar_variant(), TouchbarVariant::AppleSilicon);
    assert!(engine.has_physical_esc());

    // Tapping the leftmost button on fallback strip emits F1 (not Esc).
    {
        let mut s = sim.lock().unwrap();
        s.push_logical_touch(0, TouchPhase::Down, 91.0, 32.0, 10);
        s.push_logical_touch(0, TouchPhase::Up, 91.0, 32.0, 20);
    }
    let t0 = Instant::now();
    engine.step(t0);
    assert_eq!(
        sim.lock().unwrap().key_log(),
        &[LoggedKeyEvent {
            key: KeyCode::Function(1),
            action: KeyAction::Tap,
        }]
    );

    // Connected IPC client receives `has_physical_esc == true` in Hello handshake.
    let client = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !engine.has_client() {
            engine.step(t0 + Duration::from_millis(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    assert_eq!(client.touchbar_variant(), TouchbarVariant::AppleSilicon);
    assert!(client.has_physical_esc());
    drop(client);
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn apply_config_updates_power_pixel_shift_wake_suppression_and_reverts_on_disconnect() {
    let sock =
        std::env::temp_dir().join(format!("pleamar-dfrd-cfg-test-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);

    let geom = DisplayGeometry {
        logical_width: 2170,
        logical_height: 60,
        native_orientation: Orientation::Deg270,
        pixel_format: PixelFormat::Xrgb8888,
    };
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            snapshot_path: None,
            auto_snapshot: false,
            initial_brightness: 1.0,
            verbose: false,
        })
        .unwrap(),
    ));

    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            socket_mode: 0o660,
            pixel_shift: PixelShiftConfig {
                enabled: true,
                max_shift_x: 2,
                max_shift_y: 1,
                step_interval: Duration::from_secs(5),
            },
            oled_power: OledPowerConfig {
                dim_after: Duration::from_secs(45),
                fade_duration: Duration::from_millis(1500),
                blank_after: Duration::from_secs(60),
                dim_brightness: 0.15,
                active_brightness: 1.0,
            },
            adaptive_brightness: false,
            suppress_wake_touch: true,
            poll_interval: Duration::from_millis(2),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        Some(Box::new(SharedSim(sim.clone()))),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let client = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !engine.has_client() {
            engine.step(Instant::now());
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });

    // Advance pixel shift to (1, 0) first.
    let t0 = Instant::now();
    engine.step(t0 + Duration::from_secs(5));
    assert_eq!(engine.current_pixel_shift(), (1, 0));
    let frames_before_reload = sim.lock().unwrap().frame_count();

    // Client pushes custom UserConfig: disable pixel shift, lower active brightness, disable wake touch suppression,
    // and shorten blank_after_secs to 10s.
    let custom = UserConfig {
        oled: OledSettings {
            dim_after_secs: 8,
            blank_after_secs: 12,
            fade_duration_ms: 500,
            dim_brightness: 0.1,
            active_brightness: 0.5,
            adaptive_brightness: false,
            min_adaptive_brightness: 0.25,
            wake_on_keyboard: true,
            wake_on_pointer: true,
            suppress_wake_touch: false,
        },
        pixel_shift: PixelShiftSettings {
            enabled: false,
            max_shift_x_px: 2,
            max_shift_y_px: 1,
            step_interval_secs: 60,
        },
    };
    client.apply_config(&custom).unwrap();
    for _ in 0..10 {
        engine.step(t0 + Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(2));
    }

    // Disabling pixel shift resets offset to (0,0) and immediately re-presents cached frame.
    assert_eq!(engine.current_pixel_shift(), (0, 0));
    assert!(sim.lock().unwrap().frame_count() > frames_before_reload);
    assert!((sim.lock().unwrap().brightness().unwrap() - 0.5).abs() < 0.02);

    // Blank at t0 + 16s (>= 10s idle), then tap with suppress_wake_touch=false -> tap must forward to client!
    engine.step(t0 + Duration::from_secs(16));
    assert!(sim.lock().unwrap().is_blanked().unwrap());
    {
        let mut s = sim.lock().unwrap();
        s.push_logical_touch(0, TouchPhase::Down, 80.0, 30.0, 100);
        s.push_logical_touch(0, TouchPhase::Up, 80.0, 30.0, 110);
    }
    engine.step(t0 + Duration::from_secs(17));
    assert!(!sim.lock().unwrap().is_blanked().unwrap());
    let mut rx_touch = Vec::new();
    let mut ipc_touch = IpcTouch(client.clone());
    for _ in 0..10 {
        let _ = ipc_touch.poll_events(&mut rx_touch);
        if rx_touch.len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rx_touch.len(), 2);

    // Disconnecting client reverts active_brightness back to base system config (1.0) and re-enables pixel shift.
    drop(ipc_touch);
    drop(client);
    for _ in 0..10 {
        engine.step(t0 + Duration::from_secs(18));
        if !engine.has_client() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!engine.has_client());
    assert!((sim.lock().unwrap().brightness().unwrap() - 1.0).abs() < 0.02);
    engine.step(t0 + Duration::from_secs(24));
    assert_eq!(engine.current_pixel_shift(), (1, 0));

    let _ = std::fs::remove_file(&sock);
}

#[test]
fn second_client_preempts_without_disconnecting_standby_and_restores_on_exit() {
    let sock = std::env::temp_dir().join(format!(
        "pleamar-dfrd-stack-test-{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&sock);
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    let geom = sim.lock().unwrap().geometry();
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            adaptive_brightness: false,
            poll_interval: Duration::from_millis(2),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        Some(Box::new(SharedSim(sim.clone()))),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let t0 = Instant::now();
    let connect_client = |engine: &mut DaemonEngine| {
        std::thread::scope(|s| {
            let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
            while !h.is_finished() {
                engine.step(t0);
                std::thread::sleep(Duration::from_millis(2));
            }
            h.join().unwrap()
        })
    };
    let (pw, ph, phys_a) = transform_frame_to_vec(
        &render_default_test_strip(geom.logical_width, geom.logical_height, Some(0)),
        geom.logical_width,
        geom.logical_height,
        PixelFormat::Rgba8888,
        geom.pixel_format,
        geom.native_orientation,
    )
    .unwrap();
    let send_frame = |engine: &mut DaemonEngine, disp: &mut IpcDisplay, phys: &[u8]| {
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                disp.present_frame(FrameSlice {
                    width: pw,
                    height: ph,
                    format: geom.pixel_format,
                    data: phys,
                    dirty_rect: None,
                })
                .unwrap();
            });
            while !h.is_finished() {
                engine.step(t0);
                std::thread::sleep(Duration::from_millis(2));
            }
            h.join().unwrap();
        });
    };

    // Client A (background session) connects, sets brightness=0.8, presents frame A.
    let client_a = connect_client(&mut engine);
    let mut cfg_a = UserConfig::default();
    cfg_a.oled.active_brightness = 0.8;
    cfg_a.oled.adaptive_brightness = false;
    client_a.apply_config(&cfg_a).unwrap();

    let mut disp_a = IpcDisplay(client_a.clone());
    send_frame(&mut engine, &mut disp_a, &phys_a);
    for _ in 0..20 {
        engine.step(t0);
        if (sim.lock().unwrap().brightness().unwrap() - 0.8).abs() < 0.02
            && sim.lock().unwrap().frame_count() >= 2
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!((sim.lock().unwrap().brightness().unwrap() - 0.8).abs() < 0.02);

    // Client B (e.g. `pleamar-dfr --scene ...`) connects while Client A stays connected.
    let client_b = connect_client(&mut engine);
    let mut cfg_b = UserConfig::default();
    cfg_b.oled.active_brightness = 0.4;
    cfg_b.oled.adaptive_brightness = false;
    client_b.apply_config(&cfg_b).unwrap();

    let (_, _, phys_b) = transform_frame_to_vec(
        &render_default_test_strip(geom.logical_width, geom.logical_height, Some(3)),
        geom.logical_width,
        geom.logical_height,
        PixelFormat::Rgba8888,
        geom.pixel_format,
        geom.native_orientation,
    )
    .unwrap();
    let mut disp_b = IpcDisplay(client_b.clone());
    let frames_before_b = sim.lock().unwrap().frame_count();
    send_frame(&mut engine, &mut disp_b, &phys_b);
    for _ in 0..20 {
        engine.step(t0);
        if sim.lock().unwrap().frame_count() > frames_before_b
            && (sim.lock().unwrap().brightness().unwrap() - 0.4).abs() < 0.02
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!client_a.is_disconnected());
    assert!(!client_b.is_disconnected());
    assert!((sim.lock().unwrap().brightness().unwrap() - 0.4).abs() < 0.02);

    // Standby Client A submitting a frame does not overwrite active Client B's display.
    let frames_during_b = sim.lock().unwrap().frame_count();
    let (_, _, phys_a2) = transform_frame_to_vec(
        &render_default_test_strip(geom.logical_width, geom.logical_height, Some(1)),
        geom.logical_width,
        geom.logical_height,
        PixelFormat::Rgba8888,
        geom.pixel_format,
        geom.native_orientation,
    )
    .unwrap();
    send_frame(&mut engine, &mut disp_a, &phys_a2);
    for _ in 0..10 {
        engine.step(t0);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(sim.lock().unwrap().frame_count(), frames_during_b);
    assert!(!client_a.is_disconnected());

    // Touch events route only to active Client B.
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 120.0, 30.0, 100);
    engine.step(t0 + Duration::from_millis(10));
    let mut touch_a = IpcTouch(client_a.clone());
    let mut touch_b = IpcTouch(client_b.clone());
    let mut rx_a = Vec::new();
    let mut rx_b = Vec::new();
    for _ in 0..15 {
        let _ = touch_a.poll_events(&mut rx_a);
        let _ = touch_b.poll_events(&mut rx_b);
        if !rx_b.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(rx_a.is_empty());
    assert_eq!(rx_b.len(), 1);

    // Client B disconnects -> Client A resumes immediately with its config and latest frame!
    drop(touch_b);
    drop(disp_b);
    drop(client_b);
    let frames_before_restore = sim.lock().unwrap().frame_count();
    for _ in 0..20 {
        engine.step(t0 + Duration::from_millis(20));
        if sim.lock().unwrap().frame_count() > frames_before_restore {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(engine.has_client());
    assert!(!client_a.is_disconnected());
    assert!(sim.lock().unwrap().frame_count() > frames_before_restore);
    assert!((sim.lock().unwrap().brightness().unwrap() - 0.8).abs() < 0.02);

    // Subsequent touch routes back to Client A.
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 140.0, 30.0, 200);
    engine.step(t0 + Duration::from_millis(30));
    for _ in 0..15 {
        let _ = touch_a.poll_events(&mut rx_a);
        if !rx_a.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rx_a.len(), 1);

    // Client A disconnects -> reverts to base config and fallback strip.
    drop(touch_a);
    drop(disp_a);
    drop(client_a);
    for _ in 0..20 {
        engine.step(t0 + Duration::from_millis(40));
        if !engine.has_client() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!engine.has_client());
    assert!((sim.lock().unwrap().brightness().unwrap() - 1.0).abs() < 0.02);

    let _ = std::fs::remove_file(&sock);
}

#[test]
fn snapshot_request_captures_live_frame_without_disrupting_active_client() {
    let sock = std::env::temp_dir().join(format!(
        "pleamar-dfrd-snap-test-{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&sock);
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            ..SimulatorConfig::default()
        })
        .unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            pixel_shift: PixelShiftConfig {
                enabled: false,
                ..Default::default()
            },
            poll_interval: Duration::from_millis(2),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        None,
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let t0 = Instant::now();
    // 1. Snapshot while in fallback mode returns logical dimensions matching simulator.
    let (fb_w, fb_h, fb_px) = std::thread::scope(|s| {
        let h = s.spawn(|| pleamar_dfr_ipc::request_snapshot(&sock).unwrap());
        for _ in 0..50 {
            engine.step(t0 + Duration::from_millis(5));
            if h.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    assert_eq!((fb_w, fb_h), (2170, 60));
    assert_eq!(fb_px, sim.lock().unwrap().logical_rgba());
    assert!(!engine.has_client());

    // 2. Connect active client and submit a distinct frame.
    let client = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !engine.has_client() {
            engine.step(t0 + Duration::from_millis(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    let logical = render_default_test_strip(geom.logical_width, geom.logical_height, Some(2));
    let (pw, ph, phys) = transform_frame_to_vec(
        &logical,
        geom.logical_width,
        geom.logical_height,
        PixelFormat::Rgba8888,
        geom.pixel_format,
        geom.native_orientation,
    )
    .unwrap();
    let mut disp = IpcDisplay(client.clone());
    let frames_before_client = sim.lock().unwrap().frame_count();
    std::thread::scope(|s| {
        s.spawn(|| {
            disp.present_frame(FrameSlice {
                width: pw,
                height: ph,
                format: geom.pixel_format,
                data: &phys,
                dirty_rect: None,
            })
            .unwrap();
        });
        for _ in 0..50 {
            engine.step(t0 + Duration::from_millis(15));
            if sim.lock().unwrap().frame_count() > frames_before_client {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let frames_before_snap = sim.lock().unwrap().frame_count();
    assert!(frames_before_snap > frames_before_client);
    let expected_rgba = sim.lock().unwrap().logical_rgba().to_vec();

    // 3. Snapshot returns active client frame without disconnecting or extra display presents.
    let (snap_w, snap_h, snap_px) = std::thread::scope(|s| {
        let h = s.spawn(|| pleamar_dfr_ipc::request_snapshot(&sock).unwrap());
        for _ in 0..50 {
            engine.step(t0 + Duration::from_millis(20));
            if h.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    assert_eq!((snap_w, snap_h), (2170, 60));
    assert_eq!(snap_px, expected_rgba);
    assert!(!client.is_disconnected());
    assert!(engine.has_client());
    assert_eq!(sim.lock().unwrap().frame_count(), frames_before_snap);

    drop(disp);
    drop(client);
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn fallback_strip_respects_pixel_shift_safe_insets_without_cropping() {
    let w = 2170u32;
    let h = 60u32;
    let ps_cfg = PixelShiftConfig {
        enabled: true,
        max_shift_x: 8,
        max_shift_y: 4,
        step_interval: Duration::from_secs(60),
    };
    let (inset_x, inset_y) = ps_cfg.safe_insets();
    assert_eq!((inset_x, inset_y), (8, 4));

    let strip = FallbackStrip::with_esc_and_insets(w, h, true, inset_x, inset_y);
    let rendered = strip.render_rgba();
    assert_eq!(rendered.len(), w as usize * h as usize * 4);

    // Every non-black pixel must stay inside [inset_x .. w - inset_x, inset_y .. h - inset_y].
    for y in 0..h {
        for x in 0..w {
            let idx = (y as usize * w as usize + x as usize) * 4;
            let px = &rendered[idx..idx + 4];
            if px != [0, 0, 0, 255] {
                assert!(
                    x >= u32::from(inset_x)
                        && x < w - u32::from(inset_x)
                        && y >= u32::from(inset_y)
                        && y < h - u32::from(inset_y),
                    "non-black pixel at ({x},{y}) fell outside safe area"
                );
            }
        }
    }

    // Applying every orbital shift in the schedule must preserve total non-black pixel count.
    let count_non_black = |buf: &[u8]| -> usize {
        buf.as_chunks::<4>()
            .0
            .iter()
            .filter(|p| **p != [0, 0, 0, 255])
            .count()
    };
    let base_non_black = count_non_black(&rendered);
    assert!(base_non_black > 0);
    let mgr = PixelShiftManager::new(ps_cfg, Instant::now());
    let mut shifted = vec![0u8; rendered.len()];
    for &(dx, dy) in mgr.schedule() {
        apply_pixel_shift(&rendered, w, h, dx, dy, &mut shifted).unwrap();
        assert_eq!(
            count_non_black(&shifted),
            base_non_black,
            "fallback strip cropped at shift ({dx}, {dy})"
        );
    }

    // Also verify DaemonEngine updates fallback rendering when pixel_shift config changes dynamically.
    let sock =
        std::env::temp_dir().join(format!("pleamar-dfrd-fb-shift-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            ..SimulatorConfig::default()
        })
        .unwrap(),
    ));
    let t0 = Instant::now();
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            pixel_shift: PixelShiftConfig {
                enabled: true,
                max_shift_x: 8,
                max_shift_y: 4,
                step_interval: Duration::from_secs(60),
            },
            poll_interval: Duration::from_millis(2),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        None,
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();
    let frames_initial = sim.lock().unwrap().frame_count();
    let fb_with_shift = sim.lock().unwrap().logical_rgba().to_vec();

    // Disabling pixel shift dynamically re-renders fallback strip for the full area.
    let mut user_cfg = UserConfig::default();
    user_cfg.pixel_shift.enabled = false;
    engine.apply_user_config(&user_cfg, t0 + Duration::from_millis(5));
    assert!(sim.lock().unwrap().frame_count() > frames_initial);
    assert_ne!(sim.lock().unwrap().logical_rgba(), fb_with_shift.as_slice());

    let _ = std::fs::remove_file(&sock);
}

#[test]
fn held_keys_are_released_when_client_disconnects_or_is_preempted() {
    let sock =
        std::env::temp_dir().join(format!("pleamar-dfrd-heldkeys-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            adaptive_brightness: false,
            poll_interval: Duration::from_millis(2),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        None,
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let t0 = Instant::now();
    let client_a = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !h.is_finished() {
            engine.step(t0);
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    let mut keys_a = IpcKeys(client_a.clone());
    keys_a.emit_key(KeyCode::Esc, KeyAction::Press).unwrap();
    keys_a
        .emit_key(KeyCode::VolumeUp, KeyAction::Press)
        .unwrap();
    for _ in 0..10 {
        engine.step(t0);
        if sim.lock().unwrap().key_log().len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(sim.lock().unwrap().key_log().len(), 2);

    // Client B preempts Client A -> held keys from Client A must be released automatically.
    let client_b = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !h.is_finished() {
            engine.step(t0);
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    let mut keys_b = IpcKeys(client_b.clone());
    keys_b
        .emit_key(KeyCode::Function(1), KeyAction::Press)
        .unwrap();
    for _ in 0..10 {
        engine.step(t0);
        if sim.lock().unwrap().key_log().len() >= 5 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    {
        let log = sim.lock().unwrap();
        let released: Vec<KeyCode> = log
            .key_log()
            .iter()
            .filter(|e| e.action == KeyAction::Release)
            .map(|e| e.key)
            .collect();
        assert!(released.contains(&KeyCode::Esc));
        assert!(released.contains(&KeyCode::VolumeUp));
    }

    // Disconnecting Client B must release its held Function(1) key automatically.
    drop(keys_b);
    drop(client_b);
    for _ in 0..15 {
        engine.step(t0);
        if sim
            .lock()
            .unwrap()
            .key_log()
            .iter()
            .any(|e| e.key == KeyCode::Function(1) && e.action == KeyAction::Release)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        sim.lock()
            .unwrap()
            .key_log()
            .iter()
            .any(|e| e.key == KeyCode::Function(1) && e.action == KeyAction::Release)
    );

    drop(keys_a);
    drop(client_a);
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn peer_uid_authorization_enforces_root_seat_and_non_systemd_rules() {
    let root = std::env::temp_dir().join(format!("pleamar-dfrd-auth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let seat0 = root.join("seats/seat0");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(seat0.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();

    // Non-systemd mode (no seat0 file): allows root, same UID >= 1000, rejects <1000/nobody and cross-UID hijack.
    assert!(is_peer_uid_authorized_in(
        0, 0, None, None, &seat0, &sessions
    ));
    assert!(is_peer_uid_authorized_in(
        1000, 0, None, None, &seat0, &sessions
    ));
    assert!(!is_peer_uid_authorized_in(
        33, 0, None, None, &seat0, &sessions
    ));
    assert!(!is_peer_uid_authorized_in(
        65534, 0, None, None, &seat0, &sessions
    ));
    assert!(!is_peer_uid_authorized_in(
        1001,
        0,
        None,
        Some(1000),
        &seat0,
        &sessions
    ));

    // Systemd seat0 mode: only root, SUDO_UID, or active seat0 session UID is authorized.
    std::fs::write(&seat0, "ACTIVE=c2\nACTIVE_UID=1000\n").unwrap();
    std::fs::write(sessions.join("c2"), "UID=1000\nSEAT=seat0\nSTATE=active\n").unwrap();
    assert!(is_peer_uid_authorized_in(
        0, 0, None, None, &seat0, &sessions
    ));
    assert!(is_peer_uid_authorized_in(
        1000, 0, None, None, &seat0, &sessions
    ));
    assert!(!is_peer_uid_authorized_in(
        1001, 0, None, None, &seat0, &sessions
    ));
    assert!(!is_peer_uid_authorized_in(
        65534, 0, None, None, &seat0, &sessions
    ));
    assert!(is_peer_uid_authorized_in(
        1002,
        0,
        Some(1002),
        None,
        &seat0,
        &sessions
    ));

    // Unprivileged daemon (e.g. --simulator) only accepts its own EUID or root.
    assert!(is_peer_uid_authorized_in(
        1000, 1000, None, None, &seat0, &sessions
    ));
    assert!(!is_peer_uid_authorized_in(
        1001, 1000, None, None, &seat0, &sessions
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sleep_blanks_oled_with_inhibitor_ack_and_wakes_at_adaptive_brightness() {
    let pid = std::process::id();
    let sock = std::env::temp_dir().join(format!("pleamar-dfrd-sleep-ack-{pid}.sock"));
    let bl_dir = std::env::temp_dir().join(format!("pleamar-dfrd-prim-bl-{pid}"));
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_dir_all(&bl_dir);
    std::fs::create_dir_all(&bl_dir).unwrap();
    std::fs::write(bl_dir.join("max_brightness"), "1000\n").unwrap();
    std::fs::write(bl_dir.join("brightness"), "400\n").unwrap();

    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            adaptive_brightness: true,
            min_adaptive_brightness: 0.2,
            primary_backlight_dir: Some(bl_dir.clone()),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        Some(Box::new(SharedSim(sim.clone()))),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    // Expected adaptive brightness: 0.2 + (1.0 - 0.2) * 0.4 = 0.52.
    assert!((sim.lock().unwrap().brightness().unwrap() - 0.52).abs() < 0.02);

    let (pwr_tx, pwr_rx) = mpsc::channel();
    engine.set_power_receiver(pwr_rx);

    let t0 = Instant::now();
    let (ack_tx, ack_rx) = mpsc::channel();
    pwr_tx
        .send(SystemPowerEvent::PrepareForSleep {
            sleeping: true,
            ack: Some(ack_tx),
        })
        .unwrap();
    engine.step(t0);

    // PrepareForSleep(true) must blank the OLED and signal the sleep-inhibitor ack immediately.
    assert_eq!(engine.hardware_state(), HardwareState::Suspended);
    assert!(sim.lock().unwrap().is_blanked().unwrap());
    assert!(ack_rx.try_recv().is_ok());

    // PrepareForSleep(false) wakes OLED directly at adaptive brightness (0.52), not 1.0.
    pwr_tx
        .send(SystemPowerEvent::PrepareForSleep {
            sleeping: false,
            ack: None,
        })
        .unwrap();
    engine.step(t0 + Duration::from_secs(5));
    assert_eq!(engine.hardware_state(), HardwareState::Healthy);
    assert!(!sim.lock().unwrap().is_blanked().unwrap());
    assert!((sim.lock().unwrap().brightness().unwrap() - 0.52).abs() < 0.02);

    let _ = std::fs::remove_dir_all(&bl_dir);
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn lid_close_blanks_touchbar_suppresses_wake_and_reopens_cleanly() {
    let pid = std::process::id();
    let sock = std::env::temp_dir().join(format!("pleamar-dfrd-lid-{pid}.sock"));
    let lid_root = std::env::temp_dir().join(format!("pleamar-dfrd-lid-acpi-{pid}"));
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_dir_all(&lid_root);
    let lid0 = lid_root.join("LID0");
    std::fs::create_dir_all(&lid0).unwrap();
    std::fs::write(lid0.join("state"), "state:      open\n").unwrap();
    assert_eq!(read_acpi_lid_closed_in(&lid_root), Some(false));

    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            adaptive_brightness: false,
            acpi_lid_root: Some(lid_root.clone()),
            pixel_shift: PixelShiftConfig {
                enabled: true,
                max_shift_x: 2,
                max_shift_y: 1,
                step_interval: Duration::from_secs(1),
            },
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        Some(Box::new(SharedSim(sim.clone()))),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let t0 = Instant::now();
    std::fs::write(lid0.join("state"), "state:      closed\n").unwrap();
    assert_eq!(read_acpi_lid_closed_in(&lid_root), Some(true));
    engine.step(t0 + Duration::from_secs(1));
    assert!(engine.is_lid_closed());
    assert!(sim.lock().unwrap().is_blanked().unwrap());
    let frames_while_closed = sim.lock().unwrap().frame_count();

    // Touches and pixel-shift ticks while lid is closed must not wake or redraw the Touch Bar.
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 89.0, 30.0, 100);
    engine.step(t0 + Duration::from_secs(3));
    assert!(sim.lock().unwrap().is_blanked().unwrap());
    assert_eq!(sim.lock().unwrap().frame_count(), frames_while_closed);
    assert!(sim.lock().unwrap().key_log().is_empty());

    // Opening the lid wakes the OLED and re-presents the strip.
    std::fs::write(lid0.join("state"), "state:      open\n").unwrap();
    engine.step(t0 + Duration::from_secs(4));
    assert!(!engine.is_lid_closed());
    assert!(!sim.lock().unwrap().is_blanked().unwrap());
    assert!(sim.lock().unwrap().frame_count() > frames_while_closed);

    let _ = std::fs::remove_dir_all(&lid_root);
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn forced_t2_usb_cycle_releases_active_display_before_cycling_config() {
    let pid = std::process::id();
    let sock = std::env::temp_dir().join(format!("pleamar-dfrd-t2split-{pid}.sock"));
    let sysfs_root = std::env::temp_dir().join(format!("pleamar-dfrd-t2split-sysfs-{pid}"));
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_dir_all(&sysfs_root);

    let usb_devs = sysfs_root.join("bus/usb/devices");
    let drv_dir = sysfs_root.join("bus/usb/drivers/appletbdrm");
    let t2_dev = usb_devs.join("7-6");
    let iface = t2_dev.join("7-6:2.1");
    std::fs::create_dir_all(&iface).unwrap();
    std::fs::create_dir_all(&drv_dir).unwrap();
    std::fs::write(t2_dev.join("idVendor"), "05ac\n").unwrap();
    std::fs::write(t2_dev.join("idProduct"), "8302\n").unwrap();
    std::fs::write(t2_dev.join("bConfigurationValue"), "2\n").unwrap();
    std::fs::write(iface.join("bInterfaceClass"), "10\n").unwrap();
    std::os::unix::fs::symlink(&drv_dir, iface.join("driver")).unwrap();

    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    // Display succeeds first, while touch fails once -> sets `force_usb_cycle_next = true`.
    let lifecycle = Arc::new(Mutex::new(MockLifecycleState {
        display_active: false,
        touch_active: false,
        backlight_active: false,
        fail_display_reacquire: 0,
        fail_touch_reopen: 1,
        ..Default::default()
    }));

    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            recovery: RecoveryConfig {
                initial_backoff: Duration::from_millis(20),
                max_backoff: Duration::from_millis(50),
                max_attempts: None,
            },
            t2_recovery: Some(T2RecoveryConfig {
                usb_devices_root: usb_devs,
                appletbdrm_driver_dir: drv_dir,
                config_settle_delay: Duration::ZERO,
                ..Default::default()
            }),
            ..Default::default()
        },
        Box::new(MockRecoveryBackend {
            sim: sim.clone(),
            state: lifecycle.clone(),
        }),
        Box::new(MockRecoveryBackend {
            sim: sim.clone(),
            state: lifecycle.clone(),
        }),
        Some(Box::new(MockRecoveryBackend {
            sim: sim.clone(),
            state: lifecycle.clone(),
        })),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let t0 = Instant::now();
    // Attempt 1: display succeeds, touch fails -> display is active, `force_usb_cycle_next` set.
    engine.step(t0);
    assert!(lifecycle.lock().unwrap().display_active);
    assert!(!lifecycle.lock().unwrap().touch_active);
    assert_eq!(lifecycle.lock().unwrap().display_releases, 0);

    // Attempt 2: before forced USB config cycle, active display MUST be released and reacquired.
    engine.step(t0 + Duration::from_millis(30));
    assert_eq!(engine.hardware_state(), HardwareState::Healthy);
    assert_eq!(lifecycle.lock().unwrap().display_releases, 1);
    assert_eq!(lifecycle.lock().unwrap().display_reacquires, 2);
    assert_eq!(lifecycle.lock().unwrap().touch_reopens, 1);

    let _ = std::fs::remove_dir_all(&sysfs_root);
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn touch_cancel_emitted_on_client_preemption_and_sleep() {
    let sock = std::env::temp_dir().join(format!(
        "pleamar-dfrd-touchcancel-{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&sock);
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            adaptive_brightness: false,
            pixel_shift: PixelShiftConfig {
                enabled: false,
                ..Default::default()
            },
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        Some(Box::new(SharedSim(sim.clone()))),
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let t0 = Instant::now();
    let connect_and_promote = |engine: &mut DaemonEngine| {
        let client = std::thread::scope(|s| {
            let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
            while !h.is_finished() {
                engine.step(t0);
                std::thread::sleep(Duration::from_millis(2));
            }
            h.join().unwrap()
        });
        client.apply_config(&UserConfig::default()).unwrap();
        for _ in 0..10 {
            engine.step(t0);
            std::thread::sleep(Duration::from_millis(2));
        }
        client
    };

    let client_a = connect_and_promote(&mut engine);
    let mut touch_a = IpcTouch(client_a.clone());

    // Client A receives Down on slot 0 and holds finger down.
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 100.0, 30.0, 10);
    engine.step(t0 + Duration::from_millis(5));
    let mut rx_a = Vec::new();
    for _ in 0..10 {
        let _ = touch_a.poll_events(&mut rx_a);
        if !rx_a.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rx_a.len(), 1);
    assert_eq!(rx_a[0].phase, TouchPhase::Down);

    // Client B connects and preempts Client A -> Client A must receive TouchPhase::Cancel.
    let client_b = connect_and_promote(&mut engine);
    let mut touch_b = IpcTouch(client_b.clone());
    rx_a.clear();
    for _ in 0..15 {
        let _ = touch_a.poll_events(&mut rx_a);
        if !rx_a.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rx_a.len(), 1);
    assert_eq!(rx_a[0].slot, 0);
    assert_eq!(rx_a[0].phase, TouchPhase::Cancel);

    // Client B holds finger on slot 1, then PrepareForSleep(true) fires -> Client B gets Cancel.
    sim.lock()
        .unwrap()
        .push_logical_touch(1, TouchPhase::Down, 200.0, 30.0, 20);
    engine.step(t0 + Duration::from_millis(10));
    let mut rx_b = Vec::new();
    for _ in 0..15 {
        let _ = touch_b.poll_events(&mut rx_b);
        if !rx_b.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rx_b.len(), 1);
    assert_eq!(rx_b[0].phase, TouchPhase::Down);

    engine.on_prepare_for_sleep(true, t0 + Duration::from_millis(20));
    rx_b.clear();
    for _ in 0..15 {
        let _ = touch_b.poll_events(&mut rx_b);
        if !rx_b.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rx_b.len(), 1);
    assert_eq!(rx_b[0].slot, 1);
    assert_eq!(rx_b[0].phase, TouchPhase::Cancel);

    let _ = std::fs::remove_file(&sock);
}

#[test]
fn seat0_switch_suspends_background_user_to_fallback_and_restores_on_return() {
    let pid = std::process::id();
    let sock = std::env::temp_dir().join(format!("pleamar-dfrd-seat-sw-{pid}.sock"));
    let root = std::env::temp_dir().join(format!("pleamar-dfrd-seat-sw-dir-{pid}"));
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_dir_all(&root);
    let seat0 = root.join("seats/seat0");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(seat0.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();

    let my_uid = unsafe { libc::geteuid() };
    std::fs::write(&seat0, format!("ACTIVE=c1\nACTIVE_UID={my_uid}\n")).unwrap();
    std::fs::write(
        sessions.join("c1"),
        format!("UID={my_uid}\nSEAT=seat0\nSTATE=active\n"),
    )
    .unwrap();

    let geom = DisplayGeometry::macbook_intel_2170x60();
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            ..Default::default()
        })
        .unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            adaptive_brightness: false,
            pixel_shift: PixelShiftConfig {
                enabled: false,
                ..Default::default()
            },
            seat0_path: seat0.clone(),
            sessions_dir: sessions.clone(),
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        None,
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();
    let fallback_rgba = sim.lock().unwrap().logical_rgba().to_vec();

    let t0 = Instant::now();
    let client = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !h.is_finished() {
            engine.step(t0);
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    let custom_logical =
        render_default_test_strip(geom.logical_width, geom.logical_height, Some(3));
    let (pw, ph, phys) = transform_frame_to_vec(
        &custom_logical,
        geom.logical_width,
        geom.logical_height,
        PixelFormat::Rgba8888,
        geom.pixel_format,
        geom.native_orientation,
    )
    .unwrap();
    let mut disp = IpcDisplay(client.clone());
    std::thread::scope(|s| {
        let h = s.spawn(|| {
            disp.present_frame(FrameSlice {
                width: pw,
                height: ph,
                format: geom.pixel_format,
                data: &phys,
                dirty_rect: None,
            })
            .unwrap();
        });
        while !h.is_finished() {
            engine.step(t0);
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap();
    });
    for _ in 0..10 {
        engine.step(t0);
        std::thread::sleep(Duration::from_millis(2));
    }
    let client_rgba = sim.lock().unwrap().logical_rgba().to_vec();
    assert_ne!(client_rgba, fallback_rgba);

    // Switch seat0 to another user / greeter -> reverts to fallback strip and routes touches to fallback.
    let other_uid = my_uid.saturating_add(1);
    std::fs::write(&seat0, format!("ACTIVE=c2\nACTIVE_UID={other_uid}\n")).unwrap();
    std::fs::write(
        sessions.join("c1"),
        format!("UID={my_uid}\nSEAT=seat0\nSTATE=online\n"),
    )
    .unwrap();
    std::fs::write(
        sessions.join("c2"),
        format!("UID={other_uid}\nSEAT=seat0\nSTATE=active\n"),
    )
    .unwrap();
    engine.enforce_seat_authorization(0, t0 + Duration::from_millis(300));
    assert!(sim.lock().unwrap().logical_rgba() == fallback_rgba.as_slice());
    assert!(!client.is_disconnected());

    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 89.0, 30.0, 100);
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Up, 89.0, 30.0, 110);
    engine.step(t0 + Duration::from_millis(310));
    assert_eq!(
        sim.lock().unwrap().key_log(),
        &[LoggedKeyEvent {
            key: KeyCode::Esc,
            action: KeyAction::Tap,
        }]
    );

    // Switch seat0 back to original user -> restores client frame automatically.
    std::fs::write(&seat0, format!("ACTIVE=c1\nACTIVE_UID={my_uid}\n")).unwrap();
    std::fs::write(
        sessions.join("c1"),
        format!("UID={my_uid}\nSEAT=seat0\nSTATE=active\n"),
    )
    .unwrap();
    std::fs::write(
        sessions.join("c2"),
        format!("UID={other_uid}\nSEAT=seat0\nSTATE=online\n"),
    )
    .unwrap();
    engine.enforce_seat_authorization(0, t0 + Duration::from_millis(600));
    assert!(sim.lock().unwrap().logical_rgba() == client_rgba.as_slice());

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn software_oled_blanking_works_without_sysfs_backlight() {
    let sock =
        std::env::temp_dir().join(format!("pleamar-dfrd-sw-blank-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig::default()).unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            oled_power: OledPowerConfig {
                dim_after: Duration::from_secs(5),
                fade_duration: Duration::from_millis(500),
                blank_after: Duration::from_secs(10),
                dim_brightness: 0.2,
                active_brightness: 1.0,
            },
            pixel_shift: PixelShiftConfig {
                enabled: false,
                ..Default::default()
            },
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        None,
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();
    let fallback_rgba = sim.lock().unwrap().logical_rgba().to_vec();

    // Advance past blank_after -> software blank paints all-black OLED frame.
    let t0 = Instant::now();
    engine.step(t0 + Duration::from_secs(12));
    assert!(
        sim.lock()
            .unwrap()
            .logical_rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [0, 0, 0, 255])
    );

    // Touch wakes OLED and restores the strip (while suppressing the waking tap).
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 89.0, 30.0, 100);
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Up, 89.0, 30.0, 110);
    engine.step(t0 + Duration::from_secs(13));
    assert_eq!(sim.lock().unwrap().logical_rgba(), fallback_rgba.as_slice());
    assert!(sim.lock().unwrap().key_log().is_empty());

    let _ = std::fs::remove_file(&sock);
}

#[test]
fn snapshot_client_does_not_steal_touches_from_active_session() {
    let sock = std::env::temp_dir().join(format!(
        "pleamar-dfrd-snap-focus-{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&sock);
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let sim = Arc::new(Mutex::new(
        SimulatorBackend::new(SimulatorConfig {
            geometry: geom,
            ..Default::default()
        })
        .unwrap(),
    ));
    let mut engine = DaemonEngine::new(
        DaemonConfig {
            socket_path: sock.clone(),
            adaptive_brightness: false,
            pixel_shift: PixelShiftConfig {
                enabled: false,
                ..Default::default()
            },
            touchbar_variant: Some(TouchbarVariant::T2NoEsc),
            ..Default::default()
        },
        Box::new(SharedSim(sim.clone())),
        Box::new(SharedSim(sim.clone())),
        None,
        Box::new(SharedSim(sim.clone())),
    )
    .unwrap();

    let t0 = Instant::now();
    let client = std::thread::scope(|s| {
        let h = s.spawn(|| IpcClient::connect(&sock).unwrap());
        while !h.is_finished() {
            engine.step(t0);
            std::thread::sleep(Duration::from_millis(2));
        }
        h.join().unwrap()
    });
    client.apply_config(&UserConfig::default()).unwrap();
    for _ in 0..10 {
        engine.step(t0);
        std::thread::sleep(Duration::from_millis(2));
    }

    // Open a raw socket (simulating a snapshot tool between connect() and RequestSnapshot).
    let mut snap_sock = UnixStream::connect(&sock).unwrap();
    engine.step(t0 + Duration::from_millis(5));
    // Read Hello from snap_sock.
    let mut hello_hdr = [0u8; 4];
    std::io::Read::read_exact(&mut snap_sock, &mut hello_hdr).unwrap();
    let hello_len = u32::from_le_bytes(hello_hdr) as usize;
    let mut hello_body = vec![0u8; hello_len];
    std::io::Read::read_exact(&mut snap_sock, &mut hello_body).unwrap();

    // Touch arrives while unpromoted snap_sock is connected -> active client MUST still receive it!
    sim.lock()
        .unwrap()
        .push_logical_touch(0, TouchPhase::Down, 120.0, 30.0, 50);
    engine.step(t0 + Duration::from_millis(10));
    let mut touch_rx = IpcTouch(client.clone());
    let mut got = Vec::new();
    for _ in 0..15 {
        let _ = touch_rx.poll_events(&mut got);
        if !got.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].phase, TouchPhase::Down);

    // Send RequestSnapshot (tag=7, length=1) and close cleanly.
    snap_sock.write_all(&[1, 0, 0, 0, 7]).unwrap();
    engine.step(t0 + Duration::from_millis(15));
    drop(snap_sock);

    let _ = std::fs::remove_file(&sock);
}
