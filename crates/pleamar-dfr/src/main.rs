//! User-session Touch Bar renderer daemon (`pleamar-dfr`).
//!
//! Runs unprivileged in the user's desktop session, compiles and hot-reloads
//! `~/.config/pleamar-dfr/touchbar.plm` (and adjacent `.luau`), renders via
//! `pleamar-dfr-render`, and streams frames/events over IPC to `pleamar-dfrd`.

mod skill;

use pleamar_dfr_hal::png::write_rgba_png;
use pleamar_dfr_hal::{
    DEFAULT_SYSTEM_CONFIG_PATH, DisplayBackend, KeyEmitter, PixelShiftSettings, TouchInputBackend,
    UserConfig, atomic_write_file, load_layered_config, resolve_user_config_path,
    update_config_file_key,
};
use pleamar_dfr_ipc::{
    IpcClient, IpcDisplay, IpcKeys, IpcTouch, request_snapshot, resolve_socket_path,
};
use pleamar_dfr_render::{RenderConfig, RenderShutdown, print_grammar, run_scene, validate_scene};
use std::collections::HashSet;
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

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
         \t--init-config        Write default ~/.config/pleamar-dfr/config.toml and exit\n\
         \t--check-config [PATH] Validate config.toml and exit\n\
         \tconfig get KEY       Print effective value for section.key and exit\n\
         \tconfig set KEY VAL   Set section.key in user config.toml atomically and exit\n\
         \tsnapshot PATH        Save a live Touch Bar PNG snapshot from pleamar-dfrd and exit\n\
         \t-h, --help           Show this help\n\
         \t-V, --version        Show version\n\n\
         FILES:\n\
         \t~/.config/pleamar-dfr/touchbar.plm   User scene (and optional touchbar.luau)\n\
         \t~/.config/pleamar-dfr/config.toml    User OLED & pixel-shift settings\n\
         \t/etc/pleamar-dfr/config.toml         System / fallback defaults\n\n\
         ENVIRONMENT:\n\
         \tPLEAMAR_DFR_SCENE        Override .plm scene path (below --scene)\n\
         \tPLEAMAR_DFR_SOCKET       Override pleamar-dfrd Unix socket (below --socket)\n\
         \tPLEAMAR_DFR_DEBUG_TOUCH  Log incoming touch events in renderer\n\
         \tPLEAMAR_SOCKETS          Override Pleamar command socket directory\n\
         \tXDG_CONFIG_HOME / HOME   Resolve ~/.config/pleamar-dfr/ directory\n\
         \tXDG_RUNTIME_DIR          Default base directory for PLEAMAR_SOCKETS",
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
    let mut snapshot_out: Option<PathBuf> = None;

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
                fps = args
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|&v| v > 0)
                    .unwrap_or_else(|| {
                        eprintln!("--fps requires a positive integer");
                        std::process::exit(2);
                    });
            }
            "--seconds" => {
                seconds = Some(
                    args.next()
                        .and_then(|s| s.parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or_else(|| {
                            eprintln!("--seconds requires a positive finite number");
                            std::process::exit(2);
                        }),
                );
            }
            "--reduced-motion" => reduced_motion = true,
            "--no-permissions" => no_permissions = true,
            "--init-config" => std::process::exit(cmd_init_config()),
            "--check-config" => {
                let explicit = if args.peek().is_some_and(|s| !s.starts_with('-')) {
                    args.next().map(PathBuf::from)
                } else {
                    None
                };
                std::process::exit(cmd_check_config(explicit.as_deref()));
            }
            "config" => {
                let sub = args.next().unwrap_or_else(|| {
                    eprintln!("expected 'config get <KEY>' or 'config set <KEY> <VALUE>'");
                    std::process::exit(2);
                });
                match sub.as_str() {
                    "get" => {
                        let key = args.next().unwrap_or_else(|| {
                            eprintln!("usage: pleamar-dfr config get <section.key>");
                            std::process::exit(2);
                        });
                        std::process::exit(cmd_config_get(&key));
                    }
                    "set" => {
                        let key = args.next().unwrap_or_else(|| {
                            eprintln!("usage: pleamar-dfr config set <section.key> <value>");
                            std::process::exit(2);
                        });
                        let val = args.next().unwrap_or_else(|| {
                            eprintln!("usage: pleamar-dfr config set <section.key> <value>");
                            std::process::exit(2);
                        });
                        std::process::exit(cmd_config_set(&key, &val));
                    }
                    other => {
                        eprintln!("unknown config subcommand '{other}' (expected get or set)");
                        std::process::exit(2);
                    }
                }
            }
            "snapshot" => {
                let path = PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("usage: pleamar-dfr snapshot <PATH>");
                    std::process::exit(2);
                }));
                snapshot_out = Some(path);
            }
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

    if let Some(out_path) = snapshot_out {
        let socket_path = resolve_socket_path(socket_override.as_deref());
        std::process::exit(cmd_snapshot(&socket_path, &out_path));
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

    let user_cfg_path = resolve_user_config_path();
    let sys_cfg_path = Path::new(DEFAULT_SYSTEM_CONFIG_PATH);
    let initial_cfg = match load_layered_config(Some(sys_cfg_path), user_cfg_path.as_deref()) {
        Ok(loaded) => {
            for w in &loaded.warnings {
                eprintln!("pleamar-dfr: config warning: {w}");
            }
            loaded.config
        }
        Err(err) => {
            eprintln!("pleamar-dfr: config error (using defaults): {err}");
            UserConfig::default()
        }
    };
    if let Err(err) = client.apply_config(&initial_cfg) {
        eprintln!("pleamar-dfr: failed to send initial config: {err}");
    }

    let display: Arc<Mutex<Box<dyn DisplayBackend>>> =
        Arc::new(Mutex::new(Box::new(IpcDisplay(client.clone()))));
    let touch: Arc<Mutex<Box<dyn TouchInputBackend>>> =
        Arc::new(Mutex::new(Box::new(IpcTouch(client.clone()))));
    let keys: Arc<Mutex<Box<dyn KeyEmitter>>> =
        Arc::new(Mutex::new(Box::new(IpcKeys(client.clone()))));

    let shutdown = RenderShutdown::new();
    let config_stop_fd = create_eventfd();
    let hook_client = client.clone();
    let hook_shutdown = shutdown.clone();
    let hook_socket = socket_path;
    let hook_stop_fd = config_stop_fd.as_ref().map(|fd| fd.as_raw_fd());
    let disconnected_logged = Arc::new(AtomicBool::new(false));
    client.set_wake_hook(Arc::new(move || {
        if hook_client.is_disconnected() {
            if !disconnected_logged.swap(true, Ordering::AcqRel) {
                eprintln!(
                    "pleamar-dfr: lost IPC connection to {}",
                    hook_socket.display()
                );
            }
            if let Some(fd) = hook_stop_fd {
                signal_eventfd(fd);
            }
            hook_shutdown.trigger();
        } else {
            hook_shutdown.notify_event();
        }
    }));

    let pending_pixel_shift: Arc<Mutex<Option<PixelShiftSettings>>> = Arc::new(Mutex::new(None));
    spawn_config_watcher(
        user_cfg_path,
        client.clone(),
        initial_cfg.clone(),
        pending_pixel_shift.clone(),
        shutdown.clone(),
        config_stop_fd,
    );

    let mut cfg = RenderConfig::new(scene_path);
    cfg.fps = fps;
    cfg.seconds = seconds;
    cfg.reduced_motion = reduced_motion;
    cfg.no_permissions = no_permissions;
    cfg.event_driven = true;
    cfg.touchbar_variant = Some(client.touchbar_variant());
    cfg.pixel_shift = initial_cfg.pixel_shift;
    cfg.pixel_shift_source = Some(Arc::new(move || {
        pending_pixel_shift.lock().ok().and_then(|mut g| g.take())
    }));
    let fn_client = client;
    cfg.fn_state_source = Some(Arc::new(move || fn_client.take_fn_changed()));

    if let Err(err) = run_scene(cfg, display, Some(touch), Some(keys), shutdown) {
        eprintln!("pleamar-dfr: {err}");
        std::process::exit(1);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    exists: bool,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime_ns: i64,
}

impl FileStamp {
    fn of(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    Self {
                        exists: true,
                        len: meta.len(),
                        modified: meta.modified().ok(),
                        ino: meta.ino(),
                        ctime_ns: meta.ctime_nsec(),
                    }
                }
                #[cfg(not(unix))]
                {
                    Self {
                        exists: true,
                        len: meta.len(),
                        modified: meta.modified().ok(),
                    }
                }
            }
            Err(_) => Self {
                exists: false,
                len: 0,
                modified: None,
                #[cfg(unix)]
                ino: 0,
                #[cfg(unix)]
                ctime_ns: 0,
            },
        }
    }
}

