--!strict
--!mode sandbox
-- In-world input feedback through the emulated mouse: cursors over ground, own and enemy units,
-- a selection box in progress, unit frames (health, group number, chevron), the move marker's
-- animation, an attack order, double click and shift click selection, a factory's rally line
-- and the edge-scroll cursor. Fails if a cursor or selection isn't what the original does.
local out = "shots/input"

local function expect<T>(what: string, got: T, want: T)
	if got ~= want then
		error(`{what}: expected {want}, got {got}`)
	end
	log(what, got)
end

local function selected(): number
	local n = 0
	for _, u in units({ player = "player" }) do
		if u.selected then
			n += 1
		end
	end
	return n
end

wait(2)
-- A squad of tanks in open ground between the bases, and an enemy tank to shoot at.
local px, pz = start "player"
local ex, ez = start "enemy"
local cx, cz = px + (ex - px) * 0.3, pz + (ez - pz) * 0.3
for i = 0, 3 do
	spawn("player", "eu_mediumcannontank", cx - 15 + 10 * i, cz, 0)
end
spawn("enemy", "eu_mediumcannontank", cx + 25, cz - 30, 180)
frames(2)
local tanks: { UnitInfo } = {}
for _, u in units({ player = "player", def = "eu_mediumcannontank" }) do
	if math.abs(u.z - cz) < 5 and math.abs(u.x - cx) < 30 then
		table.insert(tanks, u)
	end
end
table.sort(tanks, function(a, b)
	return a.x < b.x
end)
local lead = tanks[2]
camera({ x = cx, z = cz - 10, distance = 160, yaw = 0 })
-- Some damage and rank to show on the frames.
set_hp(tanks[2].id, tanks[2].max_hp * 0.5)
set_hp(tanks[3].id, tanks[3].max_hp * 0.2)
experience(tanks[4].id, 10)
group(1, { tanks[1].id, tanks[2].id })
wait(1)
local enemy = units({ player = "enemy", def = "eu_mediumcannontank" })
local target: UnitInfo? = nil
for _, e in enemy do
	if
		not target
		or math.abs(e.x - lead.x) + math.abs(e.z - lead.z)
			< math.abs(target.x - lead.x) + math.abs(target.z - lead.z)
	then
		target = e
	end
end
assert(target, "no enemy tank")

-- Nothing selected: the arrow, over ground and over a unit (which shows its frame on hover).
cursor(lead.x - 25, lead.z + 15)
expect("cursor over ground, nothing selected", cursor_kind(), "Default")
cursor(lead.x, lead.z)
frames(2)
screenshot(out .. "_hover_own.png")

-- A selection box over the tanks, held mid-drag, then released.
drag({ x = lead.x - 30, z = lead.z - 30 }, { x = lead.x + 30, z = lead.z + 30 }, { hold = true })
expect("cursor while boxing", cursor_kind(), "Default")
frames(2)
screenshot(out .. "_drag_box.png")
release()
log("selected after box:", selected())
if selected() < 2 then
	error "the box selected fewer than two units"
end
frames(2)
screenshot(out .. "_selected.png")

-- Units selected: move over open ground, attack over the enemy, arrow over our own.
cursor(lead.x - 20, lead.z + 25)
expect("cursor over ground with units", cursor_kind(), "Move")
frames(3)
screenshot(out .. "_cursor_move.png")
cursor(target.x, target.z)
expect("cursor over enemy", cursor_kind(), "Attack")
frames(2)
screenshot(out .. "_cursor_attack.png")
cursor(lead.x, lead.z)
expect("cursor over own unit", cursor_kind(), "Default")

-- A move order and its marker, captured as it shrinks away.
cursor(lead.x - 20, lead.z + 25)
click "right"
screenshot(out .. "_move_0.png")
for i = 1, 4 do
	frames(1)
	screenshot(out .. "_move_" .. i .. ".png")
end

-- An attack order on the enemy: no marker in the original.
cursor(target.x, target.z)
click "right"
frames(2)
screenshot(out .. "_attack_order.png")
local attacking = 0
for _, u in units({ player = "player", def = "eu_mediumcannontank" }) do
	if u.selected and u.moving then
		attacking += 1
	end
end
log("tanks moving onto the target:", attacking)
wait(1)

-- Spread the tanks out again for the selection clicks.
for i, t in tanks do
	move(t.id, cx - 30 + 20 * i, cz + 10)
end
wait(6)
camera({ x = cx, z = cz - 20, distance = 160, yaw = 0 })
frames(3)
local function over(t: UnitInfo): UnitInfo
	local u = assert(unit(t.id), "a tank is gone")
	cursor(u.x, u.z)
	return u
end

-- Click one tank: only it is selected. Shift-click another: both. Shift-click it again: one.
local a = over(tanks[1])
click()
expect("selected after a click", selected(), 1)
over(tanks[2])
key_down "shift"
click()
expect("selected after shift click", selected(), 2)
-- Wait out the double-click time, or the second click would be a double click.
wait(0.7)
click()
key_up "shift"
expect("selected after shift click on a selected unit", selected(), 1)
-- A double click takes every tank of that type on screen.
wait(0.7)
a = over(tanks[3])
click()
click()
local same = 0
for _, u in units({ player = "player", def = "eu_mediumcannontank" }) do
	if u.selected then
		same += 1
	end
end
log("double click selected", selected(), "of which tanks", same)
if same < 3 or same ~= selected() then
	error "double click should select the tanks on screen and nothing else"
end
-- A click on open ground clears the selection.
wait(0.7)
cursor(a.x - 10, a.z - 35)
click()
expect("selected after clicking the ground", selected(), 0)

-- A factory: its rally line, and the rally cursor.
local factory: UnitInfo? = nil
for _, u in units({ player = "player", structure = true }) do
	if u.producer and not u.def:find "commandcenter" then
		factory = u
		break
	end
end
if factory then
	camera({ x = factory.x, z = factory.z - 20, distance = 200 })
	frames(3)
	cursor(factory.x, factory.z)
	click()
	cursor(factory.x + 30, factory.z - 40)
	expect("cursor with a factory selected", cursor_kind(), "SetRallyPoint")
	click "right"
	frames(3)
	screenshot(out .. "_rally.png")
end

-- Edge scrolling shows the scroll cursor for the direction.
cursor_screen(1599, 450)
expect("cursor at the right edge", cursor_kind(), "ScrollEast")
frames(2)
screenshot(out .. "_scroll.png")
cursor_screen(800, 450)

wait(0.5)
quit()
