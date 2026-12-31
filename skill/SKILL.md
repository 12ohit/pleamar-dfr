---
name: pleamar-dfr
description: Customize, validate, and debug MacBook Touch Bar layouts and OLED/power configuration on Linux with pleamar-dfr — authoring ~/.config/pleamar-dfr/touchbar.plm and touchbar.luau, ~/.config/pleamar-dfr/config.toml, dfr_action key emission, fn_held layer switching, OLED/touch-first design, CLI flags, environment variables, pleamar-dfrd --simulator previews, and troubleshooting the Touch Bar daemons. ONLY for MacBook Touch Bar scenes and pleamar-dfr config; do NOT use for Wayland desktop shells, bars, widgets, apps, or pleamar-wm under ~/.config/pleamar/ (use the pleamar skill for those).
---
<!-- pleamar-dfr skill {VERSION}. Written by `pleamar-dfr --install-skill` and rewritten when pleamar-dfr updates: put your own notes in another skill. -->

# Writing MacBook Touch Bar scenes with pleamar-dfr

`pleamar-dfr` is a MacBook Touch Bar customizer in Rust that embeds the **Pleamar** declarative runtime (`.plm` scene language, Luau logic, spring physics, and `wgpu` SDF rendering) and drives the Touch Bar panel via `pleamar-dfrd` (DRM/KMS + `evdev` + `/dev/uinput`).

- A `.plm` file is the **scene**: what is drawn and how it animates. Everything declared there is run by the renderer (springs, rules, hit zones, gestures), so touch feedback stays smooth even if logic stalls.
- An optional adjacent `.luau` file is the **logic**: it subscribes to system services, handles events, and updates `fact` / `text` / `model` values — it never draws or animates properties directly.
- **It is not QML.** Do not carry over QtQuick names, properties, or idioms (no `Rectangle`, no `anchors.fill`, no `Behavior`, no JavaScript).
- **Scope — Touch Bar only (not desktop `pleamar` shells):** If the task targets `~/.config/pleamar/`, `pleamar-wm`, or a Wayland desktop shell/bar/widget/app (`surface { anchor: ... }`, `pleamar --scene`, etc.), **stop using this skill** and use the `pleamar` skill instead. Never put Touch Bar scenes in `~/.config/pleamar/shells/` or use `layer-shell` anchors, and if both skills are loaded in the same session, never apply Touch Bar rules (`2170x60`/`2008x64`, `#000000` OLED canvas, no `.hovered`, `dfr_action`, `fn_held`, `pleamar-dfr --check`) to desktop shells.

## The rule that matters

**Never guess a `.plm` keyword or property. Check it.**

For Touch Bar scenes, `pleamar-dfr` bundles its embedded `.plm` compiler vocabulary and language reference inside its own binary (you do **not** need a separate `pleamar` CLI installed; for desktop `pleamar` shells, always use `pleamar --grammar`, `pleamar --check`, and `pleamar --docs` instead):

```sh
pleamar-dfr --grammar                                   # every word & property accepted by the .plm compiler
pleamar-dfr --check ~/.config/pleamar-dfr/touchbar.plm  # validates scene + prints counts
pleamar-dfr --check-config                              # validates ~/.config/pleamar-dfr/config.toml + system config
pleamar-dfr --docs reference                            # full .plm language, elements, rules, expressions, services
pleamar-dfr --docs logic                                # .luau logic API and sandbox rules
pleamar-dfr --docs recipes                              # working .plm + .luau examples
pleamar-dfr --docs authoring                            # Touch Bar dimensions, OLED tokens, dfr_action, services
pleamar-dfr --docs hardware                             # config.toml, CLI flags, env vars, recovery, simulator
```

After every edit to a `.plm` scene, run `pleamar-dfr --check <path>`.

## Where user files live

`pleamar-dfr` resolves the active scene in this order:
1. `--scene PATH`
2. `$PLEAMAR_DFR_SCENE`
3. `$XDG_CONFIG_HOME/pleamar-dfr/touchbar.plm` (default `~/.config/pleamar-dfr/touchbar.plm`, with optional adjacent `touchbar.luau`)
4. `/usr/share/pleamar-dfr/themes/default/touchbar.plm`

Saving `~/.config/pleamar-dfr/touchbar.plm` or `touchbar.luau` hot-reloads the running user daemon automatically.

