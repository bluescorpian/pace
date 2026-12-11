//! Recorded runs (decision 14): every run of a job in its own right, kept on
//! this machine in `<dir>/history.jsonl`, one JSON object per line, readable
//! only by its user (command lines can carry secrets).
//!
//! The file belongs to one account. A second account sharing the state
//! directory (docs/design/README.md, Risks) cannot read it: each
//! of its runs is still queued, warns that history cannot be read or
//! written, and is estimated as never seen. Privacy wins over sharing
//! estimates here; one history file per account would let both keep theirs.
//!
//! Runs follow the compatibility rules at the top of [`crate::record`]: every
//! field but the few every version writes is optional, and a reader ignores
//! fields it does not know. Lines are kept as written when the file is
//! compacted, so a newer version's fields survive an older one's rewrite.
//! Reads and writes happen under the global lock.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::identity::{Identity, without_launchers};
use crate::record::Priority;
use crate::settings::Settings;
use crate::store::Locked;

/// The history file's name inside the state directory.
pub const FILE_NAME: &str = "history.jsonl";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    /// When the run ended, in milliseconds since the Unix epoch.
    pub ended_ms: u64,
    pub id: Identity,
    /// How long the command ran, in milliseconds.
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
    /// How long it waited in the queue, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
    /// The process tree's peak memory, in bytes; None if it could not be
    /// measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_mem: Option<u64>,
    /// CPU time over wall time: the cores used on average.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_cores: Option<f64>,
    /// The most cores used over one sampling interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_cores: Option<f64>,
    /// The cores the job was told it may use under the reserve rule
    /// (decision 17), when that was fewer than the machine's: a tool
    /// honouring it could use no more, so a run that used nearly all of it
    /// may have been held back (`estimate::typical_cores`). None when the
    /// job was told nothing, or told every core, which binds nothing a tool
    /// would not do by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_cores: Option<u32>,
    /// The exit code, or None if the command died by a signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The signal that ended the command, on Unix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Whether the tool stopped it for passing its runtime limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_out: Option<bool>,
    /// The memory it was expected to need when it was admitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_mem: Option<u64>,
}

impl Run {
    /// Exited 0 and was not stopped.
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0) && self.timed_out != Some(true)
    }

    /// Stopped by the tool for passing its runtime limit.
    pub fn stopped(&self) -> bool {
        self.timed_out == Some(true)
    }

    /// A run that failed within `fast_failure_secs`: recorded, but it feeds
    /// no estimate (decision 14).
    pub fn fast_failure(&self, settings: &Settings) -> bool {
        !self.succeeded() && self.duration_ms < settings.fast_failure_secs.saturating_mul(1000)
    }
}

fn path(dir: &Path) -> PathBuf {
    dir.join(FILE_NAME)
}

/// Every recorded run, oldest first. Lines that cannot be read (a write cut
/// short, a format this version cannot parse) are skipped.
pub fn load(locked: &Locked<'_>) -> io::Result<Vec<Run>> {
    Ok(lines(&path(locked.dir()))?
        .iter()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

fn lines(path: &Path) -> io::Result<Vec<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(String::from)
            .collect()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(err) => Err(err),
    }
}

/// Records a run, keeping at most `history_runs` per command (by its
/// directory-tier identity) and `history_total_runs` in all, the oldest
/// dropped first.
pub fn append(locked: &Locked<'_>, run: &Run, settings: &Settings) -> io::Result<()> {
    let path = path(locked.dir());
    let line = serde_json::to_string(run).map_err(io::Error::other)?;
    let mut existing = lines(&path)?;
    existing.push(line.clone());
    let kept = compact(&existing, settings);
    if kept.len() == existing.len() {
        // Nothing to drop: append, after ending a line cut short by a
        // writer that died mid-write.
        let cut_short = fs::read(&path)
            .map(|bytes| bytes.last().is_some_and(|&b| b != b'\n'))
            .unwrap_or(false);
        let mut file = private_file(&path, true)?;
        let prefix = if cut_short { "\n" } else { "" };
        return file.write_all(format!("{prefix}{line}\n").as_bytes());
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut text = kept.join("\n");
    text.push('\n');
    private_file(&tmp, false)?.write_all(text.as_bytes())?;
    fs::rename(&tmp, &path)
}

/// The lines to keep, in order. Unreadable lines are dropped.
fn compact(lines: &[String], settings: &Settings) -> Vec<String> {
    let parsed: Vec<Option<Run>> = lines.iter().map(|l| serde_json::from_str(l).ok()).collect();
    let mut per_key: HashMap<(Vec<String>, Option<String>, String), usize> = HashMap::new();
    let mut keep = vec![false; lines.len()];
    let mut total = 0;
    for (i, run) in parsed.iter().enumerate().rev() {
        let Some(run) = run else { continue };
        let key = (
            without_launchers(&run.id.command).to_vec(),
            run.id.name.clone(),
            run.id.cwd.clone(),
        );
        let count = per_key.entry(key).or_default();
        if *count < settings.history_runs && total < settings.history_total_runs {
            *count += 1;
            total += 1;
            keep[i] = true;
        }
    }
    lines
        .iter()
        .zip(keep)
        .filter(|(_, keep)| *keep)
        .map(|(line, _)| line.clone())
        .collect()
}

/// Opens a history file for writing, readable only by its owner: created
/// with mode 0600, and an existing file this user owns is tightened to it
/// (one written before the mode was set, or widened by hand).
#[cfg(unix)]
fn private_file(path: &Path, append: bool) -> io::Result<fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let file = OpenOptions::new()
        .create(true)
        .append(append)
        .write(true)
        .truncate(!append)
        .mode(0o600)
        .open(path)?;
    let meta = file.metadata()?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// On Windows the file inherits the per-user state directory's access list.
#[cfg(not(unix))]
fn private_file(path: &Path, append: bool) -> io::Result<fs::File> {
    OpenOptions::new()
        .create(true)
        .append(append)
        .write(true)
        .truncate(!append)
        .open(path)
}

/// `pace history --json`: the version (see [`crate::json`]), then `runs`.
/// A view of each run rather than the [`Run`] itself, so that the history
/// file's format and this output can change apart.
#[derive(Serialize)]
struct HistoryJson<'a> {
    /// Every recorded run, oldest first.
    runs: Vec<RunJson<'a>>,
}

