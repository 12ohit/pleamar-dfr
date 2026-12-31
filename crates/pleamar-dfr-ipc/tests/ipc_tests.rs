use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, KeyAction, KeyCode, KeyEmitter,
    OledSettings, Orientation, PixelFormat, PixelShiftSettings, TouchEvent, TouchInputBackend,
    TouchPhase, TouchbarVariant, UserConfig,
};
use pleamar_dfr_ipc::protocol::{ClientMessage, DaemonMessage, PROTOCOL_VERSION};
use pleamar_dfr_ipc::{IpcBacklight, IpcClient, IpcDisplay, IpcError, IpcKeys, IpcTouch};
use std::io::Cursor;
use std::os::unix::net::UnixListener;
use std::time::Duration;

#[test]
fn protocol_round_trips_all_message_variants() {
    let geom = DisplayGeometry::macbook_intel_2170x60();
    let daemon_msgs = vec![
        DaemonMessage::Hello {
            version: PROTOCOL_VERSION,
            geometry: geom,
            brightness: 0.75,
            blanked: false,
            variant: TouchbarVariant::T2NoEsc,
        },
        DaemonMessage::Touch(TouchEvent::from_normalized(
            1,
            TouchPhase::Move,
            0.25,
            0.5,
            geom,
            42_000,
        )),
        DaemonMessage::PowerState {
            brightness: 0.2,
            blanked: true,
        },
        DaemonMessage::Pong,
    ];
    for msg in daemon_msgs {
        let mut buf = Vec::new();
        msg.write_to(&mut buf).unwrap();
        let decoded = DaemonMessage::read_from(&mut Cursor::new(&buf)).unwrap();
        assert_eq!(decoded, msg);
    }

    let client_msgs = vec![
        ClientMessage::SubmitFrame {
            width: 60,
            height: 2170,
            format: PixelFormat::Xrgb8888,
            dirty_rect: Some([0, 10, 60, 100]),
            pixels: vec![0xAA; 60 * 2170 * 4],
        },
        ClientMessage::EmitKey {
            key: KeyCode::Function(11),
            action: KeyAction::Tap,
        },
        ClientMessage::SetBrightness(0.5),
        ClientMessage::SetBlanked(true),
        ClientMessage::ApplyConfig(UserConfig {
            oled: OledSettings {
                dim_after_secs: 30,
                blank_after_secs: 90,
                fade_duration_ms: 800,
                dim_brightness: 0.1,
                active_brightness: 0.85,
                adaptive_brightness: false,
                min_adaptive_brightness: 0.2,
                wake_on_keyboard: false,
                wake_on_pointer: true,
                suppress_wake_touch: false,
            },
            pixel_shift: PixelShiftSettings {
                enabled: false,
                max_shift_x_px: 4,
                max_shift_y_px: 2,
                step_interval_secs: 120,
            },
        }),
        ClientMessage::Ping,
    ];
    for msg in client_msgs {
        let mut buf = Vec::new();
        msg.write_to(&mut buf).unwrap();
        let decoded = ClientMessage::read_from(&mut Cursor::new(&buf)).unwrap();
        assert_eq!(decoded, msg);
    }
}

#[test]
fn protocol_rejects_oversized_or_truncated_frames() {
    let bad_len = (16 * 1024 * 1024u32).to_le_bytes();
    let err = ClientMessage::read_from(&mut Cursor::new(bad_len)).unwrap_err();
    assert!(matches!(err, IpcError::Protocol(_)));

    let eof = DaemonMessage::read_from(&mut Cursor::new(&[])).unwrap_err();
    assert_eq!(eof, IpcError::Disconnected);

    // Reject trailing bytes on Ping (tag 5).
    assert!(matches!(
        ClientMessage::decode(5, &[0x01]),
        Err(IpcError::Protocol(_))
    ));

    // Reject mismatched SubmitFrame byte length (claims 2x2=16 bytes, sends 4 bytes).
    let mut bad_frame = Vec::new();
    bad_frame.extend_from_slice(&2u32.to_le_bytes());
    bad_frame.extend_from_slice(&2u32.to_le_bytes());
    bad_frame.push(0); // Rgba8888
    bad_frame.push(0); // no dirty_rect
    bad_frame.extend_from_slice(&4u32.to_le_bytes());
    bad_frame.extend_from_slice(&[0u8; 4]);
    assert!(matches!(
        ClientMessage::decode(1, &bad_frame),
        Err(IpcError::Protocol(_))
    ));

    // Reject out-of-range Function key index (e.g. 0 or 257).
    let mut bad_key = vec![1u8]; // Function tag
    bad_key.extend_from_slice(&257u16.to_le_bytes());
    bad_key.push(2); // Tap
    assert!(matches!(
        ClientMessage::decode(2, &bad_key),
        Err(IpcError::Protocol(_))
    ));

    // Reject non-finite SetBrightness.
    assert!(matches!(
        ClientMessage::decode(3, &f32::NAN.to_le_bytes()),
        Err(IpcError::Protocol(_))
    ));
}

