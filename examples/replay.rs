//! The replay harness (decision 16): runs a batch of real commands one at a
//! time, then all at once under each CPU rule, and prints the table Harry
//! sets the `cpu_rule` default from. It also runs the public benchmark
//! (`bench/README.md`), which adds the `unrestricted` mode. Load tests run on
//! the desktop, never on the laptop he works on (decision 16,
//! docs/design/README.md).
//!
//! ```text
//! replay export [--history FILE] [--minutes 60] [--map FROM=TO]... [--out FILE]
//!     Draws a batch from recorded runs (`pace history`): distinct commands
//!     with a recorded success, most often run first, until their median
//!     durations add up to MINUTES one at a time. Writes it as TOML, to
//!     read, edit and agree before it runs. --map rewrites a directory
//!     prefix, for a history recorded on another machine.
//!
//! replay run BATCH --confirm --host NAME [--pace PATH]
//!                  [--modes serial,reserve,live] [--config FILE] [--out DIR]
//!     Runs the batch in each mode, in order: `serial` runs its commands one
//!     at a time; `reserve`, `live` and `off` (memory alone) start them all
//!     at once under pace with that `cpu_rule`, so pace decides what runs
//!     together. These modes run under pace, each in a state directory of
//!     its own; the concurrent ones start from the history the serial run
//!     recorded, so both rules see the same estimates. A command that fails
//!     in a concurrent mode is run again alone afterwards: if it passes
//!     then, the failure was false. Without --confirm it only says what it
//!     would run.
//!
//!     `unrestricted` starts every command at once directly, with no pace
//!     and no memory cap: the baseline of agents launching their commands
//!     with nothing in between, which the benchmark compares pace against.
//!     It can exhaust the machine's memory, so it runs only when --modes
//!     names it; the default modes leave it out. Its failures are re-run
//!     alone without pace too.
//!
//!     A job may give `env`, a table of variables set for its command, and
//!     `reset`, a command run in its directory before every mode and before
//!     a re-run, untimed, to undo what earlier runs left behind (build
//!     outputs, caches), so that each mode starts from the same cold
//!     state. Every job's reset runs, one at a time, before the mode's
//!     clock starts; a reset that fails ends the run.
//!
//!     --host must name this machine (its hostname): the run is refused
//!     anywhere else, so a command meant for the desktop cannot load the
//!     laptop. --pace defaults to the `pace` built beside this harness, and
//!     its version must match. --config is a TOML table of settings added
//!     to every pace mode's config.toml; it must not set `cpu_rule`.
//!
//!     If pace falls back to running a command unqueued in a concurrent
//!     pace mode (a `pace: warning: ... running the command unqueued`
//!     line), that command ran unrestricted under the label of a pace
//!     mode, which the replay must not do: the mode's jobs are stopped
//!     (SIGTERM) and the run ends, with the table so far. So does any
//!     warning about the config in any mode, since pace would then be
//!     running on starting values, not the mode's rule. Every other
//!     `pace: warning:` line is counted in the table.
//! ```
//!
//! Output goes to DIR, by default `pace-replay/replay-<unix time>` in the
//! user's local data directory (`~/.local/share` on Linux), outside any
//! repository: the batch, `results.json` and the logs hold command lines,
//! which can carry secrets (decision 14). On Unix every directory it
//! creates is private to the user (0700) and every file 0600. DIR holds
//! `table.md`, `results.json` with every run, each pace mode's state
//! directory and each command's output in `<mode>/logs/`. The table and
//! results are rewritten after every mode, so a mode that takes the
//! machine down leaves the ones before it on disk; within a mode, each run
//! is appended to `<mode>/outcomes.jsonl` as it ends, so one that kills
//! the harness leaves the runs that finished before.
//!
//! On the desktop (`ssh desktop`), once Harry has agreed the batch and the
//! machine is up, with the batch's repositories checked out and their
//! dependencies installed so that every command passes alone:
//!
//! ```text
//! cargo build --release --bins --examples
//! target/release/examples/replay export --history history.jsonl \
//!     --map /home/laptop-user=/home/desktop-user \
//!     --out ~/.local/share/pace-replay/batch.toml
//! target/release/examples/replay run ~/.local/share/pace-replay/batch.toml \
//!     --confirm --host desktop
//! ```
//!
//! `--bins` matters: `--examples` alone does not build `pace` itself, and
//! the harness refuses to run without the `pace` from the same build.
//! `desktop` is the desktop's hostname (the laptop is `laptop`).
//! `--history` and `--map` are for a history copied from the laptop; on a
//! machine with its own history, `export` reads it by default. The run
//! takes about three times the batch's one-at-a-time length plus re-runs.
//! Nothing else heavy should run on the machine meanwhile: it would count
//! against both rules unevenly.

