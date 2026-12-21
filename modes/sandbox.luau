--!strict
-- A test bed with a bit of everything, for scenarios and trying things out: each side gets a
-- command center, war factory, airfield full of planes, bunker, supply center with two
-- harvesters by the nearest resource node, its construction unit, an army of every armed ground
-- vehicle and helicopter it can build, and an infantry squad. None of this comes from the data.

local PLAYERS: { PlayerSpec } = lineup() or {
	{ faction = "eu", team = 1 },
	{ faction = "gla", team = 2 },
}
local STARTING_CREDITS = 10000
local HARVESTERS = 2

local function yaw_toward(dx: number, dz: number): number
	return math.deg(math.atan2(-dx, -dz))
end

local function cheapest(list: { Blueprint }, pick: (Blueprint) -> boolean): Blueprint?
	local best: Blueprint? = nil
	for _, b in list do
		if b.art and pick(b) and (not best or b.cost < best.cost) then
			best = b
		end
	end
	return best
end

for _, spec in PLAYERS do
	local team = add_player(spec)
	local faction: PlayableFaction = spec.faction
	set_credits(team, STARTING_CREDITS)

	local all = blueprints(faction)
	local defs: { [string]: Blueprint } = {}
	for _, b in all do
		defs[b.def] = b
	end
	local function of_type(t: string): Blueprint?
		return cheapest(all, function(b)
			return b.kind == "structure" and b.type == t
		end)
	end
	local x, z, yaw = start(team)
	local function at(ahead: number, right: number, def: string, facing: number?): number
		local px, pz = offset(x, z, yaw, ahead, right)
		return spawn(team, def, px, pz, facing or yaw)
	end

	-- The base: command center at the start, war factory and airfield beside it, a bunker out in
	-- front past the infantry.
	local hq = of_type "CommandCenter"
	assert(hq, "no command center for " .. faction)
	at(0, 0, hq.def)
	local factory = of_type "VehicleProduction"
	if factory then
		at(-10, -90, factory.def)
	end
	local airfield = cheapest(all, function(b)
		return b.airfield
	end)
	if airfield then
		park(at(-10, 95, airfield.def))
	end
	local bunker = of_type "Garrison"
	if bunker then
		at(165, 35, bunker.def)
	end

	-- The construction unit the command center builds.
	for _, name in hq.builds do
		if defs[name] and defs[name].type == "Construction" then
			at(45, -25, name)
			break
		end
	end

	-- A supply center beside the resource node nearest the base, and harvesters from its build list.
	local depot = of_type "ResourceDepot"
	local node, best = nil, math.huge
	for _, r in resources() do
		local d = (r.x - x) ^ 2 + (r.z - z) ^ 2
		if r.kind == "supply" and d < best then
			node, best = r, d
		end
	end
	if depot and node then
		local dx, dz = x - node.x, z - node.z
		local len = math.sqrt(dx * dx + dz * dz)
		dx, dz = dx / len, dz / len
		local dyaw = yaw_toward(-dx, -dz)
		local sx, sz = node.x + dx * 47, node.z + dz * 47
		spawn(team, depot.def, sx, sz, dyaw, { clear = true })
		local harvester: string? = nil
		for _, name in depot.builds do
			local b = blueprint(name)
			if b and b.harvester then
				harvester = name
				break
			end
		end
		for i = 0, HARVESTERS - 1 do
			if harvester then
				local hx, hz = offset(sx, sz, dyaw, -24, i * 10 - 10)
				spawn(team, harvester, hx, hz, dyaw)
			end
		end
	end

	-- Rows of five in front of the base: the whole roster of armed ground vehicles and helicopters,
	-- cheapest first, at least ten units.
	local roster: { Blueprint } = {}
	local order: { [Blueprint]: number } = {}
	for _, b in all do
		local ground = b.kind == "vehicle" and not b.fixed_wing
		local helo = b.kind == "aircraft" and b.hovering
		if (ground or helo) and b.cost > 0 and b.art and b.armed and b.speed > 0 then
			order[b] = #roster
			table.insert(roster, b)
		end
	end
	table.sort(roster, function(a, b)
		return a.cost < b.cost or (a.cost == b.cost and order[a] < order[b])
	end)
	if #roster > 0 then
		for i = 0, math.max(#roster, 10) - 1 do
			local b = roster[i % #roster + 1]
			at(80 + (i // 5) * 24, (2 - i % 5) * 22, b.def)
		end
	end

	-- The cheapest infantry squad with animation clips, behind the vehicles.
	local squad = cheapest(all, function(b)
		return b.kind == "squad" and b.cost > 0 and b.animated
	end)
	if squad then
		at(135, 0, squad.def)
	end
end
