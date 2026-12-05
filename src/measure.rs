//! Watching a running job (decisions 15 and 24): sampling its process tree
//! for memory and CPU, and stopping it once it passes its runtime limit.
//!
//! [`Tracker`] turns samples into the figures history records and is pure;
//! [`supervise`] is the loop the wrapper runs beside the job.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::child::{Monitor, Totals};
use crate::estimate::past_limit;
use crate::sys::TreeUsage;

/// Environment variable that replaces every memory measurement of a job's
/// tree with one size (`3G`), for tests: real measurements of a test's tiny
/// commands vary from run to run.
pub const PEAK_ENV: &str = "PACE_PEAK";

/// The figures a run leaves in history.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Measured {
    pub peak_mem: Option<u64>,
    pub mean_cores: Option<f64>,
    pub peak_cores: Option<f64>,
}

/// Accumulates samples of one job's tree.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    peak_mem: Option<u64>,
    peak_cores: Option<f64>,
    /// The last sample's time since the start and CPU time; the start
    /// counts as a sample of no CPU time.
    last: (Duration, Duration),
    /// When set, every memory figure reads as this (`PACE_PEAK`).
    fixed_mem: Option<u64>,
}

impl Tracker {
    pub fn new(fixed_mem: Option<u64>) -> Tracker {
        Tracker {
            fixed_mem,
            ..Tracker::default()
        }
    }

    /// The memory figure a sample stands for: what the record's
    /// `measured_mem` is set to.
    pub fn mem_of(&self, usage: &TreeUsage) -> u64 {
        self.fixed_mem.unwrap_or(usage.mem)
    }

    /// Takes a sample taken `at` after the start.
    pub fn observe(&mut self, at: Duration, usage: &TreeUsage) {
        let mem = match self.fixed_mem {
            Some(mem) => mem,
            None => usage.mem.max(usage.top_peak),
        };
        self.peak_mem = Some(self.peak_mem.map_or(mem, |peak| peak.max(mem)));
        let (last_at, last_cpu) = self.last;
        let wall = at.saturating_sub(last_at);
        if !wall.is_zero() {
            // CPU time can drop when a process leaves the tree unwaited; that
            // interval counts as using none.
            let cores = usage.cpu.saturating_sub(last_cpu).as_secs_f64() / wall.as_secs_f64();
            self.peak_cores = Some(self.peak_cores.map_or(cores, |peak| peak.max(cores)));
            self.last = (at, usage.cpu);
        }
    }

    /// The run's figures, once it has ended after `duration`, given what the
    /// OS kept about it.
    pub fn finish(&self, duration: Duration, totals: Totals) -> Measured {
        let peak_mem = match self.fixed_mem {
            Some(mem) => Some(mem),
            None => match (self.peak_mem, totals.peak_mem) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
        };
        let cpu = totals
            .cpu
            .or_else(|| (!self.last.1.is_zero()).then_some(self.last.1));
        let mean_cores = cpu
            .filter(|_| !duration.is_zero())
            .map(|cpu| cpu.as_secs_f64() / duration.as_secs_f64());
        Measured {
            peak_mem,
            mean_cores,
            peak_cores: self.peak_cores,
        }
    }
}

/// What happened while a job was supervised.
pub struct Supervised {
    pub tracker: Tracker,
    /// The job passed its runtime limit and was stopped.
    pub timed_out: bool,
}

/// Samples the job every `interval` until `stop` receives or its sender is
/// dropped, calling `on_sample` with each memory figure. Once the job has
/// run past `limit`, calls `on_limit` and asks the tree to stop, then kills
/// it if it is still running `grace` later. A root that has already exited
/// by itself when the limit passes is not stopped and the run not counted as
/// stopped: the sender is dropped only once the wrapper has seen the exit,
/// which can be just after the limit. A root that exits by itself in the
/// microseconds between that check and the signal is still counted as
/// stopped.
#[allow(clippy::too_many_arguments)]
pub fn supervise(
    monitor: &Monitor,
    mut tracker: Tracker,
    started: Instant,
    interval: Duration,
    limit: Option<Duration>,
    grace: Duration,
    stop: Receiver<()>,
    mut on_sample: impl FnMut(u64),
    on_limit: impl FnOnce(),
) -> Supervised {
    let mut on_limit = Some(on_limit);
    let mut kill_at: Option<Instant> = None;
    let mut killed = false;
    loop {
        // Wake for the next sample, or for the limit or kill if sooner.
        let mut wake = Instant::now() + interval;
        if let Some(limit) = limit.filter(|_| on_limit.is_some()) {
            wake = wake.min(started + limit + Duration::from_millis(1));
        }
        if let Some(at) = kill_at.filter(|_| !killed) {
            wake = wake.min(at);
        }
        match stop.recv_timeout(wake.saturating_duration_since(Instant::now())) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
        }
        let elapsed = started.elapsed();
        if let Ok(usage) = monitor.sample() {
            tracker.observe(elapsed, &usage);
            on_sample(tracker.mem_of(&usage));
        }
        if past_limit(elapsed, limit) && on_limit.is_some() && monitor.exited() {
            // Ended by itself; the wrapper is about to drop the sender.
            break;
        }
        if past_limit(elapsed, limit)
            && let Some(on_limit) = on_limit.take()
        {
            on_limit();
            monitor.stop(false);
            kill_at = Some(Instant::now() + grace);
        }
        if let Some(at) = kill_at
            && !killed
            && Instant::now() >= at
        {
            monitor.stop(true);
            killed = true;
        }
    }
    Supervised {
        tracker,
        timed_out: kill_at.is_some(),
    }
}
