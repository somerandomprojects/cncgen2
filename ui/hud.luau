--!strict
-- The in-game HUD. The engine mounts the component this module returns and re-renders parts of
-- it when the game bindings they read change; edits to `ui/*.luau` reload while the game runs.
-- Everything is laid out in authored pixels for a 1200 px tall screen.

local ui = require "@lib/ui"
local Top = require "@hud/top"
local BottomLeft = require "@hud/bottom_left"
local BottomRight = require("@hud/bottom_right").BottomRight
local Menus = require "@hud/menus"

-- Placement and targeting help, on a dark plate under the team display.
local function Hint(): Child
	local hint = game.hint()
	if hint == nil then
		return nil
	end
	return h("node", { position = "absolute", top = 110, left = 0, w = "100%", justify = "center", pickable = false }, {
		h("node", {
			padding = { left = 14, right = 14, top = 6, bottom = 6 },
			bg = "#050808cc",
			border = 1,
			border_color = "#667f73cc",
		}, {
			h("text", { name = "hint", style = "PowerTextStyle", color = "#00fd77", wrap = false }, hint),
		}),
	})
end

-- `playerPowerTimer` over each launched power's target, counting down to the strike.
local function Strikes(): Child
	local strikes = game.strikes()
	local timers: { Child } = {}
	for i, s in strikes do
		local secs, ms = s.left // 1000, s.left % 1000
		table.insert(
			timers,
			h(
				"image",
				ui.at(s.x - 51, s.y - 77, 102, 77, { key = i, image = "PlayerAbilityTimer", pickable = false }),
				{
					h("node", ui.at(-2, 47, 105, 22, { justify = "center", align = "center" }), {
						h(
							"text",
							{ style = "BombCountdownStyle", color = "#c11f21", wrap = false },
							string.format("%02d:%03d", secs, ms)
						),
					}),
				}
			)
		)
	end
	return h("node", ui.fill(), timers)
end

local function Hud(): Child
	local outcome = game.outcome()
	local result = outcome.result
	local paused = game.paused()
	return h("node", { w = "100%", h = "100%" }, {
		h(Strikes),
		h("node", { w = "100%", h = "100%", direction = "column", justify = "between" }, {
			h(Top),
			h("node", { justify = "between", align = "end" }, {
				h(BottomLeft),
				h(BottomRight),
			}),
		}),
		h(Hint),
		paused and outcome.phase == "playing" and h(Menus.Pause),
		result and outcome.phase == "end" and h(Menus.End, { result = result }),
		result and outcome.phase == "stats" and h(Menus.Stats, { result = result }),
	})
end

return Hud
