--!strict
--!mode empty
-- Gun elevation: rocket artillery aims at a target far off, then at one close by. Seen from the
-- side, its launcher rack (the `Pitch` bone) rises for the lobbed rockets and lowers for the
-- near shot; a cannon tank's barrel tracks its target in line.
-- CNC_NO_FOG=1 CNC_SCRIPT=scenarios/barrels.luau
local out = "shots/barrels"

local x, z, yaw = start "player"
-- Bases keep the match going (an empty side has lost).
spawn("player", "es_commandcenter", x, z, yaw)
local ex, ez = start "enemy"
spawn("enemy", "gs_commandcenter", ex, ez)
local fx, fz = offset(x, z, yaw, 70, 40)
local artillery = spawn("player", "gu_heavyrocketartillery", fx, fz, yaw)
local tank = spawn("player", "eu_mediumcannontank", fx + 10, fz, yaw)

local function look(name: string)
	local u = assert(unit(artillery), "the artillery is gone")
	camera({ x = u.x, z = u.z, distance = 16, yaw = yaw - 90, pitch = 15 })
	wait(1)
	screenshot(out .. "_" .. name .. ".png")
end

-- Pipelines compile over the first seconds.
wait(4)
look "idle"

local far_x, far_z = offset(fx, fz, yaw, 80, 0)
local far = spawn("enemy", "es_commandcenter", far_x, far_z, yaw)
attack(artillery, far)
attack(tank, far)
wait(5)
look "far"

remove(far)
local near_x, near_z = offset(fx, fz, yaw, 20, 0)
local near = spawn("enemy", "eu_mediumcannontank", near_x, near_z, yaw + 180)
attack(artillery, near)
attack(tank, near)
wait(5)
look "near"
wait(3)
quit()
