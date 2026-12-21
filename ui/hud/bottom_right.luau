--!strict
-- Bottom right: the selection panel (one unit's card, a multi-selection, or a producer's build
-- queue), the 6x3 build grid with its tooltip, the idle-worker button and the strip of
-- production structures. After `bottomBarUI.layout`'s "Bottom right UI container"
-- (915,630 682x570) and the layouts it hosts.

local ui = require "@lib/ui"
local Tooltip = require "@hud/tooltip"
local OptionArt = require "@hud/option_art"

local TAG = "UI Container/Heads up display/Bottom right UI container"
-- Grid rows sit at these heights in the container; used rows are bottom-aligned.
local ROW_Y = { 297, 370, 442 }
local COL_X = { 0, 73, 146, 219, 292, 366 }
local GRID_X, GRID_BOTTOM = 245, 514

local M = {}

-- What clicking an option does; every kind but `evacuate` names its unit.
local function choose(production: ProductionPanel, o: BuildOption)
	local unit = o.unit
	if o.kind == "evacuate" then
		act.evacuate(production.id)
	elseif unit == nil then
		return
	elseif o.kind == "unit" then
		act.enqueue(production.id, unit)
	elseif o.kind == "structure" then
		act.place(production.id, unit)
	elseif o.kind == "research" then
		act.research(production.id, unit)
	elseif o.kind == "deploy" then
		act.deploy(production.id, unit)
	end
end

-- `BuildButton`: art, queued count, progress wipe and the state overlay.
type BuildButtonProps = {
	name: string,
	option: BuildOption,
	progress: number?,
	on_click: Handler,
	on_right_click: Handler,
	on_hover: Handler,
	on_leave: Handler,
}

local function BuildButton(props: BuildButtonProps): Child
	local o = props.option
	return h("node", {
		name = props.name,
		w = 72,
		h = 72,
		disabled = not o.enabled,
		on_click = props.on_click,
		on_right_click = props.on_right_click,
		on_hover = props.on_hover,
		on_leave = props.on_leave,
	}, {
		OptionArt({ option = o }),
		props.progress
			and h("node", ui.fill({ h = string.format("%.1f%%", (1 - props.progress) * 100), bg = "#000000a0" })),
		ui.states_overlay(),
		o.queued > 0 and h("node", ui.at(4, 3, 14, 16, { justify = "center", align = "center" }), {
			h(
				"text",
				{ style = "BuildButtonStyle", size = 11, color = "#ffffff", shadow = true, wrap = false },
				tostring(o.queued)
			),
		}),
	})
end

