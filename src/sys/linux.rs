//! Linux: `/proc`.

use std::io;

use super::{MAX_DEPTH, Probe};
use crate::capacity::Capacity;
use crate::record::ProcId;

pub fn memory() -> io::Result<Capacity> {
    let text = std::fs::read_to_string("/proc/meminfo")?;
    let field = |name: &str| -> io::Result<u64> {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.trim().strip_suffix("kB"))
            .and_then(|kb| kb.trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
            .ok_or_else(|| io::Error::other(format!("/proc/meminfo has no {name}")))
    };
    Ok(Capacity {
        total: field("MemTotal")?,
        available: field("MemAvailable")?,
    })
}

/// The fields of `/proc/<pid>/stat` the tool uses.
struct Stat {
    state: char,
    ppid: u32,
    /// Field 22, `starttime`: clock ticks after boot. A fixed integer for the
    /// life of the process, unlike a wall-clock start time derived from it.
    starttime: u64,
}

fn stat(pid: u32) -> io::Result<Stat> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // Field 2, the command name, is in parentheses and may itself contain
    // spaces and parentheses, so fields are counted from the last `)`.
    let rest = text
        .rfind(')')
        .map(|end| &text[end + 1..])
        .ok_or_else(|| io::Error::other("malformed /proc stat"))?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let malformed = || io::Error::other("malformed /proc stat");
    // `fields[0]` is field 3 (state), so field N is `fields[N - 3]`.
    Ok(Stat {
        state: fields
            .first()
            .and_then(|s| s.chars().next())
            .ok_or_else(malformed)?,
        ppid: fields
            .get(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(malformed)?,
        starttime: fields
            .get(19)
            .and_then(|s| s.parse().ok())
            .ok_or_else(malformed)?,
    })
}

pub fn process(pid: u32) -> Probe {
    match stat(pid) {
        Ok(stat) if matches!(stat.state, 'Z' | 'X' | 'x') => Probe::Gone,
        Ok(stat) => Probe::Alive {
            start: stat.starttime,
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => Probe::Gone,
        Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Probe::Gone,
        Err(_) => Probe::Unknown,
    }
}

pub fn ancestors() -> Vec<ProcId> {
    let mut found = vec![];
    let Ok(mut current) = stat(std::process::id()) else {
        return found;
    };
    while current.ppid != 0 && found.len() < MAX_DEPTH {
        let pid = current.ppid;
        let Ok(parent) = stat(pid) else { break };
        found.push(ProcId {
            pid,
            start: parent.starttime,
        });
        current = parent;
    }
    found
}