/// One element of `runs`.
#[derive(Serialize)]
struct RunJson<'a> {
    /// When the run ended, in ms since the Unix epoch.
    ended_ms: u64,
    /// Its exit code; null if it died by a signal, or was not recorded.
    exit_code: Option<i32>,
    /// The signal that ended it, on Unix; else null.
    signal: Option<i32>,
    /// Whether pace stopped it at its runtime limit (exit 124); null if
    /// not recorded.
    timed_out: Option<bool>,
    /// How long it waited in the queue, in ms; null if not recorded.
    wait_ms: Option<u64>,
    /// How long it ran, in ms.
    duration_ms: u64,
    /// Its process tree's peak memory, in bytes; null if not measured.
    peak_mem: Option<u64>,
    /// The cores it used on average (CPU time over wall time); null if not
    /// measured.
    mean_cores: Option<f64>,
    /// The most cores it used over one sampling interval; null if not
    /// measured.
    peak_cores: Option<f64>,
    /// The directory it ran in.
    cwd: &'a str,
    /// The command line as typed after pace's own flags.
    command: &'a [String],
    /// Its `--name`; null if none.
    name: Option<&'a str>,
}

impl<'a> RunJson<'a> {
    fn new(run: &'a Run) -> RunJson<'a> {
        RunJson {
            ended_ms: run.ended_ms,
            exit_code: run.exit_code,
            signal: run.signal,
            timed_out: run.timed_out,
            wait_ms: run.wait_ms,
            duration_ms: run.duration_ms,
            peak_mem: run.peak_mem,
            mean_cores: run.mean_cores,
            peak_cores: run.peak_cores,
            cwd: &run.id.cwd,
            command: &run.id.command,
            name: run.id.name.as_deref(),
        }
    }
}

/// `pace history`: every recorded run, oldest first, on stdout (decision
/// 30), as text or, with `--json`, as [`HistoryJson`] (decision 32).
pub fn print(format: crate::json::Format) -> Result<(), String> {
    use std::fmt::Write as _;
    use std::time::Duration;

    use crate::{msg, paths, record, size, store::Store};

    let dir = paths::state_dir()?;
    let store = Store::open(&dir)
        .map_err(|err| format!("cannot use state directory {}: {err}", dir.display()))?;
    let (settings, warnings) = Settings::load(&dir);
    for warning in warnings {
        msg::warn(warning);
    }
    let runs = store
        .lock(settings.lock_timeout())
        .and_then(|locked| load(&locked))
        .map_err(|err| err.to_string())?;
    if format == crate::json::Format::Json {
        return crate::json::print(&HistoryJson {
            runs: runs.iter().map(RunJson::new).collect(),
        });
    }
    let mut out = String::new();
    if runs.is_empty() {
        out.push_str("no runs recorded\n");
    } else {
        let now = record::now_ms();
        let ms = |ms: u64| msg::duration(Duration::from_millis(ms));
        let rows: Vec<[String; 8]> = runs
            .iter()
            .map(|run| {
                let exit = match (run.timed_out, run.exit_code, run.signal) {
                    (Some(true), _, _) => "stopped".to_string(),
                    (_, Some(code), _) => code.to_string(),
                    (_, None, Some(signal)) => format!("signal {signal}"),
                    _ => "?".to_string(),
                };
                let cores = match (run.mean_cores, run.peak_cores) {
                    (Some(mean), Some(peak)) => format!("{mean:.1}/{peak:.1}"),
                    (Some(mean), None) => format!("{mean:.1}/?"),
                    _ => "?".to_string(),
                };
                [
                    format!("{} ago", ms(now.saturating_sub(run.ended_ms))),
                    exit,
                    run.wait_ms.map_or("?".into(), ms),
                    ms(run.duration_ms),
                    run.peak_mem.map_or("?".into(), size::format),
                    cores,
                    run.id.cwd.clone(),
                    run.id.label(),
                ]
            })
            .collect();
        let header = [
            "ENDED", "EXIT", "WAITED", "TOOK", "PEAK", "CORES", "DIR", "COMMAND",
        ]
        .map(String::from);
        let mut widths = [0usize; 8];
        for row in std::iter::once(&header).chain(&rows) {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.chars().count());
            }
        }
        for row in std::iter::once(&header).chain(&rows) {
            let cells: Vec<String> = row
                .iter()
                .zip(widths)
                .enumerate()
                .map(|(i, (cell, width))| {
                    if i == 7 {
                        cell.clone()
                    } else {
                        format!("{cell:<width$}")
                    }
                })
                .collect();
            writeln!(out, "{}", cells.join("  ")).ok();
        }
    }
    io::stdout()
        .write_all(out.as_bytes())
        .map_err(|err| err.to_string())
}
