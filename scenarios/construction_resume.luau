--!strict
--!mode hq
-- Stopping and resuming construction: the construction unit founds a barracks, is ordered away
-- part-way (the site keeps its progress and stops rising), then a second construction unit is
-- right-clicked onto the unfinished site (resume cursor) and finishes it. While the second one
-- works, the first gets no resume cursor over the site: one builder at a time, as in Generals.
-- Captures go to `shots/construction_resume/`.
local out = "shots/construction_resume/"

-- A unit that must still exist.
local function get(id: number): UnitInfo
	return assert(unit(id), "unit " .. id .. " is gone")
end

local function until_(what: string, limit: number, done: () -> boolean)
	local deadline = now() + limit
	while not done() do
		if now() > deadline then
			error("timed out waiting for " .. what)
		end
		wait(0.1)
	end
end

frames(30)
local dozer = units({ player = "player", def = "constructionunit" })[1]
assert(dozer, "no construction unit")
local sx, sz, yaw = start "player"
local x, z = offset(sx, sz, yaw, 70, 40)
build(dozer.id, "barracks", x, z, start_view "player")
local found: UnitInfo?
until_("the site", 5, function()
	found = units({ player = "player", def = "barracks" })[1]
	return found ~= nil
end)
local site = assert(found, "no site")
camera({ x = site.x, z = site.z, distance = 120 })
until_("building to start", 60, function()
	return (get(site.id).progress or 0) > 0.25
end)
screenshot(out .. "01_building.png")

-- Ordered away: construction stops where it got to.
local away_x, away_z = offset(site.x, site.z, yaw, -10, -45)
select(dozer.id)
cursor(away_x, away_z)
click "right"
wait(0.5)
local held = assert(get(site.id).progress, "the site finished")
wait(4)
local still = assert(get(site.id).progress, "the site finished")
log("progress after the builder left", held, "->", still)
assert(math.abs(still - held) < 1e-3, "the site kept rising without its builder")
screenshot(out .. "02_abandoned.png")

-- A second construction unit takes it up from the site, by right-click.
local helper = spawn("player", "constructionunit", offset(site.x, site.z, yaw, -10, 45))
frames(5)
select(helper)
cursor(site.x, site.z)
frames(3)
log("cursor over the unfinished site", cursor_kind())
assert(cursor_kind() == "Repair", "no resume cursor over the unfinished site: " .. tostring(cursor_kind()))
click "right"
until_("the second builder to resume", 30, function()
	return (get(site.id).progress or 1) > still + 0.02
end)
screenshot(out .. "03_resumed.png")

-- The first builder can't join in while the second works on it.
select(dozer.id)
cursor(site.x, site.z)
frames(3)
log("cursor for the first builder over the busy site", cursor_kind())
assert(cursor_kind() ~= "Repair", "a second builder was offered the busy site")

until_("the site to finish", 120, function()
	return get(site.id).progress == nil
end)
screenshot(out .. "04_finished.png")
quit()
