--!strict
-- A Generals-style start for scenarios that need a base to work with: each side gets a command
-- center at its start point and the construction unit it builds, plus whatever the level gives
-- that start point, and $10,000. The original start is `skirmish`.

local PLAYERS: { PlayerSpec } = lineup() or {
	{ faction = "eu", team = 1 },
	{ faction = "gla", team = 2 },
}
local STARTING_CREDITS = 10000
local HQ_AHEAD = 50

-- The faction's cheapest buildable blueprint of a data unit type.
local function cheapest(faction: PlayableFaction, unit_type: string): Blueprint?
	local best: Blueprint? = nil
	for _, b in blueprints(faction) do
		if b.type == unit_type and b.art and b.cost > 0 and (not best or b.cost < best.cost) then
			best = b
		end
	end
	return best
end

for _, spec in PLAYERS do
	local team = add_player(spec)
	set_credits(team, STARTING_CREDITS)

	-- The start point is where the level aims the side's camera, beside the base's resource
	-- center; the command center goes in front of it, toward the map centre, on the 4 m build
	-- grid. It is turned to the start camera, as the structures are modelled to be seen (and as
	-- the horde map places its players' command centers), not toward the centre.
	local sx, sz, yaw = start(team)
	local x, z = offset(sx, sz, yaw, HQ_AHEAD, 0)
	x, z = math.round(x / 4) * 4, math.round(z / 4) * 4
	local facing = start_view(team)
	local hq = cheapest(spec.faction, "CommandCenter")
	assert(hq, "no command center for " .. spec.faction)
	spawn(team, hq.def, x, z, facing)

	for _, name in hq.builds do
		local b = blueprint(name)
		if b and b.type == "Construction" then
			local bx, bz = offset(x, z, yaw, 45, 25)
			spawn(team, b.def, bx, bz, facing)
			break
		end
	end

	for _, o in start_objects(team) do
		spawn(team, o.def, o.x, o.z, o.yaw)
	end
end
