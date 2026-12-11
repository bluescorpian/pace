//! `pace why COMMAND`: what that command would wait on if it were run now,
//! with the numbers, on stdout (decision 30). It starts nothing and records
//! nothing: it takes the place of a new arrival at the back of the queue and
//! puts it to the same reservation and guards a real one would meet.
//!
//! With `--json` it writes the [`WhyJson`] document instead (decision 32).

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::Duration;

use serde::Serialize;

use crate::capacity::{self, Capacity};
use crate::cpu::{self, Budget, CpuRule, Reading};
use crate::decide::{CpuWait, Decision, Waiting, decide};
use crate::estimate::{LimitFrom, MemFrom};
use crate::guard::{self, Held, Verdict};
use crate::json::{self, Format};
use crate::msg;
use crate::order;
use crate::paths;
use crate::priority::{self, ClassFrom};
use crate::record::{ProcId, Record, State, now_ms};
use crate::run::{
    Plan, RunOpts, Why, describe_cores, describe_duration, describe_held, describe_limit,
    describe_mem,
};
use crate::settings::Settings;
use crate::size;
use crate::store::Store;

pub fn why(opts: &RunOpts, format: Format) -> Result<(), String> {
    let dir = paths::state_dir()?;
    let store = Store::open(&dir)
        .map_err(|err| format!("cannot use state directory {}: {err}", dir.display()))?;
    let (settings, warnings) = Settings::load(&dir);
    for warning in warnings {
        msg::warn(warning);
    }
    let (plan, records) = {
        let locked = store
            .lock(settings.lock_timeout())
            .map_err(|err| err.to_string())?;
        let plan = Plan::make(&locked, opts, &settings);
        let entries = locked.entries(&settings).map_err(|err| err.to_string())?;
        (
            plan,
            entries.into_iter().map(|e| e.record).collect::<Vec<_>>(),
        )
    };
    let capacity = capacity::read()?;
    let pressure = capacity::pressure();
    let reading = cpu::read(&settings, &mut cpu::Meter::default());
    let now = now_ms();
    let me = plan.record(u64::MAX, ProcId { pid: 0, start: 0 }, now);

    let holding: Vec<&Record> = records
        .iter()
        .filter(|r| r.state != State::Waiting)
        .collect();
    let budget = Budget::new(reading, &holding, now, &settings);
    let outcome = match decide(&records, &me, capacity, reading, now, &settings) {
        Decision::Wait(waiting) => Outcome::Wait(Why::Memory(waiting)),
        Decision::Start => {
            match guard::check(&records, &me, capacity, pressure, now, None, &settings) {
                Verdict::Pass => Outcome::Start,
                Verdict::Hold(held) if guard::alone(&records, &me) => Outcome::LoneHold(held),
                Verdict::Hold(held) | Verdict::Overridden(held) => Outcome::Wait(Why::Guard(held)),
            }
        }
    };
    let report = Report {
        fast_lane: order::fast_lane(&me, &settings),
        plan,
        capacity,
        pressure,
        reading,
        promised: holding.iter().map(|r| r.outstanding_mem()).sum(),
        running_jobs: holding.len(),
        budget,
        outcome,
    };
    if format == Format::Json {
        return json::print(&WhyJson::new(&report, &settings));
    }
    let out = text(&report, &settings);
    io::stdout()
        .write_all(out.as_bytes())
        .map_err(|err| err.to_string())
}

/// What `pace why` concludes.
enum Outcome {
    Start,
    Wait(Why),
    /// A guard holds it with nothing else running: for at most
    /// `lone_hold_secs`.
    LoneHold(Held),
}

/// Everything `pace why` reports.
struct Report {
    plan: Plan,
    fast_lane: bool,
    capacity: Capacity,
    pressure: Option<f64>,
    reading: Reading,
    /// Memory promised to running jobs and not yet grown into.
    promised: u64,
    /// Jobs holding memory: those not waiting.
    running_jobs: usize,
    budget: Budget,
    outcome: Outcome,
}

