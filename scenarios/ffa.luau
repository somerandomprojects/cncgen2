--!strict
--!mode empty
--!players eu:1 eu:1 gla:2 eu:3
--!level levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo
-- Three teams on Monsoon: the player (1) and its ally (2), GLA (3) and a lone EU (4). Each holds
-- a command center at its start, which keeps it in the match.
-- Vision: an enemy beside the ally's scout is seen by the player through its ally's eyes; a unit
-- nobody on the player's team is near stays hidden. Targeting: tank groups of every team meet in
-- the middle; every shot is at an enemy, the allies never at each other, and each pair of teams
-- fights. Captures the three-way fight.
local out = "shots/ffa"

local HQ: { [string]: string } = { eu = "es_commandcenter", gla = "gs_commandcenter" }
local TANK: { [string]: string } = { eu = "eu_mediumcannontank", gla = "gu_mediumcannontank" }

local all = players()
assert(#all == 4, "wants 4 players, has " .. #all)
for _, p in all do
	local x, z, yaw = start(p.id)
	spawn(p.id, HQ[p.faction], x, z, yaw)
end
assert(relation(1, 2) == "ally" and relation(1, 3) == "enemy" and relation(3, 4) == "enemy", "wrong teams")

local function has(list: { number }, id: number): boolean
	return table.find(list, id) ~= nil
end

-- Vision sharing. The ally's scout stands in the middle of the map, far from the player's units,
-- with a GLA tank beside it; a lone EU tank waits in a corner nobody on the player's team sees.
local scout = spawn(2, "eu_lightreconvehicle", 0, 0, 0)
local spotted = spawn(3, TANK.gla, 25, 0, 90)
local hidden = spawn(4, TANK.eu, -250, -250, 0)
wait(2)
local seen = unit(spotted)
assert(seen, "the spotted tank is gone")
assert(has(seen.seen_by, 2), "the ally doesn't see the tank beside its scout")
assert(has(seen.seen_by, 1), "the player doesn't see what its ally sees")
local lone = unit(hidden)
assert(lone, "the lone tank is gone")
assert(has(lone.seen_by, 4), "a player doesn't see its own unit")
assert(not has(lone.seen_by, 1) and not has(lone.seen_by, 2), "the player's team sees a unit nobody of it is near")
log("vision: spotted seen by", table.concat(seen.seen_by, ","), "- lone seen by", table.concat(lone.seen_by, ","))
remove({ scout, spotted, hidden })
wait(1)

-- Three-way fight: two tanks each of the player and its ally side by side, and three each of the
-- other two teams, at the corners of a triangle in the middle, within the tanks' 35 m range.
local R = 16
local function corner(angle: number): (number, number)
	return math.cos(math.rad(angle)) * R, math.sin(math.rad(angle)) * R
end
local ax, az = corner(90)
local bx, bz = corner(210)
local cx, cz = corner(330)
for i = 0, 1 do
	spawn(1, TANK.eu, ax - 14 + i * 7, az, 180)
	spawn(2, TANK.eu, ax + i * 7, az, 180)
end
for i = 0, 2 do
	spawn(3, TANK.gla, bx - 7 + i * 7, bz, 60)
	spawn(4, TANK.eu, cx - 7 + i * 7, cz, -60)
end
camera({ x = 0, z = 0, distance = 110, pitch = 55 })

local fought: { [string]: boolean } = {}
local captured = false
local start_time = now()
while now() - start_time < 12 do
	for _, u in units({ structure = false }) do
		local target = if u.target then unit(u.target) else nil
		if target then
			assert(
				relation(u.player, target.player) == "enemy",
				`player {u.player}'s {u.def} targets player {target.player}'s {target.def}`
			)
			local a, b = math.min(u.team, target.team), math.max(u.team, target.team)
			fought[`{a}-{b}`] = true
		end
	end
	if not captured and now() - start_time > 5 then
		screenshot(out .. "_fight.png")
		captured = true
	end
	frames(1)
end
local pairs_seen = {}
for k in fought do
	table.insert(pairs_seen, k)
end
table.sort(pairs_seen)
log("teams that fought:", table.concat(pairs_seen, " "))
assert(fought["1-2"] and fought["1-3"] and fought["2-3"], "not every pair of teams fought")
frames(3)
quit()
