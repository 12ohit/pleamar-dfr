//! Pure-Rust installer, uninstaller, and runtime preflight checker for
//! `pleamar-dfr` universal binary tarball distributions.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static SETUP_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

const VERSION: &str = env!("CARGO_PKG_VERSION");

const EMBED_UDEV_RULES: &[u8] = include_bytes!("../../../systemd/99-pleamar-dfr.rules");
const EMBED_SYSTEM_UNIT: &[u8] = include_bytes!("../../../systemd/pleamar-dfrd.service");
const EMBED_USER_UNIT: &[u8] = include_bytes!("../../../systemd/pleamar-dfr.service");
const EMBED_DEFAULT_PLM: &[u8] = include_bytes!("../../../themes/default/touchbar.plm");
const EMBED_DEFAULT_LUAU: &[u8] = include_bytes!("../../../themes/default/touchbar.luau");
const EMBED_LICENSE: &[u8] = include_bytes!("../../../LICENSE");
const EMBED_NOTICE: &[u8] = include_bytes!("../../../NOTICE");

const REQUIRED_LIBS: &[&str] = &["libpam.so.0", "libxkbcommon.so.0", "libstdc++.so.6"];
const RECOMMENDED_LIBS: &[&str] = &["libvulkan.so.1"];
const OPTIONAL_TOOLS: &[&str] = &["wpctl", "brightnessctl"];

const LIB_SEARCH_DIRS: &[&str] = &[
    "/usr/lib",
    "/usr/lib64",
    "/lib",
    "/lib64",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/lib/x86_64-linux-gnu",
    "/lib/aarch64-linux-gnu",
    "/run/current-system/sw/lib",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Install,
    Uninstall,
    Check,
}

#[derive(Debug, Clone)]
struct Options {
    action: Action,
    destdir: PathBuf,
    bin_dir: Option<PathBuf>,
    dry_run: bool,
    no_enable: bool,
    disable_tiny_dfr: bool,
    skip_dep_check: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            action: Action::Check,
            destdir: PathBuf::from("/"),
            bin_dir: None,
            dry_run: false,
            no_enable: false,
            disable_tiny_dfr: false,
            skip_dep_check: false,
        }
    }
}

struct AssetSpec {
    rel_src: &'static str,
    rel_dest: &'static str,
    mode: u32,
    fallback: &'static [u8],
}

const ASSETS: &[AssetSpec] = &[
    AssetSpec {
        rel_src: "systemd/99-pleamar-dfr.rules",
        rel_dest: "usr/lib/udev/rules.d/99-pleamar-dfr.rules",
        mode: 0o644,
        fallback: EMBED_UDEV_RULES,
    },
    AssetSpec {
        rel_src: "systemd/pleamar-dfrd.service",
        rel_dest: "usr/lib/systemd/system/pleamar-dfrd.service",
        mode: 0o644,
        fallback: EMBED_SYSTEM_UNIT,
    },
    AssetSpec {
        rel_src: "systemd/pleamar-dfr.service",
        rel_dest: "usr/lib/systemd/user/pleamar-dfr.service",
        mode: 0o644,
        fallback: EMBED_USER_UNIT,
    },
    AssetSpec {
        rel_src: "themes/default/touchbar.plm",
        rel_dest: "usr/share/pleamar-dfr/themes/default/touchbar.plm",
        mode: 0o644,
        fallback: EMBED_DEFAULT_PLM,
    },
    AssetSpec {
        rel_src: "themes/default/touchbar.luau",
        rel_dest: "usr/share/pleamar-dfr/themes/default/touchbar.luau",
        mode: 0o644,
        fallback: EMBED_DEFAULT_LUAU,
    },
    AssetSpec {
        rel_src: "LICENSE",
        rel_dest: "usr/share/licenses/pleamar-dfr/LICENSE",
        mode: 0o644,
        fallback: EMBED_LICENSE,
    },
    AssetSpec {
        rel_src: "NOTICE",
        rel_dest: "usr/share/licenses/pleamar-dfr/NOTICE",
        mode: 0o644,
        fallback: EMBED_NOTICE,
    },
];

