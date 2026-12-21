--!strict
--!mode sandbox
-- Units routed past props and map obstacles one at a time: a tank, a big tank, an APC and a
-- rifleman each drive routes across the middle of KapuKai that run into the boarded wall, the rock
-- piles and the cliffs there, and the starting riflemen walk from west of the bunker round to its
-- far side. Fails if a unit stalls or doesn't arrive.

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

local function near(what: string, id: number, x: number, z: number, tolerance: number)
	local u = assert(unit(id), "a unit is gone")
	local d = math.sqrt((u.x - x) ^ 2 + (u.z - z) ^ 2)
	if d > tolerance then
		error(string.format("%s: %s %d stopped %.0f m from its goal, at %.0f, %.0f", what, u.def, id, d, u.x, u.z))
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

-- Routes through the middle of the map, each crossing an obstacle on the straight line.
local routes: { { number } } = {
	{ 8, -24, 8, 50 }, -- through the boarded wall and the rocks beside it
	{ 70, 30, -50, 10 }, -- past the rock pile west of the wall, then the wall
	{ -20, 60, 40, -16 }, -- diagonally back across both
	{ 60, -40, -60, 72 }, -- the long diagonal
}

wait(1)
camera({ x = 8, z = 14, distance = 160 })
for _, def in { "eu_mediumcannontank", "eu_heavyrailguntank", "eu_apc", "eu_riflesoldier01" } do
	for i, r in routes do
		local x0, z0 = open_spot(r[1], r[2], 5)
		local x1, z1 = open_spot(r[3], r[4], 5)
		local id = spawn("player", def, x0, z0)
		frames(2)
		move(id, x1, z1)
		local what = def .. " route " .. i
		settle(what, { id }, 60, 6)
		near(what, id, x1, z1, 6)
		log(what, "arrived at", now())
		remove(id)
		frames(1)
	end
end

-- The starting riflemen, one at a time, from where they stand round the bunker to its far side.
local bunker = units({ player = "player", def = "bunker" })[1]
local squad = units({ player = "player", def = "riflesoldier" })
camera({ x = bunker.x, z = bunker.z, distance = 120 })
for _, u in squad do
	local to = { x = bunker.x - 30, z = bunker.z + 6 }
	move(u.id, to.x, to.z)
	settle("rifleman to the bunker's far side", { u.id }, 60, 6)
	near("rifleman to the bunker's far side", u.id, to.x, to.z, 6)
	move(u.id, u.x, u.z)
	settle("rifleman back west of the bunker", { u.id }, 60, 6)
	near("rifleman back west of the bunker", u.id, u.x, u.z, 6)
end
log "move_obstacles passed"
quit()
