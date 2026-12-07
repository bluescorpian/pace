//! `pace status`: running and waiting jobs, on stdout (decision 30), as text
//! or, with `--json`, as the [`Status`] document (decision 32).

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::Duration;

use serde::Serialize;

use crate::capacity::{self, Capacity};
use crate::json::{self, Format};
use crate::msg;
use crate::order;
use crate::paths;
use crate::record::{Priority, State, now_ms};
use crate::settings::Settings;
use crate::size;
use crate::store::{Entry, Owner, Store};

pub fn status(format: Format) -> Result<(), String> {
    let dir = paths::state_dir()?;
    let store = Store::open(&dir)
        .map_err(|err| format!("cannot use state directory {}: {err}", dir.display()))?;
    let (settings, warnings) = Settings::load(&dir);
    for warning in warnings {
        msg::warn(warning);
    }
    let entries = store
        .lock(settings.lock_timeout())
        .and_then(|locked| locked.entries(&settings))
        .map_err(|err| err.to_string())?;
    let now = now_ms();
    let stale_ms = u64::try_from(settings.stale_after().as_millis()).unwrap_or(u64::MAX);

    let holding: Vec<_> = entries
        .iter()
        .filter(|e| e.record.state != State::Waiting)
        .collect();
    let memory = Memory {
        capacity: capacity::read(),
        promised: holding.iter().map(|e| e.record.outstanding_mem()).sum(),
        running_jobs: holding.len(),
    };
    let jobs: Vec<Job> = entries
        .iter()
        .map(|entry| Job::new(entry, now, stale_ms, &settings))
        .collect();
    if format == Format::Json {
        return json::print(&Status::new(now, &memory, &jobs));
    }
    let out = text(&memory, &jobs, now);
    io::stdout()
        .write_all(out.as_bytes())
        .map_err(|err| err.to_string())
}

/// Memory as `pace status` reports it.
struct Memory {
    capacity: Result<Capacity, String>,
    /// Memory promised to running jobs and not yet grown into.
    promised: u64,
    /// Jobs holding memory: those not waiting.
    running_jobs: usize,
}

/// What `pace status` adds to a job's state, the first that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Note {
    /// Waiting, but its wrapper has not refreshed its record within
    /// `stale_after_secs`.
    Stale,
    /// Waiting past the starvation limit (decision 22).
    Starved,
    /// Waiting, and takes the fast lane (decision 23).
    FastLane,
    /// Running, but its wrapper is gone while its root process lives.
    WrapperGone,
}

/// One running or waiting job as `pace status` reports it, and as each
/// element of the document's `jobs`.
#[derive(Serialize)]
struct Job {
    /// The job's number: what `pace bump` takes.
    #[serde(rename = "id")]
    seq: u64,
    /// `waiting`, `running`, or `unknown` (a state from a newer version,
    /// counted as holding its memory).
    #[serde(serialize_with = "json::serialize_state")]
    state: State,
    /// `stale`, `starved`, `fast_lane` (waiting jobs) or `wrapper_gone`
    /// (running ones): the first that applies, as the text adds it in
    /// parentheses; null for none.
    note: Option<Note>,
    /// Its class now, `urgent`, `normal` or `bulk` (or `unknown`, a class
    /// from a newer version, ordered as `normal`): a waiting job's raised
    /// by its wait (decision 21).
    #[serde(serialize_with = "json::serialize_class")]
    class: Priority,
    /// The class it was given, when its wait has raised it since; else
    /// null. Spelled as `class`.
    #[serde(serialize_with = "json::serialize_opt_class")]
    aged_from: Option<Priority>,
    /// Memory it is expected to need, in bytes.
    expected_mem: u64,
    /// Its last measured memory, in bytes; null until measured.
    measured_mem: Option<u64>,
    /// How long it is expected to run, in ms: the median of its recent
    /// successful runs (decision 20); null for a job with none.
    expected_duration_ms: Option<u64>,
    /// When it joined the queue, in ms since the Unix epoch.
    arrived_ms: u64,
    /// When it started, in ms since the Unix epoch; null while waiting.
    started_ms: Option<u64>,
    /// Its root process once started, else its wrapper (the `pace`
    /// process).
    pid: u32,
    /// The directory it runs in.
    cwd: String,
    /// The command line as typed after pace's own flags.
    command: Vec<String>,
}

