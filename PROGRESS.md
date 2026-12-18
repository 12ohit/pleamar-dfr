# pleamar-dfr — Session Progress Tracker

> **How to use this file across sessions:**
> At the start of a new session, read `PROGRESS.md` and `PLAN.md` first, pick up the next unchecked item under **Current Focus**, complete it, run verification checks, update this file, and commit.

---

## Current Status

- **Phase:** Milestone M0 complete (`M0.1`–`M0.3`)
- **Next Up:** `M1.1` — Define HAL traits (`DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`) in `pleamar-dfr-hal`, followed by `M1.2` desktop preview simulator and `M1.3` rotation/packing tests.
- **GitHub Status:** Pending user setup of `gh` CLI and license decision (`LICENSING.md`).

---

## Milestone Checklist

| Milestone | Description | Status | Notes |
| :--- | :--- | :--- | :--- |
| **M0** | Repo bootstrap & Pleamar upstream audit | `[x]` Done | Consumes `k4ditano/pleamar` via `Platform` + `gpu::Frames` traits |
| **M1** | HAL traits + desktop preview simulator | `[ ]` Not started | Enables hardware-free dev & testing |
| **M2** | Pleamar offscreen `wgpu` renderer + `.plm` host | `[ ]` Not started | Core rendering & rotation pipeline |
| **M3** | Linux DRM/KMS + `evdev`/`libinput` + `uinput` | `[ ]` Not started | Real Touch Bar hardware support |
| **M4** | Privilege split (`pleamar-dfrd` <-> session IPC) | `[ ]` Not started | System/TTY fallback + user `.plm` config |
| **M5** | Desktop integrations + Kado default `.plm` theme | `[ ]` Not started | MPRIS, PipeWire, active app IPC |
| **M6** | Hardware docs (T1/T2/Asahi) & packaging | `[ ]` Not started | Include T1 out-of-tree driver prerequisites |
| **M7** | Finalize license & publish to GitHub | `[ ]` Not started | Wait for user's `gh` setup + license choice |

---

## Hardware & Test Matrix

| Target | Display Driver | Touch Input | Backlight | Status |
| :--- | :--- | :--- | :--- | :--- |
| **Desktop Simulator (Dev)** | Window / PNG offscreen | Simulated mouse/CLI | Simulated | `[ ]` Planned (M1) |
| **Apple Silicon (M1/M2 Asahi)** | `adp` / DRM | `apple_z2` (`evdev`/`libinput`) | sysfs backlight | `[ ]` Untested |
| **Intel T2 (2018–2020)** | `appletbdrm` (`apple_bce`) | `hid_appletb_kbd` / HID | `hid_appletb_bl` | `[ ]` Untested |
| **Intel T1 (2016–2017)** | `appletbdrm` (out-of-tree) | `hid-multitouch` (iBridge) | sysfs / HID feature | `[ ]` Untested |

---

## Session Log

### 2026-12-18 — Session 0 (Planning)
- Evaluated Option A (Pleamar `.plm` + Luau + `wgpu` offscreen rendering -> DRM dumb buffer) vs Option B (dedicated Smithay/Wayland micro-compositor). Selected **Option A**.
- Created planning artifacts in `~/workspace/pleamar-dfr`:
  - `PLAN.md`
  - `PROGRESS.md`
  - `ARCHITECTURE.md`
  - `LICENSING.md`
- **Next Session Handoff:** Run `git init` in `~/workspace/pleamar-dfr`, inspect `k4ditano/pleamar` (`Cargo.toml` and module boundaries) to decide how to embed its `.plm`/Luau/`wgpu` engine, and scaffold the Cargo workspace (`M0`).

### 2026-12-18 — Session 1 (M0: Bootstrap & Pleamar Upstream Audit)
- Initialized git repository in `~/workspace/pleamar-dfr` and added `.gitignore`, `README.md`, and 6-crate Rust `edition = "2024"` workspace (`pleamar-dfr-hal`, `pleamar-dfr-render`, `pleamar-dfr-hw`, `pleamar-dfr-ipc`, `pleamar-dfrd`, `pleamar-dfr`).
- Audited `k4ditano/pleamar` (`v0.8.16`, BSD-3-Clause, `wgpu = "30"`): confirmed `pleamar::Platform` (`provide_platform`) and `pleamar::Frames` (`gpu::Target::Frames`) already decouple `.plm` / Luau / spring / `wgpu` rendering from Wayland `layer-shell` (same hooks used by `FilmPlatform` and `pleamar-wm`).
- Locked integration strategy in `ARCHITECTURE.md` (Section 6): consume `k4ditano/pleamar` directly as a Cargo git dependency (`default-features = false, features = ["luau"]`) inside `pleamar-dfr-render` with no fork required.
- Verified `cargo check --workspace`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace` pass with zero warnings.
- **Next Session Handoff:** Begin `M1` in `crates/pleamar-dfr-hal` — define HAL traits (`DisplayBackend`, `TouchInputBackend`, `BacklightBackend`, `KeyEmitter`), implement pixel packing + 0°/90°/180°/270° rotation helpers, and build the desktop preview simulator.
