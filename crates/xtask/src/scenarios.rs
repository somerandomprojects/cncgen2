//! `cargo xtask scenarios`: runs scenario scripts as parallel headless game processes.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

pub const USAGE: &str =
    "usage: cargo xtask scenarios [PATTERN...] [--parallel N] [--timeout SECS] [--out DIR] [--report FILE] [--no-build] [cargo args]

Runs every scenarios/*.luau whose name matches a PATTERN (`*` and `?` wildcards; all of them when
none is given) as headless game processes, N at a time (default 3), each in its own output
directory <out>/<name>/ (default target/scenarios) holding its screenshots and log.txt. Prints a
pass/fail summary with durations and peak memory, writes it to the report file (default
<out>/report.txt), and exits non-zero if any scenario failed. Other arguments go to the game's
cargo build (e.g. -j 8).";

pub struct Outcome {
    pub name: String,
    pub passed: bool,
    pub detail: String,
    pub secs: f64,
    /// Peak committed (private) memory and peak working set, bytes.
    pub peak: Option<(u64, u64)>,
}

pub struct Options {
    pub patterns: Vec<String>,
    pub parallel: usize,
    pub timeout: Duration,
    pub out: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub build: bool,
    pub cargo_args: Vec<String>,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Options> {
        let mut o = Options {
            patterns: Vec::new(),
            parallel: 3,
            timeout: Duration::from_secs(600),
            out: None,
            report: None,
            build: true,
            cargo_args: Vec::new(),
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "--parallel" => o.parallel = value()?.parse().context("--parallel")?,
                "--timeout" => o.timeout = Duration::from_secs(value()?.parse().context("--timeout")?),
                "--out" => o.out = Some(value()?.into()),
                "--report" => o.report = Some(value()?.into()),
                "--no-build" => o.build = false,
                "-h" | "--help" => bail!("{USAGE}"),
                a if a.starts_with('-') => {
                    o.cargo_args.push(a.to_owned());
                    // Cargo options that take a separate value.
                    if matches!(a, "-j" | "--jobs" | "--profile" | "--target-dir" | "--features" | "-F") {
                        o.cargo_args.push(value()?.clone());
                    }
                }
                pattern => o.patterns.push(pattern.to_owned()),
            }
        }
        o.parallel = o.parallel.max(1);
        Ok(o)
    }
}

/// Runs the matching scenarios; returns their outcomes in name order.
pub fn run(o: &Options) -> Result<Vec<Outcome>> {
    let root = crate::workspace_root()?;
    let exe = if o.build { crate::build(&o.cargo_args)? } else { crate::exe_path(&o.cargo_args)? };
    let out = o.out.clone().unwrap_or_else(|| root.join("target").join("scenarios"));
    let mut names: Vec<String> = std::fs::read_dir(root.join("scenarios"))?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".luau").map(str::to_owned))
        .filter(|n| o.patterns.is_empty() || o.patterns.iter().any(|p| wildcard(p, n)))
        .collect();
    names.sort();
    if names.is_empty() {
        bail!("no scenario matches {:?}", o.patterns);
    }
    println!("running {} scenario(s), {} at a time, output in {}", names.len(), o.parallel, out.display());
    let started = Instant::now();
    let queue = Mutex::new(names.iter());
    let outcomes = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..o.parallel.min(names.len()) {
            s.spawn(|| {
                while let Some(name) = { queue.lock().unwrap().next() } {
                    let outcome = run_one(&exe, &root.join("scenarios").join(format!("{name}.luau")), &out.join(name), name, o.timeout)
                        .unwrap_or_else(|e| Outcome { name: name.clone(), passed: false, detail: format!("{e:#}"), secs: 0.0, peak: None });
                    let mut text = line(&outcome);
                    if !outcome.passed {
                        // The end of the log usually says why.
                        let log = std::fs::read_to_string(out.join(name).join("log.txt")).unwrap_or_default();
                        let lines: Vec<&str> = log.lines().collect();
                        for l in &lines[lines.len().saturating_sub(8)..] {
                            text.push_str("\n    ");
                            text.push_str(l);
                        }
                    }
                    println!("{text}");
                    outcomes.lock().unwrap().push(outcome);
                }
            });
        }
    });
    let mut outcomes = outcomes.into_inner().unwrap();
    outcomes.sort_by(|a, b| a.name.cmp(&b.name));
    let report = summary(&outcomes, started.elapsed());
    println!("\n{report}");
    let report_path = o.report.clone().unwrap_or_else(|| out.join("report.txt"));
    if let Some(dir) = report_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&report_path, &report).with_context(|| format!("writing {}", report_path.display()))?;
    Ok(outcomes)
}

fn run_one(exe: &Path, script: &Path, dir: &Path, name: &str, timeout: Duration) -> Result<Outcome> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).with_context(|| format!("clearing {}", dir.display()))?;
    }
    std::fs::create_dir_all(dir)?;
    let log = std::fs::File::create(dir.join("log.txt"))?;
    let started = Instant::now();
    let mut child = Command::new(exe)
        .current_dir(dir)
        .env("CNC_SCRIPT", script)
        .env_remove("CNC_SHOW_WINDOW")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .with_context(|| format!("starting {}", exe.display()))?;
    let (status, detail) = loop {
        if let Some(status) = child.try_wait()? {
            break (Some(status), String::new());
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            break (None, format!("timed out after {} s", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let secs = started.elapsed().as_secs_f64();
    let peak = peak_memory(&child);
    let passed = status.is_some_and(|s| s.success());
    let detail = match status {
        Some(s) if !s.success() => format!("exit code {}", s.code().map_or("none".into(), |c| c.to_string())),
        _ => detail,
    };
    Ok(Outcome { name: name.to_owned(), passed, detail, secs, peak })
}

fn line(o: &Outcome) -> String {
    let peak = o.peak.map_or("-".into(), |(commit, ws)| format!("{:.1} GB commit, {:.1} GB ws", gb(commit), gb(ws)));
    let status = if o.passed { "ok  " } else { "FAIL" };
    format!("{status} {:<18} {:>7.1} s  {peak}  {}", o.name, o.secs, o.detail).trim_end().to_owned()
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

fn summary(outcomes: &[Outcome], wall: Duration) -> String {
    let mut s = String::new();
    for o in outcomes {
        let _ = writeln!(s, "{}", line(o));
    }
    let failed = outcomes.iter().filter(|o| !o.passed).count();
    let max_commit = outcomes.iter().filter_map(|o| o.peak).map(|p| p.0).max();
    let _ = write!(
        s,
        "{} passed, {failed} failed in {:.1} s wall ({:.1} s summed)",
        outcomes.len() - failed,
        wall.as_secs_f64(),
        outcomes.iter().map(|o| o.secs).sum::<f64>()
    );
    if let Some(m) = max_commit {
        let _ = write!(s, "; largest peak commit {:.1} GB", gb(m));
    }
    s.push('\n');
    s
}

/// Whether `name` matches `pattern`, where `*` matches any run of characters and `?` any one.
fn wildcard(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ni));
                pi += 1;
            }
            Some(&c) if c == '?' || c == n[ni] => {
                pi += 1;
                ni += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    pi = sp + 1;
                    ni = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(windows)]
fn peak_memory(child: &std::process::Child) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: the handle belongs to `child`, which has been waited for but not dropped, so it is
    // still open; `counters` is a writable struct of the size passed.
    let ok = unsafe { GetProcessMemoryInfo(child.as_raw_handle(), &mut counters, size) };
    (ok != 0).then_some((counters.PeakPagefileUsage as u64, counters.PeakWorkingSetSize as u64))
}

#[cfg(not(windows))]
fn peak_memory(_child: &std::process::Child) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::wildcard;

    #[test]
    fn wildcards() {
        assert!(wildcard("move_*", "move_armies"));
        assert!(wildcard("*", "battle"));
        assert!(wildcard("hud", "hud"));
        assert!(!wildcard("hud", "hud_features"));
        assert!(wildcard("hud*", "hud_features"));
        assert!(wildcard("*_air", "transport_air"));
        assert!(!wildcard("*_air", "air"));
        assert!(wildcard("t?nnels", "tunnels"));
        assert!(wildcard("*a*s*", "move_armies"));
        assert!(!wildcard("move_*s", "move_crowd"));
    }
}
