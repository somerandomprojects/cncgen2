--!strict
-- Tooltips: `buildButtonTooltip.layout` for build options and `standardAbilityButtonTooltip.layout`
-- for general powers. Both sit on the tiled `buildBG` hatch inside a thin frame; their heights
-- follow their text.

local ui = require "@lib/ui"
local OptionArt = require "@hud/option_art"

local M = {}

local FRAME = "#bbc3d566"

type FrameProps = {
	name: string,
	w: number,
	position: Position?,
	left: number?,
	bottom: number?,
	padding: Edges?,
	gap: number?,
	children: Child?,
}

local function Frame(props: FrameProps): Child
	return h("image", {
		image = "buildBG",
		mode = "tile",
		direction = "column",
		border = 2,
		border_color = FRAME,
		global_z = 50,
		pickable = false,
		name = props.name,
		w = props.w,
		position = props.position,
		left = props.left,
		bottom = props.bottom,
		padding = props.padding,
		gap = props.gap,
	}, props.children)
end

local function seconds(n: number): string
	return string.format("%.2f", n)
end

-- Build option tooltip: icon, name and build time; cost (and power) at the right; then the
-- description, and what's missing in red. 440 wide, like the "Ability Grid Tooltip Proxy".
function M.Build(props: { option: BuildOption }): Child
	local o = props.option
	local affordable = o.enabled or o.locked
	local lines = {
		h("node", { key = "top", h = 84, padding = { left = 8, top = 6 } }, {
			h("node", { w = 80, h = 80, bg = "#0000007f" }, {
				OptionArt({ option = o }),
			}),
			h("node", { direction = "column", grow = 1, padding = { left = 14, top = 4 }, gap = 4 }, {
				h(
					"text",
					{ style = "BuildButtonTooltipNameStyle", color = "#ffffff", wrap = false, name = "tooltip_name" },
					o.name
				),
				o.time and h(
					"text",
					{ style = "BuildButtonTooltipBuildTimeStyle", wrap = false },
					string.format("Build Time: %s seconds", seconds(o.time))
				),
				o.scope and h("text", { style = "BuildButtonTooltipHotkeyStyle", wrap = false }, o.scope),
				o.mana and h(
					"text",
					{ style = "BuildButtonTooltipHotkeyStyle", wrap = false },
					string.format("Mana: %d", o.mana)
				),
				o.capacity and h(
					"text",
					{ style = "BuildButtonTooltipHotkeyStyle", wrap = false },
					string.format("Occupants: %d/%d", o.occupants or 0, o.capacity)
				),
			}),
			h("node", { direction = "column", align = "end", padding = { right = 14, top = 40 }, gap = 3 }, {
				o.cost and h("node", { align = "center", gap = 4 }, {
					h("text", {
						style = "BuildButtonTooltipCostStyle",
						color = if affordable then "#5ee05e" else "#ff2a2a",
						wrap = false,
						name = "tooltip_cost",
					}, ui.thousands(o.cost)),
					h("image", { image = "costIconGold", w = 14, h = 14 }),
				}),
				o.power and h("node", { align = "center", gap = 4 }, {
					h("text", {
						style = "BuildButtonTooltipCostStyle",
						color = if o.power < 0 then "#ffd23c" else "#5ee05e",
						wrap = false,
					}, tostring(o.power)),
					h("image", { image = "IconPower", w = 9, h = 14 }),
				}),
			}),
		}),
		h(
			"node",
			{ key = "desc", direction = "column", padding = { left = 8, right = 10, top = 6, bottom = 10 }, gap = 4 },
			{
				o.description ~= ""
					and h("text", { style = "BuildButtonTooltipDescriptionStyle", color = "#fffb01" }, o.description),
				o.reason and h(
					"text",
					{ style = "BuildButtonTitleTextStyle", color = "#ff2a2a", name = "tooltip_reason" },
					o.reason
				),
			}
		),
	}
	return h(Frame, { w = 440, name = "build_tooltip" }, lines)
end

-- General power tooltip (290 wide): name, rank or recharge status, description.
function M.Power(props: { power: PowerSlot }): Child
	local p = props.power
	-- Anchored over the minimap like the layout's "Tooltip proxy" (3,602)-(310,865), measured from
	-- the power slot this tooltip belongs to (491 + 69 i, 1091).
	return h(Frame, {
		position = "absolute",
		left = 3 - (491 + 69 * p.index),
		bottom = 1155 - 865,
		w = 290,
		padding = { left = 11, right = 11, top = 13, bottom = 10 },
		gap = 6,
		name = "power_tooltip",
	}, {
		h("text", { style = "TooltipNameStyle", color = "#ffffff" }, p.name),
		p.reason and h(
			"text",
			{ style = "BuildButtonTooltipHotkeyStyle", color = if p.ready then "#ffffff" else "#ff2a2a" },
			p.reason
		),
		p.description ~= "" and h("text", { style = "TooltipDescriptionStyle", color = "#fffb01" }, p.description),
	})
end

return M
