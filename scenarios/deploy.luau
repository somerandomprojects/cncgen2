--!strict
--!mode hq
-- Forward deploy: an APA caster aircraft joins the player and drops a squad where it hovers.
local out = "shots/deploy"

wait(3)
local px, pz = start "player"
local ex, ez = start "enemy"
local x, z = px + (ex - px) * 0.25, pz + (ez - pz) * 0.25
spawn("player", "au_lightcasteraircraft", x, z)
wait(0.5)
local aircraft = units({ player = "player", def = "lightcasteraircraft" })[1]
camera({ x = x, z = z, distance = 120 })
select(aircraft.id)
wait(4)
deploy(aircraft.id, "riflesoldier")
frames(3)
screenshot(out .. "_deploying.png")
wait(6)
screenshot(out .. "_dropped.png")
log("riflemen near the aircraft:", #units({ player = "player", def = "au_riflesoldier" }), "credits:", credits "player")
quit()
