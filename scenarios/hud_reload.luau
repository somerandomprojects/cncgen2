--!strict
--!mode hq
-- Hot reload check: opens a build tooltip, captures, then waits while `ui/` is edited from
-- outside (point `CNC_UI_DIR` at a scratch copy and edit it once `before.png` exists), and
-- captures again. The tooltip should still be open after the reload, with the edit applied.

local out = "shots/hud_reload/"

wait(2)
for _, u in units({ player = "player", structure = true }) do
	if u.producer then
		select(u.id)
		break
	end
end
wait(0.5)
ui("hover", "build_1")
wait(0.3)
screenshot(out .. "before.png")
wait(8)
screenshot(out .. "after.png")
quit()
