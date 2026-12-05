//! Guards that can hold a job the memory reservation would start (decisions
//! 12 and 12a). A pure function of the live records, a capacity and
//! pressure reading, the clock and the settings; [`crate::decide::decide`]
//! settles the reservation first, and only a job it starts is put to these.
//!
//! - Memory pressure holds a start only while available memory is also
//!   under the floor. The amount of swap in use is never an input.
//! - Starts of jobs never seen before (expected memory from the default) are
//!   spaced apart.
//! - A job with nothing else running is held for a bounded time at most;
//!   after that it starts, and the caller warns.

use std::time::Duration;

use crate::capacity::Capacity;
use crate::record::{MemSource, Record, State};
use crate::settings::Settings;

/// Why a guard holds a job, with the numbers it reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Held {
    /// Memory pressure at `pct` (threshold `threshold`) with `available`
    /// bytes available, under the floor of `floor` bytes.
    Pressure {
        pct: f64,
        threshold: f64,
        available: u64,
        floor: u64,
    },
    /// A never-seen job started `ago` before; such starts are `spacing`
    /// apart.
    ColdSpacing { ago: Duration, spacing: Duration },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Pass,
    Hold(Held),
    /// A guard holds a job with nothing else running, but it has been held
    /// for `lone_hold_secs` already: start it, with a warning.
    Overridden(Held),
}

/// Whether `me` has nothing else running beside it: no job holds memory
/// but itself.
pub fn alone(records: &[Record], me: &Record) -> bool {
    !records
        .iter()
        .any(|r| r.seq != me.seq && matches!(r.state, State::Running | State::Unknown))
}

/// Whether a job is never seen: its expected memory is the default guess.
pub fn never_seen(record: &Record) -> bool {
    record.mem_source == Some(MemSource::Default)
}

/// The floor under which memory pressure blocks starts, in bytes.
pub fn pressure_floor(capacity: Capacity, settings: &Settings) -> u64 {
    (capacity.total as f64 * settings.pressure_floor_pct.clamp(0.0, 100.0) / 100.0) as u64
}

/// Puts `me`, which the reservation would start now, to the guards.
///
/// `pressure` is the memory pressure reading in percent (None where the OS
/// gives none: the pressure guard then never holds). `lone_held_since` is
/// when the guards began holding `me` while nothing else ran, in
/// milliseconds since the Unix epoch; the caller keeps it, and forgets it
/// once another job runs.
pub fn check(
    records: &[Record],
    me: &Record,
    capacity: Capacity,
    pressure: Option<f64>,
    now_ms: u64,
    lone_held_since: Option<u64>,
    settings: &Settings,
) -> Verdict {
    let running: Vec<&Record> = records
        .iter()
        .filter(|r| r.seq != me.seq && matches!(r.state, State::Running | State::Unknown))
        .collect();
    let held = hold(&running, me, capacity, pressure, now_ms, settings);
    let Some(held) = held else {
        return Verdict::Pass;
    };
    if running.is_empty() {
        let bound = u64::try_from(Duration::from_secs(settings.lone_hold_secs).as_millis())
            .unwrap_or(u64::MAX);
        let since = lone_held_since.unwrap_or(now_ms);
        if now_ms.saturating_sub(since) >= bound {
            return Verdict::Overridden(held);
        }
    }
    Verdict::Hold(held)
}

fn hold(
    running: &[&Record],
    me: &Record,
    capacity: Capacity,
    pressure: Option<f64>,
    now_ms: u64,
    settings: &Settings,
) -> Option<Held> {
    let floor = pressure_floor(capacity, settings);
    if let Some(pct) = pressure
        && pct >= settings.pressure_pct
        && capacity.available < floor
    {
        return Some(Held::Pressure {
            pct,
            threshold: settings.pressure_pct,
            available: capacity.available,
            floor,
        });
    }
    if never_seen(me) {
        let spacing = Duration::from_secs(settings.cold_spacing_secs);
        let spacing_ms = u64::try_from(spacing.as_millis()).unwrap_or(u64::MAX);
        let latest = running
            .iter()
            .filter(|r| never_seen(r))
            .filter_map(|r| r.started_ms)
            .max();
        if let Some(started) = latest {
            let ago = now_ms.saturating_sub(started);
            if ago < spacing_ms {
                return Some(Held::ColdSpacing {
                    ago: Duration::from_millis(ago),
                    spacing,
                });
            }
        }
    }
    None
}
