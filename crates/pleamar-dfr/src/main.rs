//! User-session Touch Bar renderer daemon (`pleamar-dfr`).
//!
//! Runs unprivileged in the user's desktop session, compiles and hot-reloads
//! `~/.config/pleamar-dfr/touchbar.plm` (and adjacent `.luau`), renders via
//! `pleamar-dfr-render`, and streams frames/events over IPC to `pleamar-dfrd`.

mod skill;

use pleamar_dfr_hal::{DisplayBackend, KeyEmitter, TouchInputBackend};
use pleamar_dfr_ipc::{IpcClient, IpcDisplay, IpcKeys, IpcTouch, resolve_socket_path};
use pleamar_dfr_render::{RenderConfig, RenderShutdown, print_grammar, run_scene, validate_scene};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SCENE_ENV_VAR: &str = "PLEAMAR_DFR_SCENE";

fn print_help() {
    println!(
        "pleamar-dfr {}\n\
         User-session Pleamar Touch Bar daemon.\n\n\
         USAGE:\n\
         \tpleamar-dfr [OPTIONS]\n\n\
         OPTIONS:\n\
         \t--scene PATH         Path to .plm scene (default: ~/.config/pleamar-dfr/touchbar.plm)\n\
         \t--socket PATH        Path to pleamar-dfrd Unix socket\n\
         \t--check PATH         Validate a .plm scene and exit\n\
         \t--grammar            Print the .plm language vocabulary and exit\n\
         \t--docs [TOPIC]       Print bundled Touch Bar and .plm documentation\n\
         \t--install-skill      Install the pleamar-dfr skill for AI coding agents\n\
         \t--fps N              Render cadence in Hz (default: 60)\n\
         \t--seconds SECS       Exit after SECS seconds\n\
         \t--reduced-motion     Settle springs immediately\n\
         \t--no-permissions     Run scene without system permissions\n\
         \t-h, --help           Show this help\n\
         \t-V, --version        Show version",
        env!("CARGO_PKG_VERSION")
    );
}

/// Resolves the Touch Bar `.plm` scene path in priority order:
/// 1. Explicit `--scene PATH`
/// 2. `$PLEAMAR_DFR_SCENE`
/// 3. `$XDG_CONFIG_HOME/pleamar-dfr/touchbar.plm` (or `~/.config/pleamar-dfr/touchbar.plm`)
/// 4. `/usr/share/pleamar-dfr/themes/default/touchbar.plm`
#[must_use]
pub fn resolve_scene_path(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    if let Some(env) = std::env::var_os(SCENE_ENV_VAR).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(env));
    }
    if let Some(config_root) = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
    {
        let user_scene = config_root.join("pleamar-dfr").join("touchbar.plm");
        if user_scene.is_file() {
            return Some(user_scene);
        }
    }
    let system_default = Path::new("/usr/share/pleamar-dfr/themes/default/touchbar.plm");
    if system_default.is_file() {
        return Some(system_default.to_path_buf());
    }
    None
}

fn main() {
    let mut scene_override: Option<PathBuf> = None;
    let mut socket_override: Option<PathBuf> = None;
    let mut fps = 60u32;
    let mut seconds: Option<f64> = None;
    let mut reduced_motion = false;
    let mut no_permissions = false;

    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--scene" => {
                scene_override = Some(PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("--scene requires a path");
                    std::process::exit(2);
                })));
            }
            "--socket" => {
                socket_override = Some(PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("--socket requires a path");
                    std::process::exit(2);
                })));
            }
            "--check" => {
                let path = PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("--check requires a path");
                    std::process::exit(2);
                }));
                match validate_scene(&path) {
                    Ok(summary) => {
                        println!(
                            "{}: ok · {} props, {} instrs, {} rules, {} zones",
                            path.display(),
                            summary.prop_count,
                            summary.instr_count,
                            summary.rule_count,
                            summary.zone_count
                        );
                        return;
                    }
                    Err(err) => {
                        eprintln!("{err}");
                        std::process::exit(1);
                    }
                }
            }
            "--fps" => {
                fps = args.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                    eprintln!("--fps requires a positive integer");
                    std::process::exit(2);
                });
            }
            "--seconds" => {
                seconds = Some(args.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                    eprintln!("--seconds requires a number");
                    std::process::exit(2);
                }));
            }
            "--reduced-motion" => reduced_motion = true,
            "--no-permissions" => no_permissions = true,
            "--install-skill" => std::process::exit(skill::install(true)),
            "--grammar" => print_grammar(),
            "--docs" => {
                let topic = if args.peek().is_some_and(|s| !s.starts_with('-')) {
                    args.next().unwrap_or_default()
                } else {
                    String::new()
                };
                std::process::exit(skill::docs(&topic));
            }
            "-h" | "--help" => {
                print_help();
                return;
            }
            "-V" | "--version" => {
                println!("pleamar-dfr {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => {
                eprintln!("unknown option: {other}");
                std::process::exit(2);
            }
        }
    }

    let scene_path = resolve_scene_path(scene_override.as_deref()).unwrap_or_else(|| {
        eprintln!("pleamar-dfr: could not determine config directory (set --scene or HOME)");
        std::process::exit(2);
    });
    if !scene_path.is_file() {
        eprintln!(
            "pleamar-dfr: scene not found at {} (create it or pass --scene PATH)",
            scene_path.display()
        );
        std::process::exit(1);
    }

    skill::refresh_quietly();

    let socket_path = resolve_socket_path(socket_override.as_deref());
    let mut client = None;
    for attempt in 0..40 {
        match IpcClient::connect(&socket_path) {
            Ok(c) => {
                client = Some(c);
                break;
            }
            Err(_) if attempt < 39 => std::thread::sleep(Duration::from_millis(250)),
            Err(err) => {
                eprintln!(
                    "pleamar-dfr: failed to connect to {}: {err}",
                    socket_path.display()
                );
                std::process::exit(1);
            }
        }
    }
    let client = client.expect("connected or exited");

    let display: Arc<Mutex<Box<dyn DisplayBackend>>> =
        Arc::new(Mutex::new(Box::new(IpcDisplay(client.clone()))));
    let touch: Arc<Mutex<Box<dyn TouchInputBackend>>> =
        Arc::new(Mutex::new(Box::new(IpcTouch(client.clone()))));
    let keys: Arc<Mutex<Box<dyn KeyEmitter>>> =
        Arc::new(Mutex::new(Box::new(IpcKeys(client.clone()))));

    let shutdown = RenderShutdown::new();
    let monitor_shutdown = shutdown.clone();
    let monitor_client = client.clone();
    let monitor_socket = socket_path.clone();
    let _ = std::thread::Builder::new()
        .name("dfr-ipc-watch".into())
        .spawn(move || {
            while !monitor_shutdown.is_triggered() {
                if monitor_client.is_disconnected() {
                    eprintln!(
                        "pleamar-dfr: lost IPC connection to {}",
                        monitor_socket.display()
                    );
                    monitor_shutdown.trigger();
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });

    let mut cfg = RenderConfig::new(scene_path);
    cfg.fps = fps;
    cfg.seconds = seconds;
    cfg.reduced_motion = reduced_motion;
    cfg.no_permissions = no_permissions;
    cfg.touchbar_variant = Some(client.touchbar_variant());
    let fn_client = client;
    cfg.fn_state_source = Some(Arc::new(move || fn_client.take_fn_changed()));

    if let Err(err) = run_scene(cfg, display, Some(touch), Some(keys), shutdown) {
        eprintln!("pleamar-dfr: {err}");
        std::process::exit(1);
    }
}
