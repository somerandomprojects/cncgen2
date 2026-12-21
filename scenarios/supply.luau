--!strict
--!mode hq
-- A supply center from the construction unit through to its first harvester: founded beside a
-- free resource center, raised, then the harvester queued at it rolls out to the default rally
-- point (the blueprint's `UserDefinedRallyPoint`) and goes to work. The data gives a supply
-- center no free harvester, so none appears until one is queued. Run from a scratch directory;
-- captures go to `shots/supply/`.
local out = "shots/supply/"

frames(60)
local builder: UnitInfo? = nil
for _, u in units({ player = "player" }) do
	if u.builder then
		builder = u
	end
end
local sx, sz, yaw = start "player"
-- The base's own resource center is at the start point; the supply center goes beside it.
local node: Resource? = nil
for _, r in resources() do
	if r.kind == "supply" and (not node or (r.x - sx) ^ 2 + (r.z - sz) ^ 2 < (node.x - sx) ^ 2 + (node.z - sz) ^ 2) then
		node = r
	end
end
-- The player's faction's supply center and the harvester it builds.
local depot: Blueprint?, harvester: string? = nil, nil
for _, b in blueprints(faction "player") do
	if b.type == "ResourceDepot" and b.art and b.cost > 0 then
		depot = b
	end
end
assert(depot, "no supply center blueprint")
for _, name in depot.builds do
	if assert(blueprint(name), "no blueprint " .. name).harvester then
		harvester = name
	end
end
log("supply center", depot.def, "harvester", harvester)
assert(node, "no resource center")
assert(builder, "no construction unit")
local x, z = offset(node.x, node.z, yaw, 10, -40)
build(builder.id, depot.def, x, z, start_view "player")
frames(5)
local site = units({ player = "player", def = depot.def })[1]
assert(site and site.progress, "no supply center site")
camera({ x = site.x, z = site.z, distance = 110 })
wait(8)
screenshot(out .. "01_building.png")
speed(10)
while assert(unit(site.id), "the site is gone").progress do
	wait(0.5)
end
speed(1)
wait(1)
local harvesters = #units({ player = "player", def = harvester })
log("harvesters when the supply center finishes", harvesters)
assert(harvesters == 0, "the data defines no free harvester")
select(site.id)
wait(2)
screenshot(out .. "02_finished_rally.png")
local harvester_def = assert(harvester, "no harvester on the supply center's build list")
enqueue(site.id, harvester_def)
frames(3)
log("queued at the supply center", assert(unit(site.id), "the supply center is gone").queue)
speed(4)
local h: UnitInfo? = nil
local t0 = now()
while not h and now() - t0 < 60 do
	wait(0.5)
	h = units({ player = "player", def = harvester })[1]
end
assert(h, "no harvester came out")
wait(1)
speed(1)
screenshot(out .. "03_harvester_out.png")
wait(10)
camera({ x = node.x, z = node.z, distance = 130 })
wait(2)
screenshot(out .. "04_harvesting.png")

-- Right-clicking the supply center with the harvester part-loaded sends it to unload what it
-- carries there (Generals' supply truck), under the deposit cursor.
local worker = assert(h, "no harvester").id
local t1 = now()
while (assert(unit(worker), "the harvester is gone").load or 0) < 1 and now() - t1 < 60 do
	wait(0.25)
end
local carried = assert(unit(worker), "the harvester is gone").load or 0
assert(carried > 0, "the harvester never loaded anything")
camera({ x = site.x, z = site.z, distance = 130 })
select(worker)
cursor(site.x, site.z)
frames(3)
log("cursor over the supply center", cursor_kind())
assert(cursor_kind() == "Deposit", "no deposit cursor over the supply center: " .. cursor_kind())
local before = credits "player"
click "right"
frames(2)
carried = assert(unit(worker), "the harvester is gone").load or 0
log("ordered to unload", carried)
local seen: Popup? = nil
local t2 = now()
while not seen and now() - t2 < 60 do
	ticks(1)
	seen = popups()[1]
end
local popup = assert(seen, "no cash popup after the unload")
local gained = credits "player" - before
log("unloaded", gained, "popup", popup.amount, popup.x, popup.y)
assert(gained > 0 and math.abs(gained - carried) <= 2, `unloaded {gained}, carried {carried}`)
screenshot(out .. "05_unloaded.png")
-- The popup rises from above the supply center: over it on screen, not somewhere else.
cursor(site.x, site.z)
frames(1)
local px, py = pointer()
local at_x: number = assert(px, "no pointer")
local at_y: number = assert(py, "no pointer")
log("supply center on screen", at_x, at_y)
assert(
	math.abs(popup.x - at_x) < 80 and popup.y < at_y and at_y - popup.y < 250,
	`popup at {popup.x},{popup.y}, supply center at {at_x},{at_y}`
)
quit()
