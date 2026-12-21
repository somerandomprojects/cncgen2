--!strict
--!mode hq
-- Breakable props: a heavy tank (a heavy crusher) rolls onto the boarded wall in the middle of
-- KapuKai (the pathfinder steers around props, so it is set down beside it and driven in) and
-- flattens it into debris. Run with CNC_NO_FOG=1 (the wall is out of sight).
local out = "shots/props"
local wall_x, wall_z = -8, 14

wait(3)
camera({ x = wall_x, z = wall_z, distance = 110 })
wait(1)
screenshot(out .. "_before.png")
wait(0.5)
spawn("player", "eu_mediumcannontank", wall_x + 1, wall_z + 1, 45)
frames(10)
screenshot(out .. "_crushed.png")
wait(3)
screenshot(out .. "_debris.png")
wait(1)
quit()
