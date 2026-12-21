--!strict
--!mode sandbox
-- Harvesters queueing: the player's two starting harvesters plus two more work the resource node by
-- the supply center at the same time, so they queue at the node and at the dock. Every harvester
-- has to deliver at least twice in four minutes and none may sit ordered to move without getting
-- anywhere.

wait(1)
local depot = units({ player = "player", def = "supplycenter" })[1]
assert(depot, "no supply center")
local trucks: { number } = {}
for _, u in units({ player = "player", def = "harvester" }) do
	table.insert(trucks, u.id)
end
assert(#trucks >= 2, "no starting harvesters")
for i = 1, 2 do
	table.insert(trucks, spawn("player", "eu_harvester", depot.x + 30 + i * 8, depot.z + 30))
end
camera({ x = depot.x, z = depot.z, distance = 160 })
frames(2)

-- A delivery is a credits jump; it is counted for the harvester parked closest to the depot.
local deliveries: { [number]: number } = {}
for _, id in trucks do
	deliveries[id] = 0
end
local last: { [number]: { x: number, z: number, t: number } } = {}
local money = credits "player"
local deadline = now() + 240
while now() < deadline do
	wait(0.25)
	local c = credits "player"
	if c > money then
		local best: number?, bd: number? = nil, nil
		for _, id in trucks do
			local u = assert(unit(id), "a harvester is gone")
			local d = (u.x - depot.x) ^ 2 + (u.z - depot.z) ^ 2
			if not bd or d < bd then
				best, bd = id, d
			end
		end
		deliveries[assert(best, "no harvester")] += 1
	end
	money = c
	for _, id in trucks do
		local u = assert(unit(id), "a harvester is gone")
		local l = last[id]
		if not l or math.abs(u.x - l.x) + math.abs(u.z - l.z) > 2 or not u.moving then
			last[id] = { x = u.x, z = u.z, t = now() }
		elseif now() - l.t > 10 then
			error(string.format("harvester %d stuck at %.0f, %.0f for %.0f s", id, u.x, u.z, now() - l.t))
		end
	end
	local done = true
	for _, id in trucks do
		done = done and deliveries[id] >= 2
	end
	if done then
		break
	end
end
for _, id in trucks do
	log("harvester", id, "deliveries", deliveries[id])
	assert(deliveries[id] >= 2, "harvester " .. id .. " delivered " .. deliveries[id] .. " times")
end
log("move_harvest passed at", now())
quit()
