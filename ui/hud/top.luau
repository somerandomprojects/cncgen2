--!strict
-- Top of the screen: menu and taunt buttons (top left) and the team display with the match
-- timer (top centre). After `bottomBarUI.layout` and `teamIconLayout.layout`.

local ui = require "@lib/ui"

local TAG = "UI Container/Heads up display"

local function MenuButtons(): Child
	return h("node", { w = 203, h = 51, tag = TAG .. "/Top Left UI Container" }, {
		-- Menu Button (4,4) 113x31: the MenuButtonStates strip with the localised caption.
		h("node", {
			name = "menu",
			tag = TAG .. "/Top Left UI Container/Menu Button Container/Menu Button",
			w = 113,
			h = 31,
			margin = { left = 4, top = 4 },
			justify = "center",
			align = "center",
			on_click = function()
				act.pause()
			end,
		}, {
			h("image", ui.fill({ image = "MenuButtonStates", frames = 4 })),
			h("text", { style = "MenuButtonStyle", color = "#818e9d", wrap = false }, loc("HUD_MenuButton", "MENU")),
		}),
		-- Taunt Button (121,0) 78x50.
		h("image", {
			name = "taunt",
			tag = TAG .. "/Top Left UI Container/Taunt Button Container/Taunt Button",
			image = "TauntButtonStates",
			frames = 4,
			w = 78,
			h = 50,
			margin = { left = 4 },
			on_click = function()
				act.taunt()
			end,
		}),
	})
end

-- `teamIconLayout` (80.8x85.6) as laid out inside a 69x76.7 team display proxy: drawn at its
-- authored size and scaled into the proxy, like the original's scaling layout does.
local function TeamIcon(props: { side: TeamSide, name: string }): Child
	local side = props.side
	local stars = {}
	for i = 1, 5 do
		-- Stars stack upwards from the bottom of the column, one per general rank.
		table.insert(
			stars,
			h("image", ui.at(-0.8, 73.8 - 13 * (i - 1), 14, 13, { image = "LevelStar", visible = i <= side.rank }))
		)
	end
	local sw = side.superweapon
	return h("node", {
		position = "absolute",
		left = (69 - 80.8) / 2,
		top = (76.7 - 85.6) / 2,
		w = 80.8,
		h = 85.6,
		scale = { 69 / 80.8, 76.7 / 85.6 },
	}, {
		-- Bottom to top, as UTFWin draws a window's later children under its earlier ones.
		sw and h("image", ui.at(15, 62, 77, 54, { image = "SWtimerBG" })),
		h("image", ui.at(-4.3, 13.2, 80, 77, { image = "GeneralsStarsBG" })),
		side.portrait and h("image", ui.at(14.2, 11.2, 78, 79, { image = side.portrait })),
		sw and h("node", ui.at(25, 96, 57, 14.6, { justify = "center", align = "center" }), {
			h(
				"text",
				{ style = "SuperWeaponCountdownStyle", wrap = false, name = props.name .. "_superweapon" },
				ui.clock(sw):sub(3)
			),
		}),
		-- The "House color" bar: the player's colour at the layout's 0xe6 alpha.
		h("node", ui.at(16.2, 84.8, 74.5, 3.9, { bg = side.color .. "e6" })),
		h("node", ui.at(0, 0, 14, 90), stars),
		h("image", ui.at(-9.3, 0.2, 30, 23, { image = side.faction .. "_sm" })),
	})
end

-- The four slots on each side, nearest the timer first: Ally Proxy 1..4 at x 650, 557, 463 and
-- 370, Enemy Proxy 1..4 at 878.5, 972.5, 1067.5 and 1161.5 (each 69x76.7), relative to their
-- containers at 365 and 873.
local ALLY_SLOTS = { 285, 192, 98, 5 }
local ENEMY_SLOTS = { 5.5, 99.5, 194.5, 288.5 }

local function Slots(
	props: { sides: { TeamSide }, xs: { number }, top: number, path: string, proxy: string, name: string }
): Child
	local slots: { Child } = {}
	for i, side in props.sides do
		local x = props.xs[i]
		if x then
			table.insert(
				slots,
				h("node", ui.at(x, props.top, 69, 76.7, { key = i, tag = `{props.path}/{props.proxy} {i}` }), {
					h(TeamIcon, { side = side, name = if i == 1 then props.name else `{props.name}{i}` }),
				})
			)
		end
	end
	return h("node", { position = "absolute", left = 0, top = 0, w = "100%", h = "100%" }, slots)
end

-- Allies, the timer and enemies across the top centre (946x100 at x 327).
local function TeamDisplay(): Child
	local teams = game.teams()
	local clock = game.clock()
	local path = TAG .. "/Ally/Team display"
	return h("node", { w = 946, h = 100, tag = path }, {
		-- Allies (365,0) 360 wide: our general in the slot nearest the timer, our allies outward.
		h("node", { w = 360, h = 78.5, margin = { left = 38 }, tag = path .. "/Allies" }, {
			h(Slots, {
				sides = teams.allies,
				xs = ALLY_SLOTS,
				top = 3.9,
				path = path .. "/Allies",
				proxy = "Ally Proxy",
				name = "ally",
			}),
		}),
		-- Timer (737,11) 128x33 with its plate (740,15) 121x25.
		h("node", { w = 128, h = 33, margin = { left = 12, top = 11 }, tag = path .. "/Timer" }, {
			h(
				"image",
				ui.at(3, 4, 121, 25, {
					image = "timerBG",
					mode = "tile",
					justify = "center",
					align = "center",
					tag = path .. "/Timer/Window",
				}),
				{
					h("text", { name = "timer", style = "TimerStyle", wrap = false }, ui.clock(clock)),
				}
			),
		}),
		-- Enemies (873,0) 354 wide.
		h("node", { w = 354, h = 78, margin = { left = 8 }, tag = path .. "/Enemies" }, {
			h(Slots, {
				sides = teams.enemies,
				xs = ENEMY_SLOTS,
				top = 2,
				path = path .. "/Enemies",
				proxy = "Enemy Proxy",
				name = "enemy",
			}),
		}),
	})
end

local function Top(): Child
	return h("node", { align = "start" }, {
		h("node", { grow = 1, basis = 0 }, { h(MenuButtons) }),
		h(TeamDisplay),
		h("node", { grow = 1, basis = 0 }),
	})
end

return Top
