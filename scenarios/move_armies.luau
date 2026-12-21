--!strict
--!mode sandbox
-- Both starting armies move across the map at once: each side's whole ground army (vehicles,
-- infantry, helicopters) drives from the front of its base to the far flank of its own half and
-- back, so they cross terrain, props and each other's columns without meeting the enemy. Run with
-- CNC_DIAG=1 for frame times. Fails if a unit stalls or doesn't arrive.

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

local function army(team: PlayerRef): { number }
	local ids: { number } = {}
	for _, u in units({ player = team, structure = false }) do
		if not u.builder and not u.def:find "harvester" and u.flight == nil and not u.def:find "constructionunit" then
			table.insert(ids, u.id)
		end
	end
	return ids
end

local function centroid(ids: { number }): (number, number)
	local x, z = 0, 0
	for _, id in ids do
		local u = assert(unit(id), "a unit is gone")
		x, z = x + u.x, z + u.z
	end
	return x / #ids, z / #ids
end

local function gathered(what: string, ids: { number }, x: number, z: number, radius: number)
	for _, id in ids do
		local u = assert(unit(id), "a unit is gone")
		local d = math.sqrt((u.x - x) ^ 2 + (u.z - z) ^ 2)
		if d > radius then
			error(
				string.format(
					"%s: %s %d came to rest %.0f m from the goal, at %.0f, %.0f",
					what,
					u.def,
					id,
					d,
					u.x,
					u.z
				)
			)
		end
	end
end

wait(1)
local blue, red = army "player", army "enemy"
log("armies:", #blue, "vs", #red)
local both: { number } = {}
for _, id in blue do
	table.insert(both, id)
end
for _, id in red do
	table.insert(both, id)
end

-- The far flank of each side's half: mirrored across the map centre.
local legs = {
	{ blue = { x = 120, z = -250 }, red = { x = -120, z = 250 } },
	{ blue = { x = -200, z = -150 }, red = { x = 200, z = 150 } },
}
for i, leg in legs do
	assert(
		passable(leg.blue.x, leg.blue.z, 4) and passable(leg.red.x, leg.red.z, 4),
		"leg " .. i .. " ends on blocked ground"
	)
	move(blue, leg.blue.x, leg.blue.z)
	move(red, leg.red.x, leg.red.z)
	local bx, bz = centroid(blue)
	camera({ x = bx, z = bz, distance = 220 })
	settle("armies leg " .. i, both, 150, 8)
	gathered("blue leg " .. i, blue, leg.blue.x, leg.blue.z, 60)
	gathered("red leg " .. i, red, leg.red.x, leg.red.z, 60)
	log("armies leg", i, "done at", now())
end
log "move_armies passed"
quit()
