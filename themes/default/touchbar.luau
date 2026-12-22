local seq = 0

local function emit_key(spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. spec
end

-- Fixed Escape key
on("press:esc", function()
    emit_key("esc")
end)

-- Main layer (Media controls)
on("press:bright_down", function()
    emit_key("bright_down")
end)

on("press:bright_up", function()
    emit_key("bright_up")
end)

on("press:mic_mute", function()
    emit_key("mic_mute")
end)

on("press:search_btn", function()
    emit_key("search")
end)

on("press:kbd_illum_down", function()
    emit_key("kbd_illum_down")
end)

on("press:kbd_illum_up", function()
    emit_key("kbd_illum_up")
end)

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

on("press:vol_down", function()
    emit_key("vol_down")
end)

on("press:vol_up", function()
    emit_key("vol_up")
end)

-- Function layer (Fn held: F1-F12)
on("fn_tap", function(n)
    emit_key("f" .. tostring(math.floor(n)))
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
