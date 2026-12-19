local seq = 0

local function emit_key(spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. spec
end

-- Core hardware / function keys
on("press:esc", function()
    emit_key("esc")
end)

on("fn_tap", function(n)
    emit_key("f" .. tostring(math.floor(n)))
end)

-- Display & keyboard backlight
on("press:bright_down", function()
    emit_key("bright_down")
end)

on("press:bright_up", function()
    emit_key("bright_up")
end)

on("press:kbd_illum_down", function()
    emit_key("kbd_illum_down")
end)

on("press:kbd_illum_up", function()
    emit_key("kbd_illum_up")
end)

-- Media playback
on("press:prev_btn", function()
    emit_key("prev")
end)

on("press:play_btn", function()
    emit_key("play_pause")
end)

on("press:next_btn", function()
    emit_key("next")
end)

-- Volume controls
on("press:mute_btn", function()
    emit_key("mute")
end)

on("press:vol_down", function()
    emit_key("vol_down")
end)

on("press:vol_up", function()
    emit_key("vol_up")
end)

-- Live status providers for clock, battery, mute, and playback indicators
sys.watch("clock", function(c)
    if c and c.time then
        text.clock_text = c.time
    end
end)

sys.watch("battery", function(b)
    if not b then return end
    fact.battery_present = b.present == true
    if b.present then
        local pct = math.floor((b.percent or 0) + 0.5)
        text.battery_text = tostring(pct) .. "%" .. (b.charging and "+" or "")
    else
        text.battery_text = ""
    end
end)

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
