//! The order waiting jobs are put to the memory reservation in (decisions 19
//! to 23). Pure functions of the records, the clock and the settings;
//! [`crate::decide::decide`] walks waiters in this order, and also keeps
//! jobs from delaying a starved one (decision 22).
//!
//! From the head:
//!
//! 1. Starved jobs: those that have waited `starvation_secs` since they
//!    arrived, earliest arrival first, whatever their class or length.
//! 2. The fast lane: jobs whose recorded runs in this directory or
//!    repository show them short and small (`fast_lane_secs`,
//!    `fast_lane_mem`), ahead of every class.
//! 3. The rest by class, `urgent` first, each job's class raised one step
//!    for every `aging_secs` it has waited, up to `urgent`.
//!
//! Within 2 and within each class of 3, the shortest expected duration
//! comes first; jobs with no recorded success follow those with one; ties go
//! to the earlier arrival, which is the sequence number.

use std::time::Duration;

use crate::record::{MemSource, Priority, Record};
use crate::settings::Settings;

fn waited(record: &Record, now_ms: u64) -> Duration {
    Duration::from_millis(now_ms.saturating_sub(record.arrived_ms))
}

/// A waiting job's class now: its own, raised one step per `aging_secs` it
/// has waited, up to `urgent` (decision 21).
pub fn class(record: &Record, now_ms: u64, settings: &Settings) -> Priority {
    let steps = settings.aging().map_or(0, |aging| {
        let waited = waited(record, now_ms).as_millis();
        u64::try_from(waited / aging.as_millis().max(1)).unwrap_or(u64::MAX)
    });
    record.priority.raised(steps)
}

/// When a job becomes starved (decision 22), in ms since the Unix epoch:
/// its arrival plus the starvation limit. None with the limit turned off.
pub fn starved_since(record: &Record, settings: &Settings) -> Option<u64> {
    settings.starvation().map(|limit| {
        let limit = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
        record.arrived_ms.saturating_add(limit)
    })
}

/// Whether a waiting job has waited past the starvation limit (decision 22).
pub fn starved(record: &Record, now_ms: u64, settings: &Settings) -> bool {
    starved_since(record, settings).is_some_and(|since| now_ms >= since)
}

/// Whether a job's recorded runs show it short and small (decision 23): its
/// expected duration and its expected memory both come from history and are
/// within `fast_lane_secs` and `fast_lane_mem`. A size given by `--mem` is
/// the caller's word, not history's, so it does not qualify. Nor do runs of
/// the same program elsewhere (history tier 3): a first `cargo test` in a
/// large workspace is not shown short by a small crate's runs. They still
/// order it among its class.
pub fn fast_lane(record: &Record, settings: &Settings) -> bool {
    record.mem_source == Some(MemSource::History)
        && record.history_nearby == Some(true)
        && record.expected_mem <= settings.fast_lane_mem.0
        && record
            .expected_duration_ms
            .is_some_and(|ms| ms <= settings.fast_lane_secs.saturating_mul(1000))
}

/// Where a waiting job sorts; lower comes first.
fn key(record: &Record, now_ms: u64, settings: &Settings) -> (u8, u8, bool, u64, u64) {
    if starved(record, now_ms, settings) {
        return (0, 0, false, 0, record.seq);
    }
    let group = if fast_lane(record, settings) { 1 } else { 2 };
    (
        group,
        class(record, now_ms, settings).rank(),
        record.expected_duration_ms.is_none(),
        record.expected_duration_ms.unwrap_or(0),
        record.seq,
    )
}

/// Sorts waiting jobs into the order they are put to the reservation.
pub fn sort(waiters: &mut [&Record], now_ms: u64, settings: &Settings) {
    waiters.sort_by_cached_key(|r| key(r, now_ms, settings));
}
