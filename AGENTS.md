# AGENTS.md

Repository guidance for coding agents working in `pleamar-dfr`.

## Project Overview

`pleamar-dfr` is a Rust (edition 2024, `GPL-3.0-or-later`) privilege-separated MacBook Touch Bar runtime for Linux (Intel T1, Intel T2, Apple Silicon Asahi) powered by `k4ditano/pleamar` over direct DRM/KMS scanout.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the full design and [PROGRESS.md](PROGRESS.md) / [PLAN.md](PLAN.md) for project status.

### Workspace Crates

- `crates/pleamar-dfr-hal`: Hardware abstraction traits (`DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`), geometry/rotation, pixel shift, PNG encoder, and `SimulatorBackend`. **Zero external crate dependencies.**
- `crates/pleamar-dfr-hw`: Linux DRM/KMS dumb buffers, `evdev` multitouch + `KEY_FN`/wake keyboard monitor, sysfs backlight + OLED power manager, `/dev/uinput`, and suspend/hotplug recovery. Uses direct Linux kernel UAPI via `libc`.
- `crates/pleamar-dfr-ipc`: Length-prefixed Unix socket IPC protocol and HAL client adapters.
- `crates/pleamar-dfr-render`: Offscreen `wgpu` SDF + Pleamar (`.plm` / Luau / springs) host, frame rotation, touch un-rotation, and `dfr_action` / `fn_held` bridging.
- `crates/pleamar-dfrd`: Privileged hardware daemon (`pleamar-dfrd`), TTY/greeter fallback strip (`fallback.rs`), OLED idle/pixel-shift orchestration, and `--simulator` mode.
- `crates/pleamar-dfr`: Unprivileged user-session daemon (`pleamar-dfr`), `.plm`/TOML config CLI (`--check`, `--check-config`, `config get|set`), and bundled docs/skill installer.
- `crates/pleamar-dfr-setup`: Pure-Rust binary tarball installer/uninstaller/checker (`pleamar-dfr-setup`). **Zero external crate dependencies.**

## Build, Lint, and Test

Run these checks (matching `.github/workflows/ci.yml`) before finishing Rust changes:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

On Debian/Ubuntu, building `pleamar-dfr-render` requires `pkg-config`, `libfontconfig1-dev`, `libwayland-dev`, `libxkbcommon-dev`, `libpam0g-dev`, `libvulkan-dev`, and `mesa-vulkan-drivers` (or use `nix develop` via `flake.nix`).

### Hardware-Free Verification

When modifying rendering, `.plm` themes, `config.toml`, or fallback behavior without Touch Bar hardware:

```bash
cargo run -p pleamar-dfrd -- --simulator --snapshot /tmp/touchbar-sim.png
cargo run -p pleamar-dfr -- --check themes/default/touchbar.plm
cargo run -p pleamar-dfr -- --check-config
```

## Architectural Boundaries & Invariants

1. **Keep `pleamar` / `wgpu` isolated to `pleamar-dfr-render`**:
   - Never add `pleamar` or `wgpu` to `pleamar-dfr-hal`, `pleamar-dfr-hw`, `pleamar-dfr-ipc`, `pleamar-dfrd`, or `pleamar-dfr-setup`.
   - `pleamar-dfr-render` consumes `k4ditano/pleamar` as a Cargo git dependency (`default-features = false, features = ["luau"]`) via `pleamar::Platform` and `pleamar::Frames`. Note that `pleamar::run_with` exits via `libc::_exit` after invoking `pleamar::provide_before_quit` hooks.
2. **Keep `pleamar-dfr-hal` and `pleamar-dfr-setup` dependency-free**:
   - Do not add third-party dependencies to these crates unless strictly necessary.
3. **Keep `pleamar-dfr-hw` minimal**:
   - Prefer direct `libc` UAPI ioctls/structs over adding new C library build dependencies.
4. **Coordinate spaces & variants**:
   - Logical `.plm` scenes are authored horizontally (`2170x60` Intel T1/T2, `2008x64` Apple Silicon) and rotated in `pleamar-dfr-render` to portrait DRM modes (`60x2170` / `64x2008`, `XRGB8888`), with inverse touch mapping and pixel-shift compensation.
   - Touch Bar variant handling (`t1`, `t2_no_esc`, `t2_esc`, `apple_silicon`, `has_physical_esc`) spans HAL, HW, IPC, fallback strip, and `themes/default/`.
   - Keep Touch Bar OLED sysfs backlight distinct from primary laptop display backlight (used only for `adaptive_brightness`).

## Files That Must Stay in Sync

- **Default theme & fallback strip**: Changes to `themes/default/touchbar.plm` (or `.luau`) should be checked against `crates/pleamar-dfrd/src/fallback.rs` (which mirrors the default layout/keys) and verified with `crates/pleamar-dfr-render/tests/render_tests.rs`.
- **Compile-time embedded assets**:
  - `crates/pleamar-dfr/src/skill.rs` embeds `skill/SKILL.md`, `docs/authoring-plm.md`, and `docs/hardware-setup.md` via `include_str!`.
  - `crates/pleamar-dfr-setup/src/main.rs` embeds `systemd/*`, `themes/default/*`, `LICENSE`, and `NOTICE` via `include_bytes!`.
- **User & AI documentation**: Whenever changes affect user-facing behavior in `pleamar-dfr`, `pleamar-dfrd`, or `pleamar-dfr-setup`—such as CLI flags, environment variables, daemon/IPC lifecycle behavior, `.plm`/Luau capabilities, hardware support, or install/upgrade steps—update the relevant documentation (`README.md`, `docs/hardware-setup.md`, `docs/authoring-plm.md`, `skill/SKILL.md`, and `ARCHITECTURE.md` for design changes) so users and AI agents (via `--docs` and `--install-skill`) have accurate, up-to-date guidance.
- **Config schema & CLI**: Any changes to `config.toml` keys, defaults, or clamping bounds must stay aligned across `config` parsing/validation, `pleamar-dfr --init-config` / `config get|set`, IPC `ApplyConfig`, `docs/hardware-setup.md`, and `skill/SKILL.md`.
- **Packaging**: Adding/renaming binaries, units, udev rules, docs, or theme files requires updating `crates/pleamar-dfr/Cargo.toml` (`deb`/`generate-rpm`), `crates/pleamar-dfr-setup/src/main.rs`, `.github/workflows/release.yml`, `packaging/`, and `flake.nix`.

## Conventions & Scope

- **Do not confuse `pleamar-dfr` with desktop `pleamar`**: `skill/SKILL.md` is the end-user Touch Bar authoring skill installed by `pleamar-dfr --install-skill`. Touch Bar scenes (`2170x60`/`2008x64`, `#000000`, `dfr_action`, `fn_held`) are separate from Wayland desktop shells under `~/.config/pleamar/`.
- **Licensing**: Code here is `GPL-3.0-or-later`. Upstream `k4ditano/pleamar` is `BSD-3-Clause` and `tiny-dfr` is `MIT`/`Apache-2.0`—do not copy upstream code without respecting [NOTICE](NOTICE) and [LICENSING.md](LICENSING.md).
- **Session tracking**: Only update `PROGRESS.md` when completing or advancing tracked milestones/hardware test status, or when asked.