fn create_eventfd() -> Option<Arc<OwnedFd>> {
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if fd < 0 {
        None
    } else {
        Some(Arc::new(unsafe { OwnedFd::from_raw_fd(fd) }))
    }
}

fn signal_eventfd(fd: RawFd) {
    let val: u64 = 1;
    let _ = unsafe { libc::write(fd, (&raw const val).cast::<libc::c_void>(), 8) };
}

fn add_inotify_watch(inotify_fd: RawFd, dir: &Path, watched: &mut HashSet<PathBuf>) {
    if watched.contains(dir) || !dir.is_dir() {
        return;
    }
    let Some(bytes) = dir.to_str().and_then(|s| CString::new(s).ok()) else {
        return;
    };
    let mask = libc::IN_CLOSE_WRITE
        | libc::IN_MOVED_TO
        | libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    let wd = unsafe { libc::inotify_add_watch(inotify_fd, bytes.as_ptr(), mask) };
    if wd >= 0 {
        watched.insert(dir.to_path_buf());
    }
}

fn register_config_watches(
    inotify_fd: RawFd,
    sys_path: &Path,
    user_path: Option<&Path>,
    watched: &mut HashSet<PathBuf>,
) {
    for cfg in std::iter::once(sys_path).chain(user_path) {
        if let Some(parent) = cfg.parent() {
            add_inotify_watch(inotify_fd, parent, watched);
            if let Some(grandparent) = parent.parent() {
                add_inotify_watch(inotify_fd, grandparent, watched);
            }
        }
    }
}

