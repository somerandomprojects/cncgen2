--!strict
--!mode hq
-- Structure placement through the HUD and the mouse, then the construction unit building it:
-- the ghost over its build-grid cells where it fits (green) and where it doesn't (red), the
-- quarter-turn rotation, a derrick away from any oil well, a click that founds the site, the
-- builder driving to the site's edge and raising it with its build clips, and the finished
-- structure's rally line toward its data rally point. Fails if a placement is judged wrongly.
-- Run from a scratch directory; captures go to `shots/placement/`.
local out = "shots/placement/"

local function expect<T>(what: string, got: T, want: T)
	if got ~= want then
		error(`{what}: expected {want}, got {got}`)
	end
	log(what, got)
end

local function shot(name: string)
	frames(3)
	screenshot(out .. name .. ".png")
	frames(2)
end

-- Starts placing the structure whose short name contains `name`, from the builder's grid.
local function start_placing(name: string): PlacementInfo
	for i = 1, 16 do
		ui("click", "build_" .. i)
		frames(2)
		local p = placement()
		if p and string.find(p.def, name) then
			return p
		end
		if p then
			key "esc"
		end
	end
	error("no build button places " .. name)
end

frames(60)
local hq = units({ player = "player", def = "commandcenter" })[1]
local builder: UnitInfo? = nil
for _, u in units({ player = "player" }) do
	if u.builder then
		builder = u
	end
end
assert(hq and builder, "no command center or construction unit")
select(builder.id)
wait(0.5)

-- Open ground beside the command center, toward the map centre.
local _sx, _sz, yaw = start "player"
local gx, gz = offset(hq.x, hq.z, yaw, 0, 45)
camera({ x = gx, z = gz, distance = 110 })
wait(0.5)

start_placing "barracks"
cursor(gx, gz)
local p = assert(placement(), "not placing")
expect("barracks on open ground", p.valid, true)
-- es_barracks' build grid is one 12 m box: 3 × 3 cells of 4 m.
expect("barracks cells", p.cells, 9)
-- The ghost's and the cells' pipelines compile on first use.
frames(60)
shot "01_valid"

-- Over the command center: its cells are taken.
cursor(hq.x, hq.z)
p = assert(placement(), "not placing")
expect("barracks over the command center", p.reason, "blocked")
assert(p.blocked > 0 and p.blocked <= p.cells, "blocked cells out of range")
shot "02_blocked"

-- Half over the command center: some cells red, some green.
local hx, hz = offset(hq.x, hq.z, yaw, 0, 16)
cursor(hx, hz)
p = assert(placement(), "not placing")
log("half over", p.reason, p.blocked, "of", p.cells)
shot "03_partly_blocked"
key "r"
frames(2)
shot "04_turned"
key "esc"
frames(2)
expect("placement after escape", placement(), nil)

-- A derrick needs a free oil well under it. Picked while the barracks is still being placed, it
-- takes over: the barracks' ghost and its cells go with it.
start_placing "barracks"
cursor(gx, gz)
frames(2)
start_placing "derrick"
cursor(gx, gz)
expect("derrick off any well", assert(placement(), "not placing").reason, "no_oil_well")
shot "05_derrick_no_well"
key "esc"
frames(2)
expect("placement previews left drawn", placement_previews(), 0)

-- Found the barracks: a left click on valid ground.
start_placing "barracks"
cursor(gx, gz)
frames(2)
click()
frames(5)
expect("placement after the click", placement(), nil)
expect("placement previews after the click", placement_previews(), 0)
local site: UnitInfo? = nil
for _, u in units({ player = "player", def = "barracks" }) do
	site = u
end
assert(site and site.progress, "no barracks site")
log("site", site.x, site.z, "progress", site.progress)

-- The builder drives to the site's edge and works there, facing it.
local t0 = now()
while now() - t0 < 25 do
	local b = assert(unit(builder.id), "the builder is gone")
	local s = assert(unit(site.id), "the site is gone")
	if not b.moving and s.progress and s.progress > 0.05 then
		break
	end
	wait(0.25)
end
camera({ x = site.x, z = site.z, distance = 80 })
wait(2)
local b = assert(unit(builder.id), "the builder is gone")
local edge = math.sqrt((b.x - site.x) ^ 2 + (b.z - site.z) ^ 2)
log("builder from site centre", edge)
assert(edge > 6 and edge < 18, "builder is not at the barracks' edge: " .. edge)
shot "06_building"
wait(4)
shot "07_building_later"

-- Finished: selected, it shows its rally line to the data's rally point.
speed(8)
while assert(unit(site.id), "the site is gone").progress do
	wait(0.5)
end
speed(1)
select(site.id)
wait(3)
local done = assert(unit(site.id), "the barracks is gone")
expect("finished barracks produces", done.producer, true)
shot "08_rally_line"
quit()
