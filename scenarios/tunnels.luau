--!strict
--!mode sandbox
-- GLA tunnel network: the player gets a tunnel entrance and an exit across the field; its
-- riflemen walk into the entrance, show up in the entrance's panel, and come out of the exit.
local out = "shots/tunnels"

local px, pz = start "player"
local ex, ez = start "enemy"
local dx, dz = ex - px, ez - pz
local len = math.sqrt(dx * dx + dz * dz)
dx, dz = dx / len, dz / len
wait(3)
spawn("player", "gs_tunnelnetwork_entrance", px + dx * 150 + dz * 60, pz + dz * 150 - dx * 60)
spawn("player", "gs_tunnelnetwork_exit", px + dx * 260 + dz * 60, pz + dz * 260 - dx * 60)
wait(0.5)
local entrance = units({ player = "player", def = "_entrance" })[1]
local exit = units({ player = "player", def = "_exit" })[1]
local riflemen: { number } = {}
for _, u in units({ player = "player", def = "riflesoldier", structure = false }) do
	table.insert(riflemen, u.id)
end
enter_tunnel(riflemen, entrance.id)
camera({ x = entrance.x, z = entrance.z, distance = 150 })
wait(1.5)
screenshot(out .. "_walking.png")
local inside = 0
for _ = 1, 40 do
	wait(0.5)
	inside = 0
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
log("riflemen:", #riflemen, "inside the network:", inside, "at", now())
select(entrance.id)
frames(3)
screenshot(out .. "_inside.png")
-- Screenshots are read back a few frames later; keep the scene until then.
wait(1)
exit_tunnel(riflemen, exit.id)
camera({ x = exit.x, z = exit.z, distance = 120 })
wait(2.5)
screenshot(out .. "_out.png")
local out_count = 0
for _, id in riflemen do
	local u = unit(id)
	if u and not u.in_tunnel then
		out_count += 1
	end
end
log("out of the exit:", out_count)
quit()