use std::collections::{BTreeMap, HashMap};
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
    /// Variables set for the command (and its reset).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    /// Run in `cwd` before every mode, untimed, to start it cold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reset: Option<Vec<String>>,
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
            env: BTreeMap::new(),
            reset: None,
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
            if let Some(dir) = Path::new(path)
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
            {
                private_dir(dir)?;
            }
            write_private(Path::new(path), &out)?;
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
    /// pace's `pace: warning:` lines for this run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pace_warnings: Vec<String>,
    /// For a failure in a concurrent mode, whether it passed when run again
    /// alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    passed_alone: Option<bool>,
}

impl Outcome {
    fn passed(&self) -> bool {
        self.exit_code == Some(0)
    }

    fn ran_unqueued(&self) -> bool {
        self.pace_warnings.iter().any(|w| is_unqueued(w))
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
    /// pace's `pace: warning:` lines in the mode, re-runs included.
    pace_warnings: usize,
    /// Runs pace fell back to running unqueued, re-runs included.
    ran_unqueued: usize,
    /// Why the mode was stopped part way; its other figures then cover
    /// only what ran before.
    #[serde(skip_serializing_if = "Option::is_none")]
    aborted: Option<String>,
}

const MODES: [&str; 5] = ["serial", "reserve", "live", "off", UNRESTRICTED];

/// The mode that starts every command at once without pace. Only a
/// `--modes` that names it runs it.
const UNRESTRICTED: &str = "unrestricted";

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
    if let Some(i) = batch.job.iter().position(|j| j.command.is_empty()) {
        return Err(format!("{batch_path}: job {i} has an empty command"));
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
    let pace = if modes.iter().all(|m| m == UNRESTRICTED) {
        None
    } else {
        let pace = match args.value("--pace") {
            // Commands run in their own directories, so a relative path is
            // made absolute here; a bare name is left for PATH.
            Some(path) if Path::new(path).components().count() > 1 => {
                std::path::absolute(path).map_err(|err| format!("cannot resolve {path}: {err}"))?
            }
            Some(path) => PathBuf::from(path),
            None => sibling_pace()?,
        };
        check_version(&pace)?;
        Some(pace)
    };
    let extra_config = match args.value("--config") {
        Some(path) => extra_config(path)?,
        None => toml::Table::new(),
    };
    let expected: f64 = batch.job.iter().filter_map(|j| j.expected_secs).sum();
    eprintln!(
        "replay: {} commands, {} one at a time by their recorded successes; modes {}; {}",
        batch.job.len(),
        match expected {
            0.0 => "length unknown".to_string(),
            secs => format!(
                "about {}",
                pace::msg::duration(Duration::from_secs_f64(secs))
            ),
        },
        modes.join(", "),
        pace.as_ref()
            .map_or("no pace".into(), |p| format!("pace at {}", p.display()))
    );
    if !args.flag("--confirm") {
        return Err("not run: pass --confirm to run the batch".into());
    }
    check_host(args.value("--host"))?;
    let out = match args.value("--out") {
        Some(path) => PathBuf::from(path),
        None => dirs::data_local_dir()
            .ok_or("no local data directory to write to; give --out")?
            .join("pace-replay")
            .join(format!("replay-{}", unix_secs())),
    };
    private_dir(&out)?;

    let mut rows = vec![];
    let mut outcomes = vec![];
    let mut seed: Option<PathBuf> = None;
    let mut aborted = None;
    let mut table_text = String::new();
    for mode in &modes {
        let dir = out.join(mode);
        if dir.exists() {
            return Err(format!("{} exists; give a fresh --out", dir.display()));
        }
        let state = dir.join("state");
        let logs = dir.join("logs");
        let direct = mode == UNRESTRICTED;
        let under = match &pace {
            Some(bin) if !direct => {
                prepare(&state, mode, &extra_config, seed.as_deref())?;
                Some(Pace { bin, state: &state })
            }
            _ => None,
        };
        private_dir(&logs)?;
        for (i, item) in batch.job.iter().enumerate() {
            reset(i, item, &logs.join(format!("{i}.reset.log")))?;
        }
        eprintln!("replay: mode {mode}: starting");
        let together = mode != "serial";
        let kills_before = Kills::read();
        let began = Instant::now();
        let began_unix = unix_secs();
        let jobs: Vec<(usize, &Item, PathBuf)> = batch
            .job
            .iter()
            .enumerate()
            .map(|(i, item)| (i, item, logs.join(format!("{i}.log"))))
            .collect();
        let progress = out.join(mode).join("outcomes.jsonl");
        let ctx = ModeRun {
            pace: under,
            mode,
            together,
            progress: Some(&progress),
        };
        let (mut results, mut stop) = ctx.run(&jobs, began)?;
        let wall = began.elapsed().as_secs_f64();
        let kills = kills_before.since(began_unix);
        let mut rerun_warnings = vec![];
        if !together {
            seed = Some(state.join(pace::history::FILE_NAME));
        } else if stop.is_none() {
            // Each failure again, alone: under pace in a state directory of
            // its own, or for the unrestricted mode directly.
            let rerun_state = dir.join("rerun-state");
            let alone_under = match &pace {
                Some(bin) if !direct => {
                    prepare(&rerun_state, "serial", &extra_config, seed.as_deref())?;
                    Some(Pace {
                        bin,
                        state: &rerun_state,
                    })
                }
                _ => None,
            };
            let alone = ModeRun {
                pace: alone_under,
                mode,
                together: false,
                progress: None,
            };
            for result in results.iter_mut().filter(|r| !r.passed()) {
                eprintln!("replay: mode {mode}: re-running job {} alone", result.index);
                let item = &batch.job[result.index];
                reset(
                    result.index,
                    item,
                    &logs.join(format!("{}.alone.reset.log", result.index)),
                )?;
                let log = logs.join(format!("{}.alone.log", result.index));
                let (again, why) = alone.run(&[(result.index, item, log)], Instant::now())?;
                if let Some(again) = again.into_iter().next() {
                    result.passed_alone = Some(again.passed());
                    rerun_warnings.extend(again.pace_warnings);
                }
                if why.is_some() {
                    stop = why;
                    break;
                }
            }
        }
        let row = Row {
            mode: mode.clone(),
            wall_secs: wall,
            failed: results.iter().filter(|r| !r.passed()).count(),
            false_failures: together.then(|| {
                results
                    .iter()
                    .filter(|r| r.passed_alone == Some(true))
                    .count()
            }),
            stopped: results.iter().filter(|r| r.exit_code == Some(124)).count(),
            sigkilled: results.iter().filter(|r| r.signal == Some(9)).count(),
            kernel_oom_kills: kills.0,
            oomd_kills: kills.1,
            pace_warnings: results.iter().map(|r| r.pace_warnings.len()).sum::<usize>()
                + rerun_warnings.len(),
            ran_unqueued: results.iter().filter(|r| r.ran_unqueued()).count()
                + rerun_warnings.iter().filter(|w| is_unqueued(w)).count(),
            aborted: stop.clone(),
        };
        eprintln!(
            "replay: mode {mode}: {} wall clock, {} failed, {} pace warnings",
            pace::msg::duration(Duration::from_secs_f64(wall)),
            row.failed,
            row.pace_warnings,
        );
        rows.push(row);
        outcomes.extend(results);
        // After every mode, so that one which takes the machine down leaves
        // the modes before it on disk.
        table_text = write_results(&out, &rows, &outcomes)?;
        if let Some(why) = stop {
            aborted = Some(format!("mode {mode} stopped: {why}"));
            break;
        }
    }

    print!("{table_text}");
    eprintln!("replay: results in {}", out.display());
    match aborted {
        Some(why) => Err(format!("{why}; the run ended there")),
        None => Ok(()),
    }
}

/// Writes `table.md` and `results.json` to `out`, and returns the table.
fn write_results(out: &Path, rows: &[Row], outcomes: &[Outcome]) -> Result<String, String> {
    let table = table(rows);
    write_private(&out.join("table.md"), &table)?;
    let json = serde_json::json!({ "rows": rows, "runs": outcomes });
    write_private(
        &out.join("results.json"),
        &serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?,
    )?;
    Ok(table)
}

/// Runs job `index`'s reset, if it has one, in its directory, its output
/// to `log`. A reset that fails is an error: the mode would not start
/// from the state the others started from.
fn reset(index: usize, item: &Item, log: &Path) -> Result<(), String> {
    let Some(line) = item.reset.as_deref().filter(|r| !r.is_empty()) else {
        return Ok(());
    };
    let out = private_file(log)?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let status = Command::new(&line[0])
        .args(&line[1..])
        .current_dir(&item.cwd)
        .envs(&item.env)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .status()
        .map_err(|e| {
            format!(
                "job {index}: cannot run its reset `{}`: {e}",
                line.join(" ")
            )
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "job {index}: its reset `{}` in {} failed ({status}); its output is in {}",
            line.join(" "),
            item.cwd,
            log.display()
        ))
    }
}

