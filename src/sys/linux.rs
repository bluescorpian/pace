//! Linux: `/proc`.

use std::io;
use std::time::Duration;

use super::{MAX_DEPTH, Probe, TreeUsage};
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

pub fn cpu_times() -> io::Result<super::CpuTimes> {
    parse_cpu_times(&std::fs::read_to_string("/proc/stat")?)
        .ok_or_else(|| io::Error::other("/proc/stat has no readable cpu line"))
}

/// The machine-wide `cpu` line of `/proc/stat` (proc_stat(5)): `cpu user
/// nice system idle iowait irq softirq steal guest guest_nice`, in clock
/// ticks. Guest time is already counted in user and nice (the kernel's
/// `account_guest_time`; the man page does not say), so it is left out of
/// the sum. Idle and iowait are the time not busy. Older kernels
/// have fewer fields; missing ones count as zero.
fn parse_cpu_times(text: &str) -> Option<super::CpuTimes> {
    let line = text.lines().find_map(|l| l.strip_prefix("cpu "))?;
    let fields: Vec<u64> = line
        .split_whitespace()
        .map(|f| f.parse().ok())
        .collect::<Option<_>>()?;
    let field = |i: usize| fields.get(i).copied().unwrap_or(0);
    let total: u64 = (0..8).map(field).sum();
    let idle = field(3) + field(4);
    (fields.len() >= 4).then(|| super::CpuTimes {
        busy: total.saturating_sub(idle),
        total,
    })
}

pub fn pressure() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/pressure/memory").ok()?;
    parse_pressure(&text)
}

/// The `some avg10` figure from PSI's format (docs.kernel.org,
/// accounting/psi): `some avg10=0.00 avg60=0.00 avg300=0.00 total=0`.
fn parse_pressure(text: &str) -> Option<f64> {
    text.lines()
        .find_map(|line| line.strip_prefix("some "))?
        .split_whitespace()
        .find_map(|field| field.strip_prefix("avg10="))?
        .parse()
        .ok()
}

/// The fields of `/proc/<pid>/stat` the tool uses.
struct Stat {
    state: char,
    ppid: u32,
    /// Field 5.
    pgrp: u32,
    /// Fields 14 to 17, `utime + stime + cutime + cstime`: CPU time of the
    /// process and of its children it has waited for, in clock ticks.
    cpu_ticks: u64,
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
        pgrp: fields
            .get(2)
            .and_then(|s| s.parse().ok())
            .ok_or_else(malformed)?,
        cpu_ticks: fields
            .get(11..15)
            .and_then(|f| f.iter().map(|s| s.parse::<u64>().ok()).sum())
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

pub fn tree(root: u32) -> io::Result<TreeUsage> {
    let mut procs = vec![];
    let mut cpu = std::collections::HashMap::new();
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        // A process that exits mid-scan is simply not in the tree.
        if let Ok(stat) = stat(pid) {
            procs.push((pid, stat.ppid, stat.pgrp));
            cpu.insert(pid, stat.cpu_ticks);
        }
    }
    if !cpu.contains_key(&root) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the root has exited",
        ));
    }
    // SAFETY: sysconf has no preconditions.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let ticks = u64::try_from(ticks).ok().filter(|&t| t > 0).unwrap_or(100);
    let mut usage = TreeUsage::default();
    let mut cpu_ticks = 0;
    for pid in super::members(root, &procs) {
        cpu_ticks += cpu.get(&pid).copied().unwrap_or(0);
        if let Ok(mem) = status_mem(pid) {
            usage.mem += mem.held;
            usage.top_peak = usage.top_peak.max(mem.hwm);
        }
        usage.pids.push(pid);
    }
    usage.cpu = Duration::from_secs(cpu_ticks / ticks)
        + Duration::from_nanos((cpu_ticks % ticks) * 1_000_000_000 / ticks);
    Ok(usage)
}

struct StatusMem {
    /// `RssAnon + RssShmem + VmSwap`, in bytes.
    held: u64,
    /// `VmHWM`, in bytes.
    hwm: u64,
}

/// Memory figures from `/proc/<pid>/status` (proc_pid_status(5); the `Rss*`
/// fields since Linux 4.5), all in kB there. A kernel thread or a zombie has
/// none of them and reads as zero.
fn status_mem(pid: u32) -> io::Result<StatusMem> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let field = |name: &str| -> u64 {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.trim().strip_suffix("kB"))
            .and_then(|kb| kb.trim().parse::<u64>().ok())
            .map_or(0, |kb| kb * 1024)
    };
    Ok(StatusMem {
        held: field("RssAnon") + field("RssShmem") + field("VmSwap"),
        hwm: field("VmHWM"),
    })
}
