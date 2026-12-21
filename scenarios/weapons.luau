--!strict
--!mode hq
-- Every armed unit of the starting armies, the helicopters and planes, infantry and base defenses
-- fires at a target in slow motion, close up: captures of muzzle flashes, tracers and impacts.
-- CNC_NO_FOG=1 CNC_SCRIPT=scenarios/weapons.luau; `only` below narrows the run to some units.

local out = "shots/weapons/"
local only: { [string]: boolean }? = nil -- e.g. { eu_apc = true }

-- Shooter, and whether its target flies.
local roster: { { def: string, air: boolean? } } = {
	{ def = "eu_lightreconvehicle" },
	{ def = "eu_apc" },
	{ def = "eu_apcassault" },
	{ def = "eu_mediumcannontank" },
	{ def = "eu_heavyrailguntank" },
	{ def = "eu_heavylasertank" },
	{ def = "eu_heavyrailguntank_exp" },
	{ def = "eu_lightrockethelo" },
	{ def = "eu_lightstealthhelo" },
	{ def = "eu_heavyrockethelo" },
	{ def = "eu_riflesoldier01" },
	{ def = "eu_rocketsoldier" },
	{ def = "gu_lightchemicalhelo" },
	{ def = "gu_lightreconvehicle" },
	{ def = "gu_lightchemicalvehicle" },
	{ def = "gu_lightrocketvehicle" },
	{ def = "gu_mediumcannontruck" },
	{ def = "gu_mediumcannontank" },
	{ def = "gu_mediumemptruck" },
	{ def = "gu_mediumtoxintank" },
	{ def = "gu_heavyshrapneltank" },
	{ def = "gu_heavytoxinartillery" },
	{ def = "gu_heavyrocketartillery" },
	{ def = "gu_rebelsoldier01" },
	{ def = "au_lightgunhelo" },
	{ def = "au_airfighter" },
	{ def = "es_basedefensegun" },
	{ def = "es_basedefenserailgun" },
	{ def = "es_basedefensecannon", air = true },
	{ def = "es_basedefenserocket", air = true },
	{ def = "gs_basedefenserocket" },
	{ def = "gs_basedefensesalvage", air = true },
	{ def = "gs_basedefensetoxic" },
	{ def = "gs_basedefensemissile" },
}

-- A unit's volleys fired, while it exists.
local function shots(id: number): number?
	local u = unit(id)
	return u and u.shots
end

local px, pz = start "player"
local ex, ez = start "enemy"
-- Open ground between the bases; the camera looks north, the shooter fires east (screen right,
-- Bevy -X).
local x, z = px + (ex - px) * 0.32 - 40, pz + (ez - pz) * 0.32 + 20
-- Game seconds after the first volley to capture: muzzle flash, flight, impact.
local moments = { 0, 0.04, 0.1, 0.2, 0.35, 0.6 }

-- Let the first frames' uploads settle.
frames(120)
for _, entry in ipairs(roster) do
	local name, air = entry.def, entry.air
	if not only or only[name] then
		local shooter = spawn("player", name, x, z, 90)
		local target = spawn("enemy", air and "gu_lightchemicalhelo" or "gu_battlebus", x - 26, z, -90)
		speed(1)
		frames(2)
		-- Up to 6 game seconds for the first volley.
		local t0 = now()
		while shots(shooter) == 0 and now() - t0 < 6 do
			local u = assert(unit(shooter), "the shooter is gone")
			camera({ x = u.x - 10, z = u.z, distance = 80, yaw = 0 })
			frames(1)
		end
		speed(0.1)
		local fired = now()
		for k, t in ipairs(moments) do
			wait(math.max(0, fired + t - now()))
			screenshot(out .. name .. "_" .. k .. ".png")
		end
		log(name, "volleys", shots(shooter) or "gone")
		frames(2)
		speed(1)
		remove({ shooter, target })
		frames(2)
	end
end
wait(0.5)
quit()
