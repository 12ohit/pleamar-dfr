use pleamar_dfr_hal::png::encode_rgba_png;
use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, HalError, KeyAction, KeyCode,
    KeyEmitter, LoggedKeyEvent, Orientation, PixelFormat, PixelShiftConfig, PixelShiftManager,
    PixelShiftSettings, SafeArea, SimulatorBackend, SimulatorConfig, TouchInputBackend, TouchPhase,
    UserConfig, apply_pixel_shift, convert_pixel, load_layered_config,
    map_logical_to_physical_norm, map_physical_to_logical, map_physical_to_logical_norm,
    render_default_test_strip, transform_frame, transform_frame_to_vec, update_config_file_key,
};
use std::time::{Duration, Instant};

fn sample_4x2_rgba() -> Vec<u8> {
    // Row 0: p0..p3, Row 1: p4..p7, each uniquely identifiable.
    vec![
        10, 0, 0, 255, 20, 0, 0, 255, 30, 0, 0, 255, 40, 0, 0, 255, // row 0
        50, 0, 0, 255, 60, 0, 0, 255, 70, 0, 0, 255, 80, 0, 0, 255, // row 1
    ]
}

fn pixel_at(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = (y as usize * width as usize + x as usize) * 4;
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

#[test]
fn rotation_round_trips_all_orientations() {
    let src = sample_4x2_rgba();
    for rot in [
        Orientation::Deg0,
        Orientation::Deg90,
        Orientation::Deg180,
        Orientation::Deg270,
    ] {
        let (rw, rh, rotated) = transform_frame_to_vec(
            &src,
            4,
            2,
            PixelFormat::Rgba8888,
            PixelFormat::Rgba8888,
            rot,
        )
        .unwrap();
        let (bw, bh, restored) = transform_frame_to_vec(
            &rotated,
            rw,
            rh,
            PixelFormat::Rgba8888,
            PixelFormat::Rgba8888,
            rot.inverse(),
        )
        .unwrap();
        assert_eq!((bw, bh), (4, 2));
        assert_eq!(restored, src, "round-trip failed for {rot:?}");
    }
}

#[test]
fn rotation_exact_pixel_coordinates() {
    let src = sample_4x2_rgba();

    // 90° CW on 4x2 -> 2x4:
    // Top-left (0,0)=10 moves to top-right (1,0); bottom-left (0,1)=50 moves to top-left (0,0).
    let (w90, h90, r90) = transform_frame_to_vec(
        &src,
        4,
        2,
        PixelFormat::Rgba8888,
        PixelFormat::Rgba8888,
        Orientation::Deg90,
    )
    .unwrap();
    assert_eq!((w90, h90), (2, 4));
    assert_eq!(pixel_at(&r90, w90, 0, 0)[0], 50);
    assert_eq!(pixel_at(&r90, w90, 1, 0)[0], 10);
    assert_eq!(pixel_at(&r90, w90, 1, 3)[0], 40);
    assert_eq!(pixel_at(&r90, w90, 0, 3)[0], 80);

    // 180° on 4x2 -> 4x2:
    let (w180, h180, r180) = transform_frame_to_vec(
        &src,
        4,
        2,
        PixelFormat::Rgba8888,
        PixelFormat::Rgba8888,
        Orientation::Deg180,
    )
    .unwrap();
    assert_eq!((w180, h180), (4, 2));
    assert_eq!(pixel_at(&r180, w180, 0, 0)[0], 80);
    assert_eq!(pixel_at(&r180, w180, 3, 1)[0], 10);

    // 270° CW (90° CCW) on 4x2 -> 2x4:
    // Top-right (3,0)=40 moves to top-left (0,0); top-left (0,0)=10 moves to bottom-left (0,3).
    let (w270, h270, r270) = transform_frame_to_vec(
        &src,
        4,
        2,
        PixelFormat::Rgba8888,
        PixelFormat::Rgba8888,
        Orientation::Deg270,
    )
    .unwrap();
    assert_eq!((w270, h270), (2, 4));
    assert_eq!(pixel_at(&r270, w270, 0, 0)[0], 40);
    assert_eq!(pixel_at(&r270, w270, 1, 0)[0], 80);
    assert_eq!(pixel_at(&r270, w270, 0, 3)[0], 10);
    assert_eq!(pixel_at(&r270, w270, 1, 3)[0], 50);
}

#[test]
fn pixel_format_packing_and_alpha() {
    let rgba = [0x11, 0x22, 0x33, 0x44];
    let bgra = convert_pixel(rgba, PixelFormat::Rgba8888, PixelFormat::Bgra8888);
    assert_eq!(bgra, [0x33, 0x22, 0x11, 0x44]);

    let xrgb = convert_pixel(rgba, PixelFormat::Rgba8888, PixelFormat::Xrgb8888);
    assert_eq!(xrgb, [0x33, 0x22, 0x11, 0xFF]);

    let argb = convert_pixel(rgba, PixelFormat::Rgba8888, PixelFormat::Argb8888);
    assert_eq!(argb, [0x33, 0x22, 0x11, 0x44]);

    let back = convert_pixel(xrgb, PixelFormat::Xrgb8888, PixelFormat::Rgba8888);
    assert_eq!(back, [0x11, 0x22, 0x33, 0xFF]);
}

#[test]
fn touch_coordinate_unrotation_matches_pixel_rotation() {
    for rot in [
        Orientation::Deg0,
        Orientation::Deg90,
        Orientation::Deg180,
        Orientation::Deg270,
    ] {
        let (lx, ly) = (0.18_f32, 0.72_f32);
        let (px, py) = map_logical_to_physical_norm(lx, ly, rot);
        let (rx, ry) = map_physical_to_logical_norm(px, py, rot);
        assert!(
            (rx - lx).abs() < 1e-5,
            "x mismatch for {rot:?}: {rx} vs {lx}"
        );
        assert!(
            (ry - ly).abs() < 1e-5,
            "y mismatch for {rot:?}: {ry} vs {ly}"
        );
    }

    // Physical pixel center check on 2170x60 at Deg90 (60x2170 panel):
    // Logical top-left (0.5, 0.5) rotates to physical (59.5, 0.5).
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let (lx, ly) = map_physical_to_logical(59.5, 0.5, geom);
    assert!((lx - 0.5).abs() < 0.01);
    assert!((ly - 0.5).abs() < 0.01);
}

#[test]
fn transform_frame_rejects_bad_buffer_sizes() {
    let src = vec![0u8; 32];
    let mut dst = vec![0u8; 28];
    let err = transform_frame(
        &src,
        4,
        2,
        PixelFormat::Rgba8888,
        PixelFormat::Xrgb8888,
        Orientation::Deg0,
        &mut dst,
    )
    .unwrap_err();
    assert_eq!(
        err,
        HalError::InvalidBufferSize {
            expected: 32,
            actual: 28
        }
    );
}

#[test]
fn png_encoder_handles_multiblock_touchbar_strip() {
    // 2170 * 60 * 4 = 520,800 bytes -> spans multiple 65,535-byte DEFLATE stored blocks.
    let strip = render_default_test_strip(2170, 60, Some(0));
    let png = encode_rgba_png(&strip, 2170, 60).unwrap();
    assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 2170);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 60);
    assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
}

