//! What the tool needs from each OS: free memory, and processes identified
//! by pid and start time.
//!
//! Each OS module provides `memory`, `process` and `ancestors`; this module
//! builds the rest on them. An OS without a module degrades to errors, which
//! the callers turn into running the command unqueued.

use std::io;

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

/// How far [`ancestors`] climbs before giving up.
const MAX_DEPTH: usize = 128;
