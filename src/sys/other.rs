//! Fallback for an OS without support: every query fails or is
//! inconclusive, so the tool runs commands unqueued there.

use std::io;

use super::Probe;
use crate::capacity::Capacity;
use crate::record::ProcId;

pub fn memory() -> io::Result<Capacity> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "free memory is not readable on this OS",
    ))
}

pub fn tree(_root: u32) -> io::Result<super::TreeUsage> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process trees are not readable on this OS",
    ))
}

pub fn cpu_times() -> io::Result<super::CpuTimes> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "CPU use is not readable on this OS",
    ))
}

/// No pressure reading on this OS (see `sys::pressure`).
pub fn pressure() -> Option<f64> {
    None
}

pub fn process(_pid: u32) -> Probe {
    Probe::Unknown
}

pub fn ancestors() -> Vec<ProcId> {
    vec![]
}
