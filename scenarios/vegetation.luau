--!strict
--!mode hq
--!level levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo
-- Destructible trees (Monsoon's palms): their bones swaying in the level's wind, a tank driving
-- into a line of them, vehicles' death blasts among them and a structure placed over them,
-- each breaking the trees it reaches, which fall over away from it (captured slowed) and later
-- sink away. A heavy vehicle, a light one and infantry each drive through a palm of their own:
-- only heavy crushers break trees. Fails if a tree that should break stands, or one that
-- shouldn't falls.
-- Run with CNC_NO_FOG=1 from a scratch directory; captures go to `shots/vegetation/`.
local out = "shots/vegetation/"

local function shot(name: string)
	frames(2)
	screenshot(out .. name .. ".png")
	frames(2)
end

-- The tree standing at (x, z), within a couple of metres.
local function tree_at(x: number, z: number): TreeInfo
	for _, t in trees() do
		if math.abs(t.x - x) < 2 and math.abs(t.z - z) < 2 then
			return t
		end
	end
	error(`no tree at {x}, {z}`)
end

local function expect_state(what: string, x: number, z: number, want: TreeState)
	local got = tree_at(x, z).state
	if got ~= want then
		error(`{what} at {x}, {z}: expected {want}, got {got}`)
	end
	log(what, x, z, got)
end

wait(2)
log("trees", #trees())

-- Wind: a palm close up, a few frames apart.
camera({ x = -83, z = -164, distance = 28 })
wait(2)
for i = 1, 4 do
	shot("wind_" .. i)
	wait(0.4)
end

-- A heavy tank drives along a row of palms (the nav grid doesn't plan around them).
local row = { { -134, -216 }, { -100, -224 }, { -82, -231 } }
camera({ x = -112, z = -222, distance = 95 })
wait(1)
shot "row_before"
local tank = spawn("player", "eu_mediumcannontank", -165, -208, 100)
frames(5)
move(tank, -55, -238)
-- Slowed to a quarter while they fall; a capture every 0.3 s of game time while one is falling.
speed(0.25)
local shots = 0
for step = 1, 120 do
	wait(0.1)
	local falling, down = false, 0
	for _, p in row do
		local state = tree_at(p[1], p[2]).state
		falling = falling or state == "falling"
		down += if state == "down" then 1 else 0
	end
	if falling and step % 3 == 0 and shots < 6 then
		shots += 1
		shot("row_falling_" .. shots)
	end
	if down == #row then
		break
	end
end
speed(1)
wait(1)
shot "row_down"
for _, p in row do
	expect_state("driven into", p[1], p[2], "down")
end
-- Off the tank's track.
expect_state("beside the track", -58, -212, "standing")

-- A heavy crusher (the EU medium tank), a light crusher (the GLA scout) and infantry (EU
-- riflemen) each drive through a palm standing alone, well away from the others' and the tests'
-- below; only the tank breaks its palm. Each must reach its palm: its centre within `reach`
-- metres of the stem (inside a vehicle's body; a rifleman's step).
local claimed = { { -112, -222 }, { 149, -412 }, { -8, -208 } }
local function lone_palm(): TreeInfo
	local all = trees()
	for _, t in all do
		local alone = t.state == "standing" and passable(t.x - 15, t.z, 2) and passable(t.x + 15, t.z, 2)
		for _, o in all do
			if o ~= t and math.abs(o.x - t.x) + math.abs(o.z - t.z) < 14 then
				alone = false
			end
		end
		for _, c in claimed do
			if math.abs(c[1] - t.x) + math.abs(c[2] - t.z) < 45 then
				alone = false
			end
		end
		if alone then
			table.insert(claimed, { t.x, t.z })
			return t
		end
	end
	error "no lone palm left"
end

local function drive_through(def: string, kind: string, reach: number, breaks: boolean)
	local palm = lone_palm()
	camera({ x = palm.x, z = palm.z, distance = 50 })
	local lead = spawn("player", def, palm.x - 18, palm.z, 90)
	frames(5)
	local ids = {}
	for _, u in units({ player = "player" }) do
		if string.find(u.def, kind, 1, true) and math.abs(u.x - (palm.x - 18)) < 10 and math.abs(u.z - palm.z) < 10 then
			table.insert(ids, u.id)
		end
	end
	move(lead, palm.x + 18, palm.z)
	local closest = math.huge
	for _ = 1, 200 do
		wait(0.1)
		local lead_now = unit(lead)
		for _, id in ids do
			local u = unit(id)
			if u then
				closest = math.min(closest, math.sqrt((u.x - palm.x) ^ 2 + (u.z - palm.z) ^ 2))
			end
		end
		if not lead_now or lead_now.x > palm.x + 12 then
			break
		end
	end
	shot("through_" .. kind)
	wait(3)
	local state = tree_at(palm.x, palm.z).state
	log(def, "passed the palm at", palm.x, palm.z, "within", closest, "m:", state)
	assert(closest < reach, `{def} came no closer than {closest} m to its palm`)
	if breaks then
		assert(state ~= "standing", `{def} drove through a palm that still stands`)
	else
		assert(state == "standing", `{def} broke a palm: {state}`)
	end
	remove(ids)
end
drive_through("eu_mediumcannontank", "mediumcannontank", 1.5, true)
drive_through("gu_lightreconvehicle", "lightreconvehicle", 1.5, false)
drive_through("eu_riflesoldiersquad", "riflesoldier", 0.75, false)

-- Blasts: units' death explosions (5 m, full damage within 1 m) midway between two palms 6-7 m
-- apart. One wears each palm's 100 stem hitpoints down by under half; a few more break both,
-- and they fall away from the blast. The third palm, 10 m off, stands.
local a, b = tree_at(146, -412), tree_at(152, -412)
local mx, mz = (a.x + b.x) / 2, (a.z + b.z) / 2
camera({ x = mx, z = mz + 3, distance = 50 })
wait(1)
shot "blast_before"
local function blast()
	local apc = spawn("enemy", "eu_apc", mx, mz, 0)
	frames(5)
	set_hp(apc, 0)
end
blast()
wait(1)
expect_state("one blast", a.x, a.z, "standing")
expect_state("one blast", b.x, b.z, "standing")
blast()
wait(1)
speed(0.25)
blast()
wait(0.4)
shot "blast_1"
wait(0.4)
shot "blast_2"
speed(1)
wait(4)
shot "blast_down"
expect_state("three blasts", a.x, a.z, "down")
expect_state("three blasts", b.x, b.z, "down")
expect_state("out of the blasts", 155, -402, "standing")

-- A war factory (20 × 20 m) founded over two palms bulldozes them.
local builder: UnitInfo? = nil
for _, u in units({ player = "player" }) do
	if u.builder then
		builder = u
	end
end
assert(builder, "no construction unit")
camera({ x = -8, z = -208, distance = 60 })
wait(1)
shot "site_before"
build(builder.id, "es_warfactory", -8, -208, 0)
speed(0.25)
wait(0.5)
shot "site_falling"
speed(1)
wait(4)
shot "site_down"
expect_state("under the site", -7, -200, "down")
expect_state("under the site", -9, -216, "down")

-- Fallen trees lie for their 10 s and sink away.
camera({ x = -112, z = -222, distance = 95 })
wait(12)
shot "row_gone"
for _, p in row do
	for _, t in trees() do
		assert(not (math.abs(t.x - p[1]) < 2 and math.abs(t.z - p[2]) < 2), `tree at {p[1]}, {p[2]} still there`)
	end
end
quit()
