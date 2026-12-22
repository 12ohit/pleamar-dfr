# pleamar-dfr

A Rust-based, deeply customizable MacBook Touch Bar runtime for Linux (Intel T1, Intel T2, and Apple Silicon M1/M2) powered by [Pleamar](https://github.com/k4ditano/pleamar) (`.plm` scene language, Luau logic, spring physics, and `wgpu` SDF rendering) over direct DRM/KMS scanout.

Most Touch Bar tools limit you to a static row of predefined keys. Because `pleamar-dfr` embeds the full **Pleamar** engine, your Touch Bar is a live, GPU-rendered declarative scene with endless room for customization—from a minimal `Esc + F1–F12` strip to multi-layer dashboards, reactive animations, custom shaders, and app-aware controls.

> **Status:** Milestones `M0`–`M8` complete, licensed under **GPL-3.0-or-later**. Hardware testing on Apple Silicon M1/M2, Intel T2, and Intel T1 machines is tracked in [PROGRESS.md](PROGRESS.md).

![Default Touch Bar Layout (Esc + F1–F12)](docs/assets/default-preview.png)

## Limitless Touch Bar Customization

Your layout lives in `~/.config/pleamar-dfr/touchbar.plm` (with optional `touchbar.luau` logic) and **hot-reloads live** on every save—no daemon restart required:

- **Full Declarative Scene Language (`.plm`):** Design pixel-precise Touch Bar layouts from scratch using Pleamar's shapes, SVG `figure`s, gradients, typography, touch zones, and custom **WGSL shaders** or **particles**—no fixed grid or rigid widget templates.
- **Smooth Spring Physics & Gestures:** Every motion, press, and transition runs on Pleamar's renderer thread with spring physics (`~calm`, custom springs) and direct touch gestures (`press`, `drag`), keeping feedback fluid even under load.
- **Luau Logic & Live Desktop Awareness:** Pair your scene with `touchbar.luau` to subscribe to **MPRIS media**, **PipeWire audio**, **brightness**, **battery**, **clock**, **network**, **Bluetooth**, and **active window** context—or run your own scripts—then drive reactive visuals and emit real keyboard shortcuts via `/dev/uinput` (`dfr_action`) or switch layers on hardware `Fn` (`fn_held`).
- **AI-Friendly Out of the Box:** Run `pleamar-dfr --install-skill` to teach your AI coding agent the `.plm` language, Touch Bar dimensions, and simulator workflow so you can describe and iterate on custom Touch Bar setups effortlessly.

Start customizing from the built-in theme:
```bash
mkdir -p ~/.config/pleamar-dfr
cp /usr/share/pleamar-dfr/themes/default/* ~/.config/pleamar-dfr/
```
See [docs/authoring-plm.md](docs/authoring-plm.md) or run `pleamar-dfr --docs` to explore everything you can build.

## Architecture Overview

`pleamar-dfr` separates privileged hardware access from unprivileged user-session `.plm` rendering:

- **`pleamar-dfr-hal`** — Hardware abstraction traits (`DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`) and a desktop preview simulator for hardware-free development.
- **`pleamar-dfr-render`** — Offscreen `wgpu` SDF renderer and Pleamar (`.plm` / Luau / springs) host with frame rotation and touch coordinate un-rotation.
- **`pleamar-dfr-hw`** — Linux DRM/KMS dumb-buffer scanout (`appletbdrm`, `adp`), `evdev`/`libinput` multitouch, `/sys/class/backlight`, and `/dev/uinput` virtual keyboard.
- **`pleamar-dfr-ipc`** — Shared frame/event/control protocol over Unix socket between `pleamar-dfrd` and `pleamar-dfr`.
- **`pleamar-dfrd`** — Privileged hardware daemon (holds DRM master, `evdev`, `uinput`, OLED pixel shift & idle dimming/blanking, and a minimal TTY/greeter fallback strip).
- **`pleamar-dfr`** — User-session daemon loading `~/.config/pleamar-dfr/*.plm` with PipeWire, MPRIS, and Wayland/X11 desktop integrations, shipping with a familiar `tiny-dfr`-inspired default layout.

## Quickstart & Installation

### Build & Install from Source (Cargo)

```bash
cargo build --release --workspace
sudo install -Dm755 target/release/pleamar-dfrd /usr/bin/pleamar-dfrd
sudo install -Dm755 target/release/pleamar-dfr /usr/bin/pleamar-dfr
sudo install -Dm644 systemd/99-pleamar-dfr.rules /usr/lib/udev/rules.d/99-pleamar-dfr.rules
sudo install -Dm644 systemd/pleamar-dfrd.service /usr/lib/systemd/system/pleamar-dfrd.service
sudo install -Dm644 systemd/pleamar-dfr.service /usr/lib/systemd/user/pleamar-dfr.service
sudo install -Dm644 themes/default/touchbar.plm /usr/share/pleamar-dfr/themes/default/touchbar.plm
sudo install -Dm644 themes/default/touchbar.luau /usr/share/pleamar-dfr/themes/default/touchbar.luau
```

Enable the services:

```bash
sudo udevadm control --reload-rules && sudo udevadm trigger
sudo systemctl enable --now pleamar-dfrd.service
systemctl --user enable --now pleamar-dfr.service
```

### Packaging

- **Arch Linux:** [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD)
- **Fedora / RPM:** [packaging/fedora/pleamar-dfr.spec](packaging/fedora/pleamar-dfr.spec)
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

- [docs/hardware-setup.md](docs/hardware-setup.md) — Hardware setup & troubleshooting (Asahi M1/M2, `t2linux`, Intel T1 `sunplex07/appletbdrm` / `ibridge-switcher`, OLED burn-in flags)
- [docs/authoring-plm.md](docs/authoring-plm.md) — `.plm` Touch Bar authoring guide (dimensions, OLED tokens, gestures, `dfr_action`, Luau API)
- [skill/SKILL.md](skill/SKILL.md) — AI coding agent skill for Touch Bar customization (installed via `pleamar-dfr --install-skill`)
- [PLAN.md](PLAN.md) — Milestone plan (`M0`–`M7`)
- [ARCHITECTURE.md](ARCHITECTURE.md) — Technical architecture and Pleamar integration design
- [PROGRESS.md](PROGRESS.md) — Current implementation status and session log
- [LICENSE](LICENSE) — GNU General Public License v3.0 (`GPL-3.0-or-later`)
- [NOTICE](NOTICE) — Third-party attributions (`k4ditano/pleamar` BSD-3-Clause, `AsahiLinux/tiny-dfr`, and crate dependencies)
- [LICENSING.md](LICENSING.md) — Licensing analysis and upstream compatibility notes
