--!strict
--!mode empty
-- Terrain scatter: the meshes the terrain's scattering layers strew (bush, small trees, branches,
-- rubble), at game distance and close up. Monsoon's forests are its densest scatter:
-- CNC_LEVEL=levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo CNC_NO_FOG=1 CNC_BRIGHTNESS=0.3.
local out = "shots/scatter"

wait(2)
local views = {
	{ name = "edge", x = 330, z = 440, distance = 130 },
	{ name = "close", x = 330, z = 440, distance = 45 },
	{ name = "far", x = 330, z = 440, distance = 300 },
}
for _, v in views do
	camera({ x = v.x, z = v.z, distance = v.distance })
	wait(3)
	screenshot(out .. "_" .. v.name .. ".png")
end
-- The far view brings instances into their fade band; its pipeline variant compiles first.
wait(3)
quit()
