//! The start decision: a pure function of the live records, a memory and a
//! CPU reading, the clock and the settings.
//!
//! Rules (spec decisions 7, 11, 12a, 16 and 22); the order waiters are taken in
//! (decisions 19 to 23) is [`crate::order`], and the guards of decision 12,
//! which can hold a job this would start, are in [`crate::guard`]:
//!
//! - Memory free for new jobs is available memory minus what running jobs
//!   have been promised and not yet grown into (their expected memory less
//!   their last measured memory).
//! - A job fits when its expected memory fits in that, and it fits the CPU
//!   rule (see [`crate::cpu`]): under `reserve` its booked cores fit in
//!   those the running jobs have not booked; under `live` measured CPU use,
//!   counting jobs that have only just started at their typical cores, is
//!   under the line.
//! - Waiters are considered in order. Each one that fits is admitted in turn
//!   and its memory and cores reserved; one that does not fit is passed
//!   over, so a job that fits may start ahead of one that does not
//!   (backfill).
//! - With nothing running, the first waiter starts whatever its size.
//! - Once a starved job (see [`crate::order::starved`]) is passed over, every
//!   job after it starts only if it cannot delay it: either its expected
//!   duration ends before the starved job could start, or its expected
//!   memory, the starved job's and that of the others let past this way all
//!   fit in what will be free once the jobs now running end, and so do
//!   their cores under the CPU rule. A job with no
//!   expected duration can pass only the second test. A job that started
//!   after the starved one became starved is taken to have been let past
//!   it: its memory and cores count as staying beside the starved job, not
//!   as what will be free, so the jobs let past on one poll cannot make room
//!   for more on the next and hold the starved job back for ever. Every copy
//!   reads that from the records alone, so all agree. When the starved job
//!   could start (its memory and its cores both free) is reckoned from the
//!   running jobs' expected ends; one whose end is unknown, or past, is
//!   taken to end now, which errs towards the starved job.
//! - A waiter that has not refreshed its record within the staleness bound,
//!   or that runs older rules than the deciding copy, is skipped.
//!
//! A copy admits only itself: it runs this to see whether its own job is
//! among those admitted, and the others find out on their own next poll.

use crate::capacity::Capacity;
use crate::cpu::{self, Budget, CpuRule};
use crate::order;
use crate::record::{RULES, Record, State};
use crate::settings::Settings;

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Start,
    Wait(Waiting),
}

/// Why a job waits, with the numbers its queue lines report.
#[derive(Debug, Clone, PartialEq)]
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
    /// Set when its memory fits but the CPU rule holds it.
    pub cpu: Option<CpuWait>,
}

/// Why the CPU rule holds a job, with the numbers its queue lines report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CpuWait {
    /// Reserve: it books `need` cores, and `free` of `cores` are not booked
    /// by the running jobs and those admitted ahead of it.
    Reserve { need: f64, free: f64, cores: u32 },
    /// Live: `busy` cores are in use, `counted` is that plus jobs counted
    /// at their typical size (just started, or admitted ahead of it), and
    /// starts are held from `line`.
    Live { busy: f64, counted: f64, line: f64 },
}

/// A job holding memory, as the decision sees it: what it frees when it
/// ends, memory and cores, when it started (None: unknown) and when it is
/// expected to end (None: unknown).
struct Holder {
    frees: i128,
    cores: f64,
    started_ms: Option<u64>,
    ends_ms: Option<u64>,
}

impl Holder {
    fn running(record: &Record, cpu: &Budget) -> Holder {
        Holder {
            // Its promise not yet grown into, and what it already uses.
            frees: i128::from(record.expected_mem.max(record.measured_mem.unwrap_or(0))),
            cores: cpu.weight(record),
            started_ms: record.started_ms,
            ends_ms: record
                .started_ms
                .zip(record.expected_duration_ms)
                .map(|(start, length)| start.saturating_add(length)),
        }
    }

    fn admitted(record: &Record, now_ms: u64, cpu: &Budget) -> Holder {
        Holder {
            frees: i128::from(record.expected_mem),
            cores: cpu.weight(record),
            started_ms: Some(now_ms),
            ends_ms: record
                .expected_duration_ms
                .map(|length| now_ms.saturating_add(length)),
        }
    }
}

/// Memory and cores together: what a starved job needs, what will be
/// free, what stays beside it.
#[derive(Debug, Clone, Copy, Default)]
struct Room {
    mem: i128,
    cores: f64,
}

impl std::ops::Add for Room {
    type Output = Room;
    fn add(self, other: Room) -> Room {
        Room {
            mem: self.mem + other.mem,
            cores: self.cores + other.cores,
        }
    }
}

impl std::iter::Sum for Room {
    fn sum<I: Iterator<Item = Room>>(iter: I) -> Room {
        iter.fold(Room::default(), |a, b| a + b)
    }
}