#[test]
fn simulator_end_to_end_display_touch_backlight_keys() {
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let out_png = std::env::temp_dir().join(format!("pleamar-dfr-test-{}.png", std::process::id()));

    let mut sim = SimulatorBackend::new(SimulatorConfig {
        geometry: geom,
        snapshot_path: Some(out_png.clone()),
        auto_snapshot: false,
        initial_brightness: 0.75,
        verbose: false,
    })
    .unwrap();

    // Render upright logical strip -> rotate to physical XRGB8888 -> present -> recover upright RGBA.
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

    sim.present_frame(FrameSlice {
        width: pw,
        height: ph,
        format: geom.pixel_format,
        data: &phys,
        dirty_rect: Some([0, 0, pw, ph]),
    })
    .unwrap();
    sim.flush().unwrap();

    assert_eq!(sim.frame_count(), 1);
    assert_eq!(sim.last_dirty_rect(), Some([0, 0, pw, ph]));
    assert_eq!(sim.logical_rgba(), logical.as_slice());
    assert!(out_png.is_file());
    let _ = std::fs::remove_file(&out_png);

    // Physical touch on top-left of Deg90 panel (norm_px=0.5, norm_py=0.05) -> near Esc (norm_lx=0.05).
    sim.push_physical_touch_norm(0, TouchPhase::Down, 0.5, 0.05, 10);
    sim.push_logical_touch(1, TouchPhase::Move, 1085.0, 30.0, 20);
    let mut touches = Vec::new();
    let count = sim.poll_events(&mut touches).unwrap();
    assert_eq!(count, 2);
    assert_eq!(touches[0].slot, 0);
    assert!((touches[0].norm_x - 0.05).abs() < 1e-4);
    assert_eq!(touches[1].slot, 1);
    assert_eq!(touches[1].phase, TouchPhase::Move);

    // Backlight validation & transitions.
    assert!((sim.brightness().unwrap() - 0.75).abs() < 1e-6);
    sim.set_brightness(0.4).unwrap();
    sim.set_blanked(true).unwrap();
    assert!(sim.is_blanked().unwrap());
    assert!(sim.set_brightness(1.2).is_err());

    // KeyEmitter shortcut order check.
    sim.emit_shortcut(
        &[KeyCode::LeftCtrl, KeyCode::LeftShift],
        KeyCode::Function(3),
    )
    .unwrap();
    assert_eq!(
        sim.key_log(),
        &[
            LoggedKeyEvent {
                key: KeyCode::LeftCtrl,
                action: KeyAction::Press
            },
            LoggedKeyEvent {
                key: KeyCode::LeftShift,
                action: KeyAction::Press
            },
            LoggedKeyEvent {
                key: KeyCode::Function(3),
                action: KeyAction::Tap
            },
            LoggedKeyEvent {
                key: KeyCode::LeftShift,
                action: KeyAction::Release
            },
            LoggedKeyEvent {
                key: KeyCode::LeftCtrl,
                action: KeyAction::Release
            },
        ]
    );
}

