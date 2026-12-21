--!strict
--!mode hq
-- How a structure under construction is drawn, for an EU barracks and a supply center: placed and
-- not yet started it is the structure's white ghost; once the construction unit works on it, its
-- build rig (scaffolding assembling the structure) at the progress the simulation has reached;
-- finished, its own model. Fails if a site isn't drawn at any of these points. Hovering the
-- finished supply center shows its harvester count. Captures go to `shots/construction_visuals/`.
local out = "shots/construction_visuals/"

local function get(id: number): UnitInfo
	return assert(unit(id), "unit " .. id .. " is gone")
end

local function until_(what: string, limit: number, done: () -> boolean)
	local deadline = now() + limit
	while not done() do
		if now() > deadline then
			error("timed out waiting for " .. what)
		end
		ticks(1)
	end
end

-- The site's model as drawn, which must be there and have meshes.
local function drawn(u: UnitInfo, what: string): Visual
	local v = assert(u.visual, what .. ": the site isn't drawn")
	assert(v.parts > 0, what .. ": the site has no meshes")
	return v
end

local dozer = assert(units({ player = "player", def = "constructionunit" })[1], "no construction unit")
local hq = assert(units({ player = "player", def = "commandcenter" })[1], "no command center")
local _sx, _sz, yaw = start "player"

local function construct(def: string, name: string, ahead: number, right: number)
	local x, z = offset(hq.x, hq.z, yaw, ahead, right)
	-- Away from the builder, so the site waits a moment for it.
	local d = get(dozer.id)
	build(d.id, def, x, z, start_view "player")
	local found: UnitInfo?
	until_("the " .. name .. " site", 5, function()
		found = units({ player = "player", def = def })[1]
		return found ~= nil
	end)
	local site = assert(found, "no site")
	camera({ x = site.x, z = site.z, distance = 110 })
	frames(3)
	local s = get(site.id)
	assert(s.progress == 0, name .. ": the builder started at once")
	local placed = drawn(s, name .. " placed")
	assert(placed.site == "ghost", name .. " placed: drawn as " .. tostring(placed.site))
	screenshot(out .. name .. "_00_placed.png")
	for _, at in { 0.3, 0.7 } do
		until_(name .. " to reach " .. at, 120, function()
			return (get(site.id).progress or 1) >= at
		end)
		local v = drawn(get(site.id), name .. " at " .. at)
		assert(v.site == "rig", name .. " at " .. at .. ": drawn as " .. tostring(v.site))
		log(name, "at", get(site.id).progress, "drawn as", v.site, v.parts, "meshes")
		screenshot(out .. `{name}_{math.floor(at * 100)}.png`)
	end
	until_(name .. " to finish", 120, function()
		return get(site.id).progress == nil
	end)
	frames(3)
	local v = drawn(get(site.id), name .. " finished")
	assert(v.site == nil, name .. " finished: still drawn as " .. tostring(v.site))
	screenshot(out .. name .. "_100.png")
	return site
end

frames(30)
construct("barracks", "barracks", 0, 45)
-- The player's faction's supply center.
local depot_def: string? = nil
for _, b in blueprints(faction "player") do
	if b.type == "ResourceDepot" and b.art and b.cost > 0 then
		depot_def = b.def
	end
end
local depot = construct(assert(depot_def, "no supply center blueprint"), "supplycenter", 40, -45)
-- Hovered, the supply center counts its harvesters (none yet) out of the most it wants.
cursor(depot.x, depot.z)
frames(5)
screenshot(out .. "supplycenter_hovered.png")
quit()
