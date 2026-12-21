--!strict
--!mode sandbox
-- Screenshots for the README: the player's base, then both armies meeting, framed close.

local out = "shots/showcase"

local function army(team: PlayerRef): { number }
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

wait(3)
camera({ x = px, z = pz, distance = 120 })
wait(1)
screenshot(out .. "_base.png")
frames(3)

move(army "player", mx, mz)
move(army "enemy", mx, mz)

-- Frame the closest pair of enemies once they are near each other.
for i = 1, 10 do
	wait(3)
	local best, bx, bz = math.huge, mx, mz
	for _, a in units({ player = "player", structure = false }) do
		for _, b in units({ player = "enemy", structure = false }) do
			local d = (a.x - b.x) ^ 2 + (a.z - b.z) ^ 2
			if d < best then
				best, bx, bz = d, (a.x + b.x) / 2, (a.z + b.z) / 2
			end
		end
	end
	camera({ x = bx, z = bz, distance = 100 })
	frames(2)
	screenshot(out .. "_fight_" .. i .. ".png")
	frames(3)
end
quit()
