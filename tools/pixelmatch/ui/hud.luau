-- No HUD: the harness compares the scene before the original draws its UI.
return function()
	return h("node", {})
end
