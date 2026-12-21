--!strict
--!mode hq
-- Rally lines show only for a selected production structure: a selected harvester (which
-- researches its own upgrades, so it has a producer queue) draws none and its ground cursor is
-- the move cursor; the selected command center draws its line, and right-click moves its rally
-- point. Captures go to `shots/rally_lines/`.
local out = "shots/rally_lines/"

frames(30)
local hq = units({ player = "player", def = "commandcenter" })[1]
assert(hq, "no command center")
local _, _, yaw = start "player"
local truck = spawn("player", "eu_harvester", offset(hq.x, hq.z, yaw, 45, -30))
camera({ x = hq.x, z = hq.z, distance = 150 })
frames(2)
select(truck)
-- Long enough for every pipeline to compile in a headless run.
wait(8)
cursor(offset(hq.x, hq.z, yaw, 60, 20))
frames(5)
log(
	"harvester selected",
	assert(unit(truck)).selected,
	"command center selected",
	assert(unit(hq.id)).selected,
	"cursor",
	cursor_kind()
)
assert(cursor_kind() == "Move", "harvester: " .. tostring(cursor_kind()))
screenshot(out .. "01_harvester_selected.png")

select(hq.id)
cursor(offset(hq.x, hq.z, yaw, 60, 20))
frames(5)
log("cursor with the command center selected", cursor_kind())
assert(cursor_kind() == "SetRallyPoint", "command center: " .. tostring(cursor_kind()))
click "right"
wait(1)
screenshot(out .. "02_command_center_rally.png")
quit()
