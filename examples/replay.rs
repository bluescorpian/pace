//! The replay harness (spec slice 5): runs a batch of real commands one at a
//! time, then all at once under each CPU rule, and prints the table Harry
//! sets the `cpu_rule` default from. Load tests run on the desktop, never on
//! the laptop he works on (docs/design/decisions.md, fourth round).
//!
//! ```text
//! replay export [--history FILE] [--minutes 60] [--map FROM=TO]... [--out FILE]
//!     Draws a batch from recorded runs (`pace history`): distinct commands
//!     with a recorded success, most often run first, until their median
//!     durations add up to MINUTES one at a time. Writes it as TOML, to
//!     read, edit and agree before it runs. --map rewrites a directory
//!     prefix, for a history recorded on another machine.
//!
//! replay run BATCH --confirm [--pace PATH] [--modes serial,reserve,live]
//!                  [--config FILE] [--out DIR]
//!     Runs the batch in each mode, in order: `serial` runs its commands one
//!     at a time; `reserve`, `live` and `off` (memory alone) start them all
//!     at once under pace with that `cpu_rule`, so pace decides what runs
//!     together. Every mode runs under pace, each in a state directory of
//!     its own; the concurrent modes start from the history the serial run
//!     recorded, so both rules see the same estimates. A command that fails
//!     in a concurrent mode is run again alone afterwards: if it passes
//!     then, the failure was false. --config adds settings to every mode's
//!     config.toml (not `cpu_rule`). Without --confirm it only says what it
//!     would run.
//! ```
//!
//! Output goes to DIR (default `replay-<unix time>`): `table.md`,
//! `results.json` with every run, each mode's state directory and each
//! command's output in `<mode>/logs/`.
//!
//! On the desktop (`ssh desktop`), once Harry has agreed the batch and the
//! machine is up, with the batch's repositories checked out and their
//! dependencies installed so that every command passes alone:
//!
//! ```text
//! cargo build --release --examples
//! target/release/examples/replay export --history history.jsonl \
//!     --map /home/laptop-user=/home/desktop-user --out batch.toml
//! target/release/examples/replay run batch.toml --confirm --out replay-1
//! ```
//!
//! `--history` and `--map` are for a history copied from the laptop; on a
//! machine with its own history, `export` reads it by default. The run
//! takes about three times the batch's one-at-a-time length plus re-runs.
//! Nothing else heavy should run on the machine meanwhile: it would count
//! against both rules unevenly.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use pace::history::Run;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("export") => export(&args[1..]),
        Some("run") => run(&args[1..]),
        _ => Err(
            "usage: replay export [OPTIONS] | replay run BATCH --confirm [OPTIONS] \
                  (see the top of examples/replay.rs)"
                .into(),
        ),
    };
    if let Err(err) = result {
        eprintln!("replay: {err}");
        std::process::exit(2);
    }
}

/// One command of a batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Item {
    /// The directory it runs in.
    cwd: String,
    command: Vec<String>,
    /// `--name`, if it was run with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// For reading only: the median of its recorded successes, its number of
    /// recorded runs, the mean cores they used and their largest peak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_secs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recorded_runs: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mean_cores: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peak_mem: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Batch {
    job: Vec<Item>,
}

/// Takes `--flag VALUE` pairs and bare flags from `args`; the rest are
/// positional.
struct Args {
    values: Vec<(String, String)>,
    flags: Vec<String>,
    positional: Vec<String>,
}

fn parse_args(args: &[String], bare: &[&str]) -> Result<Args, String> {
    let mut parsed = Args {
        values: vec![],
        flags: vec![],
        positional: vec![],
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if bare.contains(&arg.as_str()) {
            parsed.flags.push(arg.clone());
        } else if arg.starts_with("--") {
            let value = it.next().ok_or(format!("{arg} needs a value"))?;
            parsed.values.push((arg.clone(), value.clone()));
        } else {
            parsed.positional.push(arg.clone());
        }
    }
    Ok(parsed)
}