fn drain_inotify(inotify_fd: RawFd) {
    let mut buf = [0u8; 4096];
    loop {
        let n = unsafe {
            libc::read(
                inotify_fd,
                buf.as_mut_ptr().cast::<libc::c_void>(),
                buf.len(),
            )
        };
        if n <= 0 {
            break;
        }
    }
}

struct ConfigWatchState {
    sys_path: PathBuf,
    user_path: Option<PathBuf>,
    prev_sys: FileStamp,
    prev_user: Option<FileStamp>,
    last_good: UserConfig,
    client: Arc<IpcClient>,
    pending_pixel_shift: Arc<Mutex<Option<PixelShiftSettings>>>,
    shutdown: RenderShutdown,
}

impl ConfigWatchState {
    fn reload_if_changed(&mut self) {
        let cur_sys = FileStamp::of(&self.sys_path);
        let cur_user = self.user_path.as_deref().map(FileStamp::of);
        if cur_sys == self.prev_sys && cur_user == self.prev_user {
            return;
        }
        self.prev_sys = cur_sys;
        self.prev_user = cur_user;

        match load_layered_config(Some(&self.sys_path), self.user_path.as_deref()) {
            Ok(loaded) => {
                if loaded.config != self.last_good {
                    for w in &loaded.warnings {
                        eprintln!("pleamar-dfr: config warning: {w}");
                    }
                    if let Err(err) = self.client.apply_config(&loaded.config) {
                        eprintln!("pleamar-dfr: failed to reload config: {err}");
                    } else {
                        if loaded.config.pixel_shift != self.last_good.pixel_shift
                            && let Ok(mut pending) = self.pending_pixel_shift.lock()
                        {
                            *pending = Some(loaded.config.pixel_shift.clone());
                            self.shutdown.notify_event();
                        }
                        self.last_good = loaded.config;
                    }
                }
            }
            Err(err) => {
                eprintln!("pleamar-dfr: config reload error (keeping last-known-good): {err}");
            }
        }
    }
}