#[test]
fn pixel_shift_schedule_is_adjacent_and_covers_bounds() {
    let t0 = Instant::now();
    let mut mgr = PixelShiftManager::new(
        PixelShiftConfig {
            enabled: true,
            max_shift_x: 2,
            max_shift_y: 1,
            step_interval: Duration::from_secs(60),
        },
        t0,
    );

    let sched = mgr.schedule();
    assert_eq!(sched[0], (0, 0));
    for win in sched.windows(2) {
        let manhattan = (win[0].0 - win[1].0).abs() + (win[0].1 - win[1].1).abs();
        assert_eq!(
            manhattan, 1,
            "non-adjacent step: {:?} -> {:?}",
            win[0], win[1]
        );
    }
    let wrap_dist =
        (sched.last().unwrap().0 - sched[0].0).abs() + (sched.last().unwrap().1 - sched[0].1).abs();
    assert_eq!(wrap_dist, 1, "wrap-around should be 1px adjacent");

    for y in -1..=1 {
        for x in -2..=2 {
            assert!(sched.contains(&(x, y)), "missing offset ({x}, {y})");
        }
    }

    assert_eq!(mgr.current_offset(), (0, 0));
    assert!(mgr.tick(t0 + Duration::from_secs(30)).is_none());
    assert_eq!(mgr.tick(t0 + Duration::from_secs(60)), Some((1, 0)));
    assert_eq!(mgr.compensate_touch(101.0, 30.0, 2170, 60), (100.0, 30.0));
}