/// The text form: one line per input to the decision, then the verdict.
fn text(report: &Report, settings: &Settings) -> String {
    let Report {
        plan,
        capacity,
        pressure,
        reading,
        budget,
        ..
    } = report;
    let mut out = String::new();
    let id = &plan.identity;
    writeln!(out, "command: {}", id.label()).ok();
    writeln!(
        out,
        "  in {} (repository {}, directory {})",
        id.cwd,
        id.repo.as_deref().unwrap_or("?"),
        id.rel.as_deref().unwrap_or("?")
    )
    .ok();
    writeln!(
        out,
        "priority: {}, {}",
        plan.class.class,
        priority::describe(&plan.class.from)
    )
    .ok();
    writeln!(
        out,
        "expected duration: {}",
        describe_duration(plan.duration.as_ref())
    )
    .ok();
    if report.fast_lane {
        writeln!(
            out,
            "fast lane: its recorded runs here take at most {} and {}, so it goes ahead of the queue",
            msg::duration(Duration::from_secs(settings.fast_lane_secs)),
            size::format(settings.fast_lane_mem.0)
        )
        .ok();
    }
    writeln!(
        out,
        "expected memory: {}, {}",
        size::format(plan.mem.bytes),
        describe_mem(&plan.mem, settings)
    )
    .ok();
    if settings.cpu_rule != CpuRule::Off {
        writeln!(
            out,
            "typical cores: {}",
            describe_cores(plan.cores.as_ref(), reading.cores, settings)
        )
        .ok();
    }
    match plan.limit.after {
        Some(after) => writeln!(
            out,
            "runtime limit: {}, {}",
            msg::duration(after),
            describe_limit(&plan.limit, settings)
        ),
        None => writeln!(out, "runtime limit: none (--timeout 0)"),
    }
    .ok();

    writeln!(
        out,
        "memory: {} available of {}; {} promised to {} running job{} and not yet in use",
        size::format(capacity.available),
        size::format(capacity.total),
        size::format(report.promised),
        report.running_jobs,
        if report.running_jobs == 1 { "" } else { "s" },
    )
    .ok();
    let cpu_line = match settings.cpu_rule {
        CpuRule::Off => "cpu: left out of the decision (cpu_rule = \"off\")".to_string(),
        _ if reading.cores == 0 => {
            "cpu: the number of cores is unknown; CPU is left out of the decision".to_string()
        }
        CpuRule::Reserve => format!(
            "cpu: reserve rule; {:.0} of {} cores booked by running jobs",
            f64::from(reading.cores) - budget.free,
            reading.cores
        ),
        CpuRule::Live => match reading.busy {
            Some(busy) => format!(
                "cpu: live rule; {busy:.1} of {} cores in use, {:.1} counting jobs that have just \
                 started; starts wait from {:.1} ({}% of cores)",
                reading.cores,
                budget.line().0 - budget.free,
                budget.line().0,
                settings.cpu_line_pct
            ),
            None => "cpu: live rule, but CPU use is not readable here; CPU is left out of the \
                     decision"
                .to_string(),
        },
    };
    writeln!(out, "{cpu_line}").ok();
    let floor = guard::pressure_floor(*capacity, settings);
    match pressure {
        Some(pct) => writeln!(
            out,
            "pressure: {pct:.1}%; starts are blocked from {}% while available memory is under {} \
             ({}% of memory)",
            settings.pressure_pct,
            size::format(floor),
            settings.pressure_floor_pct
        ),
        None => writeln!(
            out,
            "pressure: no reading on this machine; that guard does not act"
        ),
    }
    .ok();

    let verdict = match &report.outcome {
        Outcome::Start => "would start now".into(),
        Outcome::Wait(why) => format!("would wait: {}", why.describe()),
        Outcome::LoneHold(held) => format!(
            "would wait: {}; with nothing else running, for at most {}",
            describe_held(held),
            msg::duration(Duration::from_secs(settings.lone_hold_secs))
        ),
    };
    writeln!(out, "{verdict}").ok();
    out
}

