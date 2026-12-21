--!strict
--!mode sandbox
-- The HUD's grid and panels for research, garrisons, tunnels and forward deploy. Run from a
-- scratch directory; captures go to `shots/hud_features/`.

local out = "shots/hud_features/"
local function shot(name: string)
	frames(3)
	screenshot(out .. name .. ".png")
	frames(2)
end

wait(2)

-- Research next to the war factory's units: queue one through the grid, hover another.
local factory = units({ player = "player", def = "warfactory" })[1]
select(factory.id)
camera({ x = factory.x, z = factory.z, distance = 200 })
wait(0.5)
research(factory.id, "eu_apcrepair")
wait(1)
shot "01_research_queued"
ui("hover", "research_2")
wait(0.2)
shot "02_research_tooltip"
ui("leave", "research_2")

-- A garrison: infantry go in, the grid offers Evacuate with the occupant count.
local bunker = units({ player = "player", def = "bunker" })[1]
if bunker then
	local infantry: { number } = {}
	for _, u in units({ player = "player", def = "soldier" }) do
		table.insert(infantry, u.id)
	end
	enter(infantry, bunker.id)
	select(bunker.id)
	camera({ x = bunker.x, z = bunker.z, distance = 130 })
	local deadline = now() + 40
	while (assert(unit(bunker.id), "the bunker is gone").occupants or 0) < 1 and now() < deadline do
		wait(0.5)
	end
	wait(1)
	ui("hover", "evacuate_1")
	wait(0.2)
	shot "03_garrison_evacuate"
	ui("leave", "evacuate_1")
	ui("click", "evacuate_1")
	wait(1)
	shot "04_garrison_emptied"
end

-- A tunnel network: units inside show in the entrance's panel.
local px, pz = start "player"
local ex, ez = start "enemy"
local dx, dz = ex - px, ez - pz
local len = math.sqrt(dx * dx + dz * dz)
dx, dz = dx / len, dz / len
spawn("player", "gs_tunnelnetwork_entrance", px + dx * 150 + dz * 60, pz + dz * 150 - dx * 60)
wait(0.5)
local entrance = units({ player = "player", def = "_entrance" })[1]
local riflemen: { number } = {}
for _, u in units({ player = "player", def = "riflesoldier", structure = false }) do
	table.insert(riflemen, u.id)
end
enter_tunnel(riflemen, entrance.id)
for _ = 1, 40 do
	wait(0.5)
	local inside = 0
	for _, id in riflemen do
		local u = unit(id)
		if u and u.in_tunnel then
			inside += 1
		end
	end
	if inside == #riflemen then
		break
	end
end
select(entrance.id)
camera({ x = entrance.x, z = entrance.z, distance = 150 })
wait(0.5)
shot "05_tunnel_panel"

-- Forward deploy: an aircraft's grid lists its squads.
spawn("player", "au_lightcasteraircraft", px + dx * 100, pz + dz * 100)
wait(0.5)
local aircraft = units({ player = "player", def = "lightcasteraircraft" })[1]
select(aircraft.id)
camera({ x = aircraft.x, z = aircraft.z, distance = 120 })
wait(3)
shot "06_deploy_grid"
ui("hover", "deploy_1")
wait(0.2)
shot "07_deploy_tooltip"
ui("click", "deploy_1")
ui("leave", "deploy_1")
wait(0.5)
shot "08_deploying"
quit()
