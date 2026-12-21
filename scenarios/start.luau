--!strict
-- The opening of a match in the default mode: captures each side's start and checks it holds the
-- original alpha's starting set (Beginner's Guide): a supply center, no command center, and per
-- faction EU 1 harvester + 1 construction unit, GLA 4 workers, plus starting credits.
local out = "shots/start"

local EXPECTED: { [string]: { harvesters: number, builders: number } } = {
	eu = { harvesters = 1, builders = 1 },
	apa = { harvesters = 2, builders = 1 },
	gla = { harvesters = 0, builders = 4 },
}

-- Let the first frames' pipelines and uploads settle.
frames(300)

local teams: { PlayerRef } = { "player", "enemy" }
for _, team: PlayerRef in teams do
	local depot = units({ player = team, def = "supplycenter" })[1]
	assert(depot, team .. " has no supply center")
	assert(#units({ player = team, def = "commandcenter" }) == 0, team .. " starts with a command center")
	local harvesters, builders = 0, 0
	for _, u in units({ player = team, structure = false }) do
		if u.builder then
			builders += 1
		elseif string.find(string.lower(u.def), "harvester") then
			harvesters += 1
		end
	end
	local want = EXPECTED[faction(team)]
	log(team, faction(team), "credits", credits(team), depot.def, "harvesters", harvesters, "builders", builders)
	assert(want, "no expected start for " .. faction(team))
	assert(harvesters == want.harvesters, team .. " has " .. harvesters .. " harvesters, wants " .. want.harvesters)
	assert(builders == want.builders, team .. " has " .. builders .. " construction units, wants " .. want.builders)
	assert(credits(team) > 0, team .. " has no money")
	camera({ x = depot.x, z = depot.z, distance = 150, yaw = start_view(team) + 180 })
	wait(1)
	screenshot(out .. "_" .. team .. ".png")
	-- Screenshots are taken a frame later; keep the camera here until then.
	frames(3)
end
quit()