/// The pace binary built beside this example (`target/<profile>/pace`), by
/// the same `cargo build`. Nothing else will do: a `pace` on PATH may be
/// missing or older, and an older one ignores `cpu_rule`, so every mode
/// would run on the same rules under a label that says otherwise.
fn sibling_pace() -> Result<PathBuf, String> {
    let name = format!("pace{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join(&name)))
        .ok_or("cannot find this harness's own path; give --pace")?;
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "no pace at {}: build it with this harness, `cargo build --release --bins \
             --examples`, or give --pace",
            path.display()
        ))
    }
}

/// Refuses a pace whose version differs from this harness's.
fn check_version(pace: &Path) -> Result<(), String> {
    let out = Command::new(pace)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", pace.display()))?;
    let got = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let want = format!("pace {}", env!("CARGO_PKG_VERSION"));
    if got == want {
        Ok(())
    } else {
        Err(format!(
            "{} says `{got}`, but this harness is {want}: build both from one checkout with \
             `cargo build --release --bins --examples`",
            pace.display()
        ))
    }
}

/// Refuses to run anywhere but the machine `--host` names. Load tests run
/// on the desktop, never on the laptop (decision 16 in
/// docs/design/README.md); naming the host makes a run on the wrong one fail instead.
fn check_host(given: Option<&str>) -> Result<(), String> {
    let Some(given) = given else {
        return Err(
            "--confirm needs --host NAME, this machine's hostname: the replay runs \
                    on the desktop, never on the laptop"
                .into(),
        );
    };
    let actual = hostname().ok_or("cannot read this machine's hostname")?;
    let short = actual.split('.').next().unwrap_or(&actual);
    if given.eq_ignore_ascii_case(&actual) || given.eq_ignore_ascii_case(short) {
        Ok(())
    } else {
        Err(format!(
            "refused: this machine is `{actual}`, not `{given}`; the replay runs on the \
             desktop, never on the laptop"
        ))
    }
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: buf is valid for writes of its length.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned()).filter(|h| !h.is_empty())
}

