//! What the tool needs from each OS: free memory, and processes identified
//! by pid and start time.
//!
//! Each OS module provides `memory`, `process` and `ancestors`; this module
//! builds the rest on them. An OS without a module degrades to errors, which
//! the callers turn into running the command unqueued.

use std::io;
use std::time::Duration;

use crate::capacity::Capacity;
use crate::record::ProcId;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod os;
#[cfg(windows)]
#[path = "windows.rs"]
mod os;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "other.rs"]
mod os;

/// What a look at one pid found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// No such process, or only its zombie.
    Gone,
    /// A live process, with its start time (see [`ProcId::start`]).
    Alive { start: u64 },
    /// The OS would not say. A job is never reaped on one inconclusive
    /// check; see the `unknown_root_grace_secs` setting for how long they
    /// may go on.
    Unknown,
}

/// Physical and available memory. Available means:
///
/// - Linux (and WSL2, inside its VM): `MemAvailable` from `/proc/meminfo`,
///   the kernel's estimate of memory available for new work without
///   swapping, page cache it can reclaim included.
/// - macOS: physical memory minus what Activity Monitor calls Memory Used
///   (app memory, wired and compressed), so file cache and purgeable memory
///   count as available, as on Linux. Unverified against a real machine.
/// - Windows: `ullAvailPhys` from `GlobalMemoryStatusEx`, which counts the
///   standby list and free and zeroed pages.
pub fn memory() -> io::Result<Capacity> {
    os::memory()
}

/// Cumulative CPU time of the whole machine, in an OS-specific unit:
/// time the cores were busy, and all time they were counted over. Only the
/// differences between two readings mean anything (see `cpu::Meter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

/// The machine's cumulative CPU times, summed over every core:
///
/// - Linux: the `cpu` line of `/proc/stat`, in clock ticks; idle and
///   waiting for I/O are not busy, and steal is counted in the total.
/// - macOS: `host_statistics` with `HOST_CPU_LOAD_INFO`, in ticks; idle is
///   not busy.
/// - Windows: `GetSystemTimes`, in 100 ns units; idle is not busy.
pub fn cpu_times() -> io::Result<CpuTimes> {
    os::cpu_times()
}

/// Memory pressure, in percent: on Linux the `some avg10` figure of
/// `/proc/pressure/memory` (PSI), the share of the last ten seconds in which
/// at least one task stalled waiting for memory. None elsewhere, and where
/// the kernel has no PSI.
pub fn pressure() -> Option<f64> {
    os::pressure()
}

pub fn process(pid: u32) -> Probe {
    os::process(pid)
}

/// The calling process.
pub fn current() -> io::Result<ProcId> {
    let pid = std::process::id();
    match os::process(pid) {
        Probe::Alive { start } => Ok(ProcId { pid, start }),
        _ => Err(io::Error::other("cannot read this process's start time")),
    }
}

/// Whether a known process is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// Same pid, same start time, not a zombie.
    Alive,
    Gone,
    /// The OS would not say.
    Unknown,
}

pub fn liveness(id: ProcId) -> Liveness {
    match os::process(id.pid) {
        Probe::Gone => Liveness::Gone,
        Probe::Alive { start } if start == id.start => Liveness::Alive,
        Probe::Alive { .. } => Liveness::Gone,
        Probe::Unknown => Liveness::Unknown,
    }
}

/// Whether `id` is still running, an inconclusive check counting as running.
pub fn is_alive(id: ProcId) -> bool {
    liveness(id) != Liveness::Gone
}

/// The calling process's ancestors, nearest first, as far up as the OS
/// shows them.
pub fn ancestors() -> Vec<ProcId> {
    os::ancestors()
}

/// A process tree's usage at one moment (decision 15). The tree is the root,
/// its descendants by parent pid, and every process in the root's process
/// group when the root leads one (which catches a daemonised grandchild
/// that its parent no longer owns). Work done by a container or another
/// service on the tree's behalf is not in it and reads low.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TreeUsage {
    /// The tree's processes, root first.
    pub pids: Vec<u32>,
    /// Memory the tree holds that is not reclaimable cache, in bytes:
    ///
    /// - Linux: resident anonymous and shared memory plus swapped-out
    ///   anonymous memory (`RssAnon + RssShmem + VmSwap` from
    ///   `/proc/<pid>/status`), summed. File-backed pages are page cache,
    ///   which `MemAvailable` already counts as available. Shared memory
    ///   mapped by several processes is counted in each.
    /// - macOS: each process's physical footprint (`ri_phys_footprint`),
    ///   which includes its compressed memory, summed.
    /// - Windows: measured through the job object instead; see
    ///   `child::Monitor`.
    pub mem: u64,
    /// CPU time used by the tree so far, including descendants that have
    /// exited and been waited for by a process still in the tree.
    pub cpu: Duration,
    /// The largest peak any one process in the tree has reached in its life,
    /// as the OS keeps it (Linux `VmHWM`, resident memory file pages
    /// included; macOS `ri_lifetime_max_phys_footprint`), in bytes: catches a
    /// spike between samples.
    pub top_peak: u64,
}

/// Measures the process tree rooted at `root` (see [`TreeUsage`]).
pub fn tree(root: u32) -> io::Result<TreeUsage> {
    os::tree(root)
}

/// The members of a tree: `root`, its descendants through `parents`
/// (pid, parent pid, process group), and the members of the process group
/// `root` leads, if it leads one.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn members(root: u32, procs: &[(u32, u32, u32)]) -> Vec<u32> {
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        let parent = found[i];
        for &(pid, ppid, _) in procs {
            if ppid == parent && !found.contains(&pid) {
                found.push(pid);
            }
        }
        i += 1;
    }
    let leads = procs
        .iter()
        .any(|&(pid, _, pgrp)| pid == root && pgrp == root);
    if leads {
        for &(pid, _, pgrp) in procs {
            if pgrp == root && !found.contains(&pid) {
                found.push(pid);
            }
        }
    }
    found
}

/// How far [`ancestors`] climbs before giving up.
const MAX_DEPTH: usize = 128;
