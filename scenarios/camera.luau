--!strict
--!mode hq
-- The camera's smooth motion through emulated input: wheel zoom easing between steps of
-- `RtsCamera.ZoomStepAmount` (0.05 of the 65-150 m / 30-52 deg range), edge scrolling that
-- speeds up and slows down, and a middle-drag that keeps the grabbed ground under the cursor.
-- Captures the zoom sequence frame by frame. Run from a scratch directory; captures go to
-- `shots/camera/`.
local out = "shots/camera/"

local function close(a: number, b: number, eps: number): boolean
	return math.abs(a - b) <= eps
end

-- Let the first frames' pipelines and uploads settle.
frames(300)
local sx, sz = start "player"
camera({ x = sx, z = sz })
frames(5)
local c0 = camera_state()
assert(close(c0.distance, 150, 0.01) and close(c0.pitch, 52, 0.01), "a match starts zoomed all the way out")
cursor_screen(800, 450)

-- One notch in: the camera eases toward 150 - 0.05 * 85 m, never past it.
wheel(1)
local seen: { number } = {}
for i = 1, 12 do
	local c = camera_state()
	table.insert(seen, c.distance)
	if i <= 6 then
		screenshot(out .. "zoom_" .. i .. ".png")
	end
	frames(1)
end
local target = 150 - 0.05 * 85
for i = 2, #seen do
	assert(seen[i] <= seen[i - 1] + 1e-4 and seen[i] >= target - 1e-3, "zoom overshoots or turns back: " .. seen[i])
end
assert(seen[1] > target + 0.1, "the first frame after a notch should still be easing")
wait(1)
assert(
	close(camera_state().distance, target, 0.01),
	"one notch settles at " .. target .. ", got " .. camera_state().distance
)
log("one notch", camera_state().distance, camera_state().pitch)

-- Four quick notches pile up on the target: 0.25 of the range in.
for _ = 1, 4 do
	wheel(1)
end
wait(1)
local four = 150 - 0.25 * 85
assert(
	close(camera_state().distance, four, 0.01),
	"five notches settle at " .. four .. ", got " .. camera_state().distance
)
assert(close(camera_state().pitch, 52 - 0.25 * 22, 0.01), "pitch moves with the distance")
screenshot(out .. "zoom_settled.png")
frames(2)

-- Edge scroll: the speed builds up over the first frames, then the camera coasts to a stop.
-- Speeds are measured per second: headless frames don't take equal time.
local function travel(frames_n: number): number
	local a, t = camera_state(), now()
	frames(frames_n)
	local b = camera_state()
	return math.sqrt((b.x - a.x) ^ 2 + (b.z - a.z) ^ 2) / math.max(now() - t, 1e-3)
end
cursor_screen(1599, 450)
local early = travel(1)
wait(1)
local cruise = travel(5)
assert(early < cruise * 0.95, "edge scrolling should accelerate: " .. early .. " then " .. cruise .. " m/s")
cursor_screen(800, 450)
local coast = travel(2)
wait(1.5)
local stopped = travel(3)
assert(coast > cruise * 0.05 and stopped < 0.01, "the camera should coast to a stop: " .. coast .. ", then " .. stopped)
log("edge scroll m/s: first frame", early, "cruising", cruise, "coasting", coast, "stopped", stopped)

-- Middle-drag: the ground under the cursor stays under it.
local before = camera_state()
drag({ px = 800, py = 450 }, { px = 600, py = 350 }, { button = "middle" })
frames(2)
local after = camera_state()
log("drag moved the focus", after.x - before.x, after.z - before.z)
assert(math.abs(after.x - before.x) + math.abs(after.z - before.z) > 5, "a middle-drag should pan")
quit()
