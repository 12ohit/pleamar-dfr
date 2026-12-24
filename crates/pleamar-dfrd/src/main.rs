//! Entry point for `pleamar-dfrd`, the privileged Touch Bar hardware bridge daemon.

use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, KeyEmitter, Orientation, PixelShiftConfig,
    SimulatorBackend, SimulatorConfig, TouchInputBackend, TouchbarVariant,
};
use pleamar_dfr_hw::backlight::BacklightConfig;
use pleamar_dfr_hw::{
    DrmConfig, DrmDisplayBackend, EvdevConfig, EvdevTouchBackend, KeyboardMonitor, OledPowerConfig,
    RecoveryConfig, SysfsBacklightBackend, T2RecoveryConfig, UinputKeyEmitter,
    detect_touchbar_variant, discover_primary_backlight_dir,
};
use pleamar_dfr_ipc::resolve_socket_path;
use pleamar_dfrd::{DaemonConfig, DaemonEngine, spawn_prepare_for_sleep_listener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn print_help() {
    println!(
        "pleamar-dfrd {}\n\
         Privileged MacBook Touch Bar hardware bridge daemon.\n\n\
         USAGE:\n\
         \tpleamar-dfrd [OPTIONS]\n\n\
         OPTIONS:\n\
         \t--socket PATH        Unix socket path (default: /run/pleamar-dfr/dfrd.sock)\n\
         \t--socket-mode OCTAL  POSIX permissions for the Unix socket (default: 0666)\n\
         \t--simulator          Run with desktop SimulatorBackend instead of DRM/evdev/uinput\n\
         \t--snapshot PATH      PNG snapshot path when running with --simulator\n\
         \t--touchbar-variant VARIANT\n\
         \t                     Touch Bar variant to simulate with --simulator:\n\
         \t                     auto (default), t1, t2_no_esc, t2_esc, apple_silicon\n\
         \t--no-pixel-shift     Disable periodic OLED pixel shift\n\
         \t--no-adaptive-brightness  Disable tracking primary screen backlight\n\
         \t--no-wake-on-keyboard     Do not keep OLED awake / wake on keyboard activity\n\
         \t--no-wake-on-pointer      Do not keep OLED awake / wake on mouse or trackpad activity\n\
         \t--dim-after SECS     Idle seconds before OLED dimming (default: 45)\n\
         \t--blank-after SECS   Idle seconds before OLED blanking (default: 60)\n\
         \t--orientation DEG    Override display rotation (0, 90, 180, 270)\n\
         \t--touch-orientation DEG  Override touch rotation (0, 90, 180, 270)\n\
         \t--debug-touch        Log touch events and IPC delivery\n\
         \t-h, --help           Show this help\n\
         \t-V, --version        Show version",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let mut cfg = DaemonConfig {
        socket_path: resolve_socket_path(None),
        socket_mode: 0o666,
        pixel_shift: PixelShiftConfig::default(),
        oled_power: OledPowerConfig::default(),
        poll_interval: Duration::from_millis(8),
        adaptive_brightness: true,
        wake_on_keyboard: true,
        wake_on_pointer: true,
        min_adaptive_brightness: 0.25,
        primary_backlight_dir: None,
        auto_discover_primary_backlight: false,
        recovery: RecoveryConfig::default(),
        t2_recovery: None,
        touchbar_variant: None,
        debug_touch: std::env::var_os("PLEAMAR_DFRD_DEBUG_TOUCH").is_some(),
    };
    let mut simulator_mode = false;
    let mut variant_flag_used = false;
    let mut snapshot_path: Option<PathBuf> = None;
    let mut display_orientation: Option<Orientation> = None;
    let mut touch_orientation: Option<Orientation> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("--socket requires a path");
                    std::process::exit(2);
                });
                cfg.socket_path = PathBuf::from(val);
            }
            "--socket-mode" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("--socket-mode requires an octal mode");
                    std::process::exit(2);
                });
                cfg.socket_mode = u32::from_str_radix(val.trim_start_matches("0o"), 8)
                    .unwrap_or_else(|_| {
                        eprintln!("invalid octal socket mode: {val}");
                        std::process::exit(2);
                    });
            }
            "--simulator" => simulator_mode = true,
            "--snapshot" => {
                snapshot_path = Some(PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("--snapshot requires a path");
                    std::process::exit(2);
                })));
            }
            "--no-pixel-shift" => cfg.pixel_shift.enabled = false,
            "--no-adaptive-brightness" => cfg.adaptive_brightness = false,
            "--no-wake-on-keyboard" => cfg.wake_on_keyboard = false,
            "--no-wake-on-pointer" | "--no-wake-on-mouse" => cfg.wake_on_pointer = false,
            "--dim-after" => {
                let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                    eprintln!("--dim-after requires integer seconds");
                    std::process::exit(2);
                });
                cfg.oled_power.dim_after = Duration::from_secs(secs);
            }
            "--blank-after" => {
                let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                    eprintln!("--blank-after requires integer seconds");
                    std::process::exit(2);
                });
                cfg.oled_power.blank_after = Duration::from_secs(secs);
            }
            "--orientation" => {
                display_orientation = Some(parse_orientation_arg(args.next(), "--orientation"));
            }
            "--touch-orientation" => {
                touch_orientation = Some(parse_orientation_arg(args.next(), "--touch-orientation"));
            }
            "--touchbar-variant" => {
                variant_flag_used = true;
                let val = args.next().unwrap_or_else(|| {
                    eprintln!(
                        "--touchbar-variant requires auto, t1, t2_no_esc, t2_esc, or apple_silicon"
                    );
                    std::process::exit(2);
                });
                cfg.touchbar_variant = if val.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(TouchbarVariant::parse(&val).unwrap_or_else(|| {
                        eprintln!(
                            "invalid --touchbar-variant '{val}' (expected auto, t1, t2_no_esc, t2_esc, or apple_silicon)"
                        );
                        std::process::exit(2);
                    }))
                };
            }
            "--debug-touch" => cfg.debug_touch = true,
            "-h" | "--help" => {
                print_help();
                return;
            }
            "-V" | "--version" => {
                println!("pleamar-dfrd {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => {
                eprintln!("unknown option: {other}");
                std::process::exit(2);
            }
        }
    }

    if !simulator_mode && variant_flag_used {
        eprintln!("--touchbar-variant is only supported with --simulator");
        std::process::exit(2);
    }

    let backends = if simulator_mode {
        let sim_variant = cfg
            .touchbar_variant
            .or_else(detect_touchbar_variant)
            .unwrap_or(TouchbarVariant::T2NoEsc);
        cfg.touchbar_variant = Some(sim_variant);
        let mut sim_geom = sim_variant.default_geometry();
        sim_geom.native_orientation = display_orientation.unwrap_or(Orientation::Deg270);
        let sim = Arc::new(Mutex::new(
            SimulatorBackend::new(SimulatorConfig {
                geometry: sim_geom,
                snapshot_path,
                auto_snapshot: true,
                initial_brightness: 1.0,
                verbose: true,
            })
            .expect("valid simulator config"),
        ));
        BackendBundle {
            display: Box::new(SharedSimDisplay(sim.clone())),
            touch: Box::new(SharedSimTouch(sim.clone())),
            backlight: Some(Box::new(SharedSimBacklight(sim.clone()))),
            keys: Box::new(SharedSimKeys(sim)),
        }
    } else {
        let drm = DrmDisplayBackend::open_or_dormant(DrmConfig {
            orientation_override: display_orientation,
            ..Default::default()
        });
        let geom = drm.geometry();
        if let Some(mode) = drm.mode_info() {
            println!(
                "pleamar-dfrd · drm {} ({}) {}x{}@{}Hz -> logical {}x{} ({}°)",
                mode.card_path.display(),
                mode.driver_name,
                mode.width,
                mode.height,
                mode.vrefresh,
                geom.logical_width,
                geom.logical_height,
                geom.native_orientation.degrees(),
            );
        } else {
            println!("pleamar-dfrd · drm Touch Bar not ready yet; starting dormant recovery");
        }
        let evdev = EvdevTouchBackend::open_or_dormant(EvdevConfig {
            geometry: geom,
            touch_orientation,
            debug_events: cfg.debug_touch,
            ..Default::default()
        });
        if let (Some(path), Some(name), Some(bounds), Some(rot)) = (
            evdev.device_path(),
            evdev.device_name(),
            evdev.bounds(),
            evdev.touch_orientation(),
        ) {
            println!(
                "pleamar-dfrd · evdev {} ({:?}) x={}..={} y={}..={} rot={}° grab={}",
                path.display(),
                name,
                bounds.min_x,
                bounds.max_x,
                bounds.min_y,
                bounds.max_y,
                rot.degrees(),
                evdev.is_grabbed(),
            );
        } else {
            println!("pleamar-dfrd · evdev Touch Bar not ready yet; starting dormant recovery");
        }
        let bl = SysfsBacklightBackend::open_or_dormant(BacklightConfig::default());
        let uinput = UinputKeyEmitter::open().unwrap_or_else(|e| {
            eprintln!("pleamar-dfrd: failed to open /dev/uinput: {e}");
            std::process::exit(1);
        });
        BackendBundle {
            display: Box::new(drm),
            touch: Box::new(evdev),
            backlight: Some(Box::new(bl)),
            keys: Box::new(uinput),
        }
    };

    if !simulator_mode {
        cfg.t2_recovery = Some(T2RecoveryConfig::default());
        if cfg.adaptive_brightness {
            cfg.auto_discover_primary_backlight = true;
            cfg.primary_backlight_dir = discover_primary_backlight_dir(&BacklightConfig::default());
        }
    }

    let watch_pointer = cfg.wake_on_pointer;
    let mut engine = DaemonEngine::new(
        cfg,
        backends.display,
        backends.touch,
        backends.backlight,
        backends.keys,
    )
    .unwrap_or_else(|e| {
        eprintln!("pleamar-dfrd: failed to start IPC daemon: {e}");
        std::process::exit(1);
    });
    if !simulator_mode {
        engine.set_sleep_receiver(spawn_prepare_for_sleep_listener());
        if let Ok(kbd) = KeyboardMonitor::open_with_options(watch_pointer) {
            for (path, name) in kbd.devices() {
                println!("pleamar-dfrd · input {} ({:?})", path.display(), name);
            }
            engine.set_keyboard_monitor(kbd);
        }
    }

    let stop = install_signal_handler();
    println!(
        "pleamar-dfrd · listening on {} (variant={} via {}, esc={})",
        engine.socket_path().display(),
        engine.touchbar_variant().as_str(),
        engine.variant_source().as_str(),
        if engine.has_physical_esc() {
            "physical"
        } else {
            "virtual"
        }
    );
    engine.run(&stop);
}