const BINARIES: &[(&str, &str)] = &[
    ("pleamar-dfrd", "usr/bin/pleamar-dfrd"),
    ("pleamar-dfr", "usr/bin/pleamar-dfr"),
];

const SETUP_DEST: &str = "usr/bin/pleamar-dfr-setup";

const CLEANUP_DIRS: &[&str] = &[
    "usr/share/pleamar-dfr/themes/default",
    "usr/share/pleamar-dfr/themes",
    "usr/share/pleamar-dfr",
    "usr/share/licenses/pleamar-dfr",
];

fn print_help() {
    println!(
        "pleamar-dfr-setup {VERSION}\n\
         Pure-Rust installer and environment checker for pleamar-dfr.\n\n\
         USAGE:\n\
         \tpleamar-dfr-setup <COMMAND> [OPTIONS]\n\n\
         COMMANDS:\n\
         \tinstall              Install binaries, udev rules, systemd units, and default theme\n\
         \tuninstall            Stop services and remove installed system files\n\
         \tcheck                Verify runtime shared libraries, tools, and service status\n\n\
         OPTIONS:\n\
         \t--destdir PATH       Stage files under PATH instead of / (skips systemd/udev)\n\
         \t--bin-dir PATH       Directory containing pleamar-dfr and pleamar-dfrd binaries\n\
         \t--disable-tiny-dfr   Disable and stop conflicting tiny-dfr.service during install\n\
         \t--no-enable          Install files without enabling/starting systemd services\n\
         \t--skip-dep-check     Install even if required runtime libraries were not detected\n\
         \t--dry-run            Print actions without modifying the filesystem\n\
         \t-h, --help           Show this help\n\
         \t-V, --version        Show version"
    );
}

fn parse_args<I, S>(args: I) -> Result<Option<Options>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter().skip(1);
    let Some(cmd) = iter.next() else {
        print_help();
        return Ok(None);
    };

    let mut opts = Options::default();
    match cmd.as_ref() {
        "install" => opts.action = Action::Install,
        "uninstall" => opts.action = Action::Uninstall,
        "check" => opts.action = Action::Check,
        "-h" | "--help" => {
            print_help();
            return Ok(None);
        }
        "-V" | "--version" => {
            println!("pleamar-dfr-setup {VERSION}");
            return Ok(None);
        }
        other => {
            return Err(format!(
                "unknown command '{other}' (expected install, uninstall, or check)"
            ));
        }
    }

    while let Some(arg) = iter.next() {
        match arg.as_ref() {
            "--destdir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--destdir requires a path".to_owned())?;
                opts.destdir = PathBuf::from(val.as_ref());
            }
            "--bin-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--bin-dir requires a path".to_owned())?;
                opts.bin_dir = Some(PathBuf::from(val.as_ref()));
            }
            "--disable-tiny-dfr" => opts.disable_tiny_dfr = true,
            "--no-enable" => opts.no_enable = true,
            "--skip-dep-check" => opts.skip_dep_check = true,
            "--dry-run" => opts.dry_run = true,
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("pleamar-dfr-setup {VERSION}");
                return Ok(None);
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }

    Ok(Some(opts))
}

fn parse_effective_uid(status_text: &str) -> Option<u32> {
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut fields = rest.split_whitespace();
            let _real = fields.next()?;
            let effective = fields.next()?;
            return effective.parse().ok();
        }
    }
    None
}

fn is_root() -> bool {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| parse_effective_uid(&text))
        == Some(0)
}

