--!strict
--!mode sandbox
-- Walks the HUD through its screens and states, capturing each: idle, a producer's grid and
-- queue, button hover/press, tooltips, single and multi selection, a builder's grid, control
-- groups, power slots, the pause menu, and the end of the match with its statistics.
-- Run from a scratch directory; captures go to `shots/hud/`.

local out = "shots/hud/"
local function shot(name: string)
	frames(3)
	screenshot(out .. name .. ".png")
	frames(2)
end

local function mine(filter: UnitFilter): { UnitInfo }
	filter.player = "player"
	return units(filter)
end

local function first(list: { UnitInfo }, pred: (UnitInfo) -> boolean): UnitInfo?
	for _, u in list do
		if pred(u) then
			return u
		end
	end
	return nil
end

wait(2)
shot "01_idle"

-- A production structure: build grid, empty queue panel, its strip entry selected.
local producer = first(mine({ structure = true }), function(u)
	return u.producer and string.find(u.def, "warfactory") ~= nil
end) or first(mine({ structure = true }), function(u)
	return u.producer
end)
assert(producer, "no production structure")
select(producer.id)
wait(0.5)
shot "02_producer"

-- Hover, tooltip and pressed state on the first build button.
ui("hover", "build_1")
wait(0.3)
shot "03_build_hover_tooltip"
ui("press", "build_1")
shot "04_build_pressed"
ui("release", "build_1")
ui("leave", "build_1")

-- Queue several units through the grid and watch the first one build.
ui("click", "build_1")
ui("click", "build_1")
ui("click", "build_2")
wait(0.2)
ui("click", "build_1")
wait(3)
shot "05_queue_progress"
ui("hover", "queue_2")
shot "06_queue_hover"
ui("leave", "queue_2")

-- Control groups and the strip.
local army: { number } = {}
for _, u in mine({ structure = false }) do
	if not u.builder then
		table.insert(army, u.id)
	end
end
group(0, { army[1], army[2] })
group(1, army)
group(4, { producer.id })

-- Multi selection, then one unit.
select(army)
wait(0.3)
shot "07_multi"
ui("hover", "selected_2")
shot "08_multi_hover"
ui("leave", "selected_2")
select(army[1])
wait(0.3)
shot "09_single"

-- A builder: the grid places structures.
local builder = first(mine({ structure = false }), function(u)
	return u.builder
end)
if builder then
	select(builder.id)
	wait(0.3)
	shot "10_builder"
	ui("hover", "build_3")
	wait(0.2)
	shot "11_builder_tooltip"
	ui("leave", "build_3")
end

-- Power slots: hover the first for its tooltip, then a locked one.
ui("hover", "power_0")
wait(0.2)
shot "12_power_tooltip"
ui("leave", "power_0")
ui("hover", "power_2")
wait(0.2)
shot "13_power_locked_tooltip"
ui("leave", "power_2")

-- Pause menu, its hover state and the surrender confirmation.
ui("click", "menu")
frames(5)
shot "14_pause"
ui("hover", "surrender")
shot "15_pause_hover"
ui("click", "surrender")
frames(3)
shot "16_surrender_confirm"
ui("click", "confirm_surrender")
frames(10)
shot "17_end_fading"
wait(4)
shot "18_end"
ui("click", "end_screen")
frames(5)
shot "19_stats"
ui("hover", "restart")
shot "20_stats_hover"
quit()
