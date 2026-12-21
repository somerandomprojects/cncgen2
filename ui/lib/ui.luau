--!strict
-- Shared helpers for the HUD: formatting, state-strip buttons and art layers.
-- Sizes are authored pixels at 1200 px screen height; the engine scales them to the window.

local M = {}

-- `{0:d}`-style placeholders of the original string table, filled from the arguments.
function M.fmt(template: string, ...: string | number): string
	local args = { ... }
	return (
		string.gsub(template, "{(%d+)[^}]*}", function(i: string): string
			local n = tonumber(i)
			local v = if n then args[n + 1] else nil
			return if v == nil then "" else tostring(v)
		end)
	)
end

-- Money as the resource bar shows it: whole credits below 1,000, then thousands with one
-- decimal ("$1.8K", "$5K").
function M.money(n: number): string
	if n < 1000 then
		return tostring(math.floor(n))
	end
	local k = math.floor(n / 100) / 10
	if k == math.floor(k) then
		return string.format("%dK", k)
	end
	return string.format("%.1fK", k)
end

-- Thousands separators: 12500 -> "12,500".
function M.thousands(n: number): string
	local s = tostring(math.floor(n))
	local out = s:reverse():gsub("(%d%d%d)", "%1,"):reverse()
	return (out:gsub("^,", ""))
end

-- `M:SS` / `H:MM:SS` of whole seconds, like the match timer.
function M.clock(secs: number): string
	secs = math.max(0, math.floor(secs))
	local h, m, s = secs // 3600, (secs // 60) % 60, secs % 60
	if h > 0 then
		return string.format("%d:%02d:%02d", h, m, s)
	end
	return string.format("%d:%02d:%02d", 0, m, s)
end

-- Fills the parent: absolutely placed at its origin, full size unless given, not taking the
-- pointer unless asked to.
local function fill(p: NodeProps)
	p.position = "absolute"
	p.left = p.left or 0
	p.top = p.top or 0
	p.w = p.w or "100%"
	p.h = p.h or "100%"
	if p.pickable == nil then
		p.pickable = false
	end
end

-- Absolutely placed at `x, y` (authored px, relative to the parent) with size `w, h`.
local function place(p: NodeProps, x: number, y: number, w: number?, h: number?)
	p.position = "absolute"
	p.left, p.top = x, y
	p.w, p.h = w, h
end

-- A layer filling its parent, e.g. art or a shade over a button.
function M.fill(props: ImageProps?): ImageProps
	local p = table.clone(props or {} :: ImageProps)
	fill(p)
	return p
end

-- `fill` for a unit's art.
function M.fill_icon(props: UnitIconProps): UnitIconProps
	local p = table.clone(props)
	fill(p)
	return p
end

-- Absolutely placed at `x, y` with size `w, h`.
function M.at(x: number, y: number, w: number?, h: number?, props: ImageProps?): ImageProps
	local p = table.clone(props or {} :: ImageProps)
	place(p, x, y, w, h)
	return p
end

-- `at` for a unit's art.
function M.at_icon(x: number, y: number, w: number?, h: number?, props: UnitIconProps): UnitIconProps
	local p = table.clone(props)
	place(p, x, y, w, h)
	return p
end

-- The shared `ImageButtonStates` overlay that every icon button draws over its art.
function M.states_overlay(): Child
	return h("image", M.fill({ image = "ImageButtonStates", frames = 4 }))
end

-- Left-to-right wipe of the time still to go, darkening the icon (progress 0..1 done).
function M.progress_shade(progress: number?): Child
	if progress == nil then
		return nil
	end
	local remaining = math.clamp(1 - progress, 0, 1)
	return h("node", M.fill({ top = 0, w = string.format("%.1f%%", remaining * 100), bg = "#000000a0" }))
end

return M
