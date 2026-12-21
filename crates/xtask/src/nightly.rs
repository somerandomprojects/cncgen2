//! `cargo xtask nightly`: the slow checks that need game data.

use std::fmt::Write as _;
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result, bail};

/// Runs the data tests, every scenario and, with `CNC_GAME` set, the pixel-match comparison;
/// writes `target/nightly/report.txt` and fails if any of them failed. `cargo_args` go to the
/// builds (e.g. `-j 8`).
pub fn run(cargo_args: &[String]) -> Result<()> {
    if std::env::var_os("CNC_DATA").is_none() {
        bail!("CNC_DATA isn't set: the nightly checks need the game data");
    }
    let root = crate::workspace_root()?;
    let out = root.join("target").join("nightly");
    std::fs::create_dir_all(&out)?;
    let mut report = String::new();
    let mut failed = Vec::new();

    let started = Instant::now();
    let data = crate::cargo()
        .args(["nextest", "run", "--locked", "--features", "dev", "--no-fail-fast", "--profile", "data"])
        .args(cargo_args)
        .env("CNC_REQUIRE_DATA", "1")
        .status()
        .context("running cargo nextest (installed by mise)")?;
    let _ = writeln!(report, "data tests: {} in {:.0} s", verdict(data.success()), started.elapsed().as_secs_f64());
    if !data.success() {
        failed.push("data tests");
    }

    let started = Instant::now();
    let options =
        crate::scenarios::Options { out: Some(out.join("scenarios")), cargo_args: cargo_args.to_vec(), ..crate::scenarios::Options::parse(&[])? };
    let outcomes = crate::scenarios::run(&options)?;
    let passed = outcomes.iter().all(|o| o.passed);
    let _ = writeln!(report, "scenarios: {} in {:.0} s", verdict(passed), started.elapsed().as_secs_f64());
    report.push_str(&std::fs::read_to_string(out.join("scenarios").join("report.txt")).unwrap_or_default());
    if !passed {
        failed.push("scenarios");
    }

    match std::env::var_os("CNC_GAME") {
        None => report.push_str("pixel-match: skipped (CNC_GAME not set)\n"),
        Some(_) => {
            let started = Instant::now();
            let dir = out.join("pixelmatch");
            let tools = root.join("tools").join("pixelmatch");
            // The original's captures don't change between nights; they're taken once.
            let captured = std::fs::read_dir(&dir).is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.path().join("view.txt").exists())));
            let mut ok = true;
            if !captured {
                ok = bash(&root, &tools.join("original.sh"), &[dir.to_string_lossy().as_ref(), "kapukai"])?;
            }
            ok = ok && bash(&root, &tools.join("ours.sh"), &[dir.to_string_lossy().as_ref(), "nightly"])?;
            let _ = writeln!(report, "pixel-match: {} in {:.0} s", verdict(ok), started.elapsed().as_secs_f64());
            report.push_str(&std::fs::read_to_string(dir.join("summary_nightly.txt")).unwrap_or_default());
            if !ok {
                failed.push("pixel-match");
            }
        }
    }

    let path = out.join("report.txt");
    std::fs::write(&path, &report)?;
    println!("\n{report}\nreport: {}", path.display());
    if !failed.is_empty() {
        bail!("failed: {}", failed.join(", "));
    }
    Ok(())
}

fn verdict(ok: bool) -> &'static str {
    if ok { "passed" } else { "FAILED" }
}

fn bash(root: &std::path::Path, script: &std::path::Path, args: &[&str]) -> Result<bool> {
    let status = Command::new("bash").current_dir(root).arg(script).args(args).status().with_context(|| format!("running {}", script.display()))?;
    Ok(status.success())
}
