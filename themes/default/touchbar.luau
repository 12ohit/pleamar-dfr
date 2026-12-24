local seq = 0
local held_keys = {}

local function emit_action(action, spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":" .. action .. ":" .. spec
end

local function emit_key(spec)
    emit_action("tap", spec)
end

local function press_key(spec)
    if not held_keys[spec] then
        held_keys[spec] = true
        emit_action("press", spec)
    end
end

local function release_key(spec)
    if held_keys[spec] then
        held_keys[spec] = nil
        emit_action("release", spec)
    end
end

local function bind_hold_key(zone, spec)
    on("press:" .. zone, function()
        press_key(spec)
    end)
    on("release:" .. zone, function()
        release_key(spec)
    end)
end

-- Optional Escape key (only visible when no physical Esc key exists)
bind_hold_key("esc", "esc")

on("fact:has_physical_esc", function(physical)
    if physical then
        release_key("esc")
    end
end)

-- Main layer (Media controls)
bind_hold_key("bright_down", "bright_down")
bind_hold_key("bright_up", "bright_up")

on("press:mic_mute", function()
    emit_key("mic_mute")
end)

on("press:search_btn", function()
    emit_key("search")
end)

bind_hold_key("kbd_illum_down", "kbd_illum_down")
bind_hold_key("kbd_illum_up", "kbd_illum_up")

on("press:prev_btn", function()
    emit_key("prev")
end)

on("press:play_btn", function()
    emit_key("play_pause")
end)

on("press:next_btn", function()
    emit_key("next")
end)

on("press:mute_btn", function()
    emit_key("mute")
end)

bind_hold_key("vol_down", "vol_down")
bind_hold_key("vol_up", "vol_up")

-- Function layer (Fn held: F1-F12)
on("fn_tap", function(n)
    press_key("f" .. tostring(math.floor(n)))
end)

on("fn_release", function(n)
    release_key("f" .. tostring(math.floor(n)))
end)

-- Release layer-specific keys if Fn toggles before finger lift
on("fact:fn_held", function(held)
    if held then
        release_key("bright_down")
        release_key("bright_up")
        release_key("kbd_illum_down")
        release_key("kbd_illum_up")
        release_key("vol_down")
        release_key("vol_up")
    else
        for i = 1, 12 do
            release_key("f" .. tostring(i))
        end
    end
end)

-- Live audio/media state for icon feedback
sys.watch("audio", function(a)
    if a then
        fact.audio_muted = a.muted == true
    end
end)

sys.watch("media", function(m)
    if not m or not m.player or m.player == "" then
        fact.media_playing = false
        return
    end
    fact.media_playing = m.playing == true
end)
