use pleamar::scene::ToRender;
use pleamar_dfr_hal::{
    DisplayGeometry, KeyAction, KeyCode, Orientation, PixelShiftSettings, TouchEvent, TouchPhase,
};
use pleamar_dfr_render::host::TouchBridge;
use pleamar_dfr_render::{
    ActionEvent, parse_action_value, parse_watch_line, rotate_dirty_rect, safe_area_facts,
    validate_scene,
};
use std::path::Path;

#[test]
fn validate_sample_touchbar_scene_compiles() {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/touchbar_sample.plm");
    let summary = validate_scene(&sample).expect("touchbar_sample.plm should compile");
    assert_eq!(summary.surface_count, 1);
    assert!(summary.zone_count >= 7);
    assert!(summary.prop_count >= 2);
    assert!(summary.text_count >= 1);
}

#[test]
fn validate_default_theme_compiles() {
    let theme = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes/default/touchbar.plm");
    let summary = validate_scene(&theme).expect("themes/default/touchbar.plm should compile");
    assert_eq!(summary.surface_count, 1);
    assert_eq!(summary.zone_count, 25);
    assert!(summary.prop_count >= 4);
}

#[test]
fn rotate_dirty_rect_transforms_all_orientations() {
    // 2170x60 logical rect at top-left [10, 5, 100, 20]
    let r = [10, 5, 100, 20];
    assert_eq!(rotate_dirty_rect(r, 2170, 60, Orientation::Deg0), r);
    assert_eq!(
        rotate_dirty_rect(r, 2170, 60, Orientation::Deg90),
        [35, 10, 20, 100]
    );
    assert_eq!(
        rotate_dirty_rect(r, 2170, 60, Orientation::Deg180),
        [2060, 35, 100, 20]
    );
    assert_eq!(
        rotate_dirty_rect(r, 2170, 60, Orientation::Deg270),
        [5, 2060, 20, 100]
    );
}

#[test]
fn touch_bridge_isolates_primary_slot() {
    let mut bridge = TouchBridge::default();
    let down0 = TouchEvent {
        slot: 0,
        phase: TouchPhase::Down,
        x: 78.0,
        y: 30.0,
        norm_x: 0.036,
        norm_y: 0.5,
        timestamp_ms: 10,
    };
    let down1 = TouchEvent {
        slot: 1,
        phase: TouchPhase::Down,
        x: 500.0,
        y: 30.0,
        norm_x: 0.23,
        norm_y: 0.5,
        timestamp_ms: 15,
    };
    let up0 = TouchEvent {
        slot: 0,
        phase: TouchPhase::Up,
        x: 78.0,
        y: 30.0,
        norm_x: 0.036,
        norm_y: 0.5,
        timestamp_ms: 40,
    };

    let msgs0 = bridge.translate(down0);
    assert!(matches!(
        msgs0.as_slice(),
        [ToRender::Pointer(Some(_)), ToRender::Button(0, true)]
    ));

    // Second finger ignored while slot 0 is down.
    assert!(bridge.translate(down1).is_empty());

    let msgs_up = bridge.translate(up0);
    assert!(matches!(
        msgs_up.as_slice(),
        [
            ToRender::Pointer(Some(_)),
            ToRender::Button(0, false),
            ToRender::Pointer(None)
        ]
    ));
}

#[test]
fn parse_watch_lines_and_actions() {
    assert_eq!(
        parse_watch_line("text dfr_action 12:tap:esc", "dfr_"),
        Some(ActionEvent::Key {
            key: KeyCode::Esc,
            action: KeyAction::Tap
        })
    );
    assert_eq!(
        parse_watch_line("fact dfr_key_play_pause 1", "dfr_"),
        Some(ActionEvent::Key {
            key: KeyCode::PlayPause,
            action: KeyAction::Tap
        })
    );
    assert_eq!(
        parse_action_value("press:f12"),
        Some(ActionEvent::Key {
            key: KeyCode::Function(12),
            action: KeyAction::Press
        })
    );
    assert_eq!(
        parse_watch_line("text dfr_action 5:tap:alt+left", "dfr_"),
        Some(ActionEvent::Shortcut {
            modifiers: vec![KeyCode::LeftAlt],
            key: KeyCode::RawEvdev(105),
        })
    );
    assert_eq!(
        parse_action_value("tap:ctrl+shift+s"),
        Some(ActionEvent::Shortcut {
            modifiers: vec![KeyCode::LeftCtrl, KeyCode::LeftShift],
            key: KeyCode::RawEvdev(31),
        })
    );
    assert_eq!(
        parse_action_value("tap:mic_mute"),
        Some(ActionEvent::Key {
            key: KeyCode::RawEvdev(248),
            action: KeyAction::Tap
        })
    );
    assert_eq!(
        parse_action_value("tap:search"),
        Some(ActionEvent::Key {
            key: KeyCode::RawEvdev(217),
            action: KeyAction::Tap
        })
    );
    assert_eq!(parse_watch_line("fact other 1", "dfr_"), None);
    assert_eq!(parse_watch_line("? error", "dfr_"), None);
}

#[test]
fn safe_area_facts_reflect_pixel_shift_state() {
    let intel = DisplayGeometry::macbook_intel_2170x60();
    let enabled = PixelShiftSettings::default();
    assert_eq!(
        safe_area_facts(intel, &enabled),
        [
            ("pixel_shift_enabled", "true".to_owned()),
            ("safe_inset_x", "2".to_owned()),
            ("safe_inset_y", "1".to_owned()),
            ("safe_width", "2166".to_owned()),
            ("safe_height", "58".to_owned()),
        ]
    );

    let disabled = PixelShiftSettings {
        enabled: false,
        ..enabled
    };
    assert_eq!(
        safe_area_facts(intel, &disabled),
        [
            ("pixel_shift_enabled", "false".to_owned()),
            ("safe_inset_x", "0".to_owned()),
            ("safe_inset_y", "0".to_owned()),
            ("safe_width", "2170".to_owned()),
            ("safe_height", "60".to_owned()),
        ]
    );

    let apple = DisplayGeometry::apple_silicon_2008x64();
    let max_shift = PixelShiftSettings {
        enabled: true,
        max_shift_x_px: 8,
        max_shift_y_px: 4,
        step_interval_secs: 60,
    };
    assert_eq!(
        safe_area_facts(apple, &max_shift),
        [
            ("pixel_shift_enabled", "true".to_owned()),
            ("safe_inset_x", "8".to_owned()),
            ("safe_inset_y", "4".to_owned()),
            ("safe_width", "1992".to_owned()),
            ("safe_height", "56".to_owned()),
        ]
    );
}

#[test]
fn render_shutdown_wakes_immediately_on_notify_or_missed_token() {
    use pleamar_dfr_render::RenderShutdown;
    use std::time::{Duration, Instant};

    let sig = RenderShutdown::new();
    let tok = sig.event_token();
    sig.notify_event();
    // Already advanced past `tok`, so wait returns immediately without blocking.
    let start = Instant::now();
    sig.wait_for_event_since(tok, Some(Duration::from_secs(5)));
    assert!(start.elapsed() < Duration::from_millis(200));

    let tok2 = sig.event_token();
    let waiter_sig = sig.clone();
    let start2 = Instant::now();
    let h = std::thread::spawn(move || {
        waiter_sig.wait_for_event_since(tok2, None);
    });
    std::thread::sleep(Duration::from_millis(20));
    sig.trigger();
    h.join().unwrap();
    assert!(start2.elapsed() < Duration::from_secs(1));
    assert!(sig.is_triggered());
}
