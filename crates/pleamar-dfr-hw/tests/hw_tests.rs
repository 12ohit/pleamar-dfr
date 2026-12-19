use pleamar_dfr_hal::{
    BacklightBackend, DisplayGeometry, KeyAction, KeyCode, Orientation, TouchPhase,
};
use pleamar_dfr_hw::backlight::BacklightConfig;
use pleamar_dfr_hw::drm::enumerate_dri_cards;
use pleamar_dfr_hw::evdev::RawInputEvent;
use pleamar_dfr_hw::{
    AbsAxisBounds, DrmConfig, EvdevConfig, HardwareState, HwError, KeyboardActivity,
    KeyboardStateTracker, MtStateMachine, OledPowerConfig, OledPowerManager, OledPowerState,
    RecoveryAction, RecoveryConfig, RecoverySupervisor, SysfsBacklightBackend, build_key_sequence,
    discover_primary_backlight_dir, infer_orientation, is_touchbar_drm_driver, key_code_to_linux,
    matches_keyboard_input, matches_pointer_input, matches_touchbar_input, read_backlight_level,
};
use std::time::{Duration, Instant};

fn raw_ev(sec: i64, usec: i64, type_: u16, code: u16, value: i32) -> RawInputEvent {
    RawInputEvent {
        time: libc::timeval {
            tv_sec: sec,
            tv_usec: usec,
        },
        type_,
        code,
        value,
    }
}

#[test]
fn drm_driver_matching_and_orientation_inference() {
    let cfg = DrmConfig::default();
    assert!(is_touchbar_drm_driver("appletbdrm", &cfg.driver_allowlist));
    assert!(is_touchbar_drm_driver("adp", &cfg.driver_allowlist));
    assert!(is_touchbar_drm_driver("AppleTBDRM", &cfg.driver_allowlist));
    assert!(!is_touchbar_drm_driver("i915", &cfg.driver_allowlist));
    assert!(!is_touchbar_drm_driver("amdgpu", &cfg.driver_allowlist));

    assert_eq!(infer_orientation(60, 2170, None), Orientation::Deg90);
    assert_eq!(infer_orientation(64, 2008, None), Orientation::Deg90);
    assert_eq!(infer_orientation(2170, 60, None), Orientation::Deg0);
    assert_eq!(
        infer_orientation(60, 2170, Some(Orientation::Deg270)),
        Orientation::Deg270
    );
}

