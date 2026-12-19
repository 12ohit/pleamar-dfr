//! Renders a monochrome OLED Touch Bar test strip into the desktop preview
//! simulator, simulates touch & key events, and saves a PNG snapshot.

use pleamar_dfr_hal::simulator::default_test_strip_buttons;
use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, KeyAction, KeyCode, KeyEmitter,
    Orientation, PixelFormat, SimulatorBackend, SimulatorConfig, TouchInputBackend, TouchPhase,
    render_default_test_strip, transform_frame_to_vec,
};
use std::path::PathBuf;

fn main() -> pleamar_dfr_hal::Result<()> {
    let out_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/touchbar-preview.png"));

    let geometry = DisplayGeometry {
        logical_width: 2170,
        logical_height: 60,
        native_orientation: Orientation::Deg270,
        pixel_format: PixelFormat::Xrgb8888,
    };

    let mut sim = SimulatorBackend::new(SimulatorConfig {
        geometry,
        snapshot_path: Some(out_path.clone()),
        auto_snapshot: false,
        initial_brightness: 0.85,
        verbose: true,
    })?;

    // Render test strip with button index 5 (PlayPause) highlighted, then rotate + pack
    // into native panel format (60x2170 XRGB8888) just like the real hardware pipeline.
    let logical_rgba =
        render_default_test_strip(geometry.logical_width, geometry.logical_height, Some(5));
    let (phys_w, phys_h, phys_bytes) = transform_frame_to_vec(
        &logical_rgba,
        geometry.logical_width,
        geometry.logical_height,
        PixelFormat::Rgba8888,
        geometry.pixel_format,
        geometry.native_orientation,
    )?;

    sim.present_frame(FrameSlice {
        width: phys_w,
        height: phys_h,
        format: geometry.pixel_format,
        data: &phys_bytes,
        dirty_rect: None,
    })?;
    sim.flush()?;

    // Simulate a touch on the physical sensor, poll un-rotated logical touch events, and emit keys.
    sim.push_physical_touch_norm(0, TouchPhase::Down, 0.50, 0.39, 100);
    sim.push_physical_touch_norm(0, TouchPhase::Up, 0.50, 0.39, 145);

    let mut events = Vec::new();
    sim.poll_events(&mut events)?;
    let buttons = default_test_strip_buttons(geometry.logical_width);

    for ev in &events {
        if ev.phase == TouchPhase::Down
            && let Some(btn) = buttons.iter().find(|b| ev.x >= b.x0 && ev.x <= b.x1)
        {
            sim.emit_key(btn.key, KeyAction::Tap)?;
        }
    }

    sim.emit_shortcut(&[KeyCode::LeftMeta], KeyCode::Esc)?;
    sim.set_brightness(0.5)?;
    sim.set_blanked(false)?;

    println!(
        "simulator · rendered {} frame(s) ({}x{} -> {}x{} {:?}) to {}",
        sim.frame_count(),
        geometry.logical_width,
        geometry.logical_height,
        phys_w,
        phys_h,
        geometry.pixel_format,
        out_path.display()
    );
    Ok(())
}