impl Job {
    fn new(entry: &Entry, now: u64, stale_ms: u64, settings: &Settings) -> Job {
        let r = &entry.record;
        let note = match (r.state, entry.owner) {
            (State::Waiting, _) if now.saturating_sub(r.refreshed_ms) > stale_ms => {
                Some(Note::Stale)
            }
            (State::Waiting, _) if order::starved(r, now, settings) => Some(Note::Starved),
            (State::Waiting, _) if order::fast_lane(r, settings) => Some(Note::FastLane),
            (State::Running, Owner::Orphan) => Some(Note::WrapperGone),
            _ => None,
        };
        let class = match r.state {
            State::Waiting => order::class(r, now, settings),
            _ => r.priority,
        };
        Job {
            seq: r.seq,
            state: r.state,
            note,
            class,
            aged_from: (class != r.priority).then_some(r.priority),
            expected_mem: r.expected_mem,
            measured_mem: r.measured_mem,
            expected_duration_ms: r.expected_duration_ms,
            arrived_ms: r.arrived_ms,
            started_ms: r.started_ms,
            pid: r.root.map_or(r.wrapper.pid, |root| root.pid),
            cwd: r.cwd.clone(),
            command: r.command.clone(),
        }
    }
}

/// `pace status --json`: the version (see [`crate::json`]), then these
/// fields.
#[derive(Serialize)]
struct Status<'a> {
    /// When the report was made, in ms since the Unix epoch: the clock
    /// `arrived_ms` and `started_ms` are on.
    now_ms: u64,
    memory: MemoryJson,
    /// Running and waiting jobs, by job number.
    jobs: &'a [Job],
}

/// The document's `memory`.
#[derive(Serialize)]
struct MemoryJson {
    /// Memory available to new work, in bytes; null when it cannot be read.
    available: Option<u64>,
    /// Physical memory, in bytes; null when it cannot be read.
    total: Option<u64>,
    /// Why memory cannot be read; else null.
    error: Option<String>,
    /// Memory promised to running jobs and not yet in use, in bytes.
    promised: u64,
    /// Jobs holding memory: every job not waiting.
    running_jobs: usize,
}

impl<'a> Status<'a> {
    fn new(now_ms: u64, memory: &Memory, jobs: &'a [Job]) -> Status<'a> {
        let (cap, error) = match &memory.capacity {
            Ok(cap) => (Some(*cap), None),
            Err(err) => (None, Some(err.clone())),
        };
        Status {
            now_ms,
            memory: MemoryJson {
                available: cap.map(|c| c.available),
                total: cap.map(|c| c.total),
                error,
                promised: memory.promised,
                running_jobs: memory.running_jobs,
            },
            jobs,
        }
    }
}

/// The text form: a memory line, then a table of jobs.
fn text(memory: &Memory, jobs: &[Job], now: u64) -> String {
    let mut out = String::new();
    match &memory.capacity {
        Ok(cap) => writeln!(
            out,
            "memory: {} available of {}; {} promised to {} running job{} and not yet in use",
            size::format(cap.available),
            size::format(cap.total),
            size::format(memory.promised),
            memory.running_jobs,
            if memory.running_jobs == 1 { "" } else { "s" },
        ),
        Err(err) => writeln!(out, "memory: unknown ({err})"),
    }
    .ok();
    if jobs.is_empty() {
        out.push_str("no jobs running or waiting\n");
        return out;
    }
    let rows: Vec<[String; 8]> = jobs
        .iter()
        .map(|job| {
            let state = match (job.state, job.note) {
                (State::Waiting, Some(Note::Stale)) => "waiting (stale)",
                (State::Waiting, Some(Note::Starved)) => "waiting (starved)",
                (State::Waiting, Some(Note::FastLane)) => "waiting (fast lane)",
                (State::Waiting, _) => "waiting",
                (State::Running, Some(Note::WrapperGone)) => "running (wrapper gone)",
                (State::Running, _) => "running",
                (State::Unknown, _) => "unknown",
            };
            let since = job
                .started_ms
                .filter(|_| job.state != State::Waiting)
                .unwrap_or(job.arrived_ms);
            let class = match job.aged_from {
                Some(from) => format!("{} (aged from {from})", job.class),
                None => job.class.to_string(),
            };
            [
                job.seq.to_string(),
                state.to_string(),
                class,
                size::format(job.expected_mem),
                job.measured_mem.map_or("-".into(), size::format),
                msg::duration(Duration::from_millis(now.saturating_sub(since))),
                job.pid.to_string(),
                job.command.join(" "),
            ]
        })
        .collect();
    let header = [
        "JOB", "STATE", "CLASS", "MEM", "USED", "FOR", "PID", "COMMAND",
    ]
    .map(String::from);
    let mut widths = [0usize; 8];
    for row in std::iter::once(&header).chain(&rows) {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    for row in std::iter::once(&header).chain(&rows) {
        let line: Vec<String> = row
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
        writeln!(out, "{}", line.join("  ")).ok();
    }
    out
}
