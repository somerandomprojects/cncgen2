--!strict
--!mode hq
-- The move-order marker frame by frame, slowed to 1/20 speed and frozen for each capture. A unit
-- is right-clicked onto open ground, then onto a 12° and a 20° slope seen from a low camera.
-- The original (footage at 15 fps, `move_marker_A_84.9-85.8s_zoom2x.png`): four arrows at full
-- size swing out over their outer ends into the ground, vanish about 0.5 s after the click,
-- swing back into place by about 0.8 s and are gone after their 0.92 s.
-- Captures go to `shots/move_marker/<spot>/`.
local out = "shots/move_marker/"

frames(30)
local sx, sz, yaw = start "player"
local fx, fz = offset(sx, sz, yaw, 60, -30)

-- name, ground point, camera distance, yaw and pitch (degrees), ticks between captures.
type Spot = { name: string, x: number, z: number, distance: number, yaw: number, pitch: number?, step: number }
local spots: { Spot } = {
	-- From the top-down camera the footage uses.
	{ name = "flat", x = fx, z = fz, distance = 70, yaw = 0, pitch = nil, step = 2 },
	-- Looking down a 12° slope, and up a 20° one.
	{ name = "slope12", x = 110, z = 92, distance = 45, yaw = 0, pitch = 30, step = 3 },
	{ name = "slope20", x = 98, z = -64, distance = 45, yaw = 90, pitch = 30, step = 3 },
}

for _, s in spots do
	assert(passable(s.x, s.z), `{s.name} is not passable`)
	-- A scout beside the spot, to order there and to see it through the fog.
	local scout = spawn("player", "eu_lightreconvehicle", s.x + 12, s.z + 12, 0)
	frames(5)
	camera({ x = s.x, z = s.z, distance = s.distance, yaw = s.yaw, pitch = s.pitch })
	wait(2)
	select(scout)
	cursor(s.x, s.z)
	frames(5)
	speed(0.05)
	click "right"
	local clicked = now()
	while now() - clicked <= 1.0 do
		-- Frozen while captured, so each shot shows exactly its moment.
		speed(0)
		frames(4)
		screenshot(string.format("%s%s/%.3fs.png", out, s.name, now() - clicked))
		frames(4)
		speed(0.05)
		ticks(s.step)
	end
	speed(1)
	remove(scout)
	wait(1)
end
quit()