#[cfg(windows)]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME").ok().filter(|h| !h.is_empty())
}

#[cfg(not(any(unix, windows)))]
fn hostname() -> Option<String> {
    None
}

/// The `--config` file: a TOML table of settings for every mode. It may
/// not set `cpu_rule`, which each mode sets for itself.
fn extra_config(path: &str) -> Result<toml::Table, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("cannot read {path}: {err}"))?;
    let table: toml::Table =
        toml::from_str(&text).map_err(|err| format!("{path} is not a TOML table: {err}"))?;
    if table.contains_key("cpu_rule") {
        return Err(format!(
            "{path} sets cpu_rule; each mode sets its own, so leave it out"
        ));
    }
    Ok(table)
}

/// A fresh state directory for `mode`, its config naming the CPU rule, and
/// its history seeded from `seed`. The config is read back the way pace
/// reads it, and any warning refuses it: pace would otherwise fall back to
/// starting values and the mode's row would be mislabelled.
fn prepare(
    state: &Path,
    mode: &str,
    extra: &toml::Table,
    seed: Option<&Path>,
) -> Result<(), String> {
    if state.exists() {
        return Err(format!("{} exists; give a fresh --out", state.display()));
    }
    private_dir(state)?;
    // One at a time, the CPU rule never holds anything back.
    let rule = if mode == "serial" { "reserve" } else { mode };
    let mut config = extra.clone();
    config.insert("cpu_rule".into(), toml::Value::String(rule.into()));
    let text = toml::to_string(&config).map_err(|e| format!("cannot write the config: {e}"))?;
    write_private(&state.join(pace::settings::FILE_NAME), &text)?;
    let (_, warnings) = pace::settings::Settings::load(state);
    if !warnings.is_empty() {
        return Err(format!(
            "pace rejects the config for mode {mode}: {}",
            warnings.join("; ")
        ));
    }
    if let Some(seed) = seed.filter(|s| s.is_file()) {
        fs::copy(seed, state.join(pace::history::FILE_NAME)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Creates `path` and its missing parents, private to the user on Unix.
fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// Creates or truncates `path`, readable only by the user on Unix.
fn private_file(path: &Path) -> Result<fs::File, String> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    // A file that existed keeps its mode through open; make it private too.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot restrict {}: {e}", path.display()))?;
    }
    Ok(file)
}

fn write_private(path: &Path, contents: &str) -> Result<(), String> {
    use std::io::Write as _;
    private_file(path)?
        .write_all(contents.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// pace's warning that it ran a command unqueued (src/run.rs, `run` and
/// `wait_and_run`): it then runs with no admission at all.
fn is_unqueued(warning: &str) -> bool {
    warning.contains("running the command unqueued")
}

/// How often running jobs are checked for an exit and their logs read.
const POLL: Duration = Duration::from_millis(200);

/// The pace a mode runs its jobs under, and its state directory.
struct Pace<'a> {
    bin: &'a Path,
    state: &'a Path,
}

/// Runs jobs of one mode: under pace, or with `pace` None (the
/// unrestricted mode), directly.
struct ModeRun<'a> {
    pace: Option<Pace<'a>>,
    mode: &'a str,
    /// Launch every job at once (a concurrent mode); else one at a time.
    together: bool,
    /// Where each outcome is appended as its job ends, so that a mode whose
    /// harness is killed (systemd-oomd kills the whole cgroup, harness
    /// included, and unrestricted is the mode it is likeliest to) still
    /// leaves the runs that finished before it.
    progress: Option<&'a Path>,
}

impl ModeRun<'_> {
    /// Runs `jobs` (index, item, log) and returns their outcomes, in index
    /// order, and why the mode was stopped, if it was: under pace, a
    /// warning about the config, or (when `together`) a run pace fell back
    /// to running unqueued. On either, the jobs still running are stopped and no more
    /// are launched.
    fn run(
        &self,
        jobs: &[(usize, &Item, PathBuf)],
        began: Instant,
    ) -> Result<(Vec<Outcome>, Option<String>), String> {
        let config = self.pace.as_ref().map(|p| {
            p.state
                .join(pace::settings::FILE_NAME)
                .display()
                .to_string()
        });
        let config = config.as_deref();
        let mut pool = Pool {
            running: vec![],
            done: vec![],
            stop: None,
        };
        for (index, item, log) in jobs {
            if pool.stop.is_some() {
                break;
            }
            let child = launch(self.pace.as_ref(), item, log)?;
            pool.running.push(Running {
                index: *index,
                item,
                child,
                launched: Instant::now(),
                log: LogScan::new(log),
            });
            if self.together {
                // So that arrival order is batch order.
                std::thread::sleep(Duration::from_millis(100));
                pool.poll(self, config, began);
            } else {
                pool.wait_all(self, config, began);
            }
        }
        pool.wait_all(self, config, began);
        pool.done.sort_by_key(|o| o.index);
        Ok((pool.done, pool.stop))
    }
}

