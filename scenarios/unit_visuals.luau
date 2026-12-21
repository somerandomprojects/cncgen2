--!strict
--!mode sandbox
-- Unit models as drawn: vehicles, infantry, construction units, harvesters and helicopters, each
-- alone in a clearing, idle and then going off at an angle. Every one must be skinned and
-- textured, play a clip where its rig has them, and face the way it goes: a vehicle's body joint
-- (`Chassis`) turns the model the way the unit drives, a soldier's body or rifle follows its run
-- and its rifle points ahead when it stands. Close-ups from behind (the unit's forward is up the screen),
-- at a fifth of game speed while moving.
-- CNC_NO_FOG=1 CNC_DEBUG_FACING=1 CNC_SCRIPT=scenarios/unit_visuals.luau
local out = "shots/unit_visuals"

type Case = {
	def: string,
	-- Soldiers' hips sway with the stride and turn with an aiming stance.
	infantry: boolean,
	-- Whether the idle pose aims a weapon straight ahead.
	aims: boolean,
}

local CASES: { Case } = {
	{ def = "eu_mediumcannontank", infantry = false, aims = false },
	{ def = "au_heavycannontank", infantry = false, aims = false },
	{ def = "gu_heavyrocketartillery", infantry = false, aims = false },
	{ def = "gu_battlebus", infantry = false, aims = false },
	{ def = "eu_apc", infantry = false, aims = false },
	{ def = "eu_riflesoldier01", infantry = true, aims = true },
	{ def = "gu_rebelsoldier01", infantry = true, aims = true },
}
-- Each faction's construction units and harvesters, and its first helicopter.
local FACTIONS: { PlayableFaction } = { "eu", "apa", "gla" }
for _, faction in FACTIONS do
	local heli = false
	for _, b in blueprints(faction :: PlayableFaction) do
		local wanted = b.type == "Construction" or b.harvester or (not heli and b.kind == "aircraft" and b.hovering)
		if wanted and b.animated and b.cost > 0 then
			table.insert(CASES, { def = b.def, infantry = b.kind == "squad" or b.kind == "infantry", aims = false })
			heli = heli or b.kind == "aircraft"
		end
	end
end

-- Within these many degrees, the model faces the way the unit goes.
local VEHICLE_TOLERANCE = 8
local INFANTRY_TOLERANCE = 35
local AIM_TOLERANCE = 15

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
-- An open spot on the way to the enemy, with room to drive off.
local cx: number?, cz: number?
for t = 0.25, 0.75, 0.05 do
	for side = -60, 60, 20 do
		local px, pz = offset(x + (ex - x) * t, z + (ez - z) * t, yaw, 0, side)
		if cx == nil and passable(px, pz, 14) then
			cx, cz = px, pz
		end
	end
end
assert(cx and cz, "no open spot")

local function look(id: number, name: string)
	local u = assert(unit(id), "the unit is gone")
	camera({ x = u.x, z = u.z, distance = 16, yaw = u.yaw + 180, pitch = 50 })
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
		"clip %s skinned %s textured %s body %s aim %s",
		tostring(v.clip),
		tostring(v.skinned),
		tostring(v.textured),
		tostring(v.body_yaw),
		tostring(v.aim_yaw)
	)
end

-- Pipelines compile over the first seconds.
wait(3)

for _, case in CASES do
	local def = case.def
	local b = blueprint(def)
	local animated = b == nil or b.animated
	local id = spawn("player", def, cx, cz, yaw)
	speed(1)
	wait(2)
	local u = unit(id)
	check(u ~= nil, def .. ": spawned")
	if not u then
		continue
	end
	log(string.format("%s idle: yaw %.1f %s", def, u.yaw, describe(u)))
	look(id, def .. "_idle")
	local v = u.visual
	check(v ~= nil, def .. ": has a model")
	if v then
		check(v.skinned, def .. ": skinned")
		check(v.textured, def .. ": textured")
		check(not animated or v.clip ~= nil, def .. ": plays a clip when idle")
		if case.aims then
			check(
				apart(v.aim_yaw, u.yaw) < AIM_TOLERANCE,
				string.format("%s: idle aim %s vs unit yaw %.1f", def, tostring(v.aim_yaw), u.yaw)
			)
		elseif not case.infantry then
			check(
				apart(v.body_yaw, u.yaw) < VEHICLE_TOLERANCE,
				string.format("%s: idle body yaw %s vs unit yaw %.1f", def, tostring(v.body_yaw), u.yaw)
			)
		end
	end

	-- Off at 60 degrees to the right of its facing; sampled once it has turned and got going.
	local tx, tz = offset(u.x, u.z, u.yaw, 30, 52)
	move(id, tx, tz)
	wait(2.5)
	speed(0.2)
	local a = assert(unit(id), "the unit is gone")
	wait(0.2)
	local m = assert(unit(id), "the unit is gone")
	local dx, dz = m.x - a.x, m.z - a.z
	local heading = math.deg(math.atan2(-dx, -dz))
	log(string.format("%s moving: heading %.1f yaw %.1f %s", def, heading, m.yaw, describe(m)))
	look(id, def .. "_moving")
	check(math.sqrt(dx * dx + dz * dz) > 0.01, def .. ": moves")
	local mv = m.visual
	if mv then
		check(not animated or mv.clip ~= nil, def .. ": plays a clip when moving")
		-- A rifleman's hips turn with how it carries its rifle; the rifle points the way it runs.
		local facing = if case.aims then mv.aim_yaw else mv.body_yaw
		local tolerance = if case.infantry then INFANTRY_TOLERANCE else VEHICLE_TOLERANCE
		check(
			apart(facing, heading) < tolerance,
			string.format("%s: moving facing %s vs heading %.1f", def, tostring(facing), heading)
		)
	end
	speed(1)
	remove(id)
	wait(0.5)
end

if #failures > 0 then
	error(#failures .. " checks failed:\n" .. table.concat(failures, "\n"))
end
log "unit visuals ok"
quit()
