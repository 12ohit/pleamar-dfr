# Authoring Touch Bar Widgets in `.plm` & Luau

`pleamar-dfr` renders user scenes from `~/.config/pleamar-dfr/touchbar.plm` (and an optional adjacent `touchbar.luau`) using [Pleamar](https://github.com/k4ditano/pleamar), hot-reloading automatically whenever you save either file.

To start customizing from the built-in theme, copy [themes/default/](../themes/default/):
```bash
mkdir -p ~/.config/pleamar-dfr
cp themes/default/* ~/.config/pleamar-dfr/
```

---

## 1. Canvas Dimensions & Orientation

Author your scene horizontally; `pleamar-dfr-render` renders it offscreen with `wgpu` and automatically rotates (`270°` on portrait hardware panels) and un-rotates touch coordinates:

| Hardware | Logical Size | Physical Panel Mode |
| :--- | :--- | :--- |
| Intel MacBook Pro (T1 / T2) | `2170 x 60` | `60 x 2170` (`XRGB8888`) |
| Apple Silicon (M1 / M2 Asahi) | `2008 x 64` | `64 x 2008` (`XRGB8888`) |

```plm
language 0.1

scene TouchBar {
    surface { size: 2170, 60 }
    box { from: 0, 0; size: 2170, 60; color: #0b0b0e }
}
```

---

## 2. Default OLED Palette Tokens

Keep widgets cohesive on OLED glass with the default monochrome keycap palette (matching `tiny-dfr`'s look and feel):

| Token | Hex | Role |
| :--- | :--- | :--- |
| `bg` | `#000000` | True OLED black canvas |
| `key_fill` | `#222224` | Keycap resting fill |
| `key_active` | `#36363a` | Toggled / active keycap fill (e.g. `fn`, active media, muted) |
| `key_pressed` | `#4c4c52` | Pressed keycap highlight |
| `key_border` | `#3a3a3e` | Crisp 1px keycap outline |
| `ink` | `#f5f5f7` | Primary label and icon stroke/fill |
| `muted` | `#a1a1a6` | Secondary status text (e.g. battery %) |

Pair `body { color: ...; border: 1, key_border; box { ...; corner: 10 } }` with `~calm` springs for responsive touch feedback.

---

## 3. Touch Zones, Sliders & Hardware `Fn` Key

### Pressable Pill Button
```plm
body {
    color: mix(key_fill, key_pressed, my_btn.pressed)
    border: 1, key_border
    box { at: 460, 30; size: 126 - 4 * my_btn.pressed, 44; corner: 10 }
}
text "Action" { at: 460, 30; anchor: center; size: 14; color: ink }
zone box my_btn { at: 460, 30; size: 130, 46; corner: 12 }
```

### Horizontal Touch Slider / Scrubbing Bar
```plm
event vol_seek ->
box { from: 1430, 24; size: 320, 12; corner: 6; color: #262733 }
box { from: 1430, 24; size: max(12, 320 * audio_vol), 12; corner: 6; color: #10b981 }
zone box vol_slider { from: 1424, 12; size: 332, 36; corner: 8 }
on press vol_slider { emit vol_seek(clamp((pointer.x - 1430) / 320, 0, 1)) }
on drag vol_slider { emit vol_seek(clamp((pointer.x - 1430) / 320, 0, 1)) }
```

### Hardware `Fn` Key Layer Switching
Declare `fact fn_held = false` in your `.plm` scene. Whenever `pleamar-dfrd` detects `KEY_FN` pressed or released on the physical keyboard, `pleamar-dfr` updates `fn_held` live:
```plm
fact fn_held = false
group { size: 2170, 60; show: not fn_held /* Control Strip */ }
group { size: 2170, 60; show: fn_held     /* F1–F12 row */ }
```

### Touch Bar Hardware Variant & Physical Escape Key (`fact touchbar_variant`, `fact has_physical_esc`)
`pleamar-dfrd` detects the MacBook Touch Bar hardware variant at runtime (from DMI, Device Tree, DRM driver, and panel dimensions) and passes it to `pleamar-dfr`. Declare `touchbar_variant` and/or `has_physical_esc` in your `.plm` scene to adapt to each hardware model (and pair with `surface { size: full, full }` and `screen.width` / `screen.height` for responsive `2170x60`, `2008x60`, and `2008x64` layouts):
```plm
fact touchbar_variant: t1 | t2_no_esc | t2_esc | apple_silicon = t2_no_esc
fact has_physical_esc = false
group { size: screen.width, screen.height; show: not has_physical_esc /* Virtual Esc */ }
```

---

## 4. Emitting Keys & Shortcuts (`dfr_action`)

Declare `text dfr_action = ""` in `.plm` and write monotonic `<seq>:<action>:<keyspec>` values from Luau. `pleamar-dfr-render` watches `dfr_*` changes and injects them via `pleamar-dfrd`'s `/dev/uinput` virtual keyboard:

```lua
local seq = 0
local function emit_key(spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. spec
end

on("press:esc", function() emit_key("esc") end)
on("press:new_tab", function() emit_key("ctrl+t") end)
```

Supported key names include `esc`, `f1`–`f24`, `bright_down`, `bright_up`, `kbd_illum_down`, `kbd_illum_up`, `mic_mute`, `search`, `prev`, `play_pause`, `next`, `mute`, `vol_down`, `vol_up`, `tab`, `enter`, `space`, `left`/`right`/`up`/`down`, common letters (`b`, `c`, `f`, `l`, `n`, `p`, `r`, `s`, `t`, `w`), numeric `evdev` codes, and modifier prefixes (`ctrl+`, `shift+`, `alt+`, `super+`).

---

## 5. Desktop Services Available in Luau

Declare required permissions in `.plm`:
```plm
permissions {
    services: "audio", "audio.*", "media", "media.*", "brightness", "brightness.*", "battery", "clock", "network", "bluetooth", "window"
}
```

Then subscribe in `touchbar.luau`:
- `sys.watch("audio", fn)` & `sys.call("audio.volume", v)` / `sys.call("audio.step", ±0.05)` / `sys.call("audio.mute")`
- `sys.watch("media", fn)` & `sys.call("media.play_pause")` / `media.previous` / `media.next` / `media.seek(secs)`
- `sys.watch("brightness", fn)` & `sys.call("brightness.level", v)` — **primary laptop display** brightness (the **Touch Bar OLED backlight** is managed separately in hardware by `pleamar-dfrd` for idle dim/blank and adaptive brightness)
- `sys.watch("battery", fn)`, `sys.watch("clock", fn)`, `sys.watch("network", fn)`, `sys.watch("bluetooth", fn)`
- `sys.watch("window", fn)` (`{ title, class, monitor, fullscreen, maximized }`)

Validate edits anytime without restarting the daemon:
```bash
pleamar-dfr --check ~/.config/pleamar-dfr/touchbar.plm
```

You can also install the Touch Bar skill for your AI coding agents or read this guide offline via:
```bash
pleamar-dfr --install-skill
pleamar-dfr --docs authoring
```
