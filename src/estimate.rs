//! What history says about a job: the memory it is expected to need
//! (decision 11), the cores it is expected to use (decision 16), how long
//! it is expected to run (decision 20) and how long it may run (decision
//! 24). Pure functions of the recorded runs, the job's
//! identity and the settings.

use std::time::Duration;

use crate::history::Run;
use crate::identity::{Identity, Tier};
use crate::settings::Settings;

/// Where a job's expected memory came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MemFrom {
    /// `--mem`.
    Flag,
    /// The `mem_percentile` of the peaks of `runs` recent runs found in
    /// `tier`.
    History { tier: Tier, runs: usize },
    /// Never seen: the `default_mem` setting.
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemEstimate {
    pub bytes: u64,
    pub from: MemFrom,
}

/// The memory a job is expected to need: `--mem` if given; else the
/// `mem_percentile` of the peaks of its recent runs in the nearest tier that
/// has any; else `default_mem`. Fast failures and runs whose peak was not
/// measured are not counted.
pub fn expected_mem(
    runs: &[Run],
    id: &Identity,
    flag: Option<u64>,
    settings: &Settings,
) -> MemEstimate {
    if let Some(bytes) = flag {
        return MemEstimate {
            bytes,
            from: MemFrom::Flag,
        };
    }
    for tier in Tier::ALL {
        let peaks: Vec<u64> = recent(runs, id, tier, settings, |r| {
            !r.fast_failure(settings) && r.peak_mem.is_some()
        })
        .filter_map(|r| r.peak_mem)
        .collect();
        if let Some(bytes) = percentile(&peaks, settings.mem_percentile) {
            return MemEstimate {
                bytes,
                from: MemFrom::History {
                    tier,
                    runs: peaks.len(),
                },
            };
        }
    }
    MemEstimate {
        bytes: settings.default_mem.0,
        from: MemFrom::Default,
    }
}

/// A job's typical cores, from `runs` recent runs found in `tier`: the mean
/// of the cores those not held by their cap used on average, or `held`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoresEstimate {
    pub cores: f64,
    pub tier: Tier,
    pub runs: usize,
    /// Set when `cores` is the floor set by recent runs that used nearly
    /// all the cores they were told (one more than the most they were
    /// told), above the mean of the others (or with no others).
    pub held: Option<u32>,
}

/// The cores a job is expected to use (decision 16): the mean, over its
/// recent runs in the nearest tier that has any, of the cores each used on
/// average. Fast failures and runs whose CPU was not measured are not
/// counted. None for a job never seen.
///
/// A run told N cores (decision 17) that used at least `cpu_capped_pct` of
/// them, and no more than N plus `cpu_capped_margin`, may have been held
/// back by N: it shows the job needs about N or more, not how much more.
/// Such a run is left out of the mean and sets a floor of N + 1 under it
/// (the largest such floor wins), so a job held by its cap is told one core
/// more on its next run and finds its size a core per run; the booking
/// caps it at the machine's cores. Otherwise a booking could only hold or
/// fall: a job told N that obeys it cannot use more than N, so one run
/// slowed by load from outside the queue would lower the booking, and
/// every run after it would be told, and use, no more than that. A run
/// that used clearly more than N was not held by it (the tool ignores the
/// variables it was told) and joins the mean like any other.
pub fn typical_cores(runs: &[Run], id: &Identity, settings: &Settings) -> Option<CoresEstimate> {
    let capped = |r: &Run| {
        r.told_cores.zip(r.mean_cores).is_some_and(|(told, used)| {
            let told = f64::from(told);
            used >= told * settings.cpu_capped_pct / 100.0
                && used <= told + settings.cpu_capped_margin.max(0.0)
        })
    };
    Tier::ALL.into_iter().find_map(|tier| {
        let found: Vec<&Run> = recent(runs, id, tier, settings, |r| {
            !r.fast_failure(settings) && r.mean_cores.is_some_and(f64::is_finite)
        })
        .collect();
        let free: Vec<f64> = found
            .iter()
            .filter(|r| !capped(r))
            .filter_map(|r| r.mean_cores)
            .collect();
        let mean = (!free.is_empty()).then(|| free.iter().sum::<f64>() / free.len() as f64);
        let floor = found
            .iter()
            .filter(|r| capped(r))
            .filter_map(|r| r.told_cores)
            .max()
            .map(|told| told.saturating_add(1));
        let (cores, held) = match (mean, floor) {
            (Some(mean), Some(floor)) if f64::from(floor) > mean => (f64::from(floor), Some(floor)),
            (Some(mean), _) => (mean, None),
            (None, Some(floor)) => (f64::from(floor), Some(floor)),
            (None, None) => return None,
        };
        Some(CoresEstimate {
            cores,
            tier,
            runs: found.len(),
            held,
        })
    })
}

/// A job's expected duration: the median of the durations of `runs` recent
/// successes found in `tier`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DurationEstimate {
    pub duration: Duration,
    pub tier: Tier,
    pub runs: usize,
}

/// How long a job is expected to run (decision 20): the median of its
/// recent successful runs in the nearest tier that has any, the lower of the
/// middle two for an even count. None for a job with no recorded success:
/// failures and runs stopped at their limit say little about how long the
/// work takes.
pub fn expected_duration(
    runs: &[Run],
    id: &Identity,
    settings: &Settings,
) -> Option<DurationEstimate> {
    Tier::ALL.into_iter().find_map(|tier| {
        let durations: Vec<u64> = recent(runs, id, tier, settings, Run::succeeded)
            .map(|r| r.duration_ms)
            .collect();
        percentile(&durations, 50).map(|ms| DurationEstimate {
            duration: Duration::from_millis(ms),
            tier,
            runs: durations.len(),
        })
    })
}

