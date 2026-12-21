--!strict
--!mode sandbox
-- Research: the player's war factory researches an upgrade next to its units in the build grid,
-- and the enemy (GLA) war factory takes its toxin upgrade, which raises the add-on model and
-- opens its locked units. Run with CNC_NO_FOG=1 to see the enemy base.
local out = "shots/research"

local function first(filter)
	return units(filter)[1]
end

local factory = first({ player = "player", def = "warfactory" })
local gla = first({ player = "enemy", def = "gs_warfactory" })
research(factory.id, "eu_apcrepair")
research(gla.id, "toxinfactory2")
select(factory.id)
camera({ x = factory.x, z = factory.z, distance = 200 })
wait(4)
screenshot(out .. "_queued.png")

camera({ x = gla.x, z = gla.z, distance = 130 })
wait(12)
screenshot(out .. "_gla_before.png")
wait(10)
screenshot(out .. "_gla_toxin.png")
log("player factory queue:", assert(unit(factory.id), "the war factory is gone").queue, "credits:", credits "player")
quit()
