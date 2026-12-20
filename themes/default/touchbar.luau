local seq = 0

local function emit_key(spec)
    seq = seq + 1
    text.dfr_action = tostring(seq) .. ":tap:" .. spec
end

-- Fixed Escape key
on("press:esc", function()
    emit_key("esc")
end)

-- Function keys (F1-F12)
on("fn_tap", function(n)
    emit_key("f" .. tostring(math.floor(n)))
end)