fn spawn_config_watcher(
    user_path: Option<PathBuf>,
    client: Arc<IpcClient>,
    last_good: UserConfig,
    pending_pixel_shift: Arc<Mutex<Option<PixelShiftSettings>>>,
    shutdown: RenderShutdown,
    stop_fd: Option<Arc<OwnedFd>>,
) {
    let sys_path = PathBuf::from(DEFAULT_SYSTEM_CONFIG_PATH);
    let mut state = ConfigWatchState {
        prev_sys: FileStamp::of(&sys_path),
        prev_user: user_path.as_deref().map(FileStamp::of),
        sys_path,
        user_path,
        last_good,
        client,
        pending_pixel_shift,
        shutdown,
    };

    let _ = std::thread::Builder::new()
        .name("dfr-config-watch".into())
        .spawn(move || {
            let inotify_raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if inotify_raw >= 0 {
                let inotify_fd = unsafe { OwnedFd::from_raw_fd(inotify_raw) };
                let mut watched = HashSet::new();
                register_config_watches(
                    inotify_fd.as_raw_fd(),
                    &state.sys_path,
                    state.user_path.as_deref(),
                    &mut watched,
                );
                while !state.shutdown.is_triggered() && !state.client.is_disconnected() {
                    let mut fds = [
                        libc::pollfd {
                            fd: inotify_fd.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: stop_fd.as_ref().map_or(-1, |fd| fd.as_raw_fd()),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    let nfds = if stop_fd.is_some() { 2 } else { 1 };
                    let timeout_ms = if stop_fd.is_some() { -1 } else { 2000 };
                    let rc = unsafe { libc::poll(fds.as_mut_ptr(), nfds, timeout_ms) };
                    if rc < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if state.shutdown.is_triggered() || state.client.is_disconnected() {
                        break;
                    }
                    if (fds[0].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP)) != 0 {
                        drain_inotify(inotify_fd.as_raw_fd());
                        register_config_watches(
                            inotify_fd.as_raw_fd(),
                            &state.sys_path,
                            state.user_path.as_deref(),
                            &mut watched,
                        );
                        state.reload_if_changed();
                    }
                }
                return;
            }

            while !state.shutdown.is_triggered() {
                std::thread::sleep(Duration::from_millis(500));
                if state.shutdown.is_triggered() || state.client.is_disconnected() {
                    break;
                }
                state.reload_if_changed();
            }
        });
}

fn cmd_snapshot(socket_path: &Path, out_path: &Path) -> i32 {
    match request_snapshot(socket_path) {
        Ok((width, height, pixels)) => match write_rgba_png(out_path, &pixels, width, height) {
            Ok(()) => {
                println!(
                    "saved {}x{} Touch Bar snapshot to {}",
                    width,
                    height,
                    out_path.display()
                );
                0
            }
            Err(err) => {
                eprintln!("pleamar-dfr: failed to write {}: {err}", out_path.display());
                1
            }
        },
        Err(err) => {
            eprintln!(
                "pleamar-dfr: failed to capture snapshot from {}: {err}",
                socket_path.display()
            );
            1
        }
    }
}

fn cmd_init_config() -> i32 {
    let Some(path) = resolve_user_config_path() else {
        eprintln!("could not determine config directory (HOME or XDG_CONFIG_HOME unset)");
        return 2;
    };
    if path.exists() {
        eprintln!("config already exists at {}", path.display());
        return 1;
    }
    if let Err(err) = atomic_write_file(&path, &UserConfig::default().to_toml_string()) {
        eprintln!("failed to initialize config: {err}");
        return 1;
    }
    println!("created {}", path.display());
    0
}

fn cmd_check_config(explicit: Option<&Path>) -> i32 {
    if let Some(path) = explicit {
        if !path.is_file() {
            eprintln!("config file not found: {}", path.display());
            return 1;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(err) => {
                eprintln!("failed to read {}: {err}", path.display());
                return 1;
            }
        };
        match UserConfig::from_toml_str(&text) {
            Ok(cfg) => {
                let (_, warnings) = cfg.sanitized();
                for w in &warnings {
                    eprintln!("warning: {w}");
                }
                println!("{}: ok", path.display());
                return 0;
            }
            Err(err) => {
                eprintln!("{}: {err}", path.display());
                return 1;
            }
        }
    }

    let user_path = resolve_user_config_path();
    let sys_path = Path::new(DEFAULT_SYSTEM_CONFIG_PATH);
    match load_layered_config(Some(sys_path), user_path.as_deref()) {
        Ok(loaded) => {
            for w in &loaded.warnings {
                eprintln!("warning: {w}");
            }
            match user_path {
                Some(p) if p.is_file() => println!("{}: ok", p.display()),
                Some(p) => println!("{} (not created yet): ok (using defaults)", p.display()),
                None => println!("config: ok (using defaults)"),
            }
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn cmd_config_get(key: &str) -> i32 {
    let user_path = resolve_user_config_path();
    let sys_path = Path::new(DEFAULT_SYSTEM_CONFIG_PATH);
    match load_layered_config(Some(sys_path), user_path.as_deref()) {
        Ok(loaded) => match loaded.config.get_key(key) {
            Ok(val) => {
                println!("{val}");
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        },
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn cmd_config_set(key: &str, value: &str) -> i32 {
    let Some(path) = resolve_user_config_path() else {
        eprintln!("could not determine config directory (HOME or XDG_CONFIG_HOME unset)");
        return 2;
    };
    match update_config_file_key(&path, key, value) {
        Ok((final_val, warnings)) => {
            for w in &warnings {
                eprintln!("warning: {w}");
            }
            println!("{key} = {final_val}");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}
