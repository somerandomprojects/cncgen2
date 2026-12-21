--!strict
--!mode sandbox
-- Air transports. The EU transport hovers in, sets down by riflemen and an APC sent to board it,
-- drops its rear ramp (`Opening`, then `Open` while it stays down), takes them in, lifts off and
-- flies them over; told to unload it lands again, lowers the ramp and lets them out one at a
-- time, then climbs away. The Asian transport does the same with one rifleman.

local out = "shots/transport_air"

local function until_(what: string, limit: number, done: () -> boolean)
	local deadline = now() + limit
	while not done() do
		if now() > deadline then
			error("timed out waiting for " .. what)
		end
		frames(1)
	end
end

local function capture(name: string)
	speed(0.1)
	frames(1)
	screenshot(out .. "_" .. name .. ".png")
	frames(2)
	speed(1)
end

local function newest(def: string): UnitInfo
	local found: UnitInfo? = nil
	for _, u in units({ player = "player", def = def }) do
		if u.def == def and (not found or u.id > found.id) then
			found = u
		end
	end
	assert(found, "no " .. def)
	return found
end

local function count(ids: { number }, field: "boarding" | "garrisoned"): number
	local n = 0
	for _, id in ids do
		local u = unit(id)
		if u and u[field] then
			n += 1
		end
	end
	return n
end

local function near(a: { x: number, z: number }, b: { x: number, z: number }, d: number): boolean
	return math.abs(a.x - b.x) + math.abs(a.z - b.z) < d
end

-- A unit that has to be there.
local function must(id: number): UnitInfo
	return assert(unit(id), "unit " .. id .. " is gone")
end

-- Orders given on the very first frame can be lost; let the match settle.
wait(1)
local soldiers: { number } = {}
for _, u in units({ player = "player", def = "riflesoldier" }) do
	table.insert(soldiers, u.id)
end
assert(#soldiers >= 3, "need three riflemen")
local lead = must(soldiers[1])
-- Open ground just ahead of the riflemen (see transport.luau).
local pad = { x = lead.x + 12, z = lead.z + 12 }
spawn("player", "eu_apc", pad.x + 15, pad.z - 15, 0)
spawn("player", "eu_airtransport", pad.x + 50, pad.z - 40, 0)
frames(2)
local apc = newest "eu_apc"
local air = newest "eu_airtransport"
local cargo = { soldiers[1], soldiers[2], soldiers[3], apc.id }

until_("the transport to climb", 15, function()
	return must(air.id).altitude > 10
end)
move(air.id, pad.x, pad.z)
until_("the transport to arrive", 30, function()
	local a = must(air.id)
	return not a.moving and near(a, pad, 15)
end)
camera({ x = pad.x, z = pad.z, distance = 80 })
select(air.id)
log("hovering at", must(air.id).altitude)

-- Loading: it sets down for them, drops the ramp, and they walk (and drive) up it.
load(cargo, air.id)
until_("the transport to land", 15, function()
	return must(air.id).altitude < 0.3
end)
log("landed at", now(), "door", must(air.id).door)
until_("the ramp to open", 10, function()
	return must(air.id).door == "opening"
end)
capture "ramp_opening"
until_("someone stepping aboard", 30, function()
	return count(cargo, "boarding") > 0
end)
capture "boarding"
until_("everyone aboard", 60, function()
	return count(cargo, "garrisoned") == #cargo
end)
-- eu_airtransport: Capacity 6; three riflemen (1 each) and the APC (2).
assert(must(air.id).occupants == 4, "occupants " .. tostring(must(air.id).occupants))
until_("lift-off", 20, function()
	return must(air.id).altitude > 5
end)
capture "lifting_off"

-- Carrying.
local to = { x = pad.x + 45, z = pad.z - 50 }
move(air.id, to.x, to.z)
until_("the flight", 30, function()
	local a = must(air.id)
	return not a.moving and near(a, to, 15)
end)
local a = must(air.id)
assert(a.altitude > 10, "not flying")
for _, id in cargo do
	assert(near(must(id), a, 5), "cargo left behind")
end
camera({ x = a.x, z = a.z })
capture "carried"

-- Unloading: it lands, lowers the ramp and lets them out one by one.
unload(air.id)
until_("the transport to land", 15, function()
	return must(air.id).altitude < 0.3
end)
assert(must(air.id).occupants == 4, "someone got out in the air")
until_("the ramp to open", 10, function()
	return must(air.id).door == "open"
end)
capture "ramp_open"
local counts: { number? } = { 4 }
local times: { number } = {}
until_("the transport to empty", 20, function()
	local n = must(air.id).occupants
	if n ~= counts[#counts] then
		table.insert(counts, n)
		table.insert(times, now())
		if n == 2 then
			capture "unloading"
		end
	end
	return n == 0
end)
assert(#counts == 5, "not one at a time: " .. table.concat(counts, ","))
for i = 2, #times do
	assert(times[i] - times[i - 1] >= 0.4, "two left together")
end
a = must(air.id)
for _, id in cargo do
	local u = must(id)
	assert(not u.garrisoned and near(u, a, 30), "cargo not out by the transport")
end
until_("lift-off after unloading", 20, function()
	return must(air.id).altitude > 5
end)
capture "unloaded"

-- The Asian transport: same sequence with one rifleman (Capacity 4, infantry only; the APC is
-- turned away).
local lead2 = must(soldiers[1])
spawn("player", "au_airtransport", lead2.x + 15, lead2.z + 5, 90)
frames(2)
local au = newest "au_airtransport"
until_("the Asian transport to climb", 15, function()
	return must(au.id).altitude > 10
end)
load({ soldiers[1], apc.id }, au.id)
camera({ x = au.x, z = au.z })
until_("the rifleman aboard", 40, function()
	return must(soldiers[1]).garrisoned
end)
assert(not must(apc.id).garrisoned and not must(apc.id).boarding, "an APC got into an infantry transport")
capture "asia_loaded"
until_("the Asian transport to lift off", 20, function()
	return must(au.id).altitude > 5
end)
unload(au.id)
until_("the Asian transport to empty", 30, function()
	return must(au.id).occupants == 0
end)
capture "asia_unloaded"
log "air transport scenario passed"
quit()
