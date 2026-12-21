--!strict
-- Full-screen overlays: the pause menu, the end-of-match screen (`<faction>Game<Victory|Defeat>
-- .layout`) and the statistics after it. The alpha ships the pause menu as an HTML page and no
-- statistics layout, so those two are drawn in the HUD's own art: the tiled `buildBG` hatch in a
-- thin frame, `MenuButtonStates` buttons and the Eurostile styles.

local ui = require "@lib/ui"

local M = {}

local FRAME = "#bbc3d566"

type ButtonProps = {
	name: string,
	label: string,
	w: number?,
	h: number?,
	size: number?,
	color: string?,
	disabled: boolean?,
	on_click: Handler?,
}

-- A menu button: the MenuButtonStates strip stretched to the button, caption centred.
function M.Button(props: ButtonProps): Child
	return h("node", {
		name = props.name,
		w = props.w or 260,
		h = props.h or 40,
		justify = "center",
		align = "center",
		disabled = props.disabled,
		on_click = props.on_click,
	}, {
		h("image", ui.fill({ image = "MenuButtonStates", frames = 4, mode = "slice", slice = 6 })),
		h(
			"text",
			{ style = "MenuButtonStyle", size = props.size or 18, color = props.color or "#c5ccd6", wrap = false },
			props.label
		),
	})
end

type PanelProps = {
	w: number,
	padding: Edges,
	gap: number,
	children: Child?,
}

local function Panel(props: PanelProps): Child
	return h("image", {
		image = "buildBG",
		mode = "tile",
		direction = "column",
		align = "center",
		border = 2,
		border_color = FRAME,
		w = props.w,
		padding = props.padding,
		gap = props.gap,
	}, props.children)
end

type DimProps = {
	name: string,
	bg: string,
	global_z: number,
	opacity: number?,
	on_click: Handler?,
	children: Child?,
}

-- Dims the whole screen and centres what's on it; takes the pointer so clicks don't reach the
-- world.
local function Dim(props: DimProps): Child
	return h("node", {
		position = "absolute",
		left = 0,
		top = 0,
		w = "100%",
		h = "100%",
		justify = "center",
		align = "center",
		block = true,
		name = props.name,
		bg = props.bg,
		global_z = props.global_z,
		opacity = props.opacity,
		on_click = props.on_click,
	}, props.children)
end

function M.Pause(): Child
	local confirming, set_confirming = use_state(false)
	local buttons: Child
	if confirming then
		buttons = {
			h(
				"text",
				{ key = "q", style = "MenuButtonStyle", size = 18, color = "#ffffff", wrap = false },
				"Surrender this match?"
			),
			h("node", { key = "row", gap = 16, margin = { top = 8 } }, {
				h(M.Button, {
					name = "confirm_surrender",
					label = "Surrender",
					w = 160,
					color = "#ff6a5a",
					on_click = act.surrender,
				}),
				h(M.Button, {
					name = "cancel_surrender",
					label = "Cancel",
					w = 160,
					on_click = function()
						set_confirming(false)
					end,
				}),
			}),
		}
	else
		buttons = {
			h(M.Button, { key = "resume", name = "resume", label = "Resume", on_click = act.pause }),
			h(M.Button, {
				key = "surrender",
				name = "surrender",
				label = "Surrender",
				on_click = function()
					set_confirming(true)
				end,
			}),
			h(M.Button, { key = "quit", name = "quit", label = "Quit", on_click = act.quit }),
		}
	end
	return h(Dim, { bg = "#00000080", global_z = 60, name = "pause_menu" }, {
		h(Panel, { w = 380, padding = { top = 22, bottom = 26, left = 24, right = 24 }, gap = 12 }, {
			h("text", { style = "LoadingScreenProgress", color = "#ffffff", wrap = false }, "PAUSED"),
			h("node", { w = 300, h = 2, bg = "#bbc3d544", margin = { bottom = 6 } }),
			h("node", { direction = "column", align = "center", gap = 10 }, buttons),
		}),
	})
end

