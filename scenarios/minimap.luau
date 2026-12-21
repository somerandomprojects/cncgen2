--!strict
--!mode sandbox
-- The minimap's markers layer redraws every frame: a column of tanks drives across the map and
-- the camera pans, and consecutive frames of the minimap are captured. Fails if the markers lag
-- behind by more than a frame. Run from a scratch directory; captures go to `shots/minimap/`.
local out = "shots/minimap/"

wait(2)
local px, pz = start "player"
local ex, ez = start "enemy"
local tanks = {}
for _, u in units({ player = "player" }) do
	if not u.structure and u.def ~= "" and #tanks < 6 then
		table.insert(tanks, u.id)
	end
end
move(tanks, (px + ex) / 2, (pz + ez) / 2)
camera({ x = px, z = pz, distance = 150 })
wait(3)
cursor_screen(1599, 300)
for i = 1, 8 do
	frames(1)
	screenshot(out .. "frame_" .. i .. ".png")
end
cursor_screen(800, 450)
frames(3)
quit()