/// `pace why --json`: the version (see [`crate::json`]), then these fields:
/// what the text says, line for line.
#[derive(Serialize)]
struct WhyJson<'a> {
    /// The command line as typed after pace's own flags.
    command: &'a [String],
    /// Its `--name`; null if none.
    name: Option<&'a str>,
    /// The directory it would run in.
    cwd: &'a str,
    /// Its repository (git common directory, or `cwd` outside git).
    repo: Option<&'a str>,
    /// `cwd` relative to its worktree's top, `/`-separated; `.` at the top.
    repo_dir: Option<&'a str>,
    class: ClassJson<'a>,
    /// Null when no success is recorded: it then follows those with one in
    /// its class.
    expected_duration: Option<DurationJson>,
    /// Whether it would take the fast lane (decision 23).
    fast_lane: bool,
    expected_mem: MemJson,
    cores: CoresJson,
    runtime_limit: LimitJson,
    memory: MemoryJson,
    cpu: CpuJson,
    pressure: PressureJson,
    /// `start` or `wait`.
    verdict: VerdictName,
    /// Why it would wait; null if it would start.
    wait: Option<WaitJson>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum VerdictName {
    Start,
    Wait,
}

/// The document's `class`.
#[derive(Serialize)]
struct ClassJson<'a> {
    /// `urgent`, `normal` or `bulk`. (`unknown` cannot appear here: a
    /// class pace does not know is never chosen.)
    class: &'static str,
    /// `flag` (`--priority`), `env` (`PACE_PRIORITY`), `pattern` (a
    /// `[[priority]]` pattern in config.toml) or `default`.
    from: &'static str,
    /// The pattern, when `from` is `pattern`; else null.
    pattern: Option<&'a str>,
}

/// The document's `expected_duration`: the median of recent successes.
#[derive(Serialize)]
struct DurationJson {
    ms: u64,
    /// How many successes the median is of.
    runs: usize,
    /// Where they ran: `dir` (this directory), `repo` (another worktree of
    /// its repository) or `program` (the same program elsewhere).
    tier: &'static str,
}

/// The document's `expected_mem`.
#[derive(Serialize)]
struct MemJson {
    bytes: u64,
    /// `flag` (`--mem`), `history` (the `mem_percentile` of recent peaks)
    /// or `default` (never seen).
    from: &'static str,
    /// How many runs' peaks, when `from` is `history`; else null.
    runs: Option<usize>,
    /// Where they ran, when `from` is `history` (as in
    /// `expected_duration`); else null.
    tier: Option<&'static str>,
}

/// The document's `cores`.
#[derive(Serialize)]
struct CoresJson {
    /// The mean of the cores its recent runs used on average, or `probe`
    /// when that is more; null if never seen.
    typical: Option<f64>,
    /// How many runs the mean is of; null if never seen.
    runs: Option<usize>,
    /// Where they ran (as in `expected_duration`); null if never seen.
    tier: Option<&'static str>,
    /// The cores it would book under the reserve rule; null under the
    /// others, or when the cores are unknown.
    books: Option<u32>,
    /// One more than the cores its newest run was told, when that run's
    /// mean use was nearly all of them (`cpu_capped_pct`) and this is above the mean,
    /// which `typical` then is; else null.
    probe: Option<u32>,
}

/// The document's `runtime_limit` (decision 24).
#[derive(Serialize)]
struct LimitJson {
    /// The limit in ms; null for none (`--timeout 0`).
    ms: Option<u64>,
    /// `flag` (`--timeout` or `PACE_TIMEOUT`), `history` (`limit_factor`
    /// times the longest recent run), `after_stops` (no success, but runs
    /// stopped at their limit) or `ceiling` (nothing recorded).
    from: &'static str,
    /// Where the runs it comes from ran, for `history` and `after_stops`;
    /// else null. Spelled as in `expected_duration`.
    tier: Option<&'static str>,
    /// The longest of those runs, in ms; else null.
    longest_ms: Option<u64>,
    /// For `history`: whether that run was stopped at its limit; else
    /// null.
    stopped: Option<bool>,
    /// For `history`: whether stops had raised the limit past its cap, so
    /// that it is the cap; else null.
    capped: Option<bool>,
}

/// The document's `memory`.
#[derive(Serialize)]
struct MemoryJson {
    /// Memory available to new work, in bytes.
    available: u64,
    /// Physical memory, in bytes.
    total: u64,
    /// Memory promised to running jobs and not yet in use, in bytes.
    promised: u64,
    /// Jobs holding memory: every job not waiting.
    running_jobs: usize,
}

