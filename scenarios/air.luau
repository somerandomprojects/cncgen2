--!strict
--!mode sandbox
-- The player's bombers fly a sortie at the enemy command center: takeoff, attack runs until the
-- magazines are empty, the return and landing, and the reload on the ground.
-- Run with CNC_NO_FOG=1 to see the enemy base.

local out = "shots/air"

local function planes(): { UnitInfo }
	return units({ player = "player", def = "airbomber" })
end

local function ids(list: { UnitInfo }): { number }
	local out_ids: { number } = {}
	for _, u in list do
		table.insert(out_ids, u.id)
	end
	return out_ids
end

-- Planes cover a hundred metres a second: hold the game nearly still while a frame is captured.
local function capture(path: string)
	speed(0.02)
	frames(1)
	screenshot(path)
	frames(3)
	speed(1)
end

-- Waits until `done()` holds, checking every frame; fails after `limit` seconds.
local function until_(what: string, limit: number, done: () -> boolean)
	local deadline = now() + limit
	while not done() do
		if now() > deadline then
			error("timed out waiting for " .. what)
		end
		frames(1)
	end
end

local function any(pred: (UnitInfo) -> boolean): UnitInfo?
	for _, u in planes() do
		if pred(u) then
			return u
		end
	end
	return nil
end

local function all(pred: (UnitInfo) -> boolean): boolean
	for _, u in planes() do
		if not pred(u) then
			return false
		end
	end
	return true
end

local hq = units({ player = "enemy", def = "commandcenter" })[1]
local fleet = planes()
assert(#fleet > 0, "no planes at the start")
local home = fleet[1]
log("planes:", #fleet, "magazine:", home.ammo)

-- Let the renderer warm up before anything worth capturing happens.
camera({ x = home.x, z = home.z, distance = 200 })
wait(3)
attack(ids(fleet), hq.id)
until_("takeoff", 10, function()
	return any(function(u)
		return u.flight == "takeoff" or u.flight == "airborne"
	end) ~= nil
end)
capture(out .. "_takeoff.png")

-- The first pass: a plane closing on the target, then the first bomb gone.
camera({ x = hq.x, z = hq.z, distance = 200 })
until_("the first pass", 40, function()
	return any(function(u)
		return (u.x - hq.x) ^ 2 + (u.z - hq.z) ^ 2 < 60 ^ 2
	end) ~= nil
end)
capture(out .. "_attack.png")
until_("the first bomb", 20, function()
	return any(function(u)
		return u.ammo < home.ammo
	end) ~= nil
end)

until_("the return", 40, function()
	return all(function(u)
		return u.ammo == 0
	end)
end)
log("out of ammunition at", now())

until_("a landing", 60, function()
	return any(function(u)
		return u.flight == "landing"
	end) ~= nil
end)
camera({ x = home.x, z = home.z, distance = 200 })
wait(0.8)
capture(out .. "_landing.png")

until_("everyone parked and reloaded", 60, function()
	return all(function(u)
		return u.flight == "parked" and u.ammo == home.ammo
	end)
end)
log("parked and reloaded at", now())
capture(out .. "_reloaded.png")
quit()