local function BuildGrid(): Child
	local production = game.production()
	local hovered, set_hovered = use_state(nil :: number?)
	if production == nil then
		return nil
	end
	local options = production.options
	local rows = math.min(3, math.ceil(#options / 6))
	if rows == 0 then
		return nil
	end
	local first = 4 - rows
	local buttons: { Child } = {}
	-- Scripts find buttons by name: units and structures by position, the rest by kind.
	local counts: { [string]: number } = {}
	for i, o in options do
		counts[o.kind] = (counts[o.kind] or 0) + 1
		local name = if o.kind == "unit" or o.kind == "structure" then "build_" .. i else `{o.kind}_{counts[o.kind]}`
		local r, c = first + (i - 1) // 6, (i - 1) % 6 + 1
		local head = production.queue[1]
		table.insert(
			buttons,
			h(
				"node",
				ui.at(COL_X[c], ROW_Y[r] - 299, 72, 72, {
					key = o.unit,
					tag = TAG .. "/Ability Grid/Button Container/Ability Button Proxy " .. ((r - 1) * 6 + c),
				}),
				{
					h(BuildButton, {
						name = name,
						option = o,
						progress = if head and head.unit == o.unit then production.progress else o.progress,
						on_click = function()
							choose(production, o)
						end,
						on_right_click = function()
							-- Cancels the last queued one of this unit.
							for j = #production.queue, 1, -1 do
								if production.queue[j].unit == o.unit then
									act.cancel(production.id, production.queue[j].index)
									return
								end
							end
						end,
						on_hover = function()
							set_hovered(i)
						end,
						on_leave = function()
							set_hovered(function(cur)
								return if cur == i then nil else cur
							end)
						end,
					}),
				}
			)
		)
	end
	local tip = hovered and options[hovered]
	local bg_top = GRID_BOTTOM - rows * 72 - 299
	return h("node", ui.at(GRID_X, 299, 440, 215, { tag = TAG .. "/Ability Grid" }), {
		h("image", ui.at(0, math.max(0, bg_top), 440, math.min(215, rows * 72), { image = "buildBG", mode = "tile" })),
		h("node", ui.fill(), buttons),
		tip and h("node", { position = "absolute", left = 0, bottom = rows * 72 + 83, w = 440 }, {
			h(Tooltip.Build, { option = tip }),
		}),
	})
end

-- `selectQueueButton` in the strip: the structure's production art with its queue count, the
-- remaining-time wipe, and the PB_ES_States overlay (frames 0-2 normal/hover/pressed, 3-5 the
-- same while selected).
local function ProducerButton(props: { index: number, producer: Producer }): Child
	local p = props.producer
	local states = if p.selected then { 3, 3, 4, 5 } else { 0, 0, 1, 2 }
	return h("node", {
		name = "producer_" .. props.index,
		w = 70,
		h = 46,
		on_click = function()
			act.select({ p.id })
		end,
	}, {
		h("unit_icon", ui.fill_icon({ unit = p.def, variant = "production" })),
		ui.progress_shade(p.progress),
		h("image", ui.fill({ image = "PB_ES_States", frames = 6, states = states })),
		p.queued > 0 and h("node", ui.at(44, 1, 24, 18, { justify = "end", align = "center" }), {
			h(
				"text",
				{ style = "BuildShortcutButtonCountStyle", color = "#ffffff", shadow = true, wrap = false },
				tostring(p.queued)
			),
		}),
	})
end

local function ProducerStrip(): Child
	local producers = game.producers()
	local slots: { Child } = {}
	for i = 1, 6 do
		local p = producers[i]
		table.insert(
			slots,
			h("node", { key = i, w = 70, h = 46, tag = TAG .. "/Build Queue Select/Production " .. i }, {
				p and h(ProducerButton, { key = p.id, index = i, producer = p }),
			})
		)
	end
	return h(
		"image",
		ui.at(GRID_X, 518, 440, 48, {
			image = "buildBG",
			mode = "tile",
			padding = { left = 3, top = 1 },
			gap = 3,
			tag = TAG .. "/Build Queue Select",
		}),
		slots
	)
end

-- `buildQueueLayout` (211x271): the factory's art over its pentagon plate, the unit in
-- production with its training bar, and the eight queue slots after it.
local function BuildQueue(props: { production: ProductionPanel }): Child
	local production = props.production
	local queue = production.queue
	local head = queue[1]
	local cells: { Child } = {}
	for n = 2, 9 do
		local col, row = (n - 2) % 4, (n - 2) // 4
		local entry = queue[n]
		local x, y = 4.8 + 51 * col, 169.8 + 51 * row
		table.insert(
			cells,
			h("node", ui.at(x - 1, y - 3, 52, 52, { key = "n" .. n, justify = "center", align = "center" }), {
				h("text", { style = "BuildQueueOverlayTextStyle", color = "#666666", wrap = false }, tostring(n)),
			})
		)
		if entry then
			table.insert(
				cells,
				h(
					"node",
					ui.at(x, y, 50, 49, {
						key = "q" .. n,
						name = "queue_" .. n,
						on_click = function()
							act.cancel(production.id, entry.index)
						end,
					}),
					{
						OptionArt({ option = { unit = entry.unit, icon = entry.icon, enabled = true, locked = false } }),
						ui.states_overlay(),
					}
				)
			)
		end
	end
	return h("node", { w = 211, h = 271, tag = TAG .. "/Build Queue Display Container/Proxy Window" }, {
		h("image", ui.fill({ image = "buildQBG" })),
		h("unit_icon", ui.at_icon(35, -33, 152, 141, { unit = production.def, variant = "portrait" })),
		head and h(
			"node",
			ui.at(5, 86, 82, 82, {
				name = "queue_1",
				on_click = function()
					act.cancel(production.id, 0)
				end,
			}),
			{
				OptionArt({ option = { unit = head.unit, icon = head.icon, enabled = true, locked = false } }),
				ui.states_overlay(),
			}
		),
		head and h("node", ui.at(99, 111, 96, 20, { bg = "#434343" }), {
			h("node", {
				name = "training",
				w = string.format("%.1f%%", (production.progress or 0) * 100),
				h = "100%",
				bg = "#a1eef6",
			}),
		}),
		head and h("node", ui.at(97, 141, 105, 20, { align = "center" }), {
			h(
				"text",
				{ style = "TrainingTextStyle", color = "#ffffff", wrap = false },
				loc("HUD_BuildQueue_Status", "Training")
			),
		}),
		h("node", ui.fill(), cells),
	})
end

-- `combatUnitDetailLayout` (216x190): the unit's portrait, health and name.
local function UnitCard(props: { unit: UnitCard }): Child
	local u = props.unit
	local status = if u.building
		then string.format("%d%%", math.floor(u.building * 100))
		else string.format("%d/%d", u.hp, u.max_hp)
	return h("node", { w = 216, h = 190, tag = TAG .. "/Single Selection Container/Proxy Window" }, {
		h("unit_icon", ui.at_icon(-17, -56, 251, 232, { unit = u.def, variant = "portrait" })),
		h("image", ui.at(1, 119, 94, 22, { image = "buildBG", mode = "tile", justify = "center", align = "center" }), {
			h(
				"text",
				{ name = "unit_health", style = "CombatUnitHealthStyle", color = "#04e377", wrap = false },
				status
			),
		}),
		h("image", ui.at(1, 145, 216, 47, { image = "buildBG", mode = "tile" })),
		h("node", ui.at(4, 148, 211, 42, { align = "end" }), {
			h(
				"text",
				{ name = "unit_name", style = "ProductionUnitNameStyle", color = "#ffffff", wrap = false },
				u.name
			),
		}),
	})
end

-- A unit in the multi-selection grid: one selected, one in a tunnel network (leaving at `exit`),
-- or one inside a garrison or transport.
type Cell = {
	id: number,
	def: string,
	hp: number,
	max_hp: number,
	exit: number?,
	inside: boolean?,
}

-- `SelectionButton` (39x41 cells of `unitSelectionLayout`): icon, health bar and overlay.
local function SelectionButton(props: { index: number, unit: Cell }): Child
	local u = props.unit
	local health = if u.max_hp > 0 then math.clamp(u.hp / u.max_hp, 0, 1) else 1
	return h("node", {
		name = "selected_" .. props.index,
		w = 39,
		h = 41,
		on_click = function()
			local exit = u.exit
			if u.inside then
				return
			elseif exit then
				act.exit_tunnel(u.id, exit)
			else
				act.select({ u.id })
			end
		end,
		on_double_click = if u.exit or u.inside
			then nil
			else function()
				act.select_type(u.def)
			end,
	}, {
		h("unit_icon", ui.fill_icon({ unit = u.def, variant = "selection" })),
		h("node", ui.at(1, 35, 37, 3, { bg = "#a0a0a0" }), {
			h("node", {
				w = string.format("%.1f%%", health * 100),
				h = "100%",
				bg = if health > 0.5 then "#00ff00" elseif health > 0.25 then "#ffd800" else "#ff2020",
			}),
		}),
		h("image", ui.fill({ image = "PB_ES_States", frames = 6, states = { 0, 0, 1, 2 } })),
	})
end

local CELL_X = { 0, 40, 78, 116, 154, 192 }

local function MultiSelection(props: { units: { Cell } }): Child
	local cells: { Child } = {}
	for i, u in props.units do
		if i > 18 then
			break
		end
		local c, r = (i - 1) % 6 + 1, (i - 1) // 6
		table.insert(
			cells,
			h("node", ui.at(CELL_X[c] + (if r > 0 and c == 1 then 2 else 0), 40 * r, 39, 41, { key = u.id }), {
				h(SelectionButton, { index = i, unit = u }),
			})
		)
	end
	return h(
		"image",
		{ image = "selectioLayout", w = 234, h = 122, tag = TAG .. "/Multi-selection container/Proxy Window" },
		cells
	)
end

-- The left part of the panel: whichever of the three alternatives applies.
local function SelectionPanel(): Child
	local selection = game.selection()
	local production = game.production()
	-- A producer shows its queue while it has one; otherwise it's a unit like any other.
	if production and production.mode == "enqueue" and #production.queue > 0 then
		return h("node", ui.at(29, 293, 211, 271), { h(BuildQueue, { production = production }) })
	elseif selection.kind == "single" and selection.tunnel then
		-- A tunnel lists the units in its network; clicking one lets it out here.
		local units: { Cell } = {}
		for _, u in selection.tunnel do
			table.insert(units, { id = u.id, def = u.def, hp = 1, max_hp = 1, exit = selection.unit.id })
		end
		return h("node", ui.at(6, 444, 234, 122), { h(MultiSelection, { units = units }) })
	elseif selection.kind == "single" and selection.unit.contents then
		-- A garrison or transport lists who is inside.
		local units: { Cell } = {}
		for _, u in selection.unit.contents do
			table.insert(units, { id = u.id, def = u.def, hp = 1, max_hp = 1, inside = true })
		end
		return h("node", ui.at(6, 444, 234, 122), { h(MultiSelection, { units = units }) })
	elseif selection.kind == "single" then
		return h("node", ui.at(22, 374, 218, 190), { h(UnitCard, { key = selection.unit.id, unit = selection.unit }) })
	elseif selection.kind == "multi" then
		local units: { Cell } = {}
		for _, u in selection.units do
			table.insert(units, { id = u.id, def = u.def, hp = u.hp, max_hp = u.max_hp })
		end
		return h("node", ui.at(6, 444, 234, 122), { h(MultiSelection, { units = units }) })
	end
	return nil
end

-- `SelectIdleWorkerLayout` (75x65) over the grid's top right: idle builders and their count.
local function IdleWorkers(): Child
	local idle = game.idle()
	local production = game.production()
	if idle == nil then
		return nil
	end
	local rows = if production then math.min(3, math.ceil(#production.options / 6)) else 0
	local top = GRID_BOTTOM - rows * 72 - 69
	return h(
		"node",
		ui.at(GRID_X + 440 - 79, top, 75, 65, {
			name = "idle_workers",
			on_click = function()
				act.select_idle()
			end,
		}),
		{
			h("image", ui.fill({ image = "buildBG", mode = "tile" })),
			h("unit_icon", ui.at_icon(5, 0, 65, 65, { unit = idle.def, variant = "idle" })),
			ui.states_overlay(),
			h("node", ui.at(0, 43, 68, 15, { justify = "end", align = "center" }), {
				h("text", { style = "DefaultStyle", color = "#ed0400", wrap = false }, tostring(idle.count)),
			}),
		}
	)
end

local function BottomRight(): Child
	return h("node", { w = 682, h = 570, margin = { right = 3 }, tag = TAG }, {
		h(SelectionPanel),
		h(BuildGrid),
		h(IdleWorkers),
		h(ProducerStrip),
	})
end

M.BottomRight = BottomRight
return M