/// The document's `cpu` (decision 16).
#[derive(Serialize)]
struct CpuJson {
    /// The `cpu_rule` setting: `reserve`, `live` or `off`.
    rule: &'static str,
    /// Whether CPU takes part in the decision: false when the rule is off,
    /// the cores are unknown, or the live rule has no reading of use.
    active: bool,
    /// Cores pace's jobs can run on; null when unknown.
    cores: Option<u32>,
    /// Under the reserve rule, the cores running jobs book; else null.
    booked: Option<f64>,
    /// Under the live rule, the cores in use machine-wide; else null.
    busy: Option<f64>,
    /// Under the live rule, `busy` plus jobs that have just started; else
    /// null.
    counted: Option<f64>,
    /// Under the live rule, the use in cores from which starts wait; else
    /// null.
    line: Option<f64>,
}

/// The document's `pressure` (decision 12).
#[derive(Serialize)]
struct PressureJson {
    /// Memory pressure in percent; null where the OS gives no reading, and
    /// that guard does not act.
    pct: Option<f64>,
    /// Starts are blocked from this pressure, in percent ...
    threshold_pct: f64,
    /// ... while available memory is under this many bytes.
    floor: u64,
}

/// The document's `wait`: why it would wait, with the numbers.
#[derive(Serialize)]
struct WaitJson {
    #[serde(flatten)]
    reason: Reason,
    /// When a guard holds it with nothing else running: the longest it
    /// would be held, in seconds (`lone_hold_secs`). Else null.
    at_most_secs: Option<u64>,
}

/// `reason` names why it would wait; the other fields depend on it.
#[derive(Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
enum Reason {
    /// Its memory does not fit. `need` and `free` are bytes; `free` is
    /// what is left once running jobs' promises and the waiters ahead of it
    /// are counted, negative when promises exceed what is available.
    Memory {
        need: u64,
        free: i64,
        running_jobs: usize,
        ahead: usize,
    },
    /// It fits, but would delay job `starved_job`, which has waited past
    /// the starvation limit (decision 22).
    Starvation { starved_job: u64, ahead: usize },
    /// Memory fits, but under the reserve rule it books `need` cores and
    /// only `free` of `cores` are not booked.
    CpuReserve {
        need: f64,
        free: f64,
        cores: u32,
        running_jobs: usize,
        ahead: usize,
    },
    /// Memory fits, but under the live rule `counted` cores (`busy` in use,
    /// plus jobs that have just started) are at or over `line`.
    CpuLive {
        busy: f64,
        counted: f64,
        line: f64,
        ahead: usize,
    },
    /// The pressure guard: pressure `pct` is at or over `threshold_pct`
    /// with `available` bytes available, under the `floor` in bytes.
    Pressure {
        pct: f64,
        threshold_pct: f64,
        available: u64,
        floor: u64,
    },
    /// A job never seen before started `ago_ms` ago, and such starts are
    /// `spacing_ms` apart (decision 12).
    ColdSpacing { ago_ms: u64, spacing_ms: u64 },
}

fn ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Reason {
    fn of_held(held: &Held) -> Reason {
        match *held {
            Held::Pressure {
                pct,
                threshold,
                available,
                floor,
            } => Reason::Pressure {
                pct,
                threshold_pct: threshold,
                available,
                floor,
            },
            Held::ColdSpacing { ago, spacing } => Reason::ColdSpacing {
                ago_ms: ms(ago),
                spacing_ms: ms(spacing),
            },
        }
    }

    /// The same precedence as [`Why::describe`].
    fn of_waiting(waiting: &Waiting) -> Reason {
        let Waiting {
            need,
            free,
            running,
            ahead,
            starved,
            cpu,
        } = *waiting;
        match (starved, cpu) {
            (Some(starved_job), _) => Reason::Starvation { starved_job, ahead },
            (None, Some(CpuWait::Reserve { need, free, cores })) => Reason::CpuReserve {
                need,
                free,
                cores,
                running_jobs: running,
                ahead,
            },
            (
                None,
                Some(CpuWait::Live {
                    busy,
                    counted,
                    line,
                }),
            ) => Reason::CpuLive {
                busy,
                counted,
                line,
                ahead,
            },
            (None, None) => Reason::Memory {
                need,
                free: i64::try_from(free).unwrap_or(if free < 0 { i64::MIN } else { i64::MAX }),
                running_jobs: running,
                ahead,
            },
        }
    }
}