struct Running<'a> {
    index: usize,
    item: &'a Item,
    child: std::process::Child,
    launched: Instant,
    log: LogScan,
}

struct Pool<'a> {
    running: Vec<Running<'a>>,
    done: Vec<Outcome>,
    stop: Option<String>,
}

impl Pool<'_> {
    fn wait_all(&mut self, run: &ModeRun, config: Option<&str>, began: Instant) {
        while !self.running.is_empty() {
            std::thread::sleep(POLL);
            self.poll(run, config, began);
        }
    }

    /// Reads new log output, collects the jobs that have ended, and stops
    /// the rest on the first warning that invalidates the mode. `config` is
    /// the mode's pace config, None when it runs without pace.
    fn poll(&mut self, run: &ModeRun, config: Option<&str>, began: Instant) {
        let mut i = 0;
        while i < self.running.len() {
            let job = &mut self.running[i];
            let status = job.child.try_wait();
            let ended = !matches!(status, Ok(None));
            job.log.read(ended);
            if self.stop.is_none() {
                self.stop = job.log.warnings.iter().find_map(|w| {
                    if config.is_some_and(|c| w.contains(c)) {
                        Some(format!("pace warned about the mode's config: {w}"))
                    } else if run.pace.is_some() && run.together && is_unqueued(w) {
                        Some(format!("job {} ran unqueued, unrestricted: {w}", job.index))
                    } else {
                        None
                    }
                });
                if self.stop.is_some() {
                    for other in &mut self.running {
                        terminate(&mut other.child);
                    }
                }
            }
            if !ended {
                i += 1;
                continue;
            }
            let job = self.running.swap_remove(i);
            let (exit_code, signal) = match &status {
                Ok(Some(status)) => (status.code(), signal_of(status)),
                _ => (None, None),
            };
            let outcome = Outcome {
                mode: run.mode.to_string(),
                index: job.index,
                cwd: job.item.cwd.clone(),
                command: job.item.command.clone(),
                started_secs: job.launched.duration_since(began).as_secs_f64(),
                ended_secs: began.elapsed().as_secs_f64(),
                exit_code,
                signal,
                pace_warnings: job.log.warnings,
                passed_alone: None,
            };
            if let Some(path) = run.progress
                && let Err(err) = append_line(path, &outcome)
            {
                eprintln!("replay: {err}");
            }
            self.done.push(outcome);
        }
    }
}

