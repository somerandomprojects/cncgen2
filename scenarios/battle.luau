--!strict
--!mode sandbox
-- Both armies meet in the middle of the map; captures the approach and the fight.
-- CNC_SCRIPT=scenarios/battle.luau CNC_SCREENSHOT_DIR is not needed: paths are given here.

local out = "shots/battle"

local function army(team)
	local ids = {}
	for _, u in units({ player = team, structure = false }) do
		if not u.builder then
			table.insert(ids, u.id)
		end
	end
	return ids
end

local px, pz = start "player"
local ex, ez = start "enemy"
local mx, mz = (px + ex) / 2, (pz + ez) / 2

move(army "player", mx, mz)
move(army "enemy", mx, mz)
camera({ x = px, z = pz, distance = 220 })
wait(2)
screenshot(out .. "_start.png")

-- Follow the player's army until it reaches the middle.
for i = 1, 6 do
	wait(4)
	local xs, zs, n = 0, 0, 0
	for _, u in units({ player = "player", structure = false }) do
		xs, zs, n = xs + u.x, zs + u.z, n + 1
	end
	if n > 0 then
		camera({ x = xs / n, z = zs / n, distance = 160 })
	end
	frames(2)
	screenshot(out .. "_" .. i .. ".png")
end

log(
	"player units left:",
	#units({ player = "player", structure = false }),
	"enemy:",
	#units({ player = "enemy", structure = false })
)
quit()
