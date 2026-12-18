local seq = 0
local active_ctx1_key = "alt+left"
local active_ctx2_key = "ctrl+t"
local media_length = 0

local function emit_key(spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. spec
end

local function trim_text(s, max_len)
    if not s or s == "" then
        return ""
    end
    if #s <= max_len then
        return s
    end
    return string.sub(s, 1, max_len - 1) .. "…"
end

-- Core hardware/function keys
on("press:esc", function()
    emit_key("esc")
end)

on("fn_tap", function(n)
    emit_key("f" .. tostring(math.floor(n)))
end)

-- Contextual active-window buttons
on("press:ctx1", function()
    emit_key(active_ctx1_key)
end)

on("press:ctx2", function()
    emit_key(active_ctx2_key)
end)

-- MPRIS media controls & scrubbing
on("press:prev_btn", function()
    sys.call("media.previous")
end)

on("press:play_btn", function()
    sys.call("media.play_pause")
end)

on("press:next_btn", function()
    sys.call("media.next")
end)

on("media_scrub", function(ratio)
    if media_length > 0 then
        fact.media_progress = ratio
        sys.call("media.seek", ratio * media_length)
    end
end)

-- Volume & brightness controls
on("press:mute_pill", function()
    sys.call("audio.mute")
end)

on("press:vol_down", function()
    sys.call("audio.step", -0.05)
end)

on("press:vol_up", function()
    sys.call("audio.step", 0.05)
end)

on("vol_seek", function(v)
    fact.audio_vol = v
    text.vol_label = "vol " .. tostring(math.floor(v * 100 + 0.5)) .. "%"
    sys.call("audio.volume", v)
end)

on("bright_seek", function(v)
    fact.screen_bright = v
    text.bright_label = "br " .. tostring(math.floor(v * 100 + 0.5)) .. "%"
    sys.call("brightness.level", v)
end)

-- System data providers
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
        fact.battery_low = (pct <= 20) and not (b.charging == true)
        text.battery_text = tostring(pct) .. "%" .. (b.charging and "+" or "")
    else
        text.battery_text = ""
    end
end)

sys.watch("network", function(n)
    if n then
        fact.net_online = n.online == true
    end
end)

sys.watch("bluetooth", function(bt)
    if bt then
        fact.bt_on = (bt.present == true) and (bt.powered == true)
    end
end)

sys.watch("audio", function(a)
    if not a then return end
    local v = a.volume or 0
    local muted = a.muted == true
    fact.audio_vol = v
    fact.audio_muted = muted
    text.vol_label = "vol " .. tostring(math.floor(v * 100 + 0.5)) .. "%"
end)

sys.watch("brightness", function(b)
    if b and b.present then
        local lvl = b.level or 0
        fact.screen_bright = lvl
        text.bright_label = "br " .. tostring(math.floor(lvl * 100 + 0.5)) .. "%"
    end
end)

sys.watch("media", function(m)
    if not m or not m.player or m.player == "" then
        fact.media_playing = false
        fact.media_progress = 0
        media_length = 0
        text.media_title = "Nothing playing"
        return
    end
    fact.media_playing = m.playing == true
    media_length = m.length or 0
    if media_length > 0 and m.position then
        fact.media_progress = math.max(0, math.min(1, m.position / media_length))
    else
        fact.media_progress = 0
    end
    local label = m.title or ""
    if m.artist and m.artist ~= "" then
        label = m.artist .. " — " .. label
    end
    if label == "" then
        label = m.player
    end
    text.media_title = trim_text(label, 34)
end)

sys.watch("window", function(w)
    if not w then return end
    local cls = string.lower(w.class or "")
    local label = (w.class and w.class ~= "") and w.class or (w.title or "Desktop")
    text.app_name = trim_text(label, 16)

    if string.find(cls, "firefox") or string.find(cls, "chrom") or string.find(cls, "zen") or string.find(cls, "brave") then
        text.app_ctx_1 = "Back"
        active_ctx1_key = "alt+left"
        text.app_ctx_2 = "New Tab"
        active_ctx2_key = "ctrl+t"
    elseif string.find(cls, "kitty") or string.find(cls, "alacritty") or string.find(cls, "ghostty") or string.find(cls, "wezterm") or string.find(cls, "foot") then
        text.app_ctx_1 = "Search"
        active_ctx1_key = "ctrl+f"
        text.app_ctx_2 = "Close"
        active_ctx2_key = "ctrl+w"
    elseif string.find(cls, "code") or string.find(cls, "zed") or string.find(cls, "nvim") then
        text.app_ctx_1 = "Find"
        active_ctx1_key = "ctrl+f"
        text.app_ctx_2 = "Save"
        active_ctx2_key = "ctrl+s"
    else
        text.app_ctx_1 = "Refresh"
        active_ctx1_key = "ctrl+r"
        text.app_ctx_2 = "Close"
        active_ctx2_key = "ctrl+w"
    end
end)