/// Appends `value` to `path` as one JSON line, creating it private.
fn append_line(path: &Path, value: &impl Serialize) -> Result<(), String> {
    use std::io::Write as _;
    let mut line = serde_json::to_string(value).map_err(|e| e.to_string())?;
    line.push('\n');
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|mut file| file.write_all(line.as_bytes()))
        .map_err(|e| format!("cannot append to {}: {e}", path.display()))
}

/// Reads a job's log as it grows, keeping pace's `pace: warning:` lines.
/// The log holds the command's output too; a command does not write lines
/// that begin `pace: warning:` unless it runs pace itself.
struct LogScan {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    warnings: Vec<String>,
}

impl LogScan {
    fn new(path: &Path) -> LogScan {
        LogScan {
            path: path.to_path_buf(),
            offset: 0,
            partial: vec![],
            warnings: vec![],
        }
    }

    /// Reads what was added since the last read; `last` also takes an
    /// unfinished final line.
    fn read(&mut self, last: bool) {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let Ok(mut file) = fs::File::open(&self.path) else {
            return;
        };
        let mut added = vec![];
        if file.seek(SeekFrom::Start(self.offset)).is_err() || file.read_to_end(&mut added).is_err()
        {
            return;
        }
        self.offset += added.len() as u64;
        self.partial.extend_from_slice(&added);
        let complete = match self.partial.iter().rposition(|&b| b == b'\n') {
            _ if last => self.partial.len(),
            Some(end) => end + 1,
            None => return,
        };
        let lines: Vec<u8> = self.partial.drain(..complete).collect();
        for line in String::from_utf8_lossy(&lines).lines() {
            if line.starts_with("pace: warning:") {
                self.warnings.push(line.to_string());
            }
        }
    }
}