fn is_root_destdir(destdir: &Path) -> bool {
    if let Ok(canon) = fs::canonicalize(destdir) {
        return canon == Path::new("/");
    }
    let mut non_cur = destdir
        .components()
        .filter(|c| !matches!(c, Component::CurDir));
    matches!(non_cur.next(), Some(Component::RootDir)) && non_cur.next().is_none()
}

fn dest_path(destdir: &Path, rel: &str) -> PathBuf {
    let trimmed = rel.trim_start_matches('/');
    destdir.join(trimmed)
}

fn ldconfig_entries() -> Vec<String> {
    let Ok(output) = Command::new("ldconfig").arg("-p").output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| l.trim().to_owned())
        .collect()
}

fn library_present(lib: &str, ldconfig_cache: &[String]) -> bool {
    if ldconfig_cache.iter().any(|line| line.starts_with(lib)) {
        return true;
    }
    LIB_SEARCH_DIRS
        .iter()
        .any(|dir| Path::new(dir).join(lib).exists())
}

fn tool_in_path(tool: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(tool);
        candidate.is_file()
    })
}

fn discover_source_root(exe_path: Option<&Path>) -> Option<PathBuf> {
    let exe = exe_path?;
    let exe_dir = exe.parent()?;
    if exe_dir.join("systemd").is_dir() || exe_dir.join("bin").is_dir() {
        return Some(exe_dir.to_path_buf());
    }
    // Also support running from target/release/ inside a source checkout.
    if let Some(parent2) = exe_dir.parent().and_then(Path::parent)
        && parent2.join("systemd").is_dir()
        && parent2.join("themes").is_dir()
    {
        return Some(parent2.to_path_buf());
    }
    None
}

fn resolve_binary_dir(explicit: Option<&Path>, exe_path: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(dir) = explicit {
        if dir.is_dir() {
            return Ok(dir.to_path_buf());
        }
        return Err(format!("--bin-dir '{}' is not a directory", dir.display()));
    }
    if let Some(exe) = exe_path
        && let Some(exe_dir) = exe.parent()
    {
        let bin_subdir = exe_dir.join("bin");
        if bin_subdir.join("pleamar-dfr").is_file() && bin_subdir.join("pleamar-dfrd").is_file() {
            return Ok(bin_subdir);
        }
        if exe_dir.join("pleamar-dfr").is_file() && exe_dir.join("pleamar-dfrd").is_file() {
            return Ok(exe_dir.to_path_buf());
        }
    }
    Err("could not locate pleamar-dfr and pleamar-dfrd binaries (pass --bin-dir PATH)".to_owned())
}

fn install_bytes(dest: &Path, bytes: &[u8], mode: u32, dry_run: bool) -> io::Result<()> {
    println!("  install {dest:?} ({mode:o})");
    if dry_run {
        return Ok(());
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    // Write to an exclusively created sibling temp file (`O_CREAT | O_EXCL`) and rename atomically
    // so replacing a running binary avoids ETXTBSY and resists symlink/race hazards.
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pleamar-tmp");
    let pid = std::process::id();
    let (tmp, mut file) = loop {
        let seq = SETUP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let write_res = file
        .set_permissions(fs::Permissions::from_mode(mode))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| file.flush());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn install_file(src: &Path, dest: &Path, mode: u32, dry_run: bool) -> io::Result<()> {
    let bytes = fs::read(src)?;
    install_bytes(dest, &bytes, mode, dry_run)
}

fn run_cmd(program: &str, args: &[&str], dry_run: bool) -> Result<(), String> {
    println!("  run: {program} {}", args.join(" "));
    if dry_run {
        return Ok(());
    }
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| format!("failed to run '{program}': {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "'{program} {}' exited with {status}",
            args.join(" ")
        ))
    }
}

