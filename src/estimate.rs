//! What history says about a job: the memory it is expected to need
//! (decision 11) and how long it may run (decision 24). Pure functions of
//! the recorded runs, the job's identity and the settings.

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
    /// `limit_factor` times the longest of the recent successes in `tier`,
    /// at least `limit_floor_secs`.
    History { tier: Tier, longest: Duration },
    /// No recorded success: `limit_ceiling_secs`.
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
    for tier in [Tier::Dir, Tier::Repo] {
        let longest = recent(runs, id, tier, settings, Run::succeeded)
            .map(|r| r.duration_ms)
            .max();
        if let Some(longest) = longest {
            let longest = Duration::from_millis(longest);
            let scaled = longest.mul_f64(settings.limit_factor.max(1.0));
            let after = scaled.max(Duration::from_secs(settings.limit_floor_secs));
            return Limit {
                after: Some(after),
                from: LimitFrom::History { tier, longest },
            };
        }
    }
    Limit {
        after: Some(Duration::from_secs(settings.limit_ceiling_secs)),
        from: LimitFrom::Ceiling,
    }
}

/// Whether a job that has run for `elapsed` has passed its limit and must be
/// stopped.
pub fn past_limit(elapsed: Duration, limit: Option<Duration>) -> bool {
    limit.is_some_and(|limit| elapsed > limit)
}