#[test]
fn apply_pixel_shift_fills_exposed_borders_with_black() {
    // 4x3 solid white frame
    let src = vec![255u8; 4 * 3 * 4];
    let mut dst = vec![0u8; src.len()];
    apply_pixel_shift(&src, 4, 3, 1, -1, &mut dst).unwrap();

    // Left column (x=0) and bottom row (y=2) are exposed and must be opaque black.
    assert_eq!(pixel_at(&dst, 4, 0, 0), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&dst, 4, 0, 1), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&dst, 4, 2, 2), [0, 0, 0, 255]);
    // Shifted interior pixel (x=1, y=1) retains white.
    assert_eq!(pixel_at(&dst, 4, 1, 1), [255, 255, 255, 255]);
    assert_eq!(pixel_at(&dst, 4, 3, 0), [255, 255, 255, 255]);
}

#[test]
fn config_toml_parse_clamp_layer_and_atomic_update() {
    let parsed = UserConfig::from_toml_str(
        r#"
        # User settings
        [oled]
        dim_after_secs = 2        # clamped to 5
        blank_after_secs = 9000   # clamped to 7200
        fade_duration_ms = 8000   # clamped to 5000
        dim_brightness = 0.005    # clamped to 0.02
        active_brightness = 0.8
        adaptive_brightness = false
        min_adaptive_brightness = 0.01 # clamped to 0.05
        wake_on_keyboard = false
        wake_on_pointer = true
        suppress_wake_touch = false

        [pixel_shift]
        enabled = true
        max_shift_x_px = 12       # clamped to 8
        max_shift_y_px = 9        # clamped to 4
        step_interval_secs = 1    # clamped to 5
        "#,
    )
    .unwrap();
    let (clamped, warnings) = parsed.sanitized();
    assert_eq!(clamped.oled.dim_after_secs, 5);
    assert_eq!(clamped.oled.blank_after_secs, 7200);
    assert_eq!(clamped.oled.fade_duration_ms, 5000);
    assert!((clamped.oled.dim_brightness - 0.02).abs() < 1e-6);
    assert!((clamped.oled.active_brightness - 0.8).abs() < 1e-6);
    assert!(!clamped.oled.adaptive_brightness);
    assert!((clamped.oled.min_adaptive_brightness - 0.05).abs() < 1e-6);
    assert!(!clamped.oled.wake_on_keyboard);
    assert!(clamped.oled.wake_on_pointer);
    assert!(!clamped.oled.suppress_wake_touch);
    assert_eq!(clamped.pixel_shift.max_shift_x_px, 8);
    assert_eq!(clamped.pixel_shift.max_shift_y_px, 4);
    assert_eq!(clamped.pixel_shift.step_interval_secs, 5);
    assert!(!warnings.is_empty());

    // Zero timeouts are preserved (disabled).
    let zero_cfg = UserConfig::from_toml_str("[oled]\ndim_after_secs = 0\nblank_after_secs = 0\n")
        .unwrap()
        .sanitized()
        .0;
    assert_eq!(zero_cfg.oled.dim_after_secs, 0);
    assert_eq!(zero_cfg.oled.blank_after_secs, 0);

    // Reject unknown keys, unknown sections, negative integers, and duplicate keys.
    assert!(UserConfig::from_toml_str("[oled]\ndim_after = 30\n").is_err());
    assert!(UserConfig::from_toml_str("[unknown]\nx = 1\n").is_err());
    assert!(UserConfig::from_toml_str("[oled]\ndim_after_secs = -5\n").is_err());
    assert!(
        UserConfig::from_toml_str("[oled]\ndim_after_secs = 10\ndim_after_secs = 20\n").is_err()
    );

    // Layered loading + atomic update preserving comments.
    let dir = std::env::temp_dir().join(format!("pleamar-dfr-cfg-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sys_path = dir.join("sys.toml");
    let user_path = dir.join("user.toml");
    std::fs::write(
        &sys_path,
        "[oled]\nwake_on_keyboard = false\ndim_after_secs = 20\n",
    )
    .unwrap();
    std::fs::write(
        &user_path,
        "# keep this comment\n[oled]\ndim_after_secs = 35\n",
    )
    .unwrap();

    let loaded = load_layered_config(Some(&sys_path), Some(&user_path)).unwrap();
    assert_eq!(loaded.config.oled.dim_after_secs, 35);
    assert!(!loaded.config.oled.wake_on_keyboard);

    let (val, _) = update_config_file_key(&user_path, "oled.fade_duration_ms", "2500").unwrap();
    assert_eq!(val, "2500");
    let updated_raw = std::fs::read_to_string(&user_path).unwrap();
    assert!(updated_raw.contains("# keep this comment"));
    assert_eq!(
        UserConfig::from_toml_str(&updated_raw)
            .unwrap()
            .oled
            .fade_duration_ms,
        2500
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pixel_shift_safe_area_adapts_to_enabled_disabled_and_bounds() {
    let default_ps = PixelShiftSettings::default();
    assert_eq!(default_ps.safe_insets(), (2, 1));
    assert_eq!(
        default_ps.safe_area(2170, 60),
        SafeArea {
            inset_x: 2,
            inset_y: 1,
            width: 2166,
            height: 58,
        }
    );

    let disabled_ps = PixelShiftSettings {
        enabled: false,
        ..default_ps
    };
    assert_eq!(disabled_ps.safe_insets(), (0, 0));
    assert_eq!(
        disabled_ps.safe_area(2170, 60),
        SafeArea {
            inset_x: 0,
            inset_y: 0,
            width: 2170,
            height: 60,
        }
    );

    let oversized_ps = PixelShiftSettings {
        enabled: true,
        max_shift_x_px: 50,
        max_shift_y_px: 20,
        step_interval_secs: 60,
    };
    assert_eq!(oversized_ps.safe_insets(), (8, 4));
    assert_eq!(
        oversized_ps.safe_area(2008, 64),
        SafeArea {
            inset_x: 8,
            inset_y: 4,
            width: 1992,
            height: 56,
        }
    );

    // Small dimensions saturate cleanly to zero without underflow.
    assert_eq!(
        oversized_ps.safe_area(10, 6),
        SafeArea {
            inset_x: 8,
            inset_y: 4,
            width: 0,
            height: 0,
        }
    );
}

#[test]
fn y_only_pixel_shift_schedule_and_nan_touch_guards() {
    let t0 = Instant::now();
    let mgr = PixelShiftManager::new(
        PixelShiftConfig {
            enabled: true,
            max_shift_x: 0,
            max_shift_y: 2,
            step_interval: Duration::from_secs(60),
        },
        t0,
    );
    let sched = mgr.schedule();
    assert_eq!(sched[0], (0, 0));
    for win in sched.windows(2) {
        let manhattan = (win[0].0 - win[1].0).abs() + (win[0].1 - win[1].1).abs();
        assert_eq!(manhattan, 1);
    }
    let wrap_dist =
        (sched.last().unwrap().0 - sched[0].0).abs() + (sched.last().unwrap().1 - sched[0].1).abs();
    assert_eq!(wrap_dist, 1);

    let (nx, ny) = map_physical_to_logical_norm(f32::NAN, f32::INFINITY, Orientation::Deg90);
    assert!(nx.is_finite() && ny.is_finite());

    let ev = pleamar_dfr_hal::TouchEvent::from_normalized(
        0,
        TouchPhase::Down,
        f32::NAN,
        f32::NEG_INFINITY,
        DisplayGeometry::macbook_intel_2170x60(),
        0,
    );
    assert!(ev.x.is_finite() && ev.y.is_finite() && ev.norm_x.is_finite() && ev.norm_y.is_finite());

    let (cx, cy) = mgr.compensate_touch(f32::NAN, f32::NAN, 2170, 60);
    assert!(cx.is_finite() && cy.is_finite());

    assert_eq!(
        mgr.next_step_in(t0 + Duration::from_secs(15)),
        Some(Duration::from_secs(45))
    );
    assert_eq!(
        mgr.next_step_in(t0 + Duration::from_secs(75)),
        Some(Duration::ZERO)
    );
    let disabled = PixelShiftManager::new(
        PixelShiftConfig {
            enabled: false,
            ..Default::default()
        },
        t0,
    );
    assert_eq!(disabled.next_step_in(t0), None);
}
