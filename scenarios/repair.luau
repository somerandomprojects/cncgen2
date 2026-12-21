--!strict
--!mode hq
-- The player's command center is damaged and the construction unit repairs it.

local out = "shots/repair"

local hq = units({ player = "player", def = "commandcenter" })[1]
local dozer = units({ player = "player", def = "constructionunit" })[1]
assert(hq and dozer, "no command center or construction unit")

set_hp(hq.id, hq.max_hp * 0.4)
repair(dozer.id, hq.id)
camera({ x = hq.x, z = hq.z, distance = 150 })
wait(1)
local before = assert(unit(hq.id), "the command center is gone").hp
screenshot(out .. "_start.png")
wait(15)
local after = assert(unit(hq.id), "the command center is gone").hp
log("command center health", before, "->", after, "of", hq.max_hp)
assert(after > before, "no repair")
screenshot(out .. "_later.png")
quit()
