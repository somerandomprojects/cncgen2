--!strict
--!mode sandbox
-- Vehicles kicking up dust while they drive (`RtsEffectComponentData` started on move start,
-- stopped on move stop): the construction unit and a harvester drive across open ground side by
-- side, captured close up while moving and after they stop. The footage
-- (0aeIinW8Wwc at 86.5-88 s) shows a faint brown dust trail behind a driving harvester.
-- Captures go to `shots/driving_dust/`.
local out = "shots/driving_dust/"

wait(1)
local dozer = units({ player = "player", def = "constructionunit" })[1]
local truck = units({ player = "player", def = "harvester" })[1]
assert(dozer and truck, "no construction unit or harvester")
local sx, sz, yaw = start "player"
local ax, az = offset(sx, sz, yaw, 80, -60)
local bx, bz = offset(sx, sz, yaw, 80, 60)
move(dozer.id, ax, az)
move(truck.id, ax + 12, az)
wait(8)
move(dozer.id, bx, bz)
move(truck.id, bx + 12, bz)
wait(2.5)
local d = assert(unit(dozer.id))
camera({ x = d.x, z = d.z, distance = 70 })
frames(2)
screenshot(out .. "01_driving.png")
wait(0.7)
d = assert(unit(dozer.id))
camera({ x = d.x, z = d.z, distance = 70 })
frames(2)
screenshot(out .. "02_driving.png")
while assert(unit(dozer.id)).moving do
	wait(0.25)
end
wait(4)
d = assert(unit(dozer.id))
camera({ x = d.x, z = d.z, distance = 70 })
frames(2)
screenshot(out .. "03_stopped.png")
quit()