/// Asks a launched pace to stop. Each is launched leading its own process
/// group, and the group is signalled: a queued pace forwards SIGTERM to its
/// job, and one that fell back to running unqueued has exec'd the command,
/// which then gets it with its children.
#[cfg(unix)]
fn terminate(child: &mut std::process::Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: kill has no memory-safety preconditions.
        unsafe { libc::kill(-pid, libc::SIGTERM) };
    }
}

#[cfg(not(unix))]
fn terminate(child: &mut std::process::Child) {
    let _ = child.kill();
}

/// Starts `item` under `pace`, or directly when it is None, its output to
/// `log`.
fn launch(pace: Option<&Pace>, item: &Item, log: &Path) -> Result<std::process::Child, String> {
    let out = private_file(log)?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let (program, mut cmd) = match pace {
        Some(pace) => {
            let mut cmd = Command::new(pace.bin);
            if let Some(name) = &item.name {
                cmd.args(["--name", name]);
            }
            cmd.arg("--")
                .args(&item.command)
                .env(pace::paths::DIR_ENV, pace.state);
            (pace.bin.display().to_string(), cmd)
        }
        None => {
            let mut cmd = Command::new(&item.command[0]);
            cmd.args(&item.command[1..]);
            (item.command[0].clone(), cmd)
        }
    };
    cmd.current_dir(&item.cwd)
        .envs(&item.env)
        // The real readings and the recorded estimates, whatever the
        // caller's shell or the job's env sets; and not nested in a job the
        // harness runs in.
        .env_remove(pace::child::JOB_ENV)
        .env_remove(pace::capacity::ENV)
        .env_remove(pace::capacity::PRESSURE_ENV)
        .env_remove(pace::cpu::ENV)
        .env_remove(pace::measure::PEAK_ENV)
        .env_remove(pace::run::TIMEOUT_ENV)
        .env_remove(pace::priority::PRIORITY_ENV)
        // `PACE=0` runs the command directly with no warning, which the log
        // scan could not catch.
        .env_remove(pace::run::OFF_ENV)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own group, for `terminate`.
        cmd.process_group(0);
    }
    cmd.spawn()
        .map_err(|e| format!("cannot run {program} in {}: {e}", item.cwd))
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
         | SIGKILLed | kernel OOM kills | oomd kills | pace warnings | ran unqueued |\n\
         |---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for r in rows {
        writeln!(
            out,
            "| {}{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            r.mode,
            if r.aborted.is_some() {
                " (stopped)"
            } else {
                ""
            },
            pace::msg::duration(Duration::from_secs_f64(r.wall_secs)),
            serial.map_or("?".into(), |s| format!("{:.0}%", 100.0 * r.wall_secs / s)),
            r.failed,
            r.false_failures.map_or("-".into(), |n| n.to_string()),
            r.stopped,
            r.sigkilled,
            count(r.kernel_oom_kills),
            count(r.oomd_kills),
            r.pace_warnings,
            r.ran_unqueued,
        )
        .ok();
    }
    for r in rows {
        if let Some(why) = &r.aborted {
            writeln!(out, "\n{} was stopped: {why}", r.mode).ok();
        }
    }
    out
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
