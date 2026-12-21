--!strict
-- Bottom left: the minimap with the resource bar, and the general's block (portrait, control
-- groups, power slots, experience bar). After `bottomBarUI.layout`'s "Bottom left UI container"
-- (0,790 900x410).

local ui = require "@lib/ui"
local Tooltip = require "@hud/tooltip"

local TAG = "UI Container/Heads up display/Bottom left UI container"
local MM = TAG .. "/Minimap Display"
local GENERAL = TAG .. "/General Information Container"

-- A small art button with the shared state overlay (house colour toggle, ping).
local function ArtButton(
	props: { name: string, tag: string, image: string, w: number, h: number, on_click: Handler? }
): Child
	return h(
		"node",
		{ name = props.name, tag = props.tag, w = props.w, h = props.h, button = true, on_click = props.on_click },
		{
			h("image", ui.fill({ image = props.image })),
			ui.states_overlay(),
		}
	)
end

-- Power and credits along the top of the minimap (y 877..909): between the house colour toggle
-- and the ping button, centred as the game lays them out (footage), the power icon and
-- `used/produced`, the divider, then the yellow `DollarSign` and the credits.
local function Resources(): Child
	local power = game.power()
	local credits = game.credits()
	local path = MM .. "/Resource Display Container"
	-- `HUD_ResourcesGold` is "${0:d}"; the dollar is drawn as art, so only the amount is text.
	local amount = ui.fmt(string.gsub(loc("HUD_ResourcesGold", "${0:d}"), "^%$", ""), ui.money(credits))
	return h("node", { w = 310, h = 32 }, {
		h("node", ui.at(0, 0.5, 309.5, 30, { bg = "#1010108c" })),
		h("node", ui.at(3, 4, 25, 24), {
			h(ArtButton, {
				name = "house_color",
				tag = MM .. "/House Color Toggle/House Color Toggle Button",
				image = "HouseColor_HC",
				w = 25,
				h = 24,
			}),
		}),
		h("node", ui.at(36, 0, 240, 32, { tag = path, justify = "center", align = "center" }), {
			h("image", { image = "StructurePowerIcon", w = 11, h = 19, margin = { right = 3 } }),
			h("text", {
				name = "power",
				style = "PowerTextStyle",
				color = if power.low then "#ff3020" else "#00fd77",
				wrap = false,
			}, ui.fmt(loc("HUD_ResourcesAPAStructurePower", "{0:d}/{1:d}"), power.used, power.produced)),
			h(
				"image",
				{ image = "Divider1", w = 27.5, h = 28.6, margin = { left = 12, right = 12 }, tag = path .. "/Window" }
			),
			h("image", { image = "DollarSign", w = 11, h = 16, margin = { right = 4 } }),
			h("text", { name = "credits", style = "ResourceDisplayStyle", color = "#00fd77", wrap = false }, amount),
		}),
		h("node", ui.at(279, 0, 31, 31), {
			h(ArtButton, { name = "ping", tag = MM .. "/Player Ping Button", image = "mapPing", w = 31, h = 31 }),
		}),
	})
end

local function Minimap(): Child
	return h("image", {
		image = "generalsPowerContainer",
		mode = "tile",
		w = 310,
		h = 325,
		direction = "column",
		margin = { top = 87 },
		tag = MM,
	}, {
		h(Resources),
		h("node", {
			w = 310,
			h = 290,
			margin = { top = -1 },
			justify = "center",
			align = "center",
			tag = MM .. "/Minimap container",
		}, {
			h("minimap", { w = 290, h = 290, block = true, tag = MM .. "/Minimap container/Mini Map" }),
		}),
	})
end

-- One control group tab (42x52): its first unit's art and count when set, else the empty tab.
local function Group(props: { group: Group }): Child
	local g = props.group
	local number = if g.index == 9 then "0" else tostring(g.index + 1)
	-- Set groups have a unit to show.
	local def = if g.count > 0 then g.def else nil
	local set = def ~= nil
	return h("node", {
		name = "group_" .. number,
		tag = GENERAL .. "/Control Group Icons/Window/Group " .. (g.index + 1),
		w = 42,
		h = 52,
		on_click = if set
			then function()
				act.select_group(g.index)
			end
			else nil,
	}, {
		if def
			then h("unit_icon", ui.fill_icon({ unit = def, variant = "group" }))
			else h("image", ui.at(0, 40, 42, 13, { image = "ctrlBG", mode = "tile" })),
		set and ui.states_overlay(),
		set and h("node", ui.at(3, 2, 20, 12), {
			h("text", { style = "ControlGroupUnitCountStyle", wrap = false, shadow = true }, tostring(g.count)),
		}),
		h("node", ui.at(0, 40, 42, 13, { justify = "center", align = "center" }), {
			h(
				"text",
				{ style = "ControlGroupNumberStyle", color = if set then "#ffffff" else "#6d7178", wrap = false },
				number
			),
		}),
	})
