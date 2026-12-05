//! The start decision: a pure function of the live records, a capacity
//! reading, the clock and the settings.
//!
//! Rules (spec decisions 7, 11, 12a and 22); the order waiters are taken in
//! (decisions 19 to 23) is [`crate::order`], and the guards of decision 12,
//! which can hold a job this would start, are in [`crate::guard`]:
//!
//! - Memory free for new jobs is available memory minus what running jobs
//!   have been promised and not yet grown into (their expected memory less
//!   their last measured memory).
//! - Waiters are considered in order. Each one that fits is admitted in turn
//!   and its memory reserved; one that does not fit is passed over, so a job
//!   that fits may start ahead of one that does not (backfill).
//! - With nothing running, the first waiter starts whatever its size.
//! - Once a starved job (see [`crate::order::starved`]) is passed over, every
//!   job after it starts only if it cannot delay it: either its expected
//!   duration ends before the starved job could start, or its expected
//!   memory, the starved job's and that of the others let past this way all
//!   fit in what will be free once the jobs now running end. A job with no
//!   expected duration can pass only the second test. A job that started
//!   after the starved one became starved is taken to have been let past
//!   it: its memory counts as staying beside the starved job, not as memory
//!   that will be free, so the jobs let past on one poll cannot make room
//!   for more on the next and hold the starved job back for ever. Every copy
//!   reads that from the records alone, so all agree. When the starved job
//!   could start is reckoned from the running jobs' expected ends; one whose
//!   end is unknown, or past, is taken to end now, which errs towards the
//!   starved job.
//! - A waiter that has not refreshed its record within the staleness bound,
//!   or that runs older rules than the deciding copy, is skipped.
//!
//! A copy admits only itself: it runs this to see whether its own job is
//! among those admitted, and the others find out on their own next poll.

use crate::capacity::Capacity;
use crate::order;
use crate::record::{RULES, Record, State};
use crate::settings::Settings;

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
    /// Live waiters ahead of it in the order.
    pub ahead: usize,
    /// The starved job it would delay, when it fits but waits so as not to
    /// (decision 22).
    pub starved: Option<u64>,
}

/// A job holding memory, as the decision sees it: what it frees when it
/// ends, when it started (None: unknown) and when it is expected to end
/// (None: unknown).
struct Holder {
    frees: i128,
    started_ms: Option<u64>,
    ends_ms: Option<u64>,
}

impl Holder {
    fn running(record: &Record) -> Holder {
        Holder {
            // Its promise not yet grown into, and what it already uses.
            frees: i128::from(record.expected_mem.max(record.measured_mem.unwrap_or(0))),
            started_ms: record.started_ms,
            ends_ms: record
                .started_ms
                .zip(record.expected_duration_ms)
                .map(|(start, length)| start.saturating_add(length)),
        }
    }

    fn admitted(record: &Record, now_ms: u64) -> Holder {
        Holder {
            frees: i128::from(record.expected_mem),
            started_ms: Some(now_ms),
            ends_ms: record
                .expected_duration_ms
                .map(|length| now_ms.saturating_add(length)),
        }
    }
}

/// A starved job passed over, and what keeps later jobs from delaying it.
struct Starved {
    seq: u64,
    need: i128,
    /// What will be free once every job now holding memory ends.
    drained: i128,
    /// When it could start at the earliest, in ms since the Unix epoch.
    could_start_ms: u64,
    /// Memory of the jobs let past it: those admitted this pass because
    /// they fit beside it once the running jobs end, and those holding
    /// memory that started after it became starved.
    beside: i128,
}

impl Starved {
    /// `since_ms`: when `record` became starved.
    fn new(record: &Record, since_ms: u64, free: i128, holders: &[Holder], now_ms: u64) -> Starved {
        let need = i128::from(record.expected_mem);
        let drained = free + holders.iter().map(|h| h.frees).sum::<i128>();
        // Started once it was starved, so let past it: still there beside
        // it, whenever the jobs that were running before end.
        let beside = holders
            .iter()
            .filter(|h| h.started_ms.is_some_and(|start| start >= since_ms))
            .map(|h| h.frees)
            .sum();
        let mut ends: Vec<(u64, i128)> = holders
            .iter()
            .map(|h| (h.ends_ms.map_or(now_ms, |end| end.max(now_ms)), h.frees))
            .collect();
        ends.sort_by_key(|&(end, _)| end);
        let mut free = free;
        let mut could_start_ms = now_ms;
        for (end, frees) in ends {
            if need <= free {
                break;
            }
            free += frees;
            could_start_ms = end;
        }
        Starved {
            seq: record.seq,
            need,
            drained,
            could_start_ms,
            beside,
        }
    }

    /// How `record` can start without delaying this job; None if it cannot.
    fn lets_pass(&self, record: &Record, now_ms: u64) -> Option<Pass> {
        let ends_first = record
            .expected_duration_ms
            .is_some_and(|length| now_ms.saturating_add(length) <= self.could_start_ms);
        if ends_first {
            Some(Pass::EndsFirst)
        } else if self.need + self.beside + i128::from(record.expected_mem) <= self.drained {
            Some(Pass::Beside)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
enum Pass {
    /// Not after a starved job.
    Free,
    /// Ends before the starved job could start.
    EndsFirst,
    /// Fits beside the starved job once the running jobs end.
    Beside,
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
    settings: &Settings,
) -> Decision {
    let holding: Vec<&Record> = records
        .iter()
        .filter(|r| r.seq != me.seq && matches!(r.state, State::Running | State::Unknown))
        .collect();
    let stale_ms = u64::try_from(settings.stale_after().as_millis()).unwrap_or(u64::MAX);
    let mut waiters: Vec<&Record> = records
        .iter()
        .filter(|r| r.seq != me.seq && r.state == State::Waiting)
        .filter(|r| r.rules >= RULES)
        .filter(|r| now_ms.saturating_sub(r.refreshed_ms) <= stale_ms)
        .chain(std::iter::once(me))
        .collect();
    order::sort(&mut waiters, now_ms, settings);

    let promised: i128 = holding
        .iter()
        .map(|r| i128::from(r.outstanding_mem()))
        .sum();
    let mut free = i128::from(capacity.available) - promised;
    let mut holders: Vec<Holder> = holding.iter().map(|r| Holder::running(r)).collect();
    let mut starved: Option<Starved> = None;
    for (ahead, waiter) in waiters.iter().enumerate() {
        let need = i128::from(waiter.expected_mem);
        let fits = holders.is_empty() || need <= free;
        let pass = match &starved {
            None => Some(Pass::Free),
            Some(s) => s.lets_pass(waiter, now_ms),
        };
        let admitted = fits && pass.is_some();
        if waiter.seq == me.seq {
            return if admitted {
                Decision::Start
            } else {
                Decision::Wait(Waiting {
                    need: me.expected_mem,
                    free,
                    running: holding.len(),
                    ahead,
                    starved: starved.as_ref().filter(|_| fits).map(|s| s.seq),
                })
            };
        }
        if admitted {
            if let (Some(s), Some(Pass::Beside)) = (&mut starved, pass) {
                s.beside += need;
            }
            free -= need;
            holders.push(Holder::admitted(waiter, now_ms));
        } else if starved.is_none()
            && let Some(since_ms) = order::starved_since(waiter, settings)
            && since_ms <= now_ms
        {
            starved = Some(Starved::new(waiter, since_ms, free, &holders, now_ms));
        }
    }
    unreachable!("`me` is always among the waiters")
}