impl<'a> WhyJson<'a> {
    fn new(report: &'a Report, settings: &Settings) -> WhyJson<'a> {
        let Report {
            plan,
            capacity,
            pressure,
            reading,
            budget,
            ..
        } = report;
        let id = &plan.identity;
        let (from, pattern) = match &plan.class.from {
            ClassFrom::Flag => ("flag", None),
            ClassFrom::Env => ("env", None),
            ClassFrom::Pattern(pattern) => ("pattern", Some(pattern.as_str())),
            ClassFrom::Default => ("default", None),
        };
        let expected_mem = match plan.mem.from {
            MemFrom::Flag => ("flag", None, None),
            MemFrom::History { tier, runs } => ("history", Some(runs), Some(json::tier(tier))),
            MemFrom::Default => ("default", None, None),
        };
        let runtime_limit = match plan.limit.from {
            LimitFrom::Flag => ("flag", None, None, None, None),
            LimitFrom::History {
                tier,
                longest,
                stopped,
                capped,
            } => (
                "history",
                Some(json::tier(tier)),
                Some(ms(longest)),
                Some(stopped),
                Some(capped),
            ),
            LimitFrom::AfterStops { tier, longest } => (
                "after_stops",
                Some(json::tier(tier)),
                Some(ms(longest)),
                None,
                None,
            ),
            LimitFrom::Ceiling => ("ceiling", None, None, None, None),
        };
        let known = reading.cores > 0;
        let (line, _) = budget.line();
        let reserve = settings.cpu_rule == CpuRule::Reserve && known;
        let live = settings.cpu_rule == CpuRule::Live && known && reading.busy.is_some();
        let (verdict, wait) = match &report.outcome {
            Outcome::Start => (VerdictName::Start, None),
            Outcome::Wait(why) => {
                let reason = match why {
                    Why::Memory(waiting) => Reason::of_waiting(waiting),
                    Why::Guard(held) => Reason::of_held(held),
                };
                (
                    VerdictName::Wait,
                    Some(WaitJson {
                        reason,
                        at_most_secs: None,
                    }),
                )
            }
            Outcome::LoneHold(held) => (
                VerdictName::Wait,
                Some(WaitJson {
                    reason: Reason::of_held(held),
                    at_most_secs: Some(settings.lone_hold_secs),
                }),
            ),
        };
        WhyJson {
            command: &id.command,
            name: id.name.as_deref(),
            cwd: &id.cwd,
            repo: id.repo.as_deref(),
            repo_dir: id.rel.as_deref(),
            class: ClassJson {
                class: json::class(plan.class.class),
                from,
                pattern,
            },
            expected_duration: plan.duration.map(|d| DurationJson {
                ms: ms(d.duration),
                runs: d.runs,
                tier: json::tier(d.tier),
            }),
            fast_lane: report.fast_lane,
            expected_mem: MemJson {
                bytes: plan.mem.bytes,
                from: expected_mem.0,
                runs: expected_mem.1,
                tier: expected_mem.2,
            },
            cores: CoresJson {
                typical: plan.cores.map(|c| c.cores),
                runs: plan.cores.map(|c| c.runs),
                tier: plan.cores.map(|c| json::tier(c.tier)),
                books: reserve.then(|| cpu::booking(plan.cores.map(|c| c.cores), reading.cores)),
                probe: plan.cores.and_then(|c| c.probe),
            },
            runtime_limit: LimitJson {
                ms: plan.limit.after.map(ms),
                from: runtime_limit.0,
                tier: runtime_limit.1,
                longest_ms: runtime_limit.2,
                stopped: runtime_limit.3,
                capped: runtime_limit.4,
            },
            memory: MemoryJson {
                available: capacity.available,
                total: capacity.total,
                promised: report.promised,
                running_jobs: report.running_jobs,
            },
            cpu: CpuJson {
                rule: json::cpu_rule(settings.cpu_rule),
                active: budget.active(),
                cores: known.then_some(reading.cores),
                booked: reserve.then(|| f64::from(reading.cores) - budget.free),
                busy: live.then_some(reading.busy).flatten(),
                counted: live.then_some(line - budget.free),
                line: live.then_some(line),
            },
            pressure: PressureJson {
                pct: *pressure,
                threshold_pct: settings.pressure_pct,
                floor: guard::pressure_floor(*capacity, settings),
            },
            verdict,
            wait,
        }
    }
}