`pleamar-dfr` and `pleamar-dfrd` also load layered TOML runtime configuration (hot-reloaded automatically via `inotify` with last-known-good fallback on parse errors):
1. User config: `$XDG_CONFIG_HOME/pleamar-dfr/config.toml` (default `~/.config/pleamar-dfr/config.toml`, synced over IPC when logged in)
2. System/TTY fallback config: `/etc/pleamar-dfr/config.toml` (used by `pleamar-dfrd` when no user session is connected)
3. Built-in defaults

## Runtime configuration (`config.toml`), CLI flags & environment variables

Manage `config.toml` from the CLI (never invent keys—unknown keys or sections fail validation):

```sh
pleamar-dfr --init-config                       # create commented ~/.config/pleamar-dfr/config.toml
pleamar-dfr --check-config [PATH]               # validate config.toml and print clamping warnings
pleamar-dfr config get oled.dim_after_secs      # print effective value
pleamar-dfr config set oled.dim_after_secs 30   # atomically update key in user config.toml
```

### `config.toml` schema & safe bounds

| Key | Default | Allowed / Bounds | Behavior |
| :--- | :--- | :--- | :--- |
| `[oled].dim_after_secs` | `45` | `0` or `5..=3600` (`1..=4` -> `5`, `>3600` -> `3600`) | Idle seconds before dimming (`0` disables dimming) |
| `[oled].blank_after_secs` | `60` | `0` or `10..=7200` (`1..=9` -> `10`, `>7200` -> `7200`) | Idle seconds before blanking (`0` disables + warns) |
| `[oled].fade_duration_ms` | `1500` | `0..=5000` (`>5000` -> `5000`) | Smooth dim fade duration in ms (`0` = instant) |
| `[oled].dim_brightness` | `0.15` | `0.02..=0.80` (capped to `active_brightness`) | Normalized brightness when dimmed |
| `[oled].active_brightness` | `1.0` | `0.05..=1.0` | Active brightness (ceiling when `adaptive_brightness = true`) |
| `[oled].adaptive_brightness` | `true` | `true` / `false` | Scale OLED brightness with primary laptop display |
| `[oled].min_adaptive_brightness` | `0.25` | `0.05..=1.0` (capped to `active_brightness`) | Minimum adaptive brightness floor |
| `[oled].wake_on_keyboard` | `true` | `true` / `false` | Keep awake / wake on physical key press (incl. `KEY_FN`) |
| `[oled].wake_on_pointer` | `true` | `true` / `false` | Keep awake / wake on mouse/trackpad pointer activity |
| `[oled].suppress_wake_touch` | `true` | `true` / `false` | Swallow the first tap that wakes a blanked OLED |
| `[pixel_shift].enabled` | `true` | `true` / `false` | Enable periodic orbital OLED pixel shift |
| `[pixel_shift].max_shift_x_px` | `2` | `0..=8` | Max horizontal shift in logical pixels |
| `[pixel_shift].max_shift_y_px` | `1` | `0..=4` | Max vertical shift in logical pixels |
| `[pixel_shift].step_interval_secs` | `60` | `5..=3600` (`<5` -> `5`, `>3600` -> `3600`) | Seconds between 1-pixel shifts |

### CLI flags & environment variables

- **`pleamar-dfr` CLI:** `--scene PATH`, `--socket PATH`, `--check PATH`, `--grammar`, `--docs [TOPIC]`, `--install-skill`, `--fps N`, `--seconds SECS`, `--reduced-motion`, `--no-permissions`, `--init-config`, `--check-config [PATH]`, `config get KEY`, `config set KEY VAL`, `snapshot PATH`, `-h`/`--help`, `-V`/`--version`.
- **`pleamar-dfrd` CLI:** `--socket PATH`, `--socket-mode OCTAL`, `--simulator`, `--snapshot PATH`, `--touchbar-variant auto|t1|t2_no_esc|t2_esc|apple_silicon` (requires `--simulator`), `--orientation 0|90|180|270`, `--touch-orientation 0|90|180|270`, `--debug-touch`, `-h`/`--help`, `-V`/`--version`.
- **Environment variables:**
  - `PLEAMAR_DFR_SCENE`: overrides default `.plm` scene path (below `--scene`).
  - `PLEAMAR_DFR_SOCKET`: overrides IPC Unix socket path for both daemons (default `/run/pleamar-dfr/dfrd.sock`, below `--socket`).
  - `PLEAMAR_DFR_DEBUG_TOUCH`: when set, logs incoming touch events in `pleamar-dfr-render`.
  - `PLEAMAR_DFRD_DEBUG_TOUCH`: when set, logs raw touch, `fn_held`, and IPC delivery in `pleamar-dfrd`.
  - `PLEAMAR_SOCKETS`: overrides upstream Pleamar's internal command-socket directory (defaults to `$XDG_RUNTIME_DIR/pleamar` or `/tmp/pleamar`).
  - `XDG_CONFIG_HOME` / `HOME`: resolves `~/.config/pleamar-dfr/` (`touchbar.plm`, `touchbar.luau`, `config.toml`) and skill targets.
  - `XDG_RUNTIME_DIR`: fallback base directory for `PLEAMAR_SOCKETS`.