end

local function Groups(): Child
	local groups = game.groups()
	local tabs: { Child } = {}
	for _, g in groups do
		table.insert(tabs, h(Group, { key = g.index, group = g }))
	end
	return h("node", {
		w = 438,
		h = 52,
		direction = "column",
		margin = { left = 1, top = -1 },
		tag = GENERAL .. "/Control Group Icons/Window",
	}, {
		h("node", { gap = 2, margin = { left = 17 } }, tabs),
		h("node", { w = 438, h = 2.5, margin = { left = 17, top = -1.5 }, bg = "#03030392" }),
	})
end

-- `playerAbilityButton`: the power's art (greyed while unavailable), its recharge and the state overlay.
local function PowerSlot(props: { power: PowerSlot }): Child
	local p = props.power
	local tip, set_tip = use_state(false)
	local shade = if not p.ready and p.cooldown > 0 then p.cooldown / p.recharge else nil
	return h("node", {
		name = "power_" .. p.index,
		w = 64,
		h = 64,
		disabled = not p.ready,
		on_click = function()
			act.power(p.index)
		end,
		on_hover = function()
			set_tip(true)
		end,
		on_leave = function()
			set_tip(false)
		end,
	}, {
		h("image", ui.fill({ image = if p.ready or not p.icon_disabled then p.icon else p.icon_disabled })),
		shade and h("node", ui.fill({ h = string.format("%.1f%%", math.clamp(shade, 0, 1) * 100), bg = "#00000099" })),
		p.cooldown > 0 and h("node", ui.fill({ justify = "center", align = "center" }), {
			h(
				"text",
				{ style = "PlayerPowerStyle", color = "#ffffff", shadow = true, wrap = false },
				ui.clock(p.cooldown):sub(3)
			),
		}),
		h("image", ui.fill({ image = "ImageButtonStates", frames = 4, frame = if p.targeting then 3 else nil })),
		tip and h(Tooltip.Power, { power = p }),
	})
end

local function Powers(): Child
	local powers = game.powers()
	local slots: { Child } = {}
	for i = 1, 6 do
		local p = powers[i]
		local tag = GENERAL
			.. "/General Power Container/"
			.. (if i == 1 then "Player Ability Proxy 1" else "Power Proxy " .. i)
		table.insert(
			slots,
			h("image", { key = i, image = "PlayerPowerBG_empty", w = 64, h = 64, tag = tag }, {
				p and h(PowerSlot, { power = p }),
			})
		)
	end
	return h("image", {
		image = "generalsPowerContainer",
		w = 438,
		h = 90,
		margin = { left = 17, top = 2 },
		padding = 14,
		gap = 5,
		tag = GENERAL .. "/General Power Container",
	}, slots)
end

local function Experience(): Child
	local general = game.general()
	return h(
		"image",
		{ image = "expBarBG", w = 438, h = 26, margin = { left = 17, top = 4 }, tag = GENERAL .. "/Experience bar" },
		{
			h("node", ui.at(3, 3, 62.8, 20.2, { bg = "#fae204" })),
			h("node", ui.at(63.5, 3, 371.5, 20, { tag = GENERAL .. "/Experience bar/Experience progress" }), {
				h(
					"node",
					{ name = "xp", w = string.format("%.1f%%", general.progress * 100), h = "100%", bg = "#fae204" }
				),
			}),
			h("image", ui.at(4, 4, 30.8, 18, { image = "expStar" })),
			h("node", ui.at(40, -3, 40, 32, { align = "center", tag = GENERAL .. "/Experience bar/General Rank" }), {
				h(
					"text",
					{ name = "rank", style = "ExperiencePointsTextStyle", color = "#000000", wrap = false },
					tostring(general.rank)
				),
			}),
		}
	)
end

local function General(): Child
	local general = game.general()
	return h("node", { w = 580, h = 210, margin = { left = 7, top = 200 }, tag = GENERAL }, {
		general.portrait
			and h("image", ui.at(-4, 2, 247, 210, { image = general.portrait, tag = GENERAL .. "/GeneralPortrait" })),
		h("node", ui.at(143, 0, 455, 210, { direction = "column" }), {
			h("node", { h = 34 }),
			h(Groups),
			h(Powers),
			h(Experience),
		}),
	})
end

local function BottomLeft(): Child
	return h("node", { w = 900, h = 410, align = "start", tag = TAG }, {
		h(Minimap),
		h(General),
	})
end

return BottomLeft
