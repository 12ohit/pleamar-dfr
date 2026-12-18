local seq = 0

local function emit_key(key)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. key
end

on("press:esc", function()
    emit_key("esc")
end)

on("press:bright_down", function()
    emit_key("bright_down")
end)

on("press:bright_up", function()
    emit_key("bright_up")
end)

on("press:play_pause", function()
    fact.playing = not fact.playing
    emit_key("play_pause")
end)

on("press:mute", function()
    fact.muted = not fact.muted
    emit_key("mute")
end)

on("press:vol_down", function()
    emit_key("vol_down")
end)

on("press:vol_up", function()
    emit_key("vol_up")
end)
