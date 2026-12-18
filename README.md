# pleamar-dfr

A Rust-based, declarative MacBook Touch Bar customizer for Linux (Intel T1, Intel T2, and Apple Silicon M1/M2) powered by [Pleamar](https://github.com/k4ditano/pleamar) (`.plm` scene language, Luau logic, spring physics animations, and `wgpu` SDF rendering) via direct DRM/KMS scanout.

> **Status:** Early development (`M0` workspace bootstrap complete). See [PLAN.md](PLAN.md) and [PROGRESS.md](PROGRESS.md) for the roadmap.

## Architecture Overview

`pleamar-dfr` separates privileged hardware access from unprivileged user-session `.plm` rendering:

- **`pleamar-dfr-hal`** — Hardware abstraction traits (`DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`) and a desktop preview simulator for hardware-free development.
- **`pleamar-dfr-render`** — Offscreen `wgpu` SDF renderer and Pleamar (`.plm` / Luau / springs) host with frame rotation and touch coordinate un-rotation.
- **`pleamar-dfr-hw`** — Linux DRM/KMS dumb-buffer scanout (`appletbdrm`, `adp`), `evdev`/`libinput` multitouch, `/sys/class/backlight`, and `/dev/uinput` virtual keyboard.
- **`pleamar-dfr-ipc`** — Shared frame/event/control protocol over Unix socket between `pleamar-dfrd` and `pleamar-dfr`.
- **`pleamar-dfrd`** — Privileged hardware daemon (holds DRM master, `evdev`, `uinput`, and renders a minimal TTY/greeter fallback strip when no user session is connected).
- **`pleamar-dfr`** — User-session daemon loading `~/.config/pleamar-dfr/*.plm` with PipeWire, MPRIS, and Wayland/X11 desktop integrations, styled with the Kado design system.

## Building & Testing

```bash
cargo check --workspace
cargo test --workspace
```

## Documentation

- [PLAN.md](PLAN.md) — Milestone plan (`M0`–`M7`)
- [ARCHITECTURE.md](ARCHITECTURE.md) — Technical architecture and Pleamar integration design
- [PROGRESS.md](PROGRESS.md) — Current implementation status and session log
- [LICENSING.md](LICENSING.md) — Licensing analysis and upstream compatibility notes
