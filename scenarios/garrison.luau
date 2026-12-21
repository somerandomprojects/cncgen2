--!strict
--!mode sandbox
-- The player's infantry walk up to their bunker's door, step in (`TrnchINa`) one after another, and
-- the HUD offers to let them out; evacuated, they come out of the door one at a time (`TrnchOUTa`)
-- and move clear.

local out = "shots/garrison"

local function until_(what: string, limit: number, done: () -> boolean)
	local deadline = now() + limit
	while not done() do
		if now() > deadline then
			error("timed out waiting for " .. what)
		end
		frames(1)
	end
end

-- Slowed down around the moment, so the capture shows it as it happens.
local function capture(name: string)
	speed(0.1)
	frames(1)
	screenshot(out .. "_" .. name .. ".png")
	frames(2)
	speed(1)
end

local function count(ids: { number }, field: "boarding" | "garrisoned" | "exiting"): number
	local n = 0
	for _, id in ids do
		local u = unit(id)
		if u and u[field] then
			n += 1
		end
	end
	return n
end

-- Orders given on the very first frame can be lost; let the match settle.
wait(1)
local bunker = units({ player = "player", def = "bunker" })[1]
assert(bunker, "no bunker")
-- The starting squad, from where it stands west of the bunker.
local infantry: { number } = {}
for _, u in units({ player = "player", def = "riflesoldier" }) do
	table.insert(infantry, u.id)
end
assert(#infantry == 3, "expected the three starting riflemen")

enter(infantry, bunker.id)
select(bunker.id)
camera({ x = bunker.x, z = bunker.z, distance = 80 })
wait(2)
screenshot(out .. "_approach.png")

until_("someone stepping in at the door", 40, function()
	return count(infantry, "boarding") > 0
end)
capture "stepping_in"
-- Still outside while stepping in: visible, not yet garrisoned.
assert(count(infantry, "garrisoned") < #infantry, "everyone vanished at once")

until_("the bunker to fill", 40, function()
	return (assert(unit(bunker.id), "the bunker is gone").occupants or 0) >= 3 and count(infantry, "boarding") == 0
end)
log("bunker full at", now(), "with", assert(unit(bunker.id), "the bunker is gone").occupants)
frames(3)
screenshot(out .. "_inside.png")

-- Out one at a time through the door.
evacuate(bunker.id)
local counts: { number? } = { assert(unit(bunker.id), "the bunker is gone").occupants }
local times: { number } = {}
until_("the bunker to empty", 20, function()
	local n = assert(unit(bunker.id), "the bunker is gone").occupants
	if n ~= counts[#counts] then
		table.insert(counts, n)
		table.insert(times, now())
		if #counts == 2 then
			capture "stepping_out"
			assert(count(infantry, "exiting") > 0, "nobody stepping out")
		end
	end
	return n == 0
end)
log("occupants while evacuating:", table.concat(counts, ","))
assert(#counts == 4, "not one at a time")
for i = 2, #times do
	assert(times[i] - times[i - 1] >= 0.4, "two left together")
end
until_("everyone to step clear of the door", 10, function()
	return count(infantry, "exiting") == 0
end)
wait(5)
local b = assert(unit(bunker.id), "the bunker is gone")
for _, id in infantry do
	local u = assert(unit(id), "an evacuee is gone")
	local d = math.sqrt((u.x - b.x) ^ 2 + (u.z - b.z) ^ 2)
	assert(d > 6 and d < 40, "an evacuee is " .. d .. " m from the bunker")
end
screenshot(out .. "_out.png")
quit()