#[test]
fn ipc_client_hal_adapters_round_trip_over_unix_socket() {
    let sock =
        std::env::temp_dir().join(format!("pleamar-dfr-ipc-test-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).unwrap();

    let geom = DisplayGeometry {
        logical_width: 8,
        logical_height: 4,
        native_orientation: Orientation::Deg0,
        pixel_format: PixelFormat::Rgba8888,
    };

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        DaemonMessage::Hello {
            version: PROTOCOL_VERSION,
            geometry: geom,
            brightness: 0.8,
            blanked: false,
            variant: TouchbarVariant::AppleSilicon,
        }
        .write_to(&mut stream)
        .unwrap();

        DaemonMessage::Touch(TouchEvent::from_normalized(
            0,
            TouchPhase::Down,
            0.5,
            0.5,
            geom,
            100,
        ))
        .write_to(&mut stream)
        .unwrap();

        let frame_msg = ClientMessage::read_from(&mut stream).unwrap();
        assert!(matches!(
            frame_msg,
            ClientMessage::SubmitFrame {
                width: 8,
                height: 4,
                ..
            }
        ));
        let key_msg = ClientMessage::read_from(&mut stream).unwrap();
        assert_eq!(
            key_msg,
            ClientMessage::EmitKey {
                key: KeyCode::Esc,
                action: KeyAction::Tap
            }
        );
        let bl_msg = ClientMessage::read_from(&mut stream).unwrap();
        assert_eq!(bl_msg, ClientMessage::SetBrightness(0.4));
        // Wait for client to close cleanly.
        assert_eq!(
            ClientMessage::read_from(&mut stream),
            Err(IpcError::Disconnected)
        );
    });

    let client = IpcClient::connect(&sock).unwrap();
    assert_eq!(client.touchbar_variant(), TouchbarVariant::AppleSilicon);
    assert!(client.has_physical_esc());
    let mut disp = IpcDisplay(client.clone());
    let mut touch = IpcTouch(client.clone());
    let mut keys = IpcKeys(client.clone());
    let mut bl = IpcBacklight(client.clone());

    let pixels = vec![128u8; 8 * 4 * 4];
    disp.present_frame(FrameSlice {
        width: 8,
        height: 4,
        format: PixelFormat::Rgba8888,
        data: &pixels,
        dirty_rect: None,
    })
    .unwrap();
    keys.emit_key(KeyCode::Esc, KeyAction::Tap).unwrap();
    bl.set_brightness(0.4).unwrap();

    // Wait briefly for rx thread to receive the touch event.
    let mut touches = Vec::new();
    for _ in 0..50 {
        touch.poll_events(&mut touches).unwrap();
        if !touches.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(touches.len(), 1);
    assert_eq!(touches[0].phase, TouchPhase::Down);

    drop(disp);
    drop(touch);
    drop(keys);
    drop(bl);
    drop(client);
    server.join().unwrap();
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn snapshot_message_roundtrip() {
    let msgs = vec![ClientMessage::RequestSnapshot];
    for msg in msgs {
        let mut buf = Vec::new();
        msg.write_to(&mut buf).unwrap();
        let mut cur = std::io::Cursor::new(buf);
        let decoded = ClientMessage::read_from(&mut cur).unwrap();
        assert_eq!(msg, decoded);
    }

    let snap = DaemonMessage::Snapshot {
        width: 4,
        height: 2,
        pixels: vec![0xAAu8; 4 * 2 * 4],
    };
    let mut buf = Vec::new();
    snap.write_to(&mut buf).unwrap();
    let mut cur = std::io::Cursor::new(buf);
    let decoded = DaemonMessage::read_from(&mut cur).unwrap();
    assert_eq!(snap, decoded);

    // Zero-copy vectored SubmitFrame matches ClientMessage::SubmitFrame wire encoding.
    let pixels = vec![0x5Au8; 8 * 4 * 4];
    let mut vectored_buf = Vec::new();
    ClientMessage::write_frame_to(
        &mut vectored_buf,
        8,
        4,
        PixelFormat::Xrgb8888,
        Some([1, 2, 3, 4]),
        &pixels,
    )
    .unwrap();
    let decoded_frame = ClientMessage::read_from(&mut Cursor::new(&vectored_buf)).unwrap();
    assert_eq!(
        decoded_frame,
        ClientMessage::SubmitFrame {
            width: 8,
            height: 4,
            format: PixelFormat::Xrgb8888,
            dirty_rect: Some([1, 2, 3, 4]),
            pixels: pixels.clone(),
        }
    );

    vectored_buf.clear();
    ClientMessage::write_frame_to(
        &mut vectored_buf,
        8,
        4,
        PixelFormat::Rgba8888,
        None,
        &pixels,
    )
    .unwrap();
    let decoded_no_dirty = ClientMessage::read_from(&mut Cursor::new(&vectored_buf)).unwrap();
    assert_eq!(
        decoded_no_dirty,
        ClientMessage::SubmitFrame {
            width: 8,
            height: 4,
            format: PixelFormat::Rgba8888,
            dirty_rect: None,
            pixels,
        }
    );
}
