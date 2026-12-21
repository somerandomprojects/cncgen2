//! Development tasks.
//!
//! - `cargo xtask build [cargo args]`: a `--features dev` build (Bevy as a shared library), with
//!   the Bevy and Rust std DLLs copied next to the executable so it also starts outside `cargo`,
//!   e.g. from Explorer.
//! - `cargo xtask run [cargo args] [-- game args]`: the same, then runs the game.
//! - `cargo xtask gen-types [--check] [cargo args]`: writes the Luau definition files generated
//!   from the Rust types (`ui/types/game.d.luau`, `types/script.d.luau`); `--check` only fails
//!   if they're out of date.
//! - `cargo xtask scenarios [PATTERN...] [options] [cargo args]`: runs scenario scripts as
//!   parallel headless processes and summarises them (see [`scenarios::USAGE`]).
//! - `cargo xtask nightly [cargo args]`: the slow checks: data tests, every scenario and, with
//!   `CNC_GAME` set, the pixel-match comparison; writes `target/nightly/report.txt`.

mod nightly;
mod scenarios;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let task = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    let (cargo_args, game_args) = match rest.iter().position(|a| a == "--") {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (&rest[..], &[][..]),
    };
    match task.as_str() {
        "build" => build(cargo_args).map(drop),
        "run" => {
            let exe = build(cargo_args)?;
            let status = Command::new(&exe).args(game_args).status().with_context(|| format!("running {}", exe.display()))?;
            std::process::exit(status.code().unwrap_or(1));
        }
        "gen-types" => {
            let check = cargo_args.iter().any(|a| a == "--check");
            let cargo_args: Vec<&String> = cargo_args.iter().filter(|a| *a != "--check").collect();
            let status = cargo()
                .args(["run", "--quiet", "--package", "rts_proto", "--features", "dev", "--example", "gen_types"])
                .args(cargo_args)
                .args(["--"].into_iter().chain(check.then_some("--check")))
                .status()?;
            ensure!(status.success(), "gen-types failed");
            Ok(())
        }
        "scenarios" => {
            let outcomes = scenarios::run(&scenarios::Options::parse(&rest)?)?;
            ensure!(outcomes.iter().all(|o| o.passed), "some scenarios failed");
            Ok(())
        }
        "nightly" => nightly::run(&rest),
        _ => bail!("usage: cargo xtask <build|run|gen-types|scenarios|nightly> [cargo args] [-- game args]"),
    }
}

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// Builds the game with the `dev` feature and stages its DLLs; returns the executable's path.
fn build(cargo_args: &[String]) -> Result<PathBuf> {
    let status = cargo().args(["build", "--package", "rts_proto", "--features", "dev"]).args(cargo_args).status()?;
    ensure!(status.success(), "cargo build failed");
    stage_dlls(&target_dir()?.join(profile_dir(cargo_args)))?;
    exe_path(cargo_args)
}

/// Where a build with these cargo arguments puts the game's executable.
fn exe_path(cargo_args: &[String]) -> Result<PathBuf> {
    Ok(target_dir()?.join(profile_dir(cargo_args)).join(format!("rts_proto{}", std::env::consts::EXE_SUFFIX)))
}

/// `debug`, unless the cargo arguments pick another profile.
fn profile_dir(cargo_args: &[String]) -> String {
    if cargo_args.iter().any(|a| a == "--release" || a == "-r") {
        return "release".into();
    }
    match cargo_args.iter().position(|a| a == "--profile").and_then(|i| cargo_args.get(i + 1)).map(String::as_str) {
        Some("dev") | None => "debug".into(),
        Some(profile) => profile.into(),
    }
}

fn target_dir() -> Result<PathBuf> {
    metadata_path("target_directory")
}

fn workspace_root() -> Result<PathBuf> {
    metadata_path("workspace_root")
}

fn metadata_path(key: &str) -> Result<PathBuf> {
    let out = cargo().args(["metadata", "--format-version", "1", "--no-deps"]).output()?;
    ensure!(out.status.success(), "cargo metadata failed");
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    Ok(PathBuf::from(meta[key].as_str().with_context(|| format!("{key} in cargo metadata"))?))
}

/// Copies the newest `bevy_dylib-*` library from `deps` and the toolchain's `std-*` library next
/// to the executable, where the OS loader looks first.
fn stage_dlls(out: &Path) -> Result<()> {
    let (prefix, suffix) = (std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let newest = |dir: &Path, stem: &str| -> Result<PathBuf> {
        let name = format!("{prefix}{stem}-");
        std::fs::read_dir(dir)
            .with_context(|| format!("reading {}", dir.display()))?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&name) && e.file_name().to_string_lossy().ends_with(suffix))
            .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
            .map(|e| e.path())
            .with_context(|| format!("no {name}*{suffix} in {}", dir.display()))
    };
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let sysroot = Command::new(rustc).args(["--print", "sysroot"]).output()?;
    ensure!(sysroot.status.success(), "rustc --print sysroot failed");
    let sysroot = PathBuf::from(String::from_utf8(sysroot.stdout)?.trim());
    // Windows keeps the runtime DLLs in `bin`; other platforms in `lib/rustlib/<target>/lib`.
    let std_dir = if cfg!(windows) { sysroot.join("bin") } else { sysroot.join("lib") };
    for lib in [newest(&out.join("deps"), "bevy_dylib")?, newest(&std_dir, "std")?] {
        let dest = out.join(lib.file_name().context("library file name")?);
        std::fs::copy(&lib, &dest).with_context(|| format!("copying {} to {}", lib.display(), dest.display()))?;
    }
    Ok(())
}