fn unit_is_present(unit: &str) -> bool {
    Command::new("systemctl")
        .args(["cat", unit])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn unit_is_active_or_enabled(unit: &str) -> bool {
    let active = Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let enabled = Command::new("systemctl")
        .args(["is-enabled", "--quiet", unit])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    active || enabled
}

fn check_environment(verbose: bool) -> Vec<String> {
    let cache = ldconfig_entries();
    let mut missing_required = Vec::new();

    if verbose {
        println!("Checking runtime shared libraries:");
    }
    for lib in REQUIRED_LIBS {
        let ok = library_present(lib, &cache);
        if verbose {
            println!("  [{}] {lib} (required)", if ok { "ok" } else { "MISSING" });
        }
        if !ok {
            missing_required.push((*lib).to_owned());
        }
    }
    for lib in RECOMMENDED_LIBS {
        let ok = library_present(lib, &cache);
        if verbose {
            println!(
                "  [{}] {lib} (recommended for Vulkan GPU rendering)",
                if ok { "ok" } else { "warn" }
            );
        }
    }

    if verbose {
        println!("Checking optional desktop tools:");
        for tool in OPTIONAL_TOOLS {
            let ok = tool_in_path(tool);
            println!("  [{}] {tool} (optional)", if ok { "ok" } else { "absent" });
        }
        println!("Checking conflicting services:");
        if unit_is_active_or_enabled("tiny-dfr.service") {
            println!("  [warn] tiny-dfr.service is active/enabled (conflicts with pleamar-dfrd)");
        } else {
            println!("  [ok] tiny-dfr.service is not active/enabled");
        }
    }

    missing_required
}

fn print_missing_lib_help(missing: &[String]) {
    eprintln!(
        "missing required runtime shared libraries: {}",
        missing.join(", ")
    );
    eprintln!(
        "Install runtime packages for your distribution, then re-run (or pass --skip-dep-check):"
    );
    eprintln!(
        "  Debian/Ubuntu: sudo apt install libpam0g libxkbcommon0 libstdc++6 libvulkan1 libwayland-client0 libfontconfig1"
    );
    eprintln!(
        "  Fedora/Asahi:  sudo dnf install pam-libs libxkbcommon libstdc++ vulkan-loader wayland-libs fontconfig"
    );
    eprintln!(
        "  Arch Linux:    sudo pacman -S pam libxkbcommon gcc-libs vulkan-icd-loader wayland fontconfig"
    );
}

fn install_system(opts: &Options, exe_path: Option<&Path>) -> Result<(), String> {
    let real_root = is_root_destdir(&opts.destdir);
    if real_root && !opts.dry_run && !is_root() {
        return Err(
            "root privileges required (run with: sudo ./pleamar-dfr-setup install)".to_owned(),
        );
    }

    if real_root && !opts.skip_dep_check {
        let missing = check_environment(false);
        if !missing.is_empty() {
            print_missing_lib_help(&missing);
            return Err("required runtime shared libraries are missing".to_owned());
        }
    }

    let bin_dir = resolve_binary_dir(opts.bin_dir.as_deref(), exe_path)?;
    let source_root = discover_source_root(exe_path);

    println!("Installing pleamar-dfr to {}:", opts.destdir.display());

    for (bin_name, dest_rel) in BINARIES {
        let src = bin_dir.join(bin_name);
        if !src.is_file() {
            return Err(format!("missing binary '{}'", src.display()));
        }
        let dest = dest_path(&opts.destdir, dest_rel);
        install_file(&src, &dest, 0o755, opts.dry_run)
            .map_err(|e| format!("failed to install {}: {e}", dest.display()))?;
    }

    if let Some(exe) = exe_path
        && exe.is_file()
    {
        let setup_dest = dest_path(&opts.destdir, SETUP_DEST);
        install_file(exe, &setup_dest, 0o755, opts.dry_run)
            .map_err(|e| format!("failed to install {}: {e}", setup_dest.display()))?;
    }

    for spec in ASSETS {
        let dest = dest_path(&opts.destdir, spec.rel_dest);
        let from_disk = source_root
            .as_ref()
            .map(|r| r.join(spec.rel_src))
            .filter(|p| p.is_file());
        if let Some(src) = from_disk {
            install_file(&src, &dest, spec.mode, opts.dry_run)
                .map_err(|e| format!("failed to install {}: {e}", dest.display()))?;
        } else {
            install_bytes(&dest, spec.fallback, spec.mode, opts.dry_run)
                .map_err(|e| format!("failed to install {}: {e}", dest.display()))?;
        }
    }

    if !real_root {
        println!(
            "Staged files into {}. Skipping udevadm and systemd activation.",
            opts.destdir.display()
        );
        return Ok(());
    }

    if unit_is_active_or_enabled("tiny-dfr.service") {
        if opts.disable_tiny_dfr {
            println!("Disabling conflicting tiny-dfr.service:");
            let _ = run_cmd(
                "systemctl",
                &["disable", "--now", "tiny-dfr.service"],
                opts.dry_run,
            );
        } else {
            eprintln!(
                "warning: tiny-dfr.service is active/enabled and will conflict with pleamar-dfrd.\n\
                 Disable it with: sudo systemctl disable --now tiny-dfr.service"
            );
        }
    }

    if !opts.no_enable {
        println!("Reloading udev and enabling systemd services:");
        if let Err(err) = run_cmd("udevadm", &["control", "--reload-rules"], opts.dry_run) {
            eprintln!("warning: {err}");
        }
        if let Err(err) = run_cmd("udevadm", &["trigger"], opts.dry_run) {
            eprintln!("warning: {err}");
        }
        run_cmd("systemctl", &["daemon-reload"], opts.dry_run)?;
        run_cmd(
            "systemctl",
            &["enable", "--now", "pleamar-dfrd.service"],
            opts.dry_run,
        )?;
        if let Err(err) = run_cmd(
            "systemctl",
            &["--global", "enable", "pleamar-dfr.service"],
            opts.dry_run,
        ) {
            eprintln!("warning: could not globally enable user unit ({err})");
        }

        enable_sudo_user_service(opts.dry_run);
    }

    println!();
    println!("pleamar-dfr installed.");
    println!("To customize your Touch Bar layout:");
    println!("  mkdir -p ~/.config/pleamar-dfr");
    println!("  cp /usr/share/pleamar-dfr/themes/default/* ~/.config/pleamar-dfr/");
    Ok(())
}

fn is_valid_posix_username(name: &str) -> bool {
    !name.is_empty()
        && name != "root"
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn enable_sudo_user_service(dry_run: bool) {
    let Ok(sudo_user) = env::var("SUDO_USER") else {
        println!("Run as your desktop user to start the session renderer:");
        println!("  systemctl --user enable --now pleamar-dfr.service");
        return;
    };
    if !is_valid_posix_username(&sudo_user) {
        return;
    }
    let machine_arg = format!("{sudo_user}@");
    if let Err(err) = run_cmd(
        "systemctl",
        &[
            "--user",
            "-M",
            &machine_arg,
            "enable",
            "--now",
            "pleamar-dfr.service",
        ],
        dry_run,
    ) {
        eprintln!(
            "note: could not start user session unit for '{sudo_user}' automatically ({err}).\n\
             Run as '{sudo_user}': systemctl --user enable --now pleamar-dfr.service"
        );
    }
}

fn disable_sudo_user_service(dry_run: bool) {
    let Ok(sudo_user) = env::var("SUDO_USER") else {
        return;
    };
    if !is_valid_posix_username(&sudo_user) {
        return;
    }
    let machine_arg = format!("{sudo_user}@");
    let _ = run_cmd(
        "systemctl",
        &[
            "--user",
            "-M",
            &machine_arg,
            "disable",
            "--now",
            "pleamar-dfr.service",
        ],
        dry_run,
    );
}

fn remove_if_exists(path: &Path, dry_run: bool) -> io::Result<()> {
    if !path.exists() && !path.is_symlink() {
        return Ok(());
    }
    println!("  remove {}", path.display());
    if dry_run {
        return Ok(());
    }
    fs::remove_file(path)
}

fn remove_empty_dir(path: &Path, dry_run: bool) {
    if !path.is_dir() {
        return;
    }
    let is_empty = fs::read_dir(path).is_ok_and(|mut it| it.next().is_none());
    if is_empty {
        println!("  rmdir {}", path.display());
        if !dry_run {
            let _ = fs::remove_dir(path);
        }
    }
}

fn uninstall_system(opts: &Options) -> Result<(), String> {
    let real_root = is_root_destdir(&opts.destdir);
    if real_root && !opts.dry_run && !is_root() {
        return Err(
            "root privileges required (run with: sudo pleamar-dfr-setup uninstall)".to_owned(),
        );
    }

    if real_root {
        println!("Stopping and disabling pleamar-dfr services:");
        disable_sudo_user_service(opts.dry_run);
        let _ = run_cmd(
            "systemctl",
            &["--global", "disable", "pleamar-dfr.service"],
            opts.dry_run,
        );
        if unit_is_present("pleamar-dfrd.service") {
            let _ = run_cmd(
                "systemctl",
                &["disable", "--now", "pleamar-dfrd.service"],
                opts.dry_run,
            );
        }
    }

    println!(
        "Removing pleamar-dfr files from {}:",
        opts.destdir.display()
    );
    for (_, dest_rel) in BINARIES {
        let p = dest_path(&opts.destdir, dest_rel);
        remove_if_exists(&p, opts.dry_run)
            .map_err(|e| format!("failed to remove {}: {e}", p.display()))?;
    }
    for spec in ASSETS {
        let p = dest_path(&opts.destdir, spec.rel_dest);
        remove_if_exists(&p, opts.dry_run)
            .map_err(|e| format!("failed to remove {}: {e}", p.display()))?;
    }
    let setup_p = dest_path(&opts.destdir, SETUP_DEST);
    remove_if_exists(&setup_p, opts.dry_run)
        .map_err(|e| format!("failed to remove {}: {e}", setup_p.display()))?;

    for dir_rel in CLEANUP_DIRS {
        remove_empty_dir(&dest_path(&opts.destdir, dir_rel), opts.dry_run);
    }

    if real_root {
        let _ = run_cmd("udevadm", &["control", "--reload-rules"], opts.dry_run);
        let _ = run_cmd("udevadm", &["trigger"], opts.dry_run);
        let _ = run_cmd("systemctl", &["daemon-reload"], opts.dry_run);
    }

    println!();
    println!("pleamar-dfr uninstalled.");
    println!("User configuration in ~/.config/pleamar-dfr/ (if any) was preserved.");
    Ok(())
}

fn main() -> ExitCode {
    let opts = match parse_args(env::args()) {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("pleamar-dfr-setup: {err}");
            return ExitCode::from(2);
        }
    };

    let exe_path = env::current_exe().ok();
    match opts.action {
        Action::Check => {
            let missing = check_environment(true);
            if missing.is_empty() {
                ExitCode::SUCCESS
            } else {
                println!();
                print_missing_lib_help(&missing);
                ExitCode::from(1)
            }
        }
        Action::Install => {
            if let Err(err) = install_system(&opts, exe_path.as_deref()) {
                eprintln!("pleamar-dfr-setup: {err}");
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Action::Uninstall => {
            if let Err(err) = uninstall_system(&opts) {
                eprintln!("pleamar-dfr-setup: {err}");
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!(
            "pleamar-dfr-setup-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn parses_install_options() {
        let parsed = parse_args([
            "pleamar-dfr-setup",
            "install",
            "--destdir",
            "/tmp/stage",
            "--bin-dir",
            "/tmp/bins",
            "--disable-tiny-dfr",
            "--no-enable",
            "--skip-dep-check",
            "--dry-run",
        ])
        .expect("parse ok")
        .expect("some opts");

        assert_eq!(parsed.action, Action::Install);
        assert_eq!(parsed.destdir, PathBuf::from("/tmp/stage"));
        assert_eq!(parsed.bin_dir, Some(PathBuf::from("/tmp/bins")));
        assert!(parsed.disable_tiny_dfr);
        assert!(parsed.no_enable);
        assert!(parsed.skip_dep_check);
        assert!(parsed.dry_run);
    }

    #[test]
    fn parses_effective_uid_from_proc_status() {
        let sample = "Name:\tpleamar\nUmask:\t0022\nUid:\t1000\t0\t0\t0\nGid:\t1000\t1000\n";
        assert_eq!(parse_effective_uid(sample), Some(0));
        let non_root = "Uid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_effective_uid(non_root), Some(1000));
    }

    #[test]
    fn install_and_uninstall_roundtrip_in_destdir() {
        let root = unique_temp_dir("roundtrip");
        let bin_dir = root.join("src_bins");
        let destdir = root.join("destdir");
        fs::create_dir_all(&bin_dir).expect("mkdir bin_dir");
        fs::write(bin_dir.join("pleamar-dfr"), b"fake-dfr").expect("write fake dfr");
        fs::write(bin_dir.join("pleamar-dfrd"), b"fake-dfrd").expect("write fake dfrd");

        let fake_setup = root.join("pleamar-dfr-setup");
        fs::write(&fake_setup, b"fake-setup").expect("write fake setup");

        let install_opts = Options {
            action: Action::Install,
            destdir: destdir.clone(),
            bin_dir: Some(bin_dir),
            dry_run: false,
            no_enable: true,
            disable_tiny_dfr: false,
            skip_dep_check: true,
        };
        install_system(&install_opts, Some(&fake_setup)).expect("install into destdir");

        assert!(destdir.join("usr/bin/pleamar-dfr").is_file());
        assert!(destdir.join("usr/bin/pleamar-dfrd").is_file());
        assert!(destdir.join("usr/bin/pleamar-dfr-setup").is_file());
        assert!(
            destdir
                .join("usr/lib/udev/rules.d/99-pleamar-dfr.rules")
                .is_file()
        );
        assert!(
            destdir
                .join("usr/lib/systemd/system/pleamar-dfrd.service")
                .is_file()
        );
        assert!(
            destdir
                .join("usr/lib/systemd/user/pleamar-dfr.service")
                .is_file()
        );
        assert!(
            destdir
                .join("usr/share/pleamar-dfr/themes/default/touchbar.plm")
                .is_file()
        );
        assert!(
            destdir
                .join("usr/share/pleamar-dfr/themes/default/touchbar.luau")
                .is_file()
        );
        assert!(
            destdir
                .join("usr/share/licenses/pleamar-dfr/LICENSE")
                .is_file()
        );
        assert!(
            destdir
                .join("usr/share/licenses/pleamar-dfr/NOTICE")
                .is_file()
        );

        let mode = fs::metadata(destdir.join("usr/bin/pleamar-dfr"))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755);

        let uninstall_opts = Options {
            action: Action::Uninstall,
            destdir: destdir.clone(),
            ..Default::default()
        };
        uninstall_system(&uninstall_opts).expect("uninstall from destdir");

        assert!(!destdir.join("usr/bin/pleamar-dfr").exists());
        assert!(!destdir.join("usr/bin/pleamar-dfrd").exists());
        assert!(!destdir.join("usr/bin/pleamar-dfr-setup").exists());
        assert!(
            !destdir
                .join("usr/lib/udev/rules.d/99-pleamar-dfr.rules")
                .exists()
        );
        assert!(!destdir.join("usr/share/pleamar-dfr").exists());
        assert!(!destdir.join("usr/share/licenses/pleamar-dfr").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
