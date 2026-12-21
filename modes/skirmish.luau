--!strict
-- A multiplayer match as the original alpha starts one. The original game server set the start, not
-- the data; the alpha's Beginner's Guide ("Starting Units and Structures") lists it per faction:
--   EU:  1 supply center, 1 harvester, 1 construction unit (dozer)
--   APA: 1 supply center, 2 harvesters, 1 construction unit (crane)
--   GLA: 1 supply center, 4 workers (they both harvest and build)
-- There is no command center; building one is part of the game. Starting money isn't recorded
-- anywhere we have, so it stays at Generals' $10,000. Objects the level gives a start point (e.g.
-- smalltown's bunkers) are placed too.

-- Who plays, by default a 1v1 of EU against GLA; `CNC_PLAYERS` or a scenario's `--!players` line
-- asks for another lineup (see `lineup`).
local PLAYERS: { PlayerSpec } = lineup() or {
	{ faction = "eu", team = 1 },
	{ faction = "gla", team = 2 },
}
local STARTING_CREDITS = 10000
-- Harvesters and construction units per faction, from the Beginner's Guide.
type Loadout = { harvesters: number, builders: number }
local LOADOUT: { [string]: Loadout } = {
	eu = { harvesters = 1, builders = 1 },
	apa = { harvesters = 2, builders = 1 },
	gla = { harvesters = 0, builders = 4 },
}
-- The supply center stands this far from its resource node, toward the base.
local DEPOT_FROM_NODE = 47

local function yaw_toward(dx: number, dz: number): number
	return math.deg(math.atan2(-dx, -dz))
end

local function cheapest(list: { Blueprint }, pick: (Blueprint) -> boolean): Blueprint?
	local best: Blueprint? = nil
	for _, b in list do
		if b.art and b.cost > 0 and pick(b) and (not best or b.cost < best.cost) then
			best = b
		end
	end
	return best
end

for _, spec in PLAYERS do
	local team = add_player(spec)
	local faction: PlayableFaction = spec.faction
	set_credits(team, STARTING_CREDITS)
	local loadout = LOADOUT[faction] or LOADOUT.eu
	local all = blueprints(faction)

	-- The supply center goes by the resource node nearest the start point, toward the start,
	-- facing the node.
	local x, z = start(team)
	local node: Resource? = nil
	local best = math.huge
	for _, r in resources() do
		local d = (r.x - x) ^ 2 + (r.z - z) ^ 2
		if r.kind == "supply" and d < best then
			node, best = r, d
		end
	end
	assert(node, "no resource node near the start of " .. team)
	local n: Resource = node
	local dx, dz = x - n.x, z - n.z
	local len = math.sqrt(dx * dx + dz * dz)
	dx, dz = dx / len, dz / len
	local facing = yaw_toward(-dx, -dz)
	local sx, sz = n.x + dx * DEPOT_FROM_NODE, n.z + dz * DEPOT_FROM_NODE
	sx, sz = math.round(sx / 4) * 4, math.round(sz / 4) * 4
	local depot = cheapest(all, function(b)
		return b.kind == "structure" and b.type == "ResourceDepot"
	end)
	assert(depot, "no supply center for " .. faction)
	spawn(team, depot.def, sx, sz, facing, { clear = true })

	-- Harvesters from the supply center's build list, behind it.
	local harvester: string? = nil
	for _, name in depot.builds do
		local b = blueprint(name)
		if b and b.harvester then
			harvester = name
			break
		end
	end
	for i = 1, loadout.harvesters do
		if harvester ~= nil then
			local hx, hz = offset(sx, sz, facing, -24, (i - 1) * 10 - (loadout.harvesters - 1) * 5)
			spawn(team, harvester, hx, hz, facing)
		end
	end

	-- Construction units beside the supply center.
	-- A unit that builds structures: for GLA that's the worker squad, not its bare member.
	local builder = cheapest(all, function(b)
		return b.type == "Construction" and #b.builds > 0
	end)
	assert(builder, "no construction unit for " .. faction)
	for i = 1, loadout.builders do
		local bx, bz = offset(sx, sz, facing, -10, 28 + (i - 1) * 8)
		spawn(team, builder.def, bx, bz, facing)
	end

	for _, o in start_objects(team) do
		spawn(team, o.def, o.x, o.z, o.yaw)
	end
end