-- Seconds the end screen takes to fade in (the layout's `Fade` WinProc).
local FADE = 3.5

function M.End(props: { result: MatchResult }): Child
	local o = props.result
	local start = use_ref(nil :: number?)
	local now = use_frame()
	local since = start.current or now
	start.current = since
	local t = math.clamp((now - since) / FADE, 0, 1)
	local victory = o.victory
	local title = if victory then loc("UIString_Victory", "VICTORY") else loc("UIString_Defeat", "DEFEAT")
	local word = if victory then "Victory" else "Defeat"
	-- Full-screen button (dims the world with the layout's 4a000000 fill), panel centred on it.
	return h(Dim, {
		name = "end_screen",
		bg = "#0000004a",
		global_z = 70,
		opacity = t,
		on_click = act.show_stats,
	}, {
		h("image", {
			image = o.faction .. "_" .. word,
			w = 1173,
			h = 858,
			direction = "column",
			tag = "Screen Background/End Game Screen",
		}, {
			h("node", {
				w = 1173,
				h = 140,
				margin = { top = 355 },
				justify = "center",
				align = "center",
				tag = "Screen Background/End Game Screen/" .. word .. " Text",
			}, {
				-- The "Fake Stroke": the title a size larger, darker, behind itself.
				h("node", ui.fill({ justify = "center", align = "center" }), {
					h("text", {
						style = "EndGameVictoryTextStrokeStyle",
						color = if victory then "#195902" else "#470101",
						wrap = false,
					}, title),
				}),
				h("text", {
					name = "end_title",
					style = if victory then "EndGameVictoryTextStyle" else "EndGameDefeatTextStyle",
					color = if victory then "#48ff00" else "#d50303",
					wrap = false,
				}, title),
			}),
			h("node", {
				w = 600,
				h = 50,
				margin = { left = 286, top = 313 },
				justify = "center",
				align = "center",
				tag = "Screen Background/End Game Screen/Click to continue",
			}, {
				h(
					"text",
					{ style = "EndGameContinueTextStyle", color = "#c1c1c1", wrap = false },
					loc("UIString_ClickToContinue", "Click to continue")
				),
			}),
		}),
	})
end

function M.Stats(props: { result: MatchResult }): Child
	local o = props.result
	local title = if o.draw
		then "DRAW"
		elseif o.victory then loc("UIString_Victory", "VICTORY")
		else loc("UIString_Defeat", "DEFEAT")
	-- A column per player, the player first; headings carry the player's colour.
	local head: { Child } = { h("node", { key = "label", grow = 2, basis = 0 }) }
	for i, side in o.sides do
		table.insert(
			head,
			h("node", { key = i, grow = 1, basis = 0, justify = "end", align = "center", gap = 6 }, {
				h("node", { w = 10, h = 10, bg = o.colors[i] }),
				h("text", { style = "MenuButtonStyle", size = 17, color = "#ffffff", wrap = false }, side),
			})
		)
	end
	local rows: { Child } = {
		h(
			"node",
			{ key = "head", w = "100%", padding = { left = 14, right = 14, top = 7, bottom = 7 }, bg = "#bbc3d526" },
			head
		),
	}
	for i, row in o.rows do
		local last = i == #o.rows
		local cells: { Child } = {
			h("node", { key = "label", grow = 2, basis = 0 }, {
				h("text", {
					style = "MenuButtonStyle",
					size = 17,
					color = if last then "#fae204" else "#c5ccd6",
					wrap = false,
				}, row.label),
			}),
		}
		for j, value in row.values do
			table.insert(
				cells,
				h("node", { key = j, grow = 1, basis = 0, justify = "end" }, {
					h("text", {
						style = "MenuButtonStyle",
						size = 17,
						color = if last then "#fae204" else "#ffffff",
						wrap = false,
					}, tostring(value)),
				})
			)
		end
		table.insert(
			rows,
			h("node", {
				key = row.label,
				w = "100%",
				padding = { left = 14, right = 14, top = 6, bottom = 6 },
				bg = if i % 2 == 0 then "#ffffff0a" else nil,
			}, cells)
		)
	end
	return h(Dim, { name = "stats", bg = "#00000099", global_z = 70 }, {
		h(Panel, { w = math.max(900, 420 + 160 * #o.sides), padding = 32, gap = 10 }, {
			h("text", {
				style = "EndGameVictoryTextStyle",
				size = 72,
				color = if o.victory then "#48ff00" elseif o.draw then "#c1c1c1" else "#d50303",
				wrap = false,
			}, title),
			h("text", { style = "EndGameContinueTextStyle", color = "#c1c1c1", wrap = false }, "Match time " .. o.time),
			h("node", { direction = "column", w = "100%", margin = { top = 16 } }, rows),
			h("node", { gap = 24, margin = { top = 24 } }, {
				h(M.Button, { name = "restart", label = "Restart", w = 240, h = 48, on_click = act.restart }),
				h(M.Button, { name = "quit", label = "Quit", w = 240, h = 48, on_click = act.quit }),
			}),
		}),
	})
end

return M
