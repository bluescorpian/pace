//! How much memory the machine has free for new jobs.

use crate::{size, sys};

/// Environment variable that replaces the OS reading, for tests and for
/// trying the scheduler out: `AVAILABLE/TOTAL` (`6G/16G`), or a single size
/// used for both.
pub const ENV: &str = "PACE_CAPACITY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    /// Physical memory, in bytes.
    pub total: u64,
    /// Memory the OS reports as available to new work without swapping, in
    /// bytes. What counts as available differs per OS; see [`sys::memory`].
    pub available: u64,
}

/// Reads capacity from `PACE_CAPACITY` when set, otherwise from the OS.
pub fn read() -> Result<Capacity, String> {
    match std::env::var(ENV) {
        Ok(text) if !text.trim().is_empty() => parse(&text),
        _ => sys::memory().map_err(|err| format!("cannot read free memory: {err}")),
    }
}

/// Environment variable that replaces the memory pressure reading, for
/// tests: a percentage (`25`), or `none` for no reading.
pub const PRESSURE_ENV: &str = "PACE_PRESSURE";

/// Memory pressure in percent (see the `pressure_pct` setting), from
/// `PACE_PRESSURE` when set, otherwise from the OS. None where the OS gives
/// no reading or it cannot be read: the pressure guard then does not act.
pub fn pressure() -> Option<f64> {
    match std::env::var(PRESSURE_ENV) {
        Ok(text) if !text.trim().is_empty() => text.trim().parse().ok(),
        _ => sys::pressure(),
    }
}

fn parse(text: &str) -> Result<Capacity, String> {
    let bad = |err: String| format!("{ENV}: {err}");
    match text.split_once('/') {
        Some((available, total)) => Ok(Capacity {
            available: size::parse(available).map_err(bad)?,
            total: size::parse(total).map_err(bad)?,
        }),
        None => {
            let both = size::parse(text).map_err(bad)?;
            Ok(Capacity {
                total: both,
                available: both,
            })
        }
    }
}
