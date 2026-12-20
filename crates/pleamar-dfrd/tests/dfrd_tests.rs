use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, KeyAction, KeyCode, KeyEmitter,
    LoggedKeyEvent, Orientation, PixelFormat, PixelShiftConfig, SimulatorBackend, SimulatorConfig,
    TouchEvent, TouchInputBackend, TouchPhase, render_default_test_strip, transform_frame_to_vec,
};
use pleamar_dfr_hw::OledPowerConfig;
use pleamar_dfr_ipc::{IpcClient, IpcDisplay, IpcTouch};
use pleamar_dfrd::{DaemonConfig, DaemonEngine, FallbackStrip};
use std::sync::{Arc, Mutex};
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
    let primary = strip.render_rgba();
    assert_eq!(primary.len(), geom.logical_byte_len());
    assert!(!strip.is_fn_layer());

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

    // Primary layer: Esc + F1..F12
    tap(&mut strip, &mut keys, 89.0);
    for k in 0..12 {
        tap(&mut strip, &mut keys, 255.0 + k as f32 * 166.0);
    }

    // Fn held layer: Esc + 12 media keys
    assert!(strip.set_fn_layer(true));
    assert!(strip.is_fn_layer());
    let media = strip.render_rgba();
    assert_eq!(media.len(), geom.logical_byte_len());
    assert_ne!(primary, media);

    for k in 0..12 {
        tap(&mut strip, &mut keys, 255.0 + k as f32 * 166.0);
    }

    let expected: Vec<LoggedKeyEvent> = [
        KeyCode::Esc,
        KeyCode::Function(1),
        KeyCode::Function(2),
        KeyCode::Function(3),
        KeyCode::Function(4),
        KeyCode::Function(5),
        KeyCode::Function(6),
        KeyCode::Function(7),
        KeyCode::Function(8),
        KeyCode::Function(9),
        KeyCode::Function(10),
        KeyCode::Function(11),
        KeyCode::Function(12),
        KeyCode::BrightnessDown,
        KeyCode::BrightnessUp,
        KeyCode::RawEvdev(248),
        KeyCode::RawEvdev(217),
        KeyCode::KbdIllumDown,
        KeyCode::KbdIllumUp,
        KeyCode::PreviousTrack,
        KeyCode::PlayPause,
        KeyCode::NextTrack,
        KeyCode::Mute,
        KeyCode::VolumeDown,
        KeyCode::VolumeUp,
    ]
    .into_iter()
    .map(|key| LoggedKeyEvent {
        key,
        action: KeyAction::Tap,
    })
    .collect();
    assert_eq!(sim.lock().unwrap().key_log(), expected.as_slice());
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