fn parse_orientation_arg(arg: Option<String>, flag: &str) -> Orientation {
    let raw = arg.unwrap_or_else(|| {
        eprintln!("{flag} requires degrees (0, 90, 180, 270)");
        std::process::exit(2);
    });
    raw.parse::<u16>()
        .ok()
        .and_then(|deg| {
            if matches!(deg, 0 | 90 | 180 | 270) {
                Orientation::from_degrees(deg)
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            eprintln!("invalid {flag} value '{raw}' (expected 0, 90, 180, or 270)");
            std::process::exit(2);
        })
}

fn install_signal_handler() -> Arc<AtomicBool> {
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn handle(_: libc::c_int) {
        STOP.store(true, Ordering::Release);
    }
    unsafe {
        libc::signal(libc::SIGINT, handle as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle as *const () as libc::sighandler_t);
    }
    let flag = Arc::new(AtomicBool::new(false));
    let out = flag.clone();
    let _ = std::thread::Builder::new()
        .name("dfrd-signals".into())
        .spawn(move || {
            while !STOP.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(50));
            }
            out.store(true, Ordering::Release);
        });
    flag
}

struct BackendBundle {
    display: Box<dyn DisplayBackend>,
    touch: Box<dyn TouchInputBackend>,
    backlight: Option<Box<dyn BacklightBackend>>,
    keys: Box<dyn KeyEmitter>,
}

struct SharedSimDisplay(Arc<Mutex<SimulatorBackend>>);
impl DisplayBackend for SharedSimDisplay {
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
        self.0.lock().unwrap().flush()
    }
}

struct SharedSimTouch(Arc<Mutex<SimulatorBackend>>);
impl TouchInputBackend for SharedSimTouch {
    fn poll_events(
        &mut self,
        out: &mut Vec<pleamar_dfr_hal::TouchEvent>,
    ) -> pleamar_dfr_hal::Result<usize> {
        self.0.lock().unwrap().poll_events(out)
    }
}

struct SharedSimBacklight(Arc<Mutex<SimulatorBackend>>);
impl BacklightBackend for SharedSimBacklight {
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

struct SharedSimKeys(Arc<Mutex<SimulatorBackend>>);
impl KeyEmitter for SharedSimKeys {
    fn emit_key(
        &mut self,
        key: pleamar_dfr_hal::KeyCode,
        action: pleamar_dfr_hal::KeyAction,
    ) -> pleamar_dfr_hal::Result<()> {
        self.0.lock().unwrap().emit_key(key, action)
    }
}