## Canvas dimensions & orientation

Author scenes **horizontally**. `pleamar-dfr-render` renders offscreen with `wgpu`, automatically rotates frames (`270°` on portrait hardware panels), and un-rotates touch coordinates:

| Hardware | Logical size | Physical panel mode |
| :--- | :--- | :--- |
| Intel MacBook Pro (T1 / T2 Butterfly, virtual Esc) | `2170 x 60` | `60 x 2170` (`XRGB8888`) |
| Intel MacBook Pro (T2 Magic Keyboard, physical Esc) | `2008 x 60` | `60 x 2008` (`XRGB8888`) |
| Apple Silicon (M1 / M2 Asahi, physical Esc) | `2008 x 64` | `64 x 2008` (`XRGB8888`) |

## The shape of a Touch Bar scene

```plm
language 0.1

scene TouchBar {
    surface { size: full, full }
    permissions { services: "audio", "audio.*", "clock" }

    // Palette constants (names for expressions/colours)
    let bg = #000000
    let key_fill = #222224
    let key_pressed = #4c4c52
    let key_border = #3a3a3e
    let ink = #f5f5f7

    // Facts & texts shared with touchbar.luau (or updated live by pleamar-dfr)
    fact fn_held = false
    fact has_physical_esc = false
    fact pixel_shift_enabled = true
    fact safe_inset_x = 2
    fact safe_inset_y = 1
    fact safe_width = 2166
    fact safe_height = 58
    fact muted = false
    text clock_label = "00:00"
    text dfr_action = ""

    // Spring property (`~calm`, `~150ms`, etc.) and outbound event (`->` notifies Luau)
    prop esc_pulse = 0 ~calm
    event fn_tap ->

    // Layout anchored to the live safe area
    let cy = safe_inset_y + safe_height * 0.5
    let esc_cx = safe_inset_x + 77

    // True OLED black canvas across total panel area
    box { from: 0, 0; size: screen.width, screen.height; color: bg }

    // Keycap body + label + touch hit zone
    body {
        color: mix(key_fill, key_pressed, max(esc.pressed, esc_pulse))
        border: 1, key_border
        box { at: esc_cx, cy; size: 154 - 4 * esc.pressed, min(44, safe_height - 8) - 2 * esc.pressed; corner: 10 }
    }
    text "esc" { at: esc_cx, cy; anchor: center; size: 16; weight: 600; color: ink }
    zone box esc { at: esc_cx, cy; size: 162, screen.height + 4; corner: 0; label: "Escape"; role: button }
    on press esc { esc_pulse: 1 }
    on release esc { esc_pulse: 0 }

    // Reactive text interpolation and conditional colour
    text "{clock_label}" { at: safe_inset_x + safe_width - 110, cy; anchor: center; size: 15; color: if(muted, #f59e0b, ink) }

    // Repetition (exclusive upper bound: 0 through 11)
    repeat k in 0..12 {
        zone box fn_key.$k { at: safe_inset_x + 253 + k * 166, cy; size: 162, screen.height + 4; label: "Function key"; role: button }
        on press fn_key.$k { emit fn_tap(k + 1) }
    }
}
```

## Core `.plm` rules & common pitfalls

- **Ranges are exclusive at the end:** `repeat i in 0..12` yields `0` through `11`. A `model rows max 16 { … }` holds indices `0..15` in `.plm` (filled `1..16` from Luau).
- **`let` is an expression alias, not a mutable variable.**
- **`prop` is a spring, not a variable:** declare `prop x = 0 ~calm` and drive it with `follow x = ...` or `on press ... { x: 1 }` — never overwrite a spring every frame from Luau.
- **Properties belong to specific elements:** `corner` belongs to `box`, `radius` to `ellipse`, `width`/`lines` to `text`. Check `pleamar-dfr --grammar` or `--check` when unsure.
- **Inside `row` / `column`, children must declare a size:** wrap loose shapes in `group { size: w, h; … }`.
- **Colours work with `if()`, `mix()`, `pick()`, and `rgb(r, g, b)`:** e.g. `mix(key_fill, key_pressed, btn.pressed)` or `#rrggbbaa`.
- **Zones catch touch input:** a named shape becomes interactive when declared with `zone`, named in a rule (`on press ...`), or given `active:`.
- **Presses go to the zone declared LAST:** declare any wider background/container zones *before* the buttons inside them, or the container swallows every tap.
- **Hidden groups disable child zones automatically:** `show: false` or `opacity: 0` on a `group` or layout disables all zones inside it.
- **Two rules in the same frame:** the rule declared **last** wins, and `while` conditions read the state from the frame *before* rules run.

