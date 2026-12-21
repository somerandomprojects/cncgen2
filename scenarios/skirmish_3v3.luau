--!strict
--!mode skirmish
--!players eu:1 gla:1 eu:1 gla:2 eu:2 gla:2
--!level levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo
-- A 3v3 on Monsoon (EU and GLA: the alpha has no APA supply center): six players at the level's
-- six start points, each with its faction's start (supply center, harvesters, construction units)
-- in its own colour, teammates side by side. Captures the whole map, an enemy base close up and
-- the HUD's team display. Run with `CNC_NO_FOG=1` to see the enemy bases.
local out = "shots/skirmish_3v3"

frames(300)

local all = players()
assert(#all == 6, "wants 6 players, has " .. #all)
assert(#roles() == 6, "Monsoon's description lists 6 player roles, read " .. #roles())

local taken: { [number]: boolean } = {}
local colors: { [string]: boolean } = {}
for _, p in all do
	assert(not taken[p.start], "start point " .. p.start .. " taken twice")
	taken[p.start] = true
	assert(not colors[p.color], "colour " .. p.color .. " used twice")
	colors[p.color] = true
	local depot = units({ player = p.id, def = "supplycenter" })[1]
	assert(depot, "player " .. p.id .. " has no supply center")
	local sx, sz = start(p.id)
	local d = math.sqrt((depot.x - sx) ^ 2 + (depot.z - sz) ^ 2)
	assert(d < 150, "player " .. p.id .. "'s supply center is " .. math.floor(d) .. " m from its start")
	log(
		"player",
		p.id,
		p.faction,
		"team",
		p.team,
		"start",
		p.start,
		p.color,
		"base at",
		math.floor(depot.x),
		math.floor(depot.z)
	)
	for _, other in all do
		local want = if other.team == p.team then "ally" else "enemy"
		assert(relation(p.id, other.id) == want, `players {p.id} and {other.id} should be {want}`)
	end
end

-- Teammates hold one side of the map each: every player is nearer its allies than its enemies.
for _, p in all do
	local px, pz = start(p.id)
	local function dist(q: number): number
		local qx, qz = start(q)
		return math.sqrt((qx - px) ^ 2 + (qz - pz) ^ 2)
	end
	local far_ally, near_enemy = 0, math.huge
	for _, a in allies(p.id) do
		far_ally = math.max(far_ally, dist(a))
	end
	for _, e in enemies(p.id) do
		near_enemy = math.min(near_enemy, dist(e))
	end
	assert(#allies(p.id) == 2 and #enemies(p.id) == 3, "player " .. p.id .. " wants 2 allies and 3 enemies")
	assert(far_ally < near_enemy, "player " .. p.id .. "'s team is spread across the map")
end

camera({ x = 0, z = 0, distance = 900, pitch = 70, yaw = 0 })
wait(1)
screenshot(out .. "_map.png")
frames(3)

local enemy = enemies("player")[1]
local depot = units({ player = enemy, def = "supplycenter" })[1]
camera({ x = depot.x, z = depot.z, distance = 160, yaw = start_view(enemy) + 180 })
wait(1)
screenshot(out .. "_enemy_base.png")
frames(3)

local own = units({ player = "player", def = "supplycenter" })[1]
camera({ x = own.x, z = own.z, distance = 160, yaw = start_view "player" + 180 })
wait(1)
screenshot(out .. "_hud.png")
frames(3)
quit()
