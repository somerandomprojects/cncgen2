--!strict
--!mode sandbox
-- Ground transports. Riflemen walk to the APC's rear door, which opens for them (`GarA`), step
-- in one after another and ride along; told to unload, the APC stops, opens up and lets them out
-- one at a time, then closes (`GarB`). A battle bus takes them next and they die with it.

local out = "shots/transport"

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
	speed(0.5)
end

-- The newest unit of a blueprint (the one just spawned).
local function only(def: string): UnitInfo
	local found: UnitInfo? = nil
	for _, u in units({ player = "player", def = def }) do
		if u.def == def and (not found or u.id > found.id) then
			found = u
		end
	end
	assert(found, "no " .. def)
	return found
end

local function any(ids: { number }, field: "boarding" | "exiting"): UnitInfo?
	for _, id in ids do
		local u = unit(id)
		if u and u[field] then
			return u
		end
	end
	return nil
end

-- A unit that has to be there.
local function must(id: number): UnitInfo
	return assert(unit(id), "unit " .. id .. " is gone")
end

local soldiers: { number } = {}
for _, u in units({ player = "player", def = "riflesoldier" }) do
	table.insert(soldiers, u.id)
end
assert(#soldiers >= 3, "need three riflemen")
local riders = { soldiers[1], soldiers[2] }

-- Orders given on the very first frame can be lost; let the match settle.
wait(1)
-- On open ground just ahead of the riflemen, its rear door facing away from them.
local lead = must(soldiers[1])
spawn("player", "eu_apc", lead.x + 12, lead.z + 12, 0)
frames(2)
local apc = only "eu_apc"
camera({ x = apc.x, z = apc.z, distance = 80 })
select(apc.id)
speed(0.5)

-- Loading: the APC holds two (`Capacity` 2, riflemen take 1 each); a third is turned away.
load(riders, apc.id)
until_("the APC's door to open for its passengers", 30, function()
	return must(apc.id).door ~= "closed"
end)
log("door", must(apc.id).door, "at", now())
until_("a rifleman stepping in", 30, function()
	return any(riders, "boarding") ~= nil
end)
capture "boarding"
until_("the APC to fill", 30, function()
	return must(apc.id).occupants == 2 and not any(riders, "boarding")
end)
log("loaded at", now())
for _, id in riders do
	assert(must(id).garrisoned, "a rider is not inside")
end
load({ soldiers[3] }, apc.id)
wait(2)
assert(must(apc.id).occupants == 2, "a third rifleman got into a full APC")
assert(not must(soldiers[3]).boarding and not must(soldiers[3]).garrisoned, "the third rifleman is boarding")
until_("the door to close", 10, function()
	return must(apc.id).door == "closed"
end)
capture "loaded"

-- Carrying: the passengers ride along.
speed(1)
-- Down the open slope south-east of the riflemen.
local to = { x = apc.x + 45, z = apc.z - 50 }
move(apc.id, to.x, to.z)
until_("the APC to arrive", 40, function()
	local a = must(apc.id)
	return not a.moving and math.abs(a.x - to.x) + math.abs(a.z - to.z) < 15
end)
apc = must(apc.id)
for _, id in riders do
	local r = must(id)
	assert(math.abs(r.x - apc.x) + math.abs(r.z - apc.z) < 5, "a passenger was left behind")
end
camera({ x = apc.x, z = apc.z })
capture "carried"

-- Unloading: door, then one passenger at a time out of the back.
speed(0.5)
unload(apc.id)
until_("the door to open", 5, function()
	return must(apc.id).door == "opening"
end)
capture "door_opening"
local counts: { number? } = { 2 }
local exited_at: { number } = {}
until_("the APC to empty", 20, function()
	local n = must(apc.id).occupants
	if n ~= counts[#counts] then
		table.insert(counts, n)
		table.insert(exited_at, now())
		if n == 1 then
			capture "first_out"
		end
	end
	return n == 0
end)
assert(#counts == 3, "passengers did not leave one at a time: " .. table.concat(counts, ","))
log("exits at", exited_at[1], exited_at[2])
assert(exited_at[2] - exited_at[1] >= 0.4, "passengers left together")
apc = must(apc.id)
for _, id in riders do
	local r = must(id)
	assert(not r.garrisoned, "still inside")
	-- Out of the back: behind the APC's centre relative to its travel.
	assert(math.abs(r.x - apc.x) + math.abs(r.z - apc.z) < 25, "a passenger came out far from the APC")
end
until_("the riflemen to step clear", 10, function()
	return any(riders, "exiting") == nil
end)
until_("the door to close", 10, function()
	return must(apc.id).door == "closed"
end)
capture "unloaded"

-- The battle bus (`Capacity` 4, `DieWithGarrison`): everyone in, then it is destroyed.
spawn("player", "gu_battlebus", apc.x - 25, apc.z, 90)
frames(2)
local bus = only "gu_battlebus"
load(soldiers, bus.id)
camera({ x = bus.x, z = bus.z })
until_("the bus to fill", 40, function()
	return must(bus.id).occupants == #soldiers and not any(soldiers, "boarding")
end)
capture "bus_loaded"
set_hp(bus.id, 0)
wait(1)
for _, id in soldiers do
	local s = unit(id)
	assert(s == nil or s.hp <= 0, "a passenger survived the bus")
end
capture "bus_destroyed"
log "transport scenario passed"
quit()
