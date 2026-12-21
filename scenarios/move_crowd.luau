--!strict
--!mode empty
-- Group moves into a crowded spot: twelve units are sent to one point, then eight more to the same
-- point, then the riflemen walk into the middle of the parked crowd. Everyone has to come to rest
-- near the point; nobody may keep jostling for a goal that friends already stand on.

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

local function within(what: string, ids: { number }, x: number, z: number, radius: number)
	for _, id in ids do
		local u = assert(unit(id), "a unit is gone")
		local d = math.sqrt((u.x - x) ^ 2 + (u.z - z) ^ 2)
		if d > radius then
			error(string.format("%s: %s %d came to rest %.0f m from the point", what, u.def, id, d))
		end
	end
end

local point = { x = 0, z = 60 }
wait(1)
assert(passable(point.x, point.z, 4), "the gathering point is blocked")
camera({ x = point.x, z = point.z, distance = 160 })

local kinds = { "eu_mediumcannontank", "eu_apc", "eu_lightreconvehicle", "eu_heavylasertank" }
local first: { number }, second: { number } = {}, {}
for i = 0, 11 do
	table.insert(first, spawn("player", kinds[i % 4 + 1], 60 - (i % 4) * 10, -20 + (i // 4) * 10, 0))
end
for i = 0, 7 do
	table.insert(second, spawn("player", kinds[i % 4 + 1], -50 - (i % 4) * 10, -20 + (i // 4) * 10, 0))
end
frames(2)

move(first, point.x, point.z)
settle("first group", first, 60, 6)
within("first group", first, point.x, point.z, 45)
log("first group settled at", now())

move(second, point.x, point.z)
settle("second group into the crowd", second, 60, 6)
within("second group into the crowd", second, point.x, point.z, 60)
log("second group settled at", now())

local squad: { number } = {}
for i = 0, 5 do
	table.insert(squad, spawn("player", "eu_riflesoldier01", 20 - i * 2, 110))
end
frames(2)
move(squad, point.x, point.z)
settle("riflemen into the crowd", squad, 60, 6)
within("riflemen into the crowd", squad, point.x, point.z, 50)
log "move_crowd passed"
quit()
