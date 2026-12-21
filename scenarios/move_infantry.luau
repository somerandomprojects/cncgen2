--!strict
--!mode sandbox
-- Infantry ordered straight through the parked army: the starting riflemen walk from their spot
-- behind the bunker back to the base, through the rows of vehicles in front of it, and out again,
-- with plain move orders. The GLA rabble do the same on their side. Fails if anyone stalls or
-- doesn't arrive.

-- Waits until none of `ids` is moving; fails if one stays ordered to move without getting
-- anywhere for `patience` seconds, or if they aren't all done after `limit`.
local function settle(what: string, ids: { number }, limit: number, patience: number)
	-- Orders take effect at the end of the frame.
	frames(2)
	local deadline = now() + limit
	local last: { [number]: { x: number, z: number, t: number } } = {}
	while true do
		local busy = 0
		for _, id in ids do
			local u = unit(id)
			if u and u.moving then
				busy += 1
				local l = last[id]
				if not l or math.abs(u.x - l.x) + math.abs(u.z - l.z) > 2 then
					last[id] = { x = u.x, z = u.z, t = now() }
				elseif now() - l.t > patience then
					error(
						string.format(
							"%s: %s %d stuck at %.0f, %.0f for %.0f s",
							what,
							u.def,
							id,
							u.x,
							u.z,
							now() - l.t
						)
					)
				end
			else
				last[id] = nil
			end
		end
		if busy == 0 then
			return
		end
		if now() > deadline then
			error(string.format("%s: %d still moving after %d s", what, busy, limit))
		end
		wait(0.25)
	end
end

local function arrived(what: string, ids: { number }, x: number, z: number, tolerance: number)
	for _, id in ids do
		local u = assert(unit(id), "a unit is gone")
		local d = math.sqrt((u.x - x) ^ 2 + (u.z - z) ^ 2)
		if d > tolerance then
			error(string.format("%s: %s %d stopped %.0f m from the goal at %.0f, %.0f", what, u.def, id, d, u.x, u.z))
		end
	end
end

-- The closest point to `x, z` where a unit of `radius` can stand.
local function open_spot(x: number, z: number, radius: number): (number, number)
	for ring = 0, 10 do
		for i = 0, math.max(ring * 8, 1) - 1 do
			local a = i / math.max(ring * 8, 1) * 2 * math.pi
			local px, pz = x + math.cos(a) * ring * 4, z + math.sin(a) * ring * 4
			if passable(px, pz, radius) then
				return px, pz
			end
		end
	end
	error("no open ground near " .. x .. ", " .. z)
end

local function infantry(team: PlayerRef, def: string): { number }
	local ids: { number } = {}
	for _, u in units({ player = team, def = def }) do
		table.insert(ids, u.id)
	end
	assert(#ids >= 3, "no " .. def .. " squad")
	return ids
end

wait(1)
local SIDES: { { player: PlayerRef, def: string } } = {
	{ player = "player", def = "riflesoldier" },
	{ player = "enemy", def = "rabble" },
}
for _, side in SIDES do
	local team: PlayerRef, def = side.player, side.def
	local squad = infantry(team, def)
	local sx, sz = start(team)
	local first = assert(unit(squad[1]), "the squad is gone")
	-- Toward the base, past the vehicle rows (80-104 m out from the start; the squad is at 135).
	local dx, dz = first.x - sx, first.z - sz
	local len = math.sqrt(dx * dx + dz * dz)
	local bx, bz = open_spot(sx + dx / len * 45, sz + dz / len * 45, 3)
	local back = { x = bx, z = bz }
	camera({ x = first.x, z = first.z, distance = 140 })

	move(squad, back.x, back.z)
	settle(team .. " infantry through the rows", squad, 60, 6)
	-- A squad spreads out in formation round the point, and the rocks there push slots aside.
	arrived(team .. " infantry through the rows", squad, back.x, back.z, 16)
	log(team, "infantry behind the rows at", now())

	move(squad, first.x, first.z)
	settle(team .. " infantry back out", squad, 60, 6)
	arrived(team .. " infantry back out", squad, first.x, first.z, 16)
	log(team, "infantry back out at", now())
end
log "move_infantry passed"
quit()
