--!strict
-- A resource center's crate pile sinks into its foundation as it is worked (the blueprint scrubs
-- `NS_ResourceCenter_Deplete_Full` by the resource level): the base's own resource center is shown
-- full, at three quarters, half, a quarter and empty, uncoloured like the level's props. Captures
-- go to `shots/supply_depletion/`.
local out = "shots/supply_depletion/"

frames(30)
local sx, sz = start "player"
local node: Resource?
for _, r in resources() do
	if
		r.kind == "supply" and (node == nil or (r.x - sx) ^ 2 + (r.z - sz) ^ 2 < (node.x - sx) ^ 2 + (node.z - sz) ^ 2)
	then
		node = r
	end
end
local center = assert(node, "no resource center")
camera({ x = center.x, z = center.z, distance = 90 })
-- Long enough for every pipeline to compile in a headless run.
wait(8)
local steps: { { amount: number, name: string } } = {
	{ amount = 30000, name = "1_full" },
	{ amount = 22500, name = "2_three_quarters" },
	{ amount = 15000, name = "3_half" },
	{ amount = 7500, name = "4_quarter" },
	{ amount = 0, name = "5_empty" },
}
for _, step in steps do
	set_supply(center.x, center.z, step.amount)
	wait(0.5)
	screenshot(out .. step.name .. ".png")
	frames(2)
end
quit()
