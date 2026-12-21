--!strict
--!mode sandbox
-- Veterancy: three of the player's tanks are credited enough experience for levels 1, 2 and 3
-- (the thresholds in their blueprints), gain the levels' effects and wear the matching chevrons.
local out = "shots/veterancy"

wait(3)
local army: { UnitInfo } = {}
for _, def in { "eu_mediumcannontank", "eu_apc", "eu_heavylasertank" } do
	table.insert(army, units({ player = "player", def = def })[1])
end
camera({ x = army[1].x, z = army[1].z, distance = 160 })
experience(army[1].id, 3)
experience(army[2].id, 6)
experience(army[3].id, 10)
frames(2)
screenshot(out .. "_levelup.png")
wait(3)
for i = 1, 3 do
	local u = assert(unit(army[i].id), "a tank is gone")
	log(u.def, "level", u.level, "max hp", army[i].max_hp, "->", u.max_hp)
end
screenshot(out .. "_chevrons.png")
wait(1)
quit()
