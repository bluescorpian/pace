//! The start decision: a pure function of the live records, a capacity
//! reading and the clock.
//!
//! Rules (spec decisions 7, 11 and 12a); the guards of decision 12, which
//! can hold a job this would start, are in [`crate::guard`]:
//!
//! - Memory free for new jobs is available memory minus what running jobs
//!   have been promised and not yet grown into (their expected memory less
//!   their last measured memory).
//! - Waiters are considered in arrival order. Each one that fits is admitted
//!   in turn and its memory reserved; one that does not fit is passed over,
//!   so a job that fits may start ahead of one that does not.
//! - With nothing running, the first waiter starts whatever its size.
//! - A waiter that has not refreshed its record within the staleness bound,
//!   or that runs older rules than the deciding copy, is skipped.
//!
//! A copy admits only itself: it runs this to see whether its own job is
//! among those admitted, and the others find out on their own next poll.

use std::time::Duration;

use crate::capacity::Capacity;
use crate::record::{RULES, Record, State};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Start,
    Wait(Waiting),
}

/// Why a job waits, with the numbers its queue lines report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// The job's expected memory.
    pub need: u64,
    /// Memory left for it once running jobs' promises and the waiters
    /// admitted ahead of it are counted. Negative when promises exceed what
    /// is available.
    pub free: i128,
    /// Jobs holding memory now: running, or orphaned with their root alive.
    pub running: usize,
    /// Live waiters ahead of it in arrival order.
    pub ahead: usize,
}

/// Decides whether `me` may start now.
///
/// `records` is every live record (`me` among them or not); `now_ms` is the
/// time in milliseconds since the Unix epoch.
pub fn decide(
    records: &[Record],
    me: &Record,
    capacity: Capacity,
    now_ms: u64,
    stale_after: Duration,
) -> Decision {
    let holding: Vec<&Record> = records
        .iter()
        .filter(|r| r.seq != me.seq && matches!(r.state, State::Running | State::Unknown))
        .collect();
    let stale_ms = u64::try_from(stale_after.as_millis()).unwrap_or(u64::MAX);
    let mut waiters: Vec<&Record> = records
        .iter()
        .filter(|r| r.seq != me.seq && r.state == State::Waiting)
        .filter(|r| r.rules >= RULES)
        .filter(|r| now_ms.saturating_sub(r.refreshed_ms) <= stale_ms)
        .chain(std::iter::once(me))
        .collect();
    waiters.sort_by_key(|r| r.seq);

    let promised: i128 = holding
        .iter()
        .map(|r| i128::from(r.outstanding_mem()))
        .sum();
    let mut free = i128::from(capacity.available) - promised;
    let mut running = holding.len();
    for (ahead, waiter) in waiters.iter().enumerate() {
        let need = i128::from(waiter.expected_mem);
        let admitted = running == 0 || need <= free;
        if waiter.seq == me.seq {
            return if admitted {
                Decision::Start
            } else {
                Decision::Wait(Waiting {
                    need: me.expected_mem,
                    free,
                    running: holding.len(),
                    ahead,
                })
            };
        }
        if admitted {
            free -= need;
            running += 1;
        }
    }
    unreachable!("`me` is always among the waiters")
}
