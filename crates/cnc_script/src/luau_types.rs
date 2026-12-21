//! The Luau definition files generated from the Rust types: the HUD's globals
//! ([`super::hud_api`]) and the scenario and mode script API (`script`). `cargo xtask gen-types`
//! writes them; a test keeps the checked-in copies current.

use std::path::{Path, PathBuf};

/// Each generated file, relative to the repository root, and its contents.
pub fn files() -> Vec<(&'static str, String)> {
    vec![("ui/types/game.d.luau", super::hud_api::definitions()), ("types/script.d.luau", super::script::definitions())]
}

/// Writes the files under `root`; with `check`, writes nothing and returns those that differ.
pub fn generate(root: &Path, check: bool) -> std::io::Result<Vec<PathBuf>> {
    let mut stale = Vec::new();
    for (path, contents) in files() {
        let path = root.join(path);
        // Checkouts may have turned the line endings into CRLF.
        let current = std::fs::read_to_string(&path).map(|s| s.replace("\r\n", "\n")).ok();
        if current.as_deref() == Some(contents.as_str()) {
            continue;
        }
        if !check {
            std::fs::create_dir_all(path.parent().expect("a file in a directory"))?;
            std::fs::write(&path, &contents)?;
        }
        stale.push(path);
    }
    Ok(stale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn root() -> &'static Path {
        // The repository root, two levels above this crate.
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
    }

    #[test]
    fn generated_definitions_are_up_to_date() {
        let stale = generate(root(), true).unwrap();
        assert!(stale.is_empty(), "stale Luau definitions, run `cargo xtask gen-types`: {stale:?}");
    }

    /// `luau-lsp analyze` on one UI module with the HUD's definitions: its diagnostics, or `None`
    /// when the analyzer isn't installed (it's pinned in `mise.toml`).
    fn analyze(source: &str) -> Option<(bool, String)> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("probe.luau");
        std::fs::write(&file, source).unwrap();
        let defs = root().join("ui/types/game.d.luau");
        let out = Command::new("luau-lsp")
            .args(["analyze", "--no-flags-enabled", "--platform=standard"])
            .arg(format!("--definitions=@game={}", defs.display()))
            .arg(&file)
            .output();
        match out {
            Ok(out) => Some((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("luau-lsp isn't installed; `mise install` adds it");
                None
            }
            Err(e) => panic!("running luau-lsp: {e}"),
        }
    }

    #[test]
    fn the_analyzer_catches_a_mistyped_binding_and_action() {
        let good = r#"--!strict
local production = game.production()
if production then
    act.enqueue(production.id, production.options[1].name)
end
return h("text", { style = "TimerStyle", wrap = false }, tostring(game.credits()))
"#;
        let Some((ok, out)) = analyze(good) else { return };
        assert!(ok, "the correct snippet passes: {out}");
        let bad = r#"--!strict
local production = game.production()
act.enqueue(production.id, production.options[1].cost)
return h("text", { style = "TimerStyle", wrap = "no" }, game.credits().amount)
"#;
        let (ok, out) = analyze(bad).unwrap();
        assert!(!ok, "the mistyped snippet fails: {out}");
        for (line, message) in [
            (3, "Value of type 'ProductionPanel?' could be nil"),
            (3, "Expected this to be 'string', but got 'number?'"),
            (4, "Type 'number' does not have key 'amount'"),
            (4, "Property 'wrap' is not compatible"),
        ] {
            let at = format!("probe.luau({line},");
            let found = out.lines().enumerate().any(|(i, l)| l.contains(&at) && out.lines().skip(i).take(12).any(|m| m.contains(message)));
            assert!(found, "line {line}: {message}\n{out}");
        }
    }
}
