--!strict
-- The art of a build grid option or queue entry.

local ui = require "@lib/ui"

-- What the art depends on; a build option has it all.
export type Art = {
	unit: string?,
	icon: string?,
	enabled: boolean,
	locked: boolean,
	state: ResearchStatus?,
}

-- An option's art: an upgrade's or order's own icon, else the unit's build button (its
-- silhouette while locked), greyed while it can't be bought.
local function OptionArt(props: { option: Art }): Child
	local o = props.option
	local tint = if o.enabled or o.locked or o.state == "researched" then nil else "#8a8a8a"
	if o.icon then
		return h("image", ui.fill({ image = o.icon, tint = if o.state == "researched" then "#7a9a7a" else tint }))
	end
	if o.unit == nil then
		return nil
	end
	return h(
		"unit_icon",
		ui.fill_icon({ unit = o.unit, variant = if o.locked then "build_inactive" else "build", tint = tint })
	)
end

return OptionArt