#[test]
fn drm_card_enumeration_sorts_numerically() {
    let root = std::env::temp_dir().join(format!("pleamar-dfr-dri-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for name in ["card10", "card2", "card0", "renderD128"] {
        std::fs::write(root.join(name), "").unwrap();
    }

    let cards = enumerate_dri_cards(&root).unwrap();
    let names: Vec<_> = cards
        .iter()
        .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, vec!["card0", "card2", "card10"]);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn evdev_device_matching_protects_trackpad() {
    let cfg = EvdevConfig::default();
    assert!(matches_touchbar_input(
        "Apple Inc. Touch Bar Display",
        0x05ac,
        0x8302,
        true,
        &cfg
    ));
    assert!(matches_touchbar_input(
        "apple_z2_touchscreen",
        0x0000,
        0x0000,
        true,
        &cfg
    ));
    assert!(matches_touchbar_input(
        "Generic HID Digitizer",
        0x05ac,
        0x8600,
        true,
        &cfg
    ));

    // Must never grab trackpads, mice, or non-multitouch devices.
    assert!(!matches_touchbar_input(
        "Apple Internal Keyboard / Trackpad",
        0x05ac,
        0x027e,
        true,
        &cfg
    ));
    assert!(!matches_touchbar_input(
        "Touch Bar Mouse",
        0x05ac,
        0x8302,
        true,
        &cfg
    ));
    assert!(!matches_touchbar_input(
        "Apple Inc. Touch Bar Display",
        0x05ac,
        0x8302,
        false,
        &cfg
    ));
}

#[test]
fn evdev_multitouch_state_machine_handles_two_slots_and_syn_dropped() {
    let bounds = AbsAxisBounds {
        min_x: 0,
        max_x: 1000,
        min_y: 0,
        max_y: 2000,
    };
    let geom = DisplayGeometry::macbook_intel_2170x60(); // Deg90
    let mut mt = MtStateMachine::new(bounds, geom);
    let mut out = Vec::new();

    // Portrait digitizer (1000x2000): Slot 0 down at physical (500, 200) -> Deg90 logical norm_x = 0.1, norm_y = 0.5
    let events = [
        raw_ev(1, 0, 3, 0x2f, 0),   // ABS_MT_SLOT 0
        raw_ev(1, 0, 3, 0x39, 10),  // ABS_MT_TRACKING_ID 10
        raw_ev(1, 0, 3, 0x35, 500), // ABS_MT_POSITION_X
        raw_ev(1, 0, 3, 0x36, 200), // ABS_MT_POSITION_Y
        raw_ev(1, 0, 0, 0, 0),      // SYN_REPORT
        // Move slot 0 and press slot 1 simultaneously
        raw_ev(1, 20_000, 3, 0x36, 400),
        raw_ev(1, 20_000, 3, 0x2f, 1),
        raw_ev(1, 20_000, 3, 0x39, 11),
        raw_ev(1, 20_000, 3, 0x35, 500),
        raw_ev(1, 20_000, 3, 0x36, 1600),
        raw_ev(1, 20_000, 0, 0, 0),
        // Lift slot 0
        raw_ev(1, 40_000, 3, 0x2f, 0),
        raw_ev(1, 40_000, 3, 0x39, -1),
        raw_ev(1, 40_000, 0, 0, 0),
        // SYN_DROPPED cancels remaining active slot 1
        raw_ev(1, 50_000, 0, 3, 0),
    ];

    for ev in &events {
        mt.push_event(ev, &mut out);
    }

    assert_eq!(out.len(), 5);
    assert_eq!(out[0].slot, 0);
    assert_eq!(out[0].phase, TouchPhase::Down);
    assert!((out[0].norm_x - 0.1).abs() < 1e-4);
    assert!((out[0].norm_y - 0.5).abs() < 1e-4);
    assert_eq!(out[0].timestamp_ms, 1000);

    assert_eq!(out[1].slot, 0);
    assert_eq!(out[1].phase, TouchPhase::Move);
    assert!((out[1].norm_x - 0.2).abs() < 1e-4);

    assert_eq!(out[2].slot, 1);
    assert_eq!(out[2].phase, TouchPhase::Down);
    assert!((out[2].norm_x - 0.8).abs() < 1e-4);

    assert_eq!(out[3].slot, 0);
    assert_eq!(out[3].phase, TouchPhase::Up);

    assert_eq!(out[4].slot, 1);
    assert_eq!(out[4].phase, TouchPhase::Cancel);
}

#[test]
fn evdev_landscape_digitizer_skips_display_axis_swap() {
    // Intel T2 hid-multitouch (05ac:8302) exposes landscape axes (0..=32767 x 0..=127)
    // even though the DRM panel is portrait (60x2170 -> Deg90).
    let bounds = AbsAxisBounds {
        min_x: 0,
        max_x: 32767,
        min_y: 0,
        max_y: 127,
    };
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let mut mt = MtStateMachine::new(bounds, geom);
    let mut out = Vec::new();

    for ev in [
        raw_ev(1, 0, 3, 0x2f, 0),
        raw_ev(1, 0, 3, 0x39, 1),
        raw_ev(1, 0, 3, 0x35, 983), // ~3% across from left (Esc)
        raw_ev(1, 0, 3, 0x36, 64),  // ~50% down
        raw_ev(1, 0, 0, 0, 0),
        // Second finger with Y=0 (like T2 1D Touch Bar strip when Y never varies)
        raw_ev(1, 10_000, 3, 0x2f, 1),
        raw_ev(1, 10_000, 3, 0x39, 2),
        raw_ev(1, 10_000, 3, 0x35, 16383),
        raw_ev(1, 10_000, 3, 0x36, 0),
        raw_ev(1, 10_000, 0, 0, 0),
    ] {
        mt.push_event(&ev, &mut out);
    }

    assert_eq!(out.len(), 2);
    assert!((out[0].norm_x - 983.0 / 32767.0).abs() < 1e-4);
    assert!((out[0].norm_y - 64.0 / 127.0).abs() < 1e-4);

    // Once real Y variation was never seen (on a fresh 1D strip), Y=0 centers at 0.5
    let mut mt_1d = MtStateMachine::new(bounds, geom);
    let mut out_1d = Vec::new();
    for ev in [
        raw_ev(1, 0, 3, 0x2f, 0),
        raw_ev(1, 0, 3, 0x39, 1),
        raw_ev(1, 0, 3, 0x35, 983),
        raw_ev(1, 0, 3, 0x36, 0),
        raw_ev(1, 0, 0, 0, 0),
    ] {
        mt_1d.push_event(&ev, &mut out_1d);
    }
    assert_eq!(out_1d.len(), 1);
    assert!((out_1d[0].norm_x - 983.0 / 32767.0).abs() < 1e-4);
    assert!((out_1d[0].norm_y - 0.5).abs() < 1e-4);
}

#[test]
fn sysfs_backlight_discovery_and_oled_power_manager() {
    let root = std::env::temp_dir().join(format!("pleamar-dfr-bl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let intel = root.join("intel_backlight");
    let appletb = root.join("appletb_backlight");
    std::fs::create_dir_all(&intel).unwrap();
    std::fs::create_dir_all(&appletb).unwrap();

    std::fs::write(intel.join("max_brightness"), "1000\n").unwrap();
    std::fs::write(intel.join("brightness"), "500\n").unwrap();

    std::fs::write(appletb.join("max_brightness"), "255\n").unwrap();
    std::fs::write(appletb.join("brightness"), "255\n").unwrap();
    std::fs::write(appletb.join("bl_power"), "0\n").unwrap();

    let bl_cfg = BacklightConfig {
        sysfs_root: root.clone(),
        ..Default::default()
    };
    let mut bl = SysfsBacklightBackend::open(bl_cfg.clone()).unwrap();
    assert_eq!(bl.device_dir(), appletb);
    assert_eq!(
        discover_primary_backlight_dir(&bl_cfg).as_deref(),
        Some(intel.as_path())
    );
    assert!((read_backlight_level(&intel).unwrap() - 0.5).abs() < 1e-4);
    assert_eq!(bl.max_brightness(), 255);
    assert!(!bl.is_blanked().unwrap());

    let t0 = Instant::now();
    let mut pm = OledPowerManager::new(
        OledPowerConfig {
            dim_after: Duration::from_secs(10),
            fade_duration: Duration::from_secs(2),
            blank_after: Duration::from_secs(20),
            dim_brightness: 0.2,
            active_brightness: 1.0,
        },
        t0,
    );

    assert_eq!(
        pm.tick(t0 + Duration::from_secs(5), &mut bl).unwrap(),
        OledPowerState::Active
    );
    assert_eq!(
        pm.tick(t0 + Duration::from_secs(11), &mut bl).unwrap(),
        OledPowerState::Dimming
    );
    assert!((bl.brightness().unwrap() - 0.6).abs() < 0.02);

    assert_eq!(
        pm.tick(t0 + Duration::from_secs(13), &mut bl).unwrap(),
        OledPowerState::Dimmed
    );
    assert!((bl.brightness().unwrap() - 0.2).abs() < 0.02);

    assert_eq!(
        pm.tick(t0 + Duration::from_secs(20), &mut bl).unwrap(),
        OledPowerState::Blanked
    );
    assert!(bl.is_blanked().unwrap());

    // Instant wake on touch/key activity
    pm.note_activity(t0 + Duration::from_secs(25), &mut bl)
        .unwrap();
    assert_eq!(pm.state(), OledPowerState::Active);
    assert!(!bl.is_blanked().unwrap());
    assert!((bl.brightness().unwrap() - 1.0).abs() < 0.02);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn coarse_appletb_backlight_preserves_nonzero_dim_step() {
    let root = std::env::temp_dir().join(format!("pleamar-dfr-bl2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let appletb = root.join("appletb_backlight");
    std::fs::create_dir_all(&appletb).unwrap();
    std::fs::write(appletb.join("max_brightness"), "2\n").unwrap();
    std::fs::write(appletb.join("brightness"), "2\n").unwrap();
    std::fs::write(appletb.join("bl_power"), "0\n").unwrap();

    let mut bl = SysfsBacklightBackend::open(BacklightConfig {
        sysfs_root: root.clone(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(bl.steps(), Some(2));

    // Dimming (e.g. 0.15) must map to raw step 1 instead of turning off (0).
    bl.set_brightness(0.15).unwrap();
    assert_eq!(
        std::fs::read_to_string(appletb.join("brightness"))
            .unwrap()
            .trim(),
        "1"
    );

    // Full active level maps to raw step 2.
    bl.set_brightness(1.0).unwrap();
    assert_eq!(
        std::fs::read_to_string(appletb.join("brightness"))
            .unwrap()
            .trim(),
        "2"
    );

    // Explicit zero turns off.
    bl.set_brightness(0.0).unwrap();
    assert_eq!(
        std::fs::read_to_string(appletb.join("brightness"))
            .unwrap()
            .trim(),
        "0"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn uinput_keycode_mapping_and_event_sequences() {
    assert_eq!(key_code_to_linux(KeyCode::Esc), 1);
    assert_eq!(key_code_to_linux(KeyCode::Function(1)), 59);
    assert_eq!(key_code_to_linux(KeyCode::Function(12)), 88);
    assert_eq!(key_code_to_linux(KeyCode::Mute), 113);
    assert_eq!(key_code_to_linux(KeyCode::VolumeDown), 114);
    assert_eq!(key_code_to_linux(KeyCode::VolumeUp), 115);
    assert_eq!(key_code_to_linux(KeyCode::PlayPause), 164);
    assert_eq!(key_code_to_linux(KeyCode::BrightnessDown), 224);
    assert_eq!(key_code_to_linux(KeyCode::BrightnessUp), 225);

    assert_eq!(
        build_key_sequence(1, KeyAction::Tap),
        vec![(1, 1, 1), (0, 0, 0), (1, 1, 0), (0, 0, 0)]
    );
    assert_eq!(
        build_key_sequence(164, KeyAction::Press),
        vec![(1, 164, 1), (0, 0, 0)]
    );
    assert_eq!(
        build_key_sequence(164, KeyAction::Release),
        vec![(1, 164, 0), (0, 0, 0)]
    );
}

#[test]
fn recovery_supervisor_sleep_and_exponential_backoff() {
    let t0 = Instant::now();
    let mut sup = RecoverySupervisor::new(RecoveryConfig {
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(500),
        max_attempts: None,
    });
    assert_eq!(sup.state(), HardwareState::Healthy);

    // System sleep suspends hardware cleanly, resume triggers immediate reacquire.
    assert_eq!(sup.on_prepare_for_sleep(true, t0), RecoveryAction::None);
    assert_eq!(sup.state(), HardwareState::Suspended);
    assert_eq!(
        sup.on_prepare_for_sleep(false, t0 + Duration::from_secs(10)),
        RecoveryAction::ReacquireNow
    );

    // Simulated USB/BCE disconnect backoff: 100ms -> 200ms -> 400ms -> 500ms (cap)
    let t1 = t0 + Duration::from_secs(10);
    assert_eq!(
        sup.mark_attempt_failed(t1),
        RecoveryAction::WaitUntil(t1 + Duration::from_millis(100))
    );
    assert_eq!(
        sup.poll_recovery(t1 + Duration::from_millis(50)),
        RecoveryAction::WaitUntil(t1 + Duration::from_millis(100))
    );
    assert_eq!(
        sup.poll_recovery(t1 + Duration::from_millis(100)),
        RecoveryAction::ReacquireNow
    );

    assert_eq!(
        sup.mark_attempt_failed(t1 + Duration::from_millis(100)),
        RecoveryAction::WaitUntil(t1 + Duration::from_millis(300))
    );
    assert_eq!(
        sup.mark_attempt_failed(t1 + Duration::from_millis(300)),
        RecoveryAction::WaitUntil(t1 + Duration::from_millis(700))
    );
    assert_eq!(
        sup.mark_attempt_failed(t1 + Duration::from_millis(700)),
        RecoveryAction::WaitUntil(t1 + Duration::from_millis(1200))
    );

    sup.mark_recovered();
    assert_eq!(sup.state(), HardwareState::Healthy);

    let err = HwError::Disconnected("appletbdrm unplugged".into());
    assert_eq!(
        sup.on_hardware_error(&err, t1 + Duration::from_secs(2)),
        RecoveryAction::ReacquireNow
    );
}

#[test]
fn keyboard_tracker_detects_fn_and_activity() {
    assert!(matches_keyboard_input("Apple Internal Keyboard", true));
    assert!(!matches_keyboard_input(
        "pleamar-dfr virtual keyboard",
        true
    ));
    assert!(!matches_keyboard_input("Apple Internal Keyboard", false));

    let mut tracker = KeyboardStateTracker::default();
    assert!(!tracker.is_fn_held());

    // Normal key press wakes OLED without flipping Fn
    let a1 = tracker.process_events(&[raw_ev(1, 0, 1, 30, 1)]);
    assert_eq!(
        a1,
        KeyboardActivity {
            any_key_activity: true,
            any_pointer_activity: false,
            fn_state_changed: None,
        }
    );

    // KEY_FN (0x1d0 = 464) pressed then released
    let a2 = tracker.process_events(&[raw_ev(2, 0, 1, 0x1d0, 1)]);
    assert_eq!(
        a2,
        KeyboardActivity {
            any_key_activity: true,
            any_pointer_activity: false,
            fn_state_changed: Some(true),
        }
    );
    assert!(tracker.is_fn_held());

    let a3 = tracker.process_events(&[raw_ev(3, 0, 1, 0x1d0, 0)]);
    assert_eq!(
        a3,
        KeyboardActivity {
            any_key_activity: false,
            any_pointer_activity: false,
            fn_state_changed: Some(false),
        }
    );
    assert!(!tracker.is_fn_held());

    // Pointer/trackpad matching excludes Touch Bar digitizers and virtual devices.
    assert!(matches_pointer_input(
        "Apple Inc. Apple Internal Keyboard / Trackpad",
        0x05ac,
        0x027b,
        true
    ));
    assert!(!matches_pointer_input(
        "Apple Inc. Touch Bar Display Touchpad",
        0x05ac,
        0x8302,
        true
    ));
    assert!(!matches_pointer_input(
        "pleamar-dfr virtual keyboard",
        0x05ac,
        0xdf01,
        true
    ));

    let p1 = KeyboardStateTracker::process_pointer_events(&[raw_ev(4, 0, 2, 0, -4)]);
    assert_eq!(
        p1,
        KeyboardActivity {
            any_key_activity: false,
            any_pointer_activity: true,
            fn_state_changed: None,
        }
    );
    let p2 = KeyboardStateTracker::process_pointer_events(&[raw_ev(5, 0, 3, 0x35, 1200)]);
    assert!(p2.any_pointer_activity);
}
