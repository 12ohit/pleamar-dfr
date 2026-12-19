local seq = 0

local function emit_key(spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. spec
end

-- Fixed Escape key
on("press:esc", function()
    emit_key("esc")
end)

-- Primary layer (F1-F12)
on("fn_tap", function(n)
    emit_key("f" .. tostring(math.floor(n)))
end)

-- Media layer (Fn held)
on("press:bright_down", function()
    emit_key("bright_down")
end)

on("press:bright_up", function()
    emit_key("bright_up")
end)

on("press:mic_mute", function()
    -- KEY_MICMUTE (248)
    emit_key("248")
end)

on("press:search_btn", function()
    -- KEY_SEARCH (217)
    emit_key("217")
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
