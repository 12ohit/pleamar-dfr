use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, HalError, KeyAction, KeyCode,
    Orientation, TouchInputBackend, TouchPhase, TouchbarVariant,
};
use pleamar_dfr_hw::backlight::BacklightConfig;
use pleamar_dfr_hw::drm::enumerate_dri_cards;
use pleamar_dfr_hw::evdev::RawInputEvent;
use pleamar_dfr_hw::{
    AbsAxisBounds, DrmConfig, DrmDisplayBackend, EvdevConfig, EvdevTouchBackend, HardwareState,
    HwError, KeyboardActivity, KeyboardStateTracker, MtStateMachine, OledPowerConfig,
    OledPowerManager, OledPowerState, RecoveryAction, RecoveryConfig, RecoverySupervisor,
    SysfsBacklightBackend, T2RecoveryConfig, T2RecoveryOutcome, VariantSource, build_key_sequence,
    detect_physical_esc_in, detect_touchbar_variant_for_dmi,
    detect_touchbar_variant_for_dt_compatible, detect_touchbar_variant_in,
    detect_usb_touchbar_id_in, discover_primary_backlight_dir, has_physical_esc_for_dmi,
    has_physical_esc_for_dt_compatible, infer_orientation, is_touchbar_drm_driver,
    key_code_to_linux, matches_keyboard_input, matches_pointer_input, matches_touchbar_input,
    read_backlight_level, recover_t2_touchbar, resolve_has_physical_esc, resolve_touchbar_variant,
    resolve_touchbar_variant_with_source,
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

    // Slot 1 with Y=0 centers vertically per-contact even after slot 0 reported Y=64.
    assert!((out[1].norm_x - 16383.0 / 32767.0).abs() < 1e-4);
    assert!((out[1].norm_y - 0.5).abs() < 1e-4);

    // On a fresh 1D strip, Y=0 also centers at 0.5, and edge noise is clamped inside the strip.
    let mut mt_1d = MtStateMachine::new(bounds, geom);
    let mut out_1d = Vec::new();
    for ev in [
        raw_ev(1, 0, 3, 0x2f, 0),
        raw_ev(1, 0, 3, 0x39, 1),
        raw_ev(1, 0, 3, 0x35, 983),
        raw_ev(1, 0, 3, 0x36, 0),
        raw_ev(1, 0, 0, 0, 0),
        raw_ev(1, 5_000, 3, 0x39, -1),
        raw_ev(1, 5_000, 0, 0, 0),
        raw_ev(1, 10_000, 3, 0x2f, 1),
        raw_ev(1, 10_000, 3, 0x39, 2),
        raw_ev(1, 10_000, 3, 0x35, 31000),
        raw_ev(1, 10_000, 3, 0x36, 1),
        raw_ev(1, 10_000, 0, 0, 0),
    ] {
        mt_1d.push_event(&ev, &mut out_1d);
    }
    assert_eq!(out_1d.len(), 3);
    assert!((out_1d[0].norm_x - 983.0 / 32767.0).abs() < 1e-4);
    assert!((out_1d[0].norm_y - 0.5).abs() < 1e-4);
    assert!((out_1d[2].norm_y - 0.08).abs() < 1e-4);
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
    assert_eq!(bl.device_dir(), Some(appletb.as_path()));
    assert_eq!(
        discover_primary_backlight_dir(&bl_cfg).as_deref(),
        Some(intel.as_path())
    );
    assert!((read_backlight_level(&intel).unwrap() - 0.5).abs() < 1e-4);
    assert_eq!(bl.max_brightness(), Some(255));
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

#[test]
fn hw_error_maps_to_hal_disconnected_preserving_variant() {
    let disc: HalError = HwError::Disconnected("usb reset".into()).into();
    assert!(matches!(disc, HalError::Disconnected(ref s) if s == "usb reset"));

    let epipe: HalError = HwError::Os {
        op: "write",
        errno: libc::EPIPE,
        msg: "broken pipe".into(),
    }
    .into();
    assert!(matches!(epipe, HalError::Disconnected(_)));

    let missing: HalError = HwError::DeviceNotFound("no card".into()).into();
    assert!(matches!(missing, HalError::Io(_)));
}

#[test]
fn dormant_backends_report_inactive_until_reopened() {
    let root = std::env::temp_dir().join(format!("pleamar-dfr-dormant-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let mut drm = DrmDisplayBackend::open_dormant(DrmConfig::default());
    assert!(!drm.is_active());
    assert!(drm.mode_info().is_none());
    let geom = drm.geometry();
    let (pw, ph) = geom.physical_dimensions();
    let frame_bytes = vec![0u8; geom.physical_byte_len()];
    let err = DisplayBackend::present_frame(
        &mut drm,
        FrameSlice {
            width: pw,
            height: ph,
            format: geom.pixel_format,
            data: &frame_bytes,
            dirty_rect: None,
        },
    )
    .unwrap_err();
    assert!(matches!(err, HalError::Disconnected(_)));

    let mut evdev = EvdevTouchBackend::open_dormant(EvdevConfig::default());
    assert!(!evdev.is_active());
    let mut events = Vec::new();
    assert_eq!(evdev.poll_events(&mut events).unwrap(), 0);

    let mut bl = SysfsBacklightBackend::open_dormant(BacklightConfig {
        sysfs_root: root.clone(),
        ..Default::default()
    });
    assert!(!bl.is_active());
    assert!(matches!(
        bl.brightness().unwrap_err(),
        HalError::Disconnected(_)
    ));

    // Once sysfs backlight directory appears, reopen attaches cleanly.
    let appletb = root.join("appletb_backlight");
    std::fs::create_dir_all(&appletb).unwrap();
    std::fs::write(appletb.join("max_brightness"), "2\n").unwrap();
    std::fs::write(appletb.join("brightness"), "2\n").unwrap();
    BacklightBackend::reopen(&mut bl).unwrap();
    assert!(bl.is_active());
    assert!((bl.brightness().unwrap() - 1.0).abs() < 1e-4);

    // If sysfs disappears (e.g. USB reset), write returns Disconnected and clears active state.
    std::fs::remove_dir_all(&appletb).unwrap();
    assert!(matches!(
        bl.set_brightness(0.5).unwrap_err(),
        HalError::Disconnected(_)
    ));
    assert!(!bl.is_active());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn t2_usb_recovery_handles_missing_bound_unbound_and_config_cycling() {
    let root = std::env::temp_dir().join(format!("pleamar-dfr-t2usb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let usb_devs = root.join("bus/usb/devices");
    let drv_dir = root.join("bus/usb/drivers/appletbdrm");
    std::fs::create_dir_all(&usb_devs).unwrap();
    std::fs::create_dir_all(&drv_dir).unwrap();

    let cfg = T2RecoveryConfig {
        usb_devices_root: usb_devs.clone(),
        appletbdrm_driver_dir: drv_dir.clone(),
        config_settle_delay: Duration::ZERO,
        ..Default::default()
    };

    // 1. No 05ac:8302 device present (e.g. Asahi M1/M2 or desktop) -> NotPresent
    assert_eq!(
        recover_t2_touchbar(&cfg, false).unwrap(),
        T2RecoveryOutcome::NotPresent
    );

    // 2. Device present in config 1 -> cycles bConfigurationValue 0 -> 2
    let dev = usb_devs.join("7-6");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::write(dev.join("idVendor"), "05ac\n").unwrap();
    std::fs::write(dev.join("idProduct"), "8302\n").unwrap();
    std::fs::write(dev.join("bConfigurationValue"), "1\n").unwrap();

    let out1 = recover_t2_touchbar(&cfg, false).unwrap();
    assert_eq!(
        out1,
        T2RecoveryOutcome::Recovered {
            device_name: "7-6".to_owned(),
            previous_config: "1".to_owned(),
            cycled_config: true,
            bound_driver: false,
        }
    );
    assert_eq!(
        std::fs::read_to_string(dev.join("bConfigurationValue"))
            .unwrap()
            .trim(),
        "2"
    );

    // 3. Config 2 with bInterfaceClass == "10" interface 7-6:2.1 unbound -> cycles 0 -> 2
    let iface = dev.join("7-6:2.1");
    std::fs::create_dir_all(&iface).unwrap();
    std::fs::write(iface.join("bInterfaceClass"), "10\n").unwrap();
    let out2 = recover_t2_touchbar(&cfg, false).unwrap();
    assert_eq!(
        out2,
        T2RecoveryOutcome::Recovered {
            device_name: "7-6".to_owned(),
            previous_config: "2".to_owned(),
            cycled_config: true,
            bound_driver: false,
        }
    );

    // 4. Direct bind works when appletbdrm/bind exists and driver symlink appears
    std::fs::write(drv_dir.join("bind"), "").unwrap();
    std::os::unix::fs::symlink(&drv_dir, iface.join("driver")).unwrap();
    assert_eq!(
        recover_t2_touchbar(&cfg, false).unwrap(),
        T2RecoveryOutcome::AlreadyBound {
            device_name: "7-6".to_owned(),
            interface_name: Some("7-6:2.1".to_owned()),
        }
    );

    // 5. Force cycle even when bound -> cycles 0 -> 2
    let out_forced = recover_t2_touchbar(&cfg, true).unwrap();
    assert_eq!(
        out_forced,
        T2RecoveryOutcome::Recovered {
            device_name: "7-6".to_owned(),
            previous_config: "2".to_owned(),
            cycled_config: true,
            bound_driver: true,
        }
    );

    // 6. Unbound interface with driver/bind file -> attempts direct bind (writes interface name)
    // and falls back to 0 -> 2 config cycle when mock kernel doesn't populate symlink.
    std::fs::remove_file(iface.join("driver")).unwrap();
    std::fs::write(drv_dir.join("bind"), "").unwrap();
    let out_bound = recover_t2_touchbar(&cfg, false).unwrap();
    assert_eq!(
        std::fs::read_to_string(drv_dir.join("bind"))
            .unwrap()
            .trim(),
        "7-6:2.1"
    );
    assert_eq!(
        out_bound,
        T2RecoveryOutcome::Recovered {
            device_name: "7-6".to_owned(),
            previous_config: "2".to_owned(),
            cycled_config: true,
            bound_driver: false,
        }
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn physical_esc_detection_covers_dmi_dt_and_geometry_fallback() {
    // 2016–2019 Touch Bar MacBooks without physical Esc
    for model in [
        "MacBookPro13,2",
        "MacBookPro13,3",
        "MacBookPro14,2",
        "MacBookPro14,3",
        "MacBookPro15,1",
        "MacBookPro15,2",
        "MacBookPro15,3",
        "MacBookPro15,4",
    ] {
        assert_eq!(has_physical_esc_for_dmi(model), Some(false), "{model}");
    }

    // 2019 16", 2020 13", M1/M2 Touch Bar models (and non-TB 13,1/14,1) with physical Esc
    for model in [
        "MacBookPro13,1",
        "MacBookPro14,1",
        "MacBookPro16,1",
        "MacBookPro16,2",
        "MacBookPro16,3",
        "MacBookPro16,4",
        "MacBookPro17,1",
        "Mac14,7",
    ] {
        assert_eq!(has_physical_esc_for_dmi(model), Some(true), "{model}");
    }

    // Non-Apple machines return None so geometry fallback decides
    assert_eq!(has_physical_esc_for_dmi("ThinkPad X1 Carbon"), None);

    // Apple Silicon Device Tree compatible strings
    assert_eq!(
        has_physical_esc_for_dt_compatible(b"apple,j293\0apple,t8103\0apple,arm-platform\0"),
        Some(true)
    );
    assert_eq!(
        has_physical_esc_for_dt_compatible(b"apple,j493\0apple,t8112\0"),
        Some(true)
    );
    assert_eq!(
        has_physical_esc_for_dt_compatible(b"raspberrypi,5-model-b\0"),
        None
    );

    // Sysfs/DT filesystem probing
    let root = std::env::temp_dir().join(format!("pleamar-dfr-plat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dmi = root.join("dmi/product_name");
    let dt = root.join("dt");
    std::fs::create_dir_all(dmi.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&dt).unwrap();

    std::fs::write(&dmi, "MacBookPro15,2\n").unwrap();
    assert_eq!(detect_physical_esc_in(&dmi, &[&dt]), Some(false));

    std::fs::write(&dmi, "MacBookPro16,1\n").unwrap();
    assert_eq!(detect_physical_esc_in(&dmi, &[&dt]), Some(true));

    // When DMI is absent/non-Apple, Device Tree compatible is checked
    std::fs::remove_file(&dmi).unwrap();
    std::fs::write(dt.join("compatible"), b"apple,j493\0apple,t8112\0").unwrap();
    assert_eq!(detect_physical_esc_in(&dmi, &[&dt]), Some(true));

    // Geometry fallback & explicit override resolution
    let intel_2170 = DisplayGeometry::macbook_intel_2170x60();
    let intel_2008 = DisplayGeometry::macbook_intel_2008x60();
    let asahi_2008 = DisplayGeometry::apple_silicon_2008x64();
    assert!(!resolve_has_physical_esc(None, None, intel_2170));
    assert!(resolve_has_physical_esc(None, None, asahi_2008));
    assert!(resolve_has_physical_esc(None, Some(true), intel_2170));
    assert!(!resolve_has_physical_esc(None, Some(false), asahi_2008));
    assert!(resolve_has_physical_esc(
        Some(true),
        Some(false),
        intel_2170
    ));
    assert!(!resolve_has_physical_esc(
        Some(false),
        Some(true),
        asahi_2008
    ));

    // Full TouchbarVariant detection & resolution
    assert_eq!(
        detect_touchbar_variant_for_dmi("MacBookPro14,2"),
        Some(TouchbarVariant::T1)
    );
    assert_eq!(
        detect_touchbar_variant_for_dmi("MacBookPro15,2"),
        Some(TouchbarVariant::T2NoEsc)
    );
    assert_eq!(
        detect_touchbar_variant_for_dmi("MacBookPro16,1"),
        Some(TouchbarVariant::T2Esc)
    );
    assert_eq!(
        detect_touchbar_variant_for_dmi("Mac14,7"),
        Some(TouchbarVariant::AppleSilicon)
    );
    assert_eq!(detect_touchbar_variant_for_dmi("MacBookPro14,1"), None);
    assert_eq!(
        detect_touchbar_variant_for_dt_compatible(b"apple,j293\0apple,t8103\0"),
        Some(TouchbarVariant::AppleSilicon)
    );
    assert_eq!(
        detect_touchbar_variant_in(&dmi, &[&dt]),
        Some(TouchbarVariant::AppleSilicon)
    );
    assert_eq!(
        resolve_touchbar_variant(None, None, Some("adp"), intel_2170),
        TouchbarVariant::AppleSilicon
    );
    assert_eq!(
        resolve_touchbar_variant(None, None, Some("appletbdrm"), intel_2008),
        TouchbarVariant::T2Esc
    );
    assert_eq!(
        resolve_touchbar_variant(None, None, Some("appletbdrm"), intel_2170),
        TouchbarVariant::T2NoEsc
    );
    assert_eq!(
        resolve_touchbar_variant(
            Some(TouchbarVariant::T1),
            Some(TouchbarVariant::AppleSilicon),
            Some("adp"),
            asahi_2008
        ),
        TouchbarVariant::T1
    );

    // USB ID fallback (05ac:8600 -> T1 vs 05ac:8302 -> T2) when DMI/DT is unavailable
    let usb_root = root.join("usb");
    let t1_dev = usb_root.join("1-2");
    std::fs::create_dir_all(&t1_dev).unwrap();
    std::fs::write(t1_dev.join("idVendor"), "05ac\n").unwrap();
    std::fs::write(t1_dev.join("idProduct"), "8600\n").unwrap();
    assert_eq!(detect_usb_touchbar_id_in(&usb_root), Some((0x05ac, 0x8600)));

    assert_eq!(
        resolve_touchbar_variant_with_source(
            None,
            None,
            Some("appletbdrm"),
            Some((0x05ac, 0x8600)),
            intel_2170
        ),
        (TouchbarVariant::T1, VariantSource::DrmAndUsb)
    );
    assert_eq!(
        resolve_touchbar_variant_with_source(
            None,
            None,
            Some("appletbdrm"),
            Some((0x05ac, 0x8302)),
            intel_2008
        ),
        (TouchbarVariant::T2Esc, VariantSource::DrmAndUsb)
    );
    assert_eq!(
        resolve_touchbar_variant_with_source(None, None, None, Some((0x0000, 0x0000)), intel_2170),
        (TouchbarVariant::T2NoEsc, VariantSource::GeometryFallback)
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn oled_power_manager_zero_timeouts_dim_cap_and_dynamic_update() {
    let root = std::env::temp_dir().join(format!("pleamar-dfr-bl3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let appletb = root.join("appletb_backlight");
    std::fs::create_dir_all(&appletb).unwrap();
    std::fs::write(appletb.join("max_brightness"), "255\n").unwrap();
    std::fs::write(appletb.join("brightness"), "255\n").unwrap();
    std::fs::write(appletb.join("bl_power"), "0\n").unwrap();

    let mut bl = SysfsBacklightBackend::open(BacklightConfig {
        sysfs_root: root.clone(),
        ..Default::default()
    })
    .unwrap();

    // dim_after = 0 disables dimming, while blank_after still blanks; dim_brightness > active_brightness caps at active_brightness.
    let t0 = Instant::now();
    let mut pm = OledPowerManager::new(
        OledPowerConfig {
            dim_after: Duration::ZERO,
            fade_duration: Duration::from_millis(500),
            blank_after: Duration::from_secs(30),
            dim_brightness: 0.6,
            active_brightness: 0.4,
        },
        t0,
    );
    assert_eq!(
        pm.tick(t0 + Duration::from_secs(20), &mut bl).unwrap(),
        OledPowerState::Active
    );
    assert_eq!(
        pm.tick(t0 + Duration::from_secs(30), &mut bl).unwrap(),
        OledPowerState::Blanked
    );
    assert!(bl.is_blanked().unwrap());

    // Dynamic update disabling blank_after and enabling dim_after transitions Blanked -> Dimmed without brightening past active_brightness.
    let st = pm
        .update_config(
            OledPowerConfig {
                dim_after: Duration::from_secs(10),
                fade_duration: Duration::from_millis(500),
                blank_after: Duration::ZERO,
                dim_brightness: 0.6,
                active_brightness: 0.4,
            },
            false,
            t0 + Duration::from_secs(30),
            &mut bl,
        )
        .unwrap();
    assert_eq!(st, OledPowerState::Dimmed);
    assert!(!bl.is_blanked().unwrap());
    assert!((bl.brightness().unwrap() - 0.4).abs() < 0.02);

    // Non-finite brightness must fail cleanly without poisoning active_brightness.
    assert!(pm.set_active_brightness(f32::NAN, &mut bl).is_err());
    pm.note_activity(t0 + Duration::from_secs(31), &mut bl)
        .unwrap();
    assert!((bl.brightness().unwrap() - 0.4).abs() < 0.02);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn keyboard_tracker_separates_combo_btns_and_unknown_usb_id_falls_back() {
    let mut tracker = KeyboardStateTracker::default();
    // BTN_LEFT (0x110) must not trigger keyboard wake; KEY_A (30) must not trigger pointer wake.
    let btn_act = tracker.process_events(&[raw_ev(1, 0, 1, 0x110, 1)]);
    assert!(!btn_act.any_key_activity);
    let key_ptr = KeyboardStateTracker::process_pointer_events(&[raw_ev(1, 0, 1, 30, 1)]);
    assert!(!key_ptr.any_pointer_activity);
    let btn_ptr = KeyboardStateTracker::process_pointer_events(&[raw_ev(1, 0, 1, 0x110, 1)]);
    assert!(btn_ptr.any_pointer_activity);

    // Unknown Apple USB product ID falls back cleanly instead of panicking.
    let geom = DisplayGeometry::macbook_intel_2170x60();
    assert_eq!(
        resolve_touchbar_variant_with_source(None, None, None, Some((0x05ac, 0x9999)), geom),
        (TouchbarVariant::T2NoEsc, VariantSource::GeometryFallback)
    );
}

#[test]
fn primary_backlight_discovery_prefers_raw_over_firmware_and_platform() {
    let root = std::env::temp_dir().join(format!("pleamar-dfr-bl-raw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let acpi = root.join("acpi_video0");
    let gmux = root.join("gmux_backlight");
    let intel = root.join("intel_backlight");
    let appletb = root.join("appletb_backlight");
    for d in [&acpi, &gmux, &intel, &appletb] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("max_brightness"), "100\n").unwrap();
        std::fs::write(d.join("brightness"), "50\n").unwrap();
    }
    std::fs::write(acpi.join("type"), "firmware\n").unwrap();
    std::fs::write(gmux.join("type"), "platform\n").unwrap();
    std::fs::write(intel.join("type"), "raw\n").unwrap();
    std::fs::write(appletb.join("type"), "raw\n").unwrap();

    let cfg = BacklightConfig {
        sysfs_root: root.clone(),
        ..Default::default()
    };
    assert_eq!(
        discover_primary_backlight_dir(&cfg).as_deref(),
        Some(intel.as_path())
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn evdev_2d_digitizer_preserves_y_across_up_when_kernel_omits_unchanged_y() {
    let bounds = AbsAxisBounds {
        min_x: 0,
        max_x: 100,
        min_y: 0,
        max_y: 2000,
    };
    let geom = DisplayGeometry::apple_silicon_2008x64(); // portrait digitizer -> Deg90
    let mut mt = MtStateMachine::new(bounds, geom);
    let mut out = Vec::new();

    for ev in [
        // First tap at physical (50, 1200) -> Deg90 norm_x = 0.6
        raw_ev(1, 0, 3, 0x2f, 0),
        raw_ev(1, 0, 3, 0x39, 1),
        raw_ev(1, 0, 3, 0x35, 50),
        raw_ev(1, 0, 3, 0x36, 1200),
        raw_ev(1, 0, 0, 0, 0),
        // Lift
        raw_ev(1, 10_000, 3, 0x39, -1),
        raw_ev(1, 10_000, 0, 0, 0),
        // Second tap on slot 0 at exact same Y=1200; kernel omits ABS_MT_POSITION_Y
        raw_ev(1, 20_000, 3, 0x39, 2),
        raw_ev(1, 20_000, 3, 0x35, 55),
        raw_ev(1, 20_000, 0, 0, 0),
    ] {
        mt.push_event(&ev, &mut out);
    }

    assert_eq!(out.len(), 3);
    assert_eq!(out[2].phase, TouchPhase::Down);
    assert!((out[2].norm_x - 0.6).abs() < 1e-4);
}

#[test]
fn oled_power_manager_next_tick_in_tracks_dim_fade_and_blank() {
    let t0 = Instant::now();
    let mut pm = OledPowerManager::new(
        OledPowerConfig {
            dim_after: Duration::from_secs(45),
            fade_duration: Duration::from_millis(1500),
            blank_after: Duration::from_secs(60),
            dim_brightness: 0.15,
            active_brightness: 1.0,
        },
        t0,
    );
    assert_eq!(
        pm.next_tick_in(t0 + Duration::from_secs(10)),
        Some(Duration::from_secs(35))
    );
    assert_eq!(
        pm.next_tick_in(t0 + Duration::from_secs(45) + Duration::from_millis(200)),
        Some(Duration::from_millis(16))
    );
    let mut sim =
        pleamar_dfr_hal::SimulatorBackend::new(pleamar_dfr_hal::SimulatorConfig::default())
            .unwrap();
    // Still in Active state before tick() transitions to Dimmed: next_tick_in asks for immediate tick.
    assert_eq!(
        pm.next_tick_in(t0 + Duration::from_secs(47)),
        Some(Duration::ZERO)
    );
    pm.tick(t0 + Duration::from_secs(47), &mut sim).unwrap();
    assert_eq!(
        pm.next_tick_in(t0 + Duration::from_secs(47)),
        Some(Duration::from_secs(13))
    );

    pm.tick(t0 + Duration::from_secs(60), &mut sim).unwrap();
    assert_eq!(pm.next_tick_in(t0 + Duration::from_secs(70)), None);
}
