--!strict
--!mode sandbox
-- Builders getting to their sites: the player's construction unit founds an oil derrick on the
-- nearest free oil well and builds it, then a barracks on open ground past the vehicle rows; the
-- GLA's worker founds a derrick on its nearest well. Fails if a builder never reaches a site or a
-- site never finishes.

local function until_(what: string, limit: number, done: () -> boolean)
	local deadline = now() + limit
	while not done() do
		if now() > deadline then
			error("timed out waiting for " .. what)
		end
		wait(0.25)
	end
end

-- The newest structure of a blueprint (the one just founded).
local function newest(team: PlayerRef, def: string): UnitInfo?
	local found: UnitInfo? = nil
	for _, u in units({ player = team, def = def }) do
		if not found or u.id > found.id then
			found = u
		end
	end
	return found
end

local function nearest_well(x: number, z: number): OilWellInfo
	local best: OilWellInfo?, bd: number? = nil, nil
	for _, w in oil_wells() do
		local d = (w.x - x) ^ 2 + (w.z - z) ^ 2
		if w.free and (not bd or d < bd) then
			best, bd = w, d
		end
	end
	assert(best, "no free oil well")
	return best
end

-- The closest point to `x, z` where a unit of `radius` can stand.
local function open_spot(x: number, z: number, radius: number): (number, number)
	for ring = 0, 10 do
		for i = 0, math.max(ring * 8, 1) - 1 do
			local a = i / math.max(ring * 8, 1) * 2 * math.pi
			local px, pz = x + math.cos(a) * ring * 4, z + math.sin(a) * ring * 4
			if passable(px, pz, radius) then
				return px, pz
			end
		end
	end
	error("no open ground near " .. x .. ", " .. z)
end

-- Founds `def` with `builder` at `x, z` and waits for the site to finish; fails if the builder
-- stalls on the way (ordered to move without getting anywhere for 8 s).
local function build_at(
	what: string,
	team: PlayerRef,
	builder: number,
	def: string,
	x: number,
	z: number,
	limit: number
)
	local before = newest(team, def)
	build(builder, def, x, z)
	local site: UnitInfo? = nil
	until_(what .. " to be founded", 5, function()
		site = newest(team, def)
		return site ~= nil and (before == nil or site.id ~= before.id)
	end)
	local site_id = assert(site, "no site").id
	local start_at = assert(unit(builder), "the builder is gone")
	local last = { x = start_at.x, z = start_at.z, t = now() }
	until_(what .. " to be built", limit, function()
		local b = assert(unit(builder), "the builder is gone")
		if math.abs(b.x - last.x) + math.abs(b.z - last.z) > 2 or not b.moving then
			last = { x = b.x, z = b.z, t = now() }
		elseif b.moving and now() - last.t > 8 then
			error(string.format("%s: the builder is stuck at %.0f, %.0f", what, b.x, b.z))
		end
		local s = unit(site_id)
		return s ~= nil and s.progress == nil
	end)
	log(what, "built at", now())
end

wait(1)
local dozer = units({ player = "player", def = "constructionunit" })
local player_builder: UnitInfo? = nil
for _, u in dozer do
	if u.builder then
		player_builder = u
	end
end
assert(player_builder, "no player construction unit")
camera({ x = player_builder.x, z = player_builder.z, distance = 200 })

local well = nearest_well(player_builder.x, player_builder.z)
build_at("player derrick", "player", player_builder.id, "es_oilderrick", well.x, well.z, 120)

local sx, sz = start "player"
local ex, ez = start "enemy"
local dx, dz = ex - sx, ez - sz
local len = math.sqrt(dx * dx + dz * dz)
local site_x, site_z = open_spot(sx + dx / len * 120 - dz / len * 60, sz + dz / len * 120 + dx / len * 60, 16)
build_at("player barracks", "player", player_builder.id, "es_barracks", site_x, site_z, 120)

local worker: UnitInfo? = nil
for _, u in units({ player = "enemy", def = "constructionunit" }) do
	worker = worker or u
end
if worker then
	local w = nearest_well(worker.x, worker.z)
	build_at("enemy derrick", "enemy", worker.id, "gs_oilderrick", w.x, w.z, 150)
end
log "move_builder passed"
quit()
