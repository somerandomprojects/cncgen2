--!strict
--!mode empty
-- Head-on crossings in the open middle of KapuKai: two columns of tanks swap places along the
-- same line, then two squads of riflemen do, then a single tank meets a single tank nose to nose.
-- Fails if anyone deadlocks or doesn't arrive.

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

-- `n` units of `def` on each side of the middle, in a column across the line, facing each other.
type Slot = { id: number, x: number, z: number }

local function columns(def: string, n: number, gap: number, spacing: number, z0: number): ({ Slot }, { Slot })
	local west: { Slot }, east: { Slot } = {}, {}
	for i = 1, n do
		local z = z0 + (i - 1) * spacing
		table.insert(west, { id = spawn("player", def, -gap, z, -90), x = -gap, z = z })
		table.insert(east, { id = spawn("player", def, gap, z, 90), x = gap, z = z })
	end
	frames(2)
	return west, east
end

local function cross(what: string, west: { Slot }, east: { Slot }, limit: number, tolerance: number)
	local ids: { number } = {}
	for i, w in west do
		local e = east[i]
		move(w.id, e.x, e.z)
		move(e.id, w.x, w.z)
		table.insert(ids, w.id)
		table.insert(ids, e.id)
	end
	settle(what, ids, limit, 6)
	for i, w in west do
		local e = east[i]
		near(what, w.id, e.x, e.z, tolerance)
		near(what, e.id, w.x, w.z, tolerance)
	end
	log(what, "crossed at", now())
	local all: { number } = {}
	for _, u in west do
		table.insert(all, u.id)
	end
	for _, u in east do
		table.insert(all, u.id)
	end
	remove(all)
	frames(2)
end

wait(1)
camera({ x = 0, z = 58, distance = 140 })
for _, p in { { -40, 52 }, { 40, 52 }, { -40, 64 }, { 40, 64 }, { 30, -29 }, { -30, -16 } } do
	assert(passable(p[1], p[2], 3), "test ground is blocked at " .. p[1] .. ", " .. p[2])
end

local w, e = columns("eu_mediumcannontank", 3, 40, 7, 52)
cross("tank columns", w, e, 45, 8)

w, e = columns("eu_riflesoldier01", 4, 30, 4.5, -29)
cross("rifle squads", w, e, 45, 6)

w, e = columns("eu_heavyrailguntank", 1, 30, 0, 58)
cross("single tanks", w, e, 30, 6)

-- A whole mixed group through another one.
w, e = columns("eu_apc", 4, 45, 9, 44)
cross("apc groups", w, e, 60, 10)

log "move_headon passed"
quit()
