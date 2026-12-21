--!strict
-- EU's harvester run as the effects show it: the skirmish start's harvester helicopter flies to the resource
-- center, gathers and flies back to the supply center to unload. Captured close up on the first
-- harvester through a whole run, every half second. Captures go to `shots/harvester_fx/`.
--
-- Then several more cycles of every harvester: two more produced at the supply center, and one
-- sent to the dock with a right-click while it carries a partial load. Throughout, a harvester's
-- crate is drawn exactly while it carries something, outside its pick-up and drop-off clips (which
-- raise and put down the crate partway through). Run it with `CNC_REALTIME=1` too: real-time
-- pacing draws frames without ticks and runs several ticks in one frame.
local out = "shots/harvester_fx/"

wait(1)
local h = units({ player = "player", def = "harvester" })[1]
assert(h, "no harvester")
log("harvester", h.def)
local depot = assert(units({ player = "player", def = "supplycenter" })[1], "no supply center")

local checked, mismatched = 0, 0
-- Checks every harvester's crate against its load.
local function check()
	for _, u in units({ player = "player", def = "harvester" }) do
		local v = u.visual
		local clip = v and v.clip and string.lower(v.clip) or ""
		local transfer = string.find(clip, "_drpa") or string.find(clip, "_pica")
		if v and v.cargo ~= nil and not transfer then
			checked += 1
			local loaded = (u.load or 0) > 0
			if v.cargo ~= loaded then
				mismatched += 1
				log(
					string.format(
						"crate %s with load %.1f: harvester %d clip %s at %.0f %.0f",
						v.cargo and "shown" or "hidden",
						u.load or 0,
						u.id,
						clip,
						u.x,
						u.z
					)
				)
			end
		end
	end
end

local t0 = now()
local n = 0
while now() - t0 < 40 do
	local u = assert(unit(h.id), "the harvester is gone")
	camera({ x = u.x, z = u.z, distance = 70 })
	frames(2)
	check()
	n += 1
	screenshot(string.format("%s%03d.png", out, n))
	log(
		string.format(
			"shot %d t %.1f at %.0f %.0f %.0f moving %s load %.0f",
			n,
			now() - t0,
			u.x,
			u.y,
			u.z,
			tostring(u.moving),
			u.load or 0
		)
	)
	wait(0.5)
end

set_credits("player", 100000)
enqueue(depot.id, h.def)
enqueue(depot.id, h.def)
camera({ x = depot.x, z = depot.z, distance = 160 })

-- A harvester carrying part of a load goes straight to the dock when right-clicked onto it.
local docked = false
local t1 = now()
while now() - t1 < 150 do
	wait(0.25)
	check()
	if not docked and now() - t1 > 20 then
		for _, u in units({ player = "player", def = "harvester" }) do
			if (u.load or 0) > 0 and (u.load or 0) < 150 and u.id ~= h.id then
				select(u.id)
				cursor(depot.x, depot.z)
				frames(2)
				click "right"
				docked = true
				log("dock order for", u.id, "carrying", u.load)
				break
			end
		end
	end
end
local count = #units({ player = "player", def = "harvester" })
log(
	string.format(
		"crate checks %d, mismatches %d, harvesters %d, dock order %s",
		checked,
		mismatched,
		count,
		tostring(docked)
	)
)
assert(count >= 3, "the supply center made no harvesters")
assert(checked > 100, "no crate to check")
assert(mismatched == 0, "a crate drawn against its load")
quit()
