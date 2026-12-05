//! `pace status`: running and waiting jobs, on stdout (decision 30).

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::Duration;

use crate::capacity;
use crate::msg;
use crate::order;
use crate::paths;
use crate::record::{State, now_ms};
use crate::settings::Settings;
use crate::size;
use crate::store::{Owner, Store};

pub fn status() -> Result<(), String> {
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

    let mut out = String::new();
    let holding: Vec<_> = entries
        .iter()
        .filter(|e| e.record.state != State::Waiting)
        .collect();
    let promised: u64 = holding.iter().map(|e| e.record.outstanding_mem()).sum();
    match capacity::read() {
        Ok(cap) => writeln!(
            out,
            "memory: {} available of {}; {} promised to {} running job{} and not yet in use",
            size::format(cap.available),
            size::format(cap.total),
            size::format(promised),
            holding.len(),
            if holding.len() == 1 { "" } else { "s" },
        ),
        Err(err) => writeln!(out, "memory: unknown ({err})"),
    }
    .ok();
    if entries.is_empty() {
        out.push_str("no jobs running or waiting\n");
    } else {
        let rows: Vec<[String; 8]> = entries
            .iter()
            .map(|entry| {
                let r = &entry.record;
                let state = match (r.state, entry.owner) {
                    (State::Waiting, _) if now.saturating_sub(r.refreshed_ms) > stale_ms => {
                        "waiting (stale)"
                    }
                    (State::Waiting, _) if order::starved(r, now, &settings) => "waiting (starved)",
                    (State::Waiting, _) if order::fast_lane(r, &settings) => "waiting (fast lane)",
                    (State::Waiting, _) => "waiting",
                    (State::Running, Owner::Wrapper) => "running",
                    (State::Running, Owner::Orphan) => "running (wrapper gone)",
                    (State::Unknown, _) => "unknown",
                };
                let since = r
                    .started_ms
                    .filter(|_| r.state != State::Waiting)
                    .unwrap_or(r.arrived_ms);
                let pid = r.root.map_or(r.wrapper.pid, |root| root.pid);
                // A waiting job's class now, raised by its wait (decision 21).
                let class = match r.state {
                    State::Waiting => {
                        let now_class = order::class(r, now, &settings);
                        if now_class == r.priority {
                            now_class.to_string()
                        } else {
                            format!("{now_class} (aged from {})", r.priority)
                        }
                    }
                    _ => r.priority.to_string(),
                };
                [
                    r.seq.to_string(),
                    state.to_string(),
                    class,
                    size::format(r.expected_mem),
                    r.measured_mem.map_or("-".into(), size::format),
                    msg::duration(Duration::from_millis(now.saturating_sub(since))),
                    pid.to_string(),
                    r.command.join(" "),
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
    }
    io::stdout()
        .write_all(out.as_bytes())
        .map_err(|err| err.to_string())
}