impl Holder {
    fn room(&self) -> Room {
        Room {
            mem: self.frees,
            cores: self.cores,
        }
    }
}

/// A starved job passed over, and what keeps later jobs from delaying it.
struct Starved {
    seq: u64,
    /// Its memory, and what the CPU rule needs free for it to start.
    need: Room,
    /// What will be free once every job now holding memory ends.
    drained: Room,
    /// When it could start at the earliest, in ms since the Unix epoch.
    could_start_ms: u64,
    /// Memory and cores of the jobs let past it: those admitted this pass
    /// because they fit beside it once the running jobs end, and those
    /// holding memory that started after it became starved.
    beside: Room,
}

impl Starved {
    /// `since_ms`: when `record` became starved; `free`: memory and cores
    /// free now.
    fn new(
        record: &Record,
        since_ms: u64,
        free: Room,
        holders: &[Holder],
        cpu: &Budget,
        now_ms: u64,
    ) -> Starved {
        let need = Room {
            mem: i128::from(record.expected_mem),
            cores: cpu.need(record),
        };
        let drained = free + holders.iter().map(Holder::room).sum();
        // Started once it was starved, so let past it: still there beside
        // it, whenever the jobs that were running before end.
        let beside = holders
            .iter()
            .filter(|h| h.started_ms.is_some_and(|start| start >= since_ms))
            .map(Holder::room)
            .sum();
        let mut ends: Vec<(u64, Room)> = holders
            .iter()
            .map(|h| (h.ends_ms.map_or(now_ms, |end| end.max(now_ms)), h.room()))
            .collect();
        ends.sort_by_key(|&(end, _)| end);
        let mut free = free;
        let mut could_start_ms = now_ms;
        for (end, frees) in ends {
            if need.mem <= free.mem && cpu.room(need.cores, free.cores) {
                break;
            }
            free = free + frees;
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
    fn lets_pass(&self, record: &Record, cpu: &Budget, now_ms: u64) -> Option<Pass> {
        let ends_first = record
            .expected_duration_ms
            .is_some_and(|length| now_ms.saturating_add(length) <= self.could_start_ms);
        let mem = self.need.mem + self.beside.mem + i128::from(record.expected_mem);
        let cores = self.need.cores + self.beside.cores + cpu.weight(record);
        if ends_first {
            Some(Pass::EndsFirst)
        } else if mem <= self.drained.mem && cpu.room(cores, self.drained.cores) {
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
/// `records` is every live record (`me` among them or not); `cpu` is the
/// CPU reading (see [`cpu::read`]); `now_ms` is the time in milliseconds
/// since the Unix epoch.
pub fn decide(
    records: &[Record],
    me: &Record,
    capacity: Capacity,
    cpu: cpu::Reading,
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
    let mut cpu = Budget::new(cpu, &holding, now_ms, settings);
    let mut holders: Vec<Holder> = holding.iter().map(|r| Holder::running(r, &cpu)).collect();
    let mut starved: Option<Starved> = None;
    for (ahead, waiter) in waiters.iter().enumerate() {
        let need = i128::from(waiter.expected_mem);
        let fits_mem = holders.is_empty() || need <= free;
        let fits_cpu = holders.is_empty() || cpu.fits(waiter);
        let fits = fits_mem && fits_cpu;
        let pass = match &starved {
            None => Some(Pass::Free),
            Some(s) => s.lets_pass(waiter, &cpu, now_ms),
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
                    cpu: (fits_mem && !fits_cpu).then(|| cpu_wait(&cpu, me)),
                })
            };
        }
        if admitted {
            let weight = cpu.weight(waiter);
            if let (Some(s), Some(Pass::Beside)) = (&mut starved, pass) {
                s.beside = s.beside
                    + Room {
                        mem: need,
                        cores: weight,
                    };
            }
            free -= need;
            cpu.free -= weight;
            holders.push(Holder::admitted(waiter, now_ms, &cpu));
        } else if starved.is_none()
            && let Some(since_ms) = order::starved_since(waiter, settings)
            && since_ms <= now_ms
        {
            let room = Room {
                mem: free,
                cores: cpu.free,
            };
            starved = Some(Starved::new(waiter, since_ms, room, &holders, &cpu, now_ms));
        }
    }
    unreachable!("`me` is always among the waiters")
}

fn cpu_wait(cpu: &Budget, me: &Record) -> CpuWait {
    match cpu.rule() {
        CpuRule::Live => {
            let (line, busy) = cpu.line();
            CpuWait::Live {
                busy,
                counted: line - cpu.free,
                line,
            }
        }
        CpuRule::Reserve | CpuRule::Off => CpuWait::Reserve {
            need: cpu.need(me),
            free: cpu.free,
            cores: cpu.cores(),
        },
    }
}
