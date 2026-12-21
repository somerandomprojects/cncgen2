--!strict
--!mode empty
-- Every faction's infantry, squads member by member: each plays its idle clip standing, a
-- move clip running (most have none of their own: their animation actor's proxy bank gives them
-- shared sets such as `RifleShared_RunFwd`), faces the way it runs, and plays its attack clip
-- when it fires. Close-ups from behind at a fifth of game speed.
-- CNC_NO_FOG=1 CNC_SCRIPT=scenarios/infantry_anim.luau
local out = "shots/infantry_anim"

-- Within these many degrees, a soldier faces the way it runs: its hips, or its weapon (magazine
-- to muzzle; the EU commando runs with its hips twisted well off the way it goes, gun ahead).
local FACING_TOLERANCE = 35

local failures: { string } = {}
local function check(ok: boolean, message: string)
	if not ok then
		table.insert(failures, message)
		log("FAIL " .. message)
	end
end

local function apart(a: number?, b: number): number
	if a == nil then
		return math.huge
	end
	return math.abs((a - b + 540) % 360 - 180)
end

local x, z, yaw = start "player"
local ex, ez = start "enemy"
local cx: number?, cz: number?
for t = 0.25, 0.75, 0.05 do
	for side = -60, 60, 20 do
		local px, pz = offset(x + (ex - x) * t, z + (ez - z) * t, yaw, 0, side)
		if cx == nil and passable(px, pz, 30) then
			cx, cz = px, pz
		end
	end
end
assert(cx and cz, "no open spot")

-- Something to shoot at that doesn't shoot back, and command centers that keep both sides in
-- the game while none of their units are about.
local target_def: string? = nil
for _, b in blueprints(faction "enemy") do
	if target_def == nil and b.kind == "structure" and b.art and not b.armed and b.cost > 0 then
		target_def = b.def
	end
end
assert(target_def, "no target structure")
type Side = { who: PlayerName, x: number, z: number }
local SIDES: { Side } = { { who = "player", x = x, z = z }, { who = "enemy", x = ex, z = ez } }
for _, side in SIDES do
	for _, b in blueprints(faction(side.who)) do
		if b.type == "CommandCenter" then
			spawn(side.who, b.def, side.x, side.z, 0)
			break
		end
	end
end

local cases: { Blueprint } = {}
local FACTIONS: { PlayableFaction } = { "eu", "apa", "gla" }
for _, f in FACTIONS do
	for _, b in blueprints(f :: PlayableFaction) do
		if (b.kind == "infantry" or b.kind == "squad") and b.art then
			table.insert(cases, b)
		end
	end
end
log(#cases .. " infantry blueprints")

local function look(id: number, name: string)
	local u = unit(id)
	if not u then
		return
	end
	camera({ x = u.x, z = u.z, distance = 8, yaw = u.yaw + 180, pitch = 30 })
	frames(2)
	screenshot(out .. "_" .. name .. ".png")
	frames(1)
end

local function describe(u: UnitInfo): string
	local v = u.visual
	if not v then
		return "no model"
	end
	return string.format(
		"%s %s body %s aim %s",
		tostring(v.clip),
		tostring(v.role),
		tostring(v.body_yaw),
		tostring(v.aim_yaw)
	)
end

local function mine(): { [number]: boolean }
	local ids: { [number]: boolean } = {}
	for _, u in units({ player = "player", structure = false }) do
		ids[u.id] = true
	end
	return ids
end

-- Waits for the units to stop (stepping off one another), for at most `limit` seconds.
local function settle(ids: { number }, limit: number)
	local deadline = now() + limit
	repeat
		wait(0.25)
		local still = true
		for _, id in ids do
			local u = unit(id)
			still = still and (u == nil or not u.moving)
		end
	until still or now() > deadline
	wait(0.5)
end

wait(3)

for _, b in cases do
	local def = b.def
	local before = mine()
	local leader = spawn("player", def, cx, cz, yaw)
	wait(0.5)
	local members: { number } = {}
	for id in mine() do
		if not before[id] then
			table.insert(members, id)
		end
	end
	check(#members > 0, def .. ": spawned")
	settle(members, 8)

	local standing: { [number]: UnitInfo } = {}
	for _, id in members do
		standing[id] = assert(unit(id))
	end
	wait(0.5)
	for _, id in members do
		local u, was = assert(unit(id)), standing[id]
		log(string.format("%s idle: %s %s", def, u.def, describe(u)))
		-- Builders head off on their own errands (GLA workers walk off unbidden).
		if math.abs(u.x - was.x) + math.abs(u.z - was.z) > 0.05 then
			log(def .. ": " .. u.def .. " walks off on its own")
			continue
		end
		local v = u.visual
		check(v ~= nil and v.role == "idle", string.format("%s: %s idles (%s)", def, u.def, describe(u)))
	end
	look(leader, def .. "_idle")

	-- Off at 60 degrees to the right of its facing; sampled once it has turned and got going.
	local u = assert(unit(leader))
	local tx, tz = offset(u.x, u.z, u.yaw, 30, 52)
	move(members, tx, tz)
	wait(2.5)
	speed(0.2)
	local starts: { [number]: UnitInfo } = {}
	for _, id in members do
		starts[id] = assert(unit(id))
	end
	wait(0.2)
	for _, id in members do
		local a, m = starts[id], assert(unit(id))
		local dx, dz = m.x - a.x, m.z - a.z
		local heading = math.deg(math.atan2(-dx, -dz))
		log(string.format("%s moving: %s heading %.1f %s", def, m.def, heading, describe(m)))
		check(math.sqrt(dx * dx + dz * dz) > 0.01, def .. ": " .. m.def .. " moves")
		local mv = m.visual
		check(mv ~= nil and mv.role == "move", string.format("%s: %s plays a move clip (%s)", def, m.def, describe(m)))
		local off = math.min(apart(mv and mv.body_yaw, heading), apart(mv and mv.aim_yaw, heading))
		check(
			off < FACING_TOLERANCE,
			string.format("%s: %s faces %.1f degrees off its heading (%s)", def, m.def, off, describe(m))
		)
	end
	look(leader, def .. "_moving")
	speed(1)
	settle(members, 6)

	if b.armed then
		local m = assert(unit(leader))
		local px, pz = offset(m.x, m.z, m.yaw, 24, 0)
		local target = spawn("enemy", target_def :: string, px, pz, 0)
		wait(0.5)
		attack(members, target)
		local shots = m.shots
		local deadline = now() + 20
		local fired = false
		while now() < deadline and not fired do
			frames(1)
			local l = unit(leader)
			fired = l ~= nil and l.shots > shots
		end
		-- Past the crossfade into the attack clip.
		wait(0.3)
		speed(0.2)
		local l = unit(leader)
		-- Suicide bombers, saboteurs and anti-infantry weapons don't shoot at a building.
		if not fired then
			log(def .. " doesn't fire at " .. (target_def :: string))
		elseif l then
			log(string.format("%s attacking: %s", def, describe(l)))
			check(
				l.visual ~= nil and (l.visual :: Visual).role == "attack",
				string.format("%s: plays an attack clip (%s)", def, describe(l))
			)
		end
		look(leader, def .. "_attacking")
		speed(1)
		remove(target)
	end
	remove(members)
	wait(0.5)
end

if #failures > 0 then
	error(#failures .. " checks failed:\n" .. table.concat(failures, "\n"))
end
log "infantry anim ok"
quit()