## OLED & touch-only design rules

- **True OLED black background:** Keep the canvas `#000000` (`bg`) spanning `screen.width × screen.height` and avoid large bright static fills or borders to prevent burn-in. (`pleamar-dfrd` also runs orbital `±2×1 px` pixel shift every 60s and idles to dim at 45s / blank at 60s.)
- **Prefer `safe_width` and `safe_height` over `screen.width` and `screen.height` for UI layout:** Whenever possible, size and position visible elements using `safe_width`, `safe_height`, `safe_inset_x`, and `safe_inset_y` rather than `screen.width` / `screen.height`. `screen.width` / `screen.height` always reflect the total panel area, whereas `safe_width` / `safe_height` automatically shrink when pixel shift is on (preventing edge clipping) and expand to the full edge (`safe_inset_* = 0`) when pixel shift is off—and update live if `config.toml` changes. Use `screen.width` / `screen.height` only for full-bleed `#000000` backgrounds and touch hit zones.
- **Monochrome `tiny-dfr` keycap palette:**
  - `bg = #000000`, `key_fill = #222224`, `key_active = #36363a`, `key_pressed = #4c4c52`, `key_border = #3a3a3e`, `ink = #f5f5f7`, `muted = #a1a1a6`
- **No hover on touchscreens:** Never gate essential UI or visual affordances on `.hovered`. Use `.pressed` and `~calm` springs for tactile tap feedback.
- **Generous touch hit zones:** Visual keycaps are typically `44 px` tall (or sized dynamically to `safe_height`), while `zone box` hit targets should span the full strip height (`size: w, screen.height + 4`) so edge taps never miss.
- **Label every zone:** Give every interactive `zone` a clear `label:` and `role:` (e.g. `role: button`).

## Luau logic (`touchbar.luau`)

Place `touchbar.luau` next to `touchbar.plm`. It runs sandboxed on its own thread (handlers are cut off if they block for >2 seconds) and can only read/write declared scene items:

```lua
fact.muted = true                                   -- set a declared fact
text.clock_label = "12:34"                          -- set a declared live text
model.rows = { { label = "a" } }                    -- replace a model atomically
emit("chosen", 3)                                   -- fire a declared event
on("press:esc", function() end)                     -- listen to zone presses or events
on("fn_tap", function(n) end)                       -- event payload from .plm
after(200, fn)   every(1000, fn)                    -- one-shot / repeating timers
sys.watch("audio", function(a) end)                 -- subscribe to a permitted service
sys.call("audio.step", 0.05)                        -- command a permitted service
```

Available service permissions (`permissions { services: ... }`):
`"audio"`, `"audio.*"`, `"media"`, `"media.*"`, `"brightness"`, `"brightness.*"`, `"battery"`, `"clock"`, `"network"`, `"bluetooth"`, `"window"`.
Command examples: `audio.volume`, `audio.step`, `audio.mute`, `media.play_pause`, `media.previous`, `media.next`, `media.seek`, `brightness.level` (note: `"brightness"` / `brightness.level` / `bright_down` / `bright_up` control the **primary laptop display backlight**, whereas the **Touch Bar OLED backlight** is managed separately by `pleamar-dfrd`). (See `pleamar-dfr --docs logic` for the full Luau API.)

## `pleamar-dfr` bridges (`.plm` ↔ Luau ↔ `/dev/uinput`)

### 1. Hardware `Fn` key, Touch Bar Variant & Pixel-Shift Safe Area (`fact fn_held`, `fact touchbar_variant`, `fact has_physical_esc`, `fact safe_*`)
Declare `fact fn_held = false` in `.plm`. `pleamar-dfrd` forwards physical `KEY_FN` press/release events over IPC and `pleamar-dfr` updates `fn_held` live:

```plm
fact fn_held = false
group { size: safe_width, safe_height; show: not fn_held /* Control Strip */ }
group { size: safe_width, safe_height; show: fn_held     /* F1–F12 row */ }
```