impl Args {
    fn value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        self.values
            .iter()
            .filter(move |(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }
}

/// A distinct command: its directory, command line and `--name`.
type Key = (String, Vec<String>, Option<String>);

fn export(args: &[String]) -> Result<(), String> {
    let args = parse_args(args, &[])?;
    let history = match args.value("--history") {
        Some(path) => PathBuf::from(path),
        None => pace::paths::state_dir()?.join(pace::history::FILE_NAME),
    };
    let minutes: f64 = args
        .value("--minutes")
        .unwrap_or("60")
        .parse()
        .map_err(|_| "--minutes takes a number")?;
    let maps: Vec<(String, String)> = args
        .all("--map")
        .map(|m| {
            m.split_once('=')
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .ok_or(format!("--map takes FROM=TO, got `{m}`"))
        })
        .collect::<Result<_, _>>()?;
    let text = fs::read_to_string(&history)
        .map_err(|err| format!("cannot read {}: {err}", history.display()))?;
    let runs: Vec<Run> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();

    // Distinct commands, as history keys them in its nearest tier.
    let mut groups: HashMap<Key, Vec<&Run>> = HashMap::new();
    for run in &runs {
        let key = (
            run.id.cwd.clone(),
            run.id.command.clone(),
            run.id.name.clone(),
        );
        groups.entry(key).or_default().push(run);
    }
    let mut candidates: Vec<(Item, f64, usize, u64)> = vec![];
    let mut skipped = vec![];
    for ((cwd, command, name), group) in groups {
        let successes: Vec<u64> = group
            .iter()
            .filter(|r| r.succeeded())
            .map(|r| r.duration_ms)
            .collect();
        let Some(median_ms) = pace::estimate::percentile(&successes, 50) else {
            continue;
        };
        let cwd = maps
            .iter()
            .find_map(|(from, to)| {
                cwd.strip_prefix(from.as_str())
                    .map(|rest| format!("{to}{rest}"))
            })
            .unwrap_or(cwd);
        if !Path::new(&cwd).is_dir() {
            skipped.push(format!("{cwd}: {}", command.join(" ")));
            continue;
        }
        let cores: Vec<f64> = group.iter().filter_map(|r| r.mean_cores).collect();
        let peak = group.iter().filter_map(|r| r.peak_mem).max();
        let last = group.iter().map(|r| r.ended_ms).max().unwrap_or(0);
        let secs = median_ms as f64 / 1000.0;
        let item = Item {
            cwd,
            command,
            name,
            expected_secs: Some((secs * 10.0).round() / 10.0),
            recorded_runs: Some(group.len()),
            mean_cores: (!cores.is_empty())
                .then(|| (cores.iter().sum::<f64>() / cores.len() as f64 * 10.0).round() / 10.0),
            peak_mem: peak.map(pace::size::format),
        };
        candidates.push((item, secs, group.len(), last));
    }
    // The commands run most often first: they are the workload; then the
    // most recently run.
    candidates.sort_by(|a, b| b.2.cmp(&a.2).then(b.3.cmp(&a.3)));
    let budget = minutes * 60.0;
    let mut total = 0.0;
    let mut chosen = vec![];
    for (item, secs, _, _) in candidates {
        if total >= budget {
            break;
        }
        if secs > budget {
            continue;
        }
        total += secs;
        chosen.push(item);
    }
    if chosen.is_empty() {
        return Err(format!(
            "no recorded command in {} has a success to replay",
            history.display()
        ));
    }
    let mut out = format!(
        "# A replay batch drawn from {} by `replay export`.\n# {} commands, about {} one at a \
         time by their median recorded successes.\n# Read and agree it before `replay run`; \
         delete any [[job]] that should not run.\n\n",
        history.display(),
        chosen.len(),
        pace::msg::duration(Duration::from_secs_f64(total)),
    );
    for line in &skipped {
        writeln!(out, "# skipped, directory not found: {line}").ok();
    }
    out.push_str(
        &toml::to_string(&Batch { job: chosen }).map_err(|err| format!("cannot write: {err}"))?,
    );
    match args.value("--out") {
        Some(path) => {
            fs::write(path, out).map_err(|err| format!("cannot write {path}: {err}"))?;
            eprintln!("replay: wrote {path}");
        }
        None => print!("{out}"),
    }
    Ok(())
}

/// What one run of one command did.
#[derive(Debug, Clone, Serialize)]
struct Outcome {
    mode: String,
    index: usize,
    cwd: String,
    command: Vec<String>,
    /// Seconds since the mode began: when it was launched (it may then have
    /// waited in pace's queue), and when it ended.
    started_secs: f64,
    ended_secs: f64,
    exit_code: Option<i32>,
    signal: Option<i32>,
    /// For a failure in a concurrent mode, whether it passed when run again
    /// alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    passed_alone: Option<bool>,
}

impl Outcome {
    fn passed(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// One mode's row of the table.
#[derive(Debug, Clone, Serialize)]
struct Row {
    mode: String,
    wall_secs: f64,
    failed: usize,
    /// None for the serial mode, where nothing is re-run.
    false_failures: Option<usize>,
    /// Stopped at pace's runtime limit (exit 124).
    stopped: usize,
    /// Ended by SIGKILL, which is how both OOM killers end a process.
    sigkilled: usize,
    /// Kernel OOM kills machine-wide during the mode (Linux /proc/vmstat
    /// `oom_kill`); None where not readable.
    kernel_oom_kills: Option<u64>,
    /// systemd-oomd kills logged during the mode; None where not readable.
    oomd_kills: Option<u64>,
}

const MODES: [&str; 4] = ["serial", "reserve", "live", "off"];

fn run(args: &[String]) -> Result<(), String> {
    let args = parse_args(args, &["--confirm"])?;
    let [batch_path] = args.positional.as_slice() else {
        return Err("run takes one batch file".into());
    };
    let batch: Batch = toml::from_str(
        &fs::read_to_string(batch_path)
            .map_err(|err| format!("cannot read {batch_path}: {err}"))?,
    )
    .map_err(|err| format!("{batch_path}: {err}"))?;
    if batch.job.is_empty() {
        return Err(format!("{batch_path} has no [[job]]"));
    }
    let modes: Vec<String> = args
        .value("--modes")
        .unwrap_or("serial,reserve,live")
        .split(',')
        .map(|m| m.trim().to_string())
        .collect();
    if let Some(bad) = modes.iter().find(|m| !MODES.contains(&m.as_str())) {
        return Err(format!(
            "unknown mode `{bad}`; modes are {}",
            MODES.join(", ")
        ));
    }
    let pace = match args.value("--pace") {
        Some(path) => PathBuf::from(path),
        None => default_pace(),
    };
    let extra_config = match args.value("--config") {
        Some(path) => {
            fs::read_to_string(path).map_err(|err| format!("cannot read {path}: {err}"))?
        }
        None => String::new(),
    };
    let expected: f64 = batch.job.iter().filter_map(|j| j.expected_secs).sum();
    eprintln!(
        "replay: {} commands, {} one at a time by their recorded successes; modes {}; pace at {}",
        batch.job.len(),
        match expected {
            0.0 => "length unknown".to_string(),
            secs => format!(
                "about {}",
                pace::msg::duration(Duration::from_secs_f64(secs))
            ),
        },
        modes.join(", "),
        pace.display()
    );
    if !args.flag("--confirm") {
        return Err("not run: pass --confirm to run the batch".into());
    }
    let out = PathBuf::from(
        args.value("--out")
            .map(String::from)
            .unwrap_or_else(|| format!("replay-{}", unix_secs())),
    );
    fs::create_dir_all(&out).map_err(|err| format!("cannot create {}: {err}", out.display()))?;

    let mut rows = vec![];
    let mut outcomes = vec![];
    let mut seed: Option<PathBuf> = None;
    for mode in &modes {
        let state = out.join(mode).join("state");
        let logs = out.join(mode).join("logs");
        prepare(&state, mode, &extra_config, seed.as_deref())?;
        fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
        eprintln!("replay: mode {mode}: starting");
        let kills_before = Kills::read();
        let began = Instant::now();
        let began_unix = unix_secs();
        let mut results = if mode == "serial" {
            batch
                .job
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let child = launch(&pace, &state, item, &logs.join(format!("{i}.log")))?;
                    Ok(finish(mode, i, item, child, began))
                })
                .collect::<Result<Vec<_>, String>>()?
        } else {
            let mut children = vec![];
            for (i, item) in batch.job.iter().enumerate() {
                children.push((
                    i,
                    launch(&pace, &state, item, &logs.join(format!("{i}.log")))?,
                ));
                // So that arrival order is batch order.
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::scope(|scope| {
                let handles: Vec<_> = children
                    .into_iter()
                    .map(|(i, child)| {
                        let item = &batch.job[i];
                        scope.spawn(move || finish(mode, i, item, child, began))
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("waiting thread"))
                    .collect()
            })
        };
        let wall = began.elapsed().as_secs_f64();
        let kills = kills_before.since(began_unix);
        if mode == "serial" {
            seed = Some(state.join(pace::history::FILE_NAME));
        } else {
            // Each failure again, alone, in a state directory of its own.
            let rerun_state = out.join(mode).join("rerun-state");
            prepare(&rerun_state, "serial", &extra_config, seed.as_deref())?;
            for result in results.iter_mut().filter(|r| !r.passed()) {
                let item = &batch.job[result.index];
                eprintln!("replay: mode {mode}: re-running job {} alone", result.index);
                let log = logs.join(format!("{}.alone.log", result.index));
                let child = launch(&pace, &rerun_state, item, &log)?;
                let again = finish(mode, result.index, item, child, Instant::now());
                result.passed_alone = Some(again.passed());
            }
        }
        let row = Row {
            mode: mode.clone(),
            wall_secs: wall,
            failed: results.iter().filter(|r| !r.passed()).count(),
            false_failures: (mode != "serial").then(|| {
                results
                    .iter()
                    .filter(|r| r.passed_alone == Some(true))
                    .count()
            }),
            stopped: results.iter().filter(|r| r.exit_code == Some(124)).count(),
            sigkilled: results.iter().filter(|r| r.signal == Some(9)).count(),
            kernel_oom_kills: kills.0,
            oomd_kills: kills.1,
        };
        eprintln!(
            "replay: mode {mode}: {} wall clock, {} failed",
            pace::msg::duration(Duration::from_secs_f64(wall)),
            row.failed
        );
        rows.push(row);
        outcomes.extend(results);
    }

    let table = table(&rows);
    print!("{table}");
    fs::write(out.join("table.md"), &table).map_err(|e| e.to_string())?;
    let json = serde_json::json!({ "rows": rows, "runs": outcomes });
    fs::write(
        out.join("results.json"),
        serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    eprintln!("replay: results in {}", out.display());
    Ok(())
}

/// The pace binary built beside this example (`target/<profile>/pace`),
/// else `pace` on PATH.
fn default_pace() -> PathBuf {
    let name = format!("pace{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join(&name)))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// A fresh state directory for `mode`, its config naming the CPU rule, and
/// its history seeded from `seed`.
fn prepare(state: &Path, mode: &str, extra: &str, seed: Option<&Path>) -> Result<(), String> {
    if state.exists() {
        return Err(format!("{} exists; give a fresh --out", state.display()));
    }
    fs::create_dir_all(state).map_err(|e| format!("{}: {e}", state.display()))?;
    // One at a time, the CPU rule never holds anything back.
    let rule = if mode == "serial" { "reserve" } else { mode };
    let config = format!("cpu_rule = \"{rule}\"\n{extra}");
    fs::write(state.join(pace::settings::FILE_NAME), config).map_err(|e| e.to_string())?;
    if let Some(seed) = seed.filter(|s| s.is_file()) {
        fs::copy(seed, state.join(pace::history::FILE_NAME)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Starts `item` under pace in `state`, its output to `log`.
fn launch(
    pace: &Path,
    state: &Path,
    item: &Item,
    log: &Path,
) -> Result<(std::process::Child, Instant), String> {
    let out = fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(pace);
    if let Some(name) = &item.name {
        cmd.args(["--name", name]);
    }
    cmd.arg("--")
        .args(&item.command)
        .current_dir(&item.cwd)
        .env(pace::paths::DIR_ENV, state)
        // The real readings and the recorded estimates, whatever the
        // caller's shell sets; and not nested in a job the harness runs in.
        .env_remove(pace::child::JOB_ENV)
        .env_remove(pace::capacity::ENV)
        .env_remove(pace::capacity::PRESSURE_ENV)
        .env_remove(pace::cpu::ENV)
        .env_remove(pace::measure::PEAK_ENV)
        .env_remove(pace::run::TIMEOUT_ENV)
        .env_remove(pace::priority::PRIORITY_ENV)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    cmd.spawn()
        .map(|child| (child, Instant::now()))
        .map_err(|e| format!("cannot run {}: {e}", pace.display()))
}

fn finish(
    mode: &str,
    index: usize,
    item: &Item,
    (mut child, launched): (std::process::Child, Instant),
    began: Instant,
) -> Outcome {
    let started_secs = launched.duration_since(began).as_secs_f64();
    let status = child.wait();
    let ended_secs = began.elapsed().as_secs_f64();
    let (exit_code, signal) = match &status {
        Ok(status) => (status.code(), signal_of(status)),
        Err(_) => (None, None),
    };
    Outcome {
        mode: mode.to_string(),
        index,
        cwd: item.cwd.clone(),
        command: item.command.clone(),
        started_secs,
        ended_secs,
        exit_code,
        signal,
        passed_alone: None,
    }
}

#[cfg(unix)]
fn signal_of(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn signal_of(_status: &ExitStatus) -> Option<i32> {
    None
}

/// The machine's kill counters before a mode.
struct Kills {
    kernel: Option<u64>,
}

impl Kills {
    fn read() -> Kills {
        Kills {
            kernel: kernel_oom_kills(),
        }
    }

    /// Kernel OOM kills since `self` was read, and systemd-oomd kills
    /// logged since `since` (Unix seconds).
    fn since(&self, since: u64) -> (Option<u64>, Option<u64>) {
        let kernel = self
            .kernel
            .zip(kernel_oom_kills())
            .map(|(a, b)| b.saturating_sub(a));
        (kernel, oomd_kills(since))
    }
}

/// The kernel's count of OOM kills since boot: `oom_kill` in /proc/vmstat
/// (Linux 4.13 on). None elsewhere.
fn kernel_oom_kills() -> Option<u64> {
    fs::read_to_string("/proc/vmstat")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("oom_kill "))?
        .trim()
        .parse()
        .ok()
}

/// Kills systemd-oomd logged since `since` (Unix seconds): its journal
/// lines that begin `Killed `. None where journalctl cannot be run.
fn oomd_kills(since: u64) -> Option<u64> {
    let out = Command::new("journalctl")
        .args([
            "--unit=systemd-oomd.service",
            &format!("--since=@{since}"),
            "--output=cat",
            "--no-pager",
            "--quiet",
        ])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| l.starts_with("Killed "))
            .count() as u64,
    )
}

fn table(rows: &[Row]) -> String {
    let serial = rows
        .iter()
        .find(|r| r.mode == "serial")
        .map(|r| r.wall_secs);
    let count = |n: Option<u64>| n.map_or("?".to_string(), |n| n.to_string());
    let mut out = String::from(
        "| mode | wall clock | vs one at a time | failed | false failures | stopped at limit \
         | SIGKILLed | kernel OOM kills | oomd kills |\n|---|---|---|---|---|---|---|---|---|\n",
    );
    for r in rows {
        writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            r.mode,
            pace::msg::duration(Duration::from_secs_f64(r.wall_secs)),
            serial.map_or("?".into(), |s| format!("{:.0}%", 100.0 * r.wall_secs / s)),
            r.failed,
            r.false_failures.map_or("-".into(), |n| n.to_string()),
            r.stopped,
            r.sigkilled,
            count(r.kernel_oom_kills),
            count(r.oomd_kills),
        )
        .ok();
    }
    out
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
