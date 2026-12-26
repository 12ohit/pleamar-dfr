# pleamar-dfr

A Rust-based, deeply customizable MacBook Touch Bar runtime for Linux (Intel T1, Intel T2, and Apple Silicon M1/M2) powered by [Pleamar](https://github.com/k4ditano/pleamar) (`.plm` scene language, Luau logic, spring physics, and `wgpu` SDF rendering) over direct DRM/KMS scanout.

Most Touch Bar tools limit you to a static row of predefined keys. Because `pleamar-dfr` embeds the full **Pleamar** engine, your Touch Bar is a live, GPU-rendered declarative scene with endless room for customization—from a minimal `Esc + F1–F12` strip to multi-layer dashboards, reactive animations, custom shaders, and app-aware controls.

> **Status:** Milestones `M0`–`M8` complete, licensed under **GPL-3.0-or-later**. Hardware testing on Apple Silicon M1/M2, Intel T2, and Intel T1 machines is tracked in [PROGRESS.md](PROGRESS.md).

![Default Touch Bar Main Layer (Esc + Media Controls)](docs/assets/default-media-preview.png)
![Default Touch Bar Function Layer (Fn held: Esc + F1–F12)](docs/assets/default-preview.png)

## Limitless Touch Bar Customization

Your layout lives in `~/.config/pleamar-dfr/touchbar.plm` (with optional `touchbar.luau` logic) and **hot-reloads live** on every save—no daemon restart required:

- **Full Declarative Scene Language (`.plm`):** Design pixel-precise Touch Bar layouts from scratch using Pleamar's shapes, SVG `figure`s, gradients, typography, touch zones, and custom **WGSL shaders** or **particles**—no fixed grid or rigid widget templates.
- **Smooth Spring Physics & Gestures:** Every motion, press, and transition runs on Pleamar's renderer thread with spring physics (`~calm`, custom springs) and direct touch gestures (`press`, `drag`), keeping feedback fluid even under load.
- **Luau Logic & Live Desktop Awareness:** Pair your scene with `touchbar.luau` to subscribe to **MPRIS media**, **PipeWire audio**, **brightness**, **battery**, **clock**, **network**, **Bluetooth**, and **active window** context—or run your own scripts—then drive reactive visuals, adapt automatically to the detected MacBook variant (`touchbar_variant`, `has_physical_esc`) and live OLED pixel-shift safe area (`safe_width`, `safe_height`, `safe_inset_x`, `safe_inset_y`), and emit real keyboard shortcuts via `/dev/uinput` (`dfr_action`) or switch layers on hardware `Fn` (`fn_held`).
- **AI-Friendly Out of the Box:** Run `pleamar-dfr --install-skill` to teach your AI coding agent the `.plm` language, Touch Bar dimensions, and simulator workflow so you can describe and iterate on custom Touch Bar setups effortlessly.

Start customizing from the built-in theme, or initialize `~/.config/pleamar-dfr/config.toml` for OLED timeouts, brightness, wake triggers, and pixel shift:
```bash
mkdir -p ~/.config/pleamar-dfr
cp /usr/share/pleamar-dfr/themes/default/* ~/.config/pleamar-dfr/
pleamar-dfr --init-config
```
See [docs/authoring-plm.md](docs/authoring-plm.md) and [docs/hardware-setup.md](docs/hardware-setup.md) (or run `pleamar-dfr --docs`) for the full `.plm` guide, `config.toml` schema, CLI flags, and environment variables.

## Architecture Overview

`pleamar-dfr` separates privileged hardware access from unprivileged user-session `.plm` rendering:

- **`pleamar-dfr-hal`** — Hardware abstraction traits (`DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`) and a desktop preview simulator for hardware-free development.
- **`pleamar-dfr-render`** — Offscreen `wgpu` SDF renderer and Pleamar (`.plm` / Luau / springs) host with frame rotation and touch coordinate un-rotation.
- **`pleamar-dfr-hw`** — Linux DRM/KMS dumb-buffer scanout (`appletbdrm`, `adp`), `evdev`/`libinput` multitouch, `/sys/class/backlight`, and `/dev/uinput` virtual keyboard.
- **`pleamar-dfr-ipc`** — Shared frame/event/control protocol over Unix socket between `pleamar-dfrd` and `pleamar-dfr`.
- **`pleamar-dfrd`** — Privileged hardware daemon (holds DRM master, `evdev`, `uinput`, OLED pixel shift & idle dimming/blanking, and a minimal TTY/greeter fallback strip).
- **`pleamar-dfr`** — User-session daemon loading `~/.config/pleamar-dfr/*.plm` with PipeWire, MPRIS, and Wayland/X11 desktop integrations, shipping with a familiar `tiny-dfr`-inspired default layout.

## Quickstart & Installation

### Native Packages (No Rust Required)

Prebuilt packages for `x86_64` (Intel T1/T2) and `aarch64` (Apple Silicon Asahi) are published on [GitHub Releases](https://github.com/12ohit/pleamar-dfr/releases):

- **Debian / Ubuntu (`.deb`):**
  ```bash
  sudo apt install ./pleamar-dfr_*.deb
  systemctl --user enable --now pleamar-dfr.service
  ```
- **Fedora / Asahi Remix (`.rpm`):**
  ```bash
  sudo dnf install ./pleamar-dfr-*.rpm
  systemctl --user enable --now pleamar-dfr.service
  ```
- **Arch Linux:** [packaging/arch-bin/PKGBUILD](packaging/arch-bin/PKGBUILD) (`pleamar-dfr-bin`, prebuilt tarball) or [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) (`pleamar-dfr-git`, builds from source)
- **Nix Flake:** [flake.nix](flake.nix) (`nix build` / `nix develop`)

### Universal Binary Tarball (Any Linux Distro, No Rust Required)

Download `pleamar-dfr-v<version>-<arch>-linux.tar.gz` from [GitHub Releases](https://github.com/12ohit/pleamar-dfr/releases), extract it, and run the bundled pure-Rust installer (`pleamar-dfr-setup`):

```bash
tar -xzf pleamar-dfr-v0.1.0-x86_64-linux.tar.gz
cd pleamar-dfr-v0.1.0-x86_64-linux
./pleamar-dfr-setup check            # verify runtime libraries (libpam, libxkbcommon, Vulkan)
sudo ./pleamar-dfr-setup install     # install binaries, udev rules, systemd units & default theme
```

Pass `--disable-tiny-dfr` to automatically stop/disable `tiny-dfr.service`, or run `sudo pleamar-dfr-setup uninstall` later to remove all installed system files cleanly.

### Build & Install from Source (Cargo)

```bash
cargo build --release --workspace
sudo ./target/release/pleamar-dfr-setup install --bin-dir target/release
```

When upgrading an already-running install, restart the services (`sudo systemctl restart pleamar-dfrd.service` and `systemctl --user restart pleamar-dfr.service`) to load the updated binaries. You can also preview another layout live without stopping `pleamar-dfr.service` via `pleamar-dfr --scene /path/to/scene.plm` (the background service resumes automatically on exit), or capture a live PNG snapshot of whatever is currently displayed via `pleamar-dfr snapshot /tmp/touchbar-live.png`.

### Packaging Manifests

- **Debian / Ubuntu:** `cargo deb` metadata in [crates/pleamar-dfr/Cargo.toml](crates/pleamar-dfr/Cargo.toml) + [packaging/debian/](packaging/debian/)
- **Fedora / RPM:** [packaging/fedora/pleamar-dfr.spec](packaging/fedora/pleamar-dfr.spec) + `cargo generate-rpm` metadata in [crates/pleamar-dfr/Cargo.toml](crates/pleamar-dfr/Cargo.toml)
- **Arch Linux:** [packaging/arch-bin/PKGBUILD](packaging/arch-bin/PKGBUILD) (`-bin`) & [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) (`-git`)
- **Nix Flake:** [flake.nix](flake.nix) (`nix build` / `nix develop`)

### Desktop Simulator Preview (No Touch Bar Hardware Required)

```bash
cargo run -p pleamar-dfrd -- --simulator --snapshot /tmp/touchbar-sim.png
cargo run -p pleamar-dfr -- --check themes/default/touchbar.plm
```

### AI Agent Skill & Bundled Docs

Install the bundled Touch Bar skill (`skill/SKILL.md`) for detected AI coding agents (Claude Code, Codex, OpenCode, Antigravity), or read bundled docs offline:

```bash
pleamar-dfr --install-skill
pleamar-dfr --grammar
pleamar-dfr --docs
```

## Building & Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Documentation

- [docs/hardware-setup.md](docs/hardware-setup.md) — Hardware setup, `config.toml` reference, CLI flags, environment variables, and troubleshooting (Asahi M1/M2, `t2linux`, Intel T1)
- [docs/authoring-plm.md](docs/authoring-plm.md) — `.plm` Touch Bar authoring guide (dimensions, OLED tokens, gestures, `dfr_action`, Luau API)
- [skill/SKILL.md](skill/SKILL.md) — AI coding agent skill for Touch Bar customization (installed via `pleamar-dfr --install-skill`)
- [PLAN.md](PLAN.md) — Milestone plan (`M0`–`M7`)
- [ARCHITECTURE.md](ARCHITECTURE.md) — Technical architecture and Pleamar integration design
- [PROGRESS.md](PROGRESS.md) — Current implementation status and session log
- [LICENSE](LICENSE) — GNU General Public License v3.0 (`GPL-3.0-or-later`)
- [NOTICE](NOTICE) — Third-party attributions (`k4ditano/pleamar` BSD-3-Clause, `AsahiLinux/tiny-dfr`, and crate dependencies)
- [LICENSING.md](LICENSING.md) — Licensing analysis and upstream compatibility notes
