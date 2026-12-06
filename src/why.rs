//! `pace why COMMAND`: what that command would wait on if it were run now,
//! with the numbers, on stdout (decision 30). It starts nothing and records
//! nothing: it takes the place of a new arrival at the back of the queue and
//! puts it to the same reservation and guards a real one would meet.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::Duration;

use crate::capacity::{self, Capacity};
use crate::cpu::{self, Budget, CpuRule, Reading};
use crate::decide::{Decision, decide};
use crate::guard::{self, Held, Verdict};
use crate::msg;
use crate::order;
use crate::paths;
use crate::priority;
use crate::record::{ProcId, Record, State, now_ms};
use crate::run::{
    Plan, RunOpts, Why, describe_cores, describe_duration, describe_held, describe_limit,
    describe_mem,
};
use crate::settings::Settings;
use crate::size;
use crate::store::Store;

pub fn why(opts: &RunOpts) -> Result<(), String> {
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
