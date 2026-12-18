//! Runs `touchbar_sample.plm` through Pleamar's offscreen `wgpu` renderer into
//! the M1 `SimulatorBackend`, injects simulated clicks, and writes a PNG snapshot.

use pleamar_dfr_hal::{
    DisplayBackend, DisplayGeometry, KeyEmitter, Orientation, PixelFormat, SimulatorBackend,
    SimulatorConfig, TouchInputBackend, TouchPhase,
};
use pleamar_dfr_render::{RenderConfig, RenderShutdown, run_scene};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out_path = PathBuf::from("target/touchbar-live.png");
    let mut seconds = 1.2_f64;
    let mut scene_path = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/touchbar_sample.plm"
    ));

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => {
                if let Some(v) = args.next() {
                    out_path = PathBuf::from(v);
                }
            }
            "--seconds" => {
                if let Some(v) = args.next() {
                    seconds = v.parse()?;
                }
            }
            "--scene" => {
                if let Some(v) = args.next() {
                    scene_path = PathBuf::from(v);
                }
            }
            other => {
                eprintln!("unknown option: {other}");
                std::process::exit(2);
            }
        }
    }

    let geometry = DisplayGeometry {
        logical_width: 2170,
        logical_height: 60,
        native_orientation: Orientation::Deg270,
        pixel_format: PixelFormat::Xrgb8888,
    };

    let sim = Arc::new(Mutex::new(SimulatorBackend::new(SimulatorConfig {
        geometry,
        snapshot_path: Some(out_path.clone()),
        auto_snapshot: false,
        initial_brightness: 1.0,
        verbose: true,
    })?));

    // Share the simulator as DisplayBackend, TouchInputBackend, and KeyEmitter.
    struct SharedSim(Arc<Mutex<SimulatorBackend>>);
    impl DisplayBackend for SharedSim {
        fn geometry(&self) -> DisplayGeometry {
            self.0.lock().unwrap().geometry()
        }
        fn present_frame(
            &mut self,
            frame: pleamar_dfr_hal::FrameSlice<'_>,
        ) -> pleamar_dfr_hal::Result<()> {
            self.0.lock().unwrap().present_frame(frame)
        }
        fn flush(&mut self) -> pleamar_dfr_hal::Result<()> {
            let mut s = self.0.lock().unwrap();
            println!(
                "live_render · rendered {} frame(s), key_log={:?}",
                s.frame_count(),
                s.key_log()
            );
            s.flush()
        }
    }
    impl TouchInputBackend for SharedSim {
        fn poll_events(
            &mut self,
            out: &mut Vec<pleamar_dfr_hal::TouchEvent>,
        ) -> pleamar_dfr_hal::Result<usize> {
            self.0.lock().unwrap().poll_events(out)
        }
    }
    impl KeyEmitter for SharedSim {
        fn emit_key(
            &mut self,
            key: pleamar_dfr_hal::KeyCode,
            action: pleamar_dfr_hal::KeyAction,
        ) -> pleamar_dfr_hal::Result<()> {
            self.0.lock().unwrap().emit_key(key, action)
        }
    }

    // Schedule simulated finger taps onto Esc (78, 30) and Play/Pause (1150, 30).
    let touch_sim = sim.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(350));
        if let Ok(mut s) = touch_sim.lock() {
            s.push_logical_touch(0, TouchPhase::Down, 78.0, 30.0, 350);
            s.push_logical_touch(0, TouchPhase::Up, 78.0, 30.0, 410);
        }
        std::thread::sleep(Duration::from_millis(250));
        if let Ok(mut s) = touch_sim.lock() {
            s.push_logical_touch(0, TouchPhase::Down, 1150.0, 30.0, 660);
            s.push_logical_touch(0, TouchPhase::Up, 1150.0, 30.0, 720);
        }
    });

    let display: Arc<Mutex<Box<dyn DisplayBackend>>> =
        Arc::new(Mutex::new(Box::new(SharedSim(sim.clone()))));
    let touch: Arc<Mutex<Box<dyn TouchInputBackend>>> =
        Arc::new(Mutex::new(Box::new(SharedSim(sim.clone()))));
    let keys: Arc<Mutex<Box<dyn KeyEmitter>>> = Arc::new(Mutex::new(Box::new(SharedSim(sim))));

    let mut cfg = RenderConfig::new(scene_path);
    cfg.seconds = Some(seconds);

    run_scene(cfg, display, Some(touch), Some(keys), RenderShutdown::new())?;
    Ok(())
}