/// The most recent `history_runs` runs matching `id` in `tier` and `keep`,
/// newest first.
fn recent<'a>(
    runs: &'a [Run],
    id: &'a Identity,
    tier: Tier,
    settings: &Settings,
    keep: impl Fn(&Run) -> bool + 'a,
) -> impl Iterator<Item = &'a Run> + 'a {
    runs.iter()
        .rev()
        .filter(move |r| id.matches(&r.id, tier) && keep(r))
        .take(settings.history_runs)
}

/// The nearest-rank percentile `p` (1 to 100) of `values`; None if empty.
pub fn percentile(values: &[u64], p: u32) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let p = u64::from(p.clamp(1, 100));
    let n = sorted.len() as u64;
    let rank = (p * n).div_ceil(100).max(1);
    Some(sorted[usize::try_from(rank - 1).unwrap_or(0)])
}

/// Where a job's runtime limit came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LimitFrom {
    /// `--timeout` or `PACE_TIMEOUT`.
    Flag,
    /// `limit_factor` times `longest`, the longest of the recent successes
    /// and stopped runs in `tier`, at least `limit_floor_secs`. `stopped`:
    /// `longest` is a run stopped at its limit. `capped`: stops had raised
    /// it past the cap, the larger of `limit_ceiling_secs` and
    /// `limit_factor` times the longest success, and it is the cap.
    History {
        tier: Tier,
        longest: Duration,
        stopped: bool,
        capped: bool,
    },
    /// No recorded success, but runs stopped at their limit in `tier`:
    /// `limit_factor` times the longest of them, at least
    /// `limit_ceiling_secs`.
    AfterStops { tier: Tier, longest: Duration },
    /// Nothing recorded: `limit_ceiling_secs`.
    Ceiling,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limit {
    /// None: no limit (`--timeout 0`).
    pub after: Option<Duration>,
    pub from: LimitFrom,
}

/// A job's runtime limit (decision 24): the caller's `timeout` if given (zero
/// meaning none); else `limit_factor` times its command's longest recent
/// success in this directory or another worktree of the repository, at
/// least `limit_floor_secs`; else `limit_ceiling_secs`. The program tier is
/// not used: the same program in another repository is a different command,
/// and stopping a run is costlier than letting a hung one run on.
///
/// A run stopped at its limit counts as evidence that the command can take
/// that long: the longest such run is scaled like a success, and with no
/// success the result is at least the ceiling. Each stop so raises the next
/// limit `limit_factor`-fold, so a command that legitimately outgrows its
/// limit is stopped a bounded number of times rather than on every run
/// (fail-open: the tool never turns a command that would have run into one
/// that never can). A caller's short `--timeout` that stopped a run never
/// lowers a limit, since only the longest run counts.
///
/// With a recorded success, stops raise the limit no further than the
/// larger of `limit_ceiling_secs` and `limit_factor` times the longest
/// success: otherwise a command that now hangs every time would be let run
/// five times longer on each run, and the limit would stop protecting
/// anything. A command that legitimately outgrows even that cap needs
/// `--timeout`, which the stop line names.
pub fn runtime_limit(
    runs: &[Run],
    id: &Identity,
    timeout: Option<Duration>,
    settings: &Settings,
) -> Limit {
    if let Some(timeout) = timeout {
        return Limit {
            after: (!timeout.is_zero()).then_some(timeout),
            from: LimitFrom::Flag,
        };
    }
    let factor = settings.limit_factor.max(1.0);
    let ceiling = Duration::from_secs(settings.limit_ceiling_secs);
    for tier in [Tier::Dir, Tier::Repo] {
        let longest = |keep: fn(&Run) -> bool| {
            recent(runs, id, tier, settings, keep)
                .map(|r| Duration::from_millis(r.duration_ms))
                .max()
        };
        let success = longest(Run::succeeded);
        let stop = longest(Run::stopped);
        match (success, stop) {
            (Some(success), stop) => {
                let stopped = stop.is_some_and(|stop| stop > success);
                let longest = if stopped {
                    stop.unwrap_or(success)
                } else {
                    success
                };
                let cap = success.mul_f64(factor).max(ceiling);
                let scaled = longest.mul_f64(factor);
                let capped = scaled > cap;
                let after = scaled
                    .min(cap)
                    .max(Duration::from_secs(settings.limit_floor_secs));
                return Limit {
                    after: Some(after),
                    from: LimitFrom::History {
                        tier,
                        longest,
                        stopped,
                        capped,
                    },
                };
            }
            (None, Some(longest)) => {
                return Limit {
                    after: Some(longest.mul_f64(factor).max(ceiling)),
                    from: LimitFrom::AfterStops { tier, longest },
                };
            }
            (None, None) => {}
        }
    }
    Limit {
        after: Some(ceiling),
        from: LimitFrom::Ceiling,
    }
}

/// Whether a job that has run for `elapsed` has passed its limit and must be
/// stopped.
pub fn past_limit(elapsed: Duration, limit: Option<Duration>) -> bool {
    limit.is_some_and(|limit| elapsed > limit)
}