Declare `fact touchbar_variant: t1 | t2_no_esc | t2_esc | apple_silicon = t2_no_esc` and/or `fact has_physical_esc = false` in `.plm` to adapt layouts to the detected MacBook Touch Bar hardware (and preview any variant with `pleamar-dfrd --simulator --touchbar-variant <name>`). Use `surface { size: full, full }` so the scene fits `2170x60`, `2008x60`, and `2008x64` panels automatically.

To adapt dynamically to OLED pixel shift (including live `config.toml` reloads), declare any of:
- `fact pixel_shift_enabled = true` (`true` when active, `false` when disabled)
- `fact safe_inset_x = 2` / `fact safe_inset_y = 1` (`0` when pixel shift is off; `max_shift_*_px` when on)
- `fact safe_width = 2166` / `fact safe_height = 58` (`screen.width - 2 * safe_inset_x`, `screen.height - 2 * safe_inset_y`)

**Always prefer `safe_width` and `safe_height` (with `safe_inset_x` / `safe_inset_y`) over `screen.width` and `screen.height` for visible UI** whenever possible so one scene works seamlessly with pixel shift both on and off, while still keeping full-bleed `#000000` backgrounds (`0, 0` to `screen.width, screen.height`) across the total area.

### 2. Virtual keyboard emission (`text dfr_action` / `fact dfr_key_*`)
`pleamar-dfr-render` watches changes prefixed with `dfr_` and injects keys via `pleamar-dfrd`'s `/dev/uinput` device:

- **Recommended (from Luau via `text dfr_action = ""`):** write monotonic `<seq>:<action>:<keyspec>` values (`tap`, `press`, or `release`) so repeated taps always emit a fresh change:

```lua
local seq = 0
local function emit_key(spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. spec
end

on("press:esc", function() emit_key("esc") end)
on("press:new_tab", function() emit_key("ctrl+t") end)
```

- **Pure-`.plm` alternative:** declare `fact dfr_key_<name> = 0` and increment it in `on press` (any positive number or `true` triggers a tap).
- **Supported key names:** `esc`, `f1`–`f24`, `bright_down`/`brightness_down`, `bright_up`/`brightness_up`, `kbd_illum_down`/`illum_down`, `kbd_illum_up`/`illum_up`, `mic_mute`, `search`, `prev`, `play_pause`, `next`, `mute`, `vol_down`/`volume_down`, `vol_up`/`volume_up`, `tab`, `enter`, `space`, `left`/`right`/`up`/`down`, letters (`b`, `c`, `f`, `l`, `n`, `p`, `r`, `s`, `t`, `w`), numeric `evdev` codes, and `tap` shortcuts with `ctrl+`, `shift+`, `alt+`, `super+`.

## Validating & previewing without Touch Bar hardware

Run `--check` first, then render a PNG snapshot with `pleamar-dfrd --simulator`:

```sh
pleamar-dfr --check ~/.config/pleamar-dfr/touchbar.plm

# Terminal 1: start simulated hardware daemon and save a frame snapshot
pleamar-dfrd --simulator --socket /tmp/dfrd.sock --snapshot /tmp/touchbar.png

# Terminal 2: run the scene briefly against the simulator socket
pleamar-dfr --socket /tmp/dfrd.sock --scene ~/.config/pleamar-dfr/touchbar.plm --seconds 2

# Capture a live PNG snapshot from a running pleamar-dfrd without disrupting its active client:
pleamar-dfr snapshot /tmp/touchbar-live.png
```

Inspect `/tmp/touchbar.png` after rendering to verify text alignment, clipping, and spacing.

## Runtime architecture & troubleshooting

- **Privileged hardware bridge (`pleamar-dfrd.service`, system):** owns DRM master (`appletbdrm`/`adp`), `evdev` multitouch + `KEY_FN` monitor, `/sys/class/backlight`, `/dev/uinput`, OLED pixel shift/dim/blank, `PrepareForSleep` recovery, client focus stacking (running `pleamar-dfr --scene PATH` preempts `pleamar-dfr.service` cleanly while keeping it in standby, then restores it on exit), and the TTY/greeter fallback strip. Socket: `/run/pleamar-dfr/dfrd.sock`.
- **User-session daemon (`pleamar-dfr.service`, user):** compiles/hot-reloads `~/.config/pleamar-dfr/touchbar.plm`, runs Luau + desktop integrations, renders offscreen with `wgpu`, and streams frames over IPC.
- **Logs & conflicts:**
  - `journalctl -u pleamar-dfrd -b` and `journalctl --user -u pleamar-dfr -b`
  - Ensure `tiny-dfr` is disabled (`sudo systemctl disable --now tiny-dfr`) so it does not hold DRM master or grab the touch `evdev` node.
