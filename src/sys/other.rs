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

pub fn process(_pid: u32) -> Probe {
    Probe::Unknown
}

pub fn ancestors() -> Vec<ProcId> {
    vec![]
}
