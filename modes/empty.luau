--!strict
-- The players as in a skirmish (1v1 EU against GLA, or the lineup asked for), but nothing on the
-- map and no money: for scenarios that place everything themselves.

local PLAYERS: { PlayerSpec } = lineup() or {
	{ faction = "eu", team = 1 },
	{ faction = "gla", team = 2 },
}

for _, spec in PLAYERS do
	add_player(spec)
end
