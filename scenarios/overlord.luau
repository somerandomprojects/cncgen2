--!strict
--!mode hq
-- Unit upgrades with model parts and weapons: an APA Overlord joins the player and researches its
-- gatling turret, which shows the turret's `Upgrade03` part and switches its "Gat" weapon on.
local out = "shots/overlord"

wait(3)
local px, pz = start "player"
local ex, ez = start "enemy"
local x, z = px + (ex - px) * 0.2, pz + (ez - pz) * 0.2
spawn("player", "au_heavycannontank", x, z, 45)
wait(0.5)
local tank = units({ player = "player", def = "au_heavycannontank" })[1]
camera({ x = x, z = z, distance = 60, yaw = 0 })
select(tank.id)
wait(1)
screenshot(out .. "_before.png")
research(tank.id, "apa_overlordgat")
wait(12)
screenshot(out .. "_gatling.png")
wait(1)
quit()
