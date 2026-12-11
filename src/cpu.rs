//! CPU (decisions 16 and 17): the machine's cores and how busy they are,
//! the rule that holds starts for CPU, and what a job is told about the
//! cores it booked.
//!
//! [`Budget`] is the CPU half of the start decision and is pure; the
//! reading it works from is [`read`], which `PACE_CPU` replaces for tests.
//!
//! - *Reserve*: each job books its typical cores (the mean its recent runs
//!   used, or one more than its newest run was told if that run kept
//!   nearly all of them busy: see [`crate::estimate::typical_cores`]), rounded
//!   up, at least one and at most every core; a job never seen books every
//!   core. A waiter starts only if its booking fits in the cores the
//!   running jobs have not booked. Each job is told its booking in
//!   `PACE_CORES` and in the tool variables of [`TOOL_VARIABLES`].
//! - *Live*: a waiter starts while the machine's measured CPU use, plus the
//!   typical cores of each job started in the last `cpu_settle_secs` (whose
//!   use the reading does not show yet), is under `cpu_line_pct` of the
//!   cores. A job never seen counts as every core while it settles.
//!
//! Either way a job with nothing else running starts (decision 12a), and a
//! reading the OS cannot give leaves CPU out of the decision rather than
//! holding every start.

use std::ffi::OsString;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::record::{Record, State};
use crate::settings::Settings;
use crate::sys;

/// Which rule holds starts for CPU; see the module docs and the `cpu_rule`
/// setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuRule {
    Reserve,
    Live,
    /// CPU is left out: admission by memory alone.
    Off,
}

impl CpuRule {
    pub fn name(self) -> &'static str {
        match self {
            CpuRule::Reserve => "reserve",
            CpuRule::Live => "live",
            CpuRule::Off => "off",
        }
    }
}

/// The machine's CPU at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Reading {
    /// Cores the tool's jobs can run on; 0 when unknown, which leaves CPU
    /// out of the decision.
    pub cores: u32,
    /// Cores in use machine-wide, by anything, averaged over the span of the
    /// reading. None when not measured: the reserve rule does not need it,
    /// and where the OS gives no reading the live rule does not act.
    pub busy: Option<f64>,
}

/// Environment variable that replaces the OS reading, for tests and for
/// trying the rules out: `BUSY/CORES` (`3.5/12`: 3.5 of 12 cores in use),
/// or a core count alone (`12`: use not measured).
pub const ENV: &str = "PACE_CPU";

/// Environment variable through which a job is told the cores it booked
/// under the reserve rule (decision 17).
pub const CORES_ENV: &str = "PACE_CORES";

/// Reads the CPU from `PACE_CPU` when set, otherwise from the OS, measuring
/// use only when the live rule needs it (with `meter`, which may wait up to
/// `cpu_window_ms` for a span to measure over). A `PACE_CPU` that cannot
/// be read is warned about and the OS read instead.
pub fn read(settings: &Settings, meter: &mut Meter) -> Reading {
    if let Ok(text) = std::env::var(ENV)
        && !text.trim().is_empty()
    {
        match parse(&text) {
            Ok(reading) => return reading,
            Err(err) => crate::msg::warn(format_args!("{ENV} ignored: {err}")),
        }
    }
    let cores = std::thread::available_parallelism()
        .map(|n| u32::try_from(n.get()).unwrap_or(u32::MAX))
        .unwrap_or(0);
    let busy = (settings.cpu_rule == CpuRule::Live)
        .then(|| meter.busy_share(settings.cpu_window()))
        .flatten()
        .map(|share| share * f64::from(cores));
    Reading { cores, busy }
}

fn parse(text: &str) -> Result<Reading, String> {
    let number = |t: &str| -> Result<f64, String> {
        t.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| format!("`{}` is not a number of cores", t.trim()))
    };
    let cores = |t: &str| -> Result<u32, String> {
        t.trim()
            .parse::<u32>()
            .map_err(|_| format!("`{}` is not a whole number of cores", t.trim()))
    };
    match text.split_once('/') {
        Some((busy, total)) => Ok(Reading {
            cores: cores(total)?,
            busy: Some(number(busy)?),
        }),
        None => Ok(Reading {
            cores: cores(text)?,
            busy: None,
        }),
    }
}

/// Measures the share of time the machine's cores were busy, between two
/// readings of the OS's cumulative CPU times.
#[derive(Debug, Default)]
pub struct Meter {
    last: Option<(Instant, sys::CpuTimes)>,
}

impl Meter {
    /// The share (0 to 1) of time the cores were busy since the last call,
    /// or, if that was less than `window` ago or there was none, over a span
    /// of `window` waited out now. None where the OS gives no reading.
    pub fn busy_share(&mut self, window: Duration) -> Option<f64> {
        let (since, before) = match self.last.take() {
            Some(last) => last,
            None => (Instant::now(), sys::cpu_times().ok()?),
        };
        let wait = window.saturating_sub(since.elapsed());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        let now = sys::cpu_times().ok()?;
        self.last = Some((Instant::now(), now));
        let total = now.total.checked_sub(before.total)?;
        let busy = now.busy.saturating_sub(before.busy);
        (total > 0).then(|| (busy as f64 / total as f64).clamp(0.0, 1.0))
    }
}

/// The cores a job books under the reserve rule (decision 16): its typical
/// cores rounded up, at least one and at most `cores`; every core for a job
/// never seen. A job that used no measurable CPU (a sleep) still needs a
/// core to run, and is told one ([`job_env`]); booking none would leave it
/// unbounded beside the others.
pub fn booking(typical: Option<f64>, cores: u32) -> u32 {
    match typical {
        Some(t) if t.is_finite() => {
            let up = t.ceil().max(1.0);
            if up >= f64::from(cores) {
                cores
            } else {
                up as u32
            }
        }
        _ => cores,
    }
}

/// The CPU half of the start decision: what is free, and what each job
/// takes of it. Pure: built from the live records, a reading, the clock and
/// the settings.
#[derive(Debug, Clone)]
pub struct Budget {
    rule: CpuRule,
    /// False when CPU is left out: the rule is off, or the reading lacks
    /// what the rule needs. Then every job fits and weighs nothing.
    active: bool,
    cores: u32,
    /// Under the live rule, the line in cores.
    line: f64,
    /// Measured use, under the live rule.
    busy: f64,
    /// Cores not booked (reserve), or the room left under the line (live),
    /// once the jobs holding memory are counted.
    pub free: f64,
}

impl Budget {
    /// `holding`: the jobs running now (see `decide`).
    pub fn new(reading: Reading, holding: &[&Record], now_ms: u64, settings: &Settings) -> Budget {
        let rule = settings.cpu_rule;
        let active = reading.cores > 0
            && match rule {
                CpuRule::Reserve => true,
                CpuRule::Live => reading.busy.is_some(),
                CpuRule::Off => false,
            };
        let line = f64::from(reading.cores) * settings.cpu_line_pct.clamp(0.0, 100.0) / 100.0;
        let busy = reading.busy.unwrap_or(0.0);
        let mut budget = Budget {
            rule,
            active,
            cores: reading.cores,
            line,
            busy,
            free: 0.0,
        };
        let settle_ms = settings.cpu_settle_secs.saturating_mul(1000);
        budget.free = match rule {
            CpuRule::Reserve => {
                f64::from(reading.cores) - holding.iter().map(|r| budget.weight(r)).sum::<f64>()
            }
            // Only jobs whose use the reading does not show yet; the others
            // are in `busy`.
            CpuRule::Live => {
                let settling: f64 = holding
                    .iter()
                    .filter(|r| r.state == State::Running)
                    .filter(|r| {
                        r.started_ms
                            .is_some_and(|start| now_ms.saturating_sub(start) < settle_ms)
                    })
                    .map(|r| budget.weight(r))
                    .sum();
                line - busy - settling
            }
            CpuRule::Off => 0.0,
        };
        budget
    }

    /// Whether CPU takes part in the decision.
    pub fn active(&self) -> bool {
        self.active
    }

    pub fn rule(&self) -> CpuRule {
        self.rule
    }

    pub fn cores(&self) -> u32 {
        self.cores
    }

    /// Under the live rule, the line in cores and the measured use.
    pub fn line(&self) -> (f64, f64) {
        (self.line, self.busy)
    }

    /// What a job takes of the budget once started: its booking (reserve),
    /// or its typical cores (live), every core for a job never seen.
    pub fn weight(&self, record: &Record) -> f64 {
        if !self.active {
            return 0.0;
        }
        match self.rule {
            CpuRule::Reserve => f64::from(booking(record.typical_cores, self.cores)),
            CpuRule::Live => record
                .typical_cores
                .filter(|t| t.is_finite())
                .map_or(f64::from(self.cores), |t| {
                    t.clamp(0.0, f64::from(self.cores))
                }),
            CpuRule::Off => 0.0,
        }
    }

    /// What must be free for a job to start: its booking (reserve); under
    /// the live rule nothing but room under the line, whatever its size.
    pub fn need(&self, record: &Record) -> f64 {
        match self.rule {
            CpuRule::Reserve => self.weight(record),
            CpuRule::Live | CpuRule::Off => 0.0,
        }
    }

    /// Whether `need` fits in `free`: within it (reserve), or with `free`
    /// still above it, use being under the line (live).
    pub fn room(&self, need: f64, free: f64) -> bool {
        if !self.active {
            return true;
        }
        match self.rule {
            // Bookings are whole numbers; the margin only absorbs rounding.
            CpuRule::Reserve => need <= free + 1e-9,
            CpuRule::Live => need < free,
            CpuRule::Off => true,
        }
    }

    /// Whether `record` fits beside what is running now.
    pub fn fits(&self, record: &Record) -> bool {
        self.room(self.need(record), self.free)
    }
}

/// Variables through which tools take a core budget, each a plain count,
/// and each confirmed in the tool's own documentation for a current version
/// (decision 17). A job is given each one its environment does not set
/// already: a value the caller chose wins. Left out for want of such
/// confirmation: GNU make (the manual documents options in `MAKEFLAGS`, but
/// no `-jN` there, and a `MAKEFLAGS` reaches every make and jobserver in
/// the tree), Turborepo's `TURBO_CONCURRENCY` (no value syntax given for
/// it), and Vitest, Jest, Playwright, Ninja, Gradle, Bazel, tsc and MSBuild,
/// which document no such variable.
pub const TOOL_VARIABLES: &[&str] = &[
    // Cargo: compiler processes run at once; `--jobs` overrides it.
    // https://doc.rust-lang.org/cargo/reference/config.html#buildjobs
    // https://doc.rust-lang.org/cargo/reference/environment-variables.html
    "CARGO_BUILD_JOBS",
    // Rust's test harness: tests run at once. The book marks the variable
    // deprecated in favour of `--test-threads`, but documents it as read.
    // https://doc.rust-lang.org/rustc/tests/index.html#--test-threads-num_threads
    "RUST_TEST_THREADS",
    // cargo-nextest: tests run at once (the env form of `--test-threads`).
    // https://nexte.st/docs/configuration/env-vars/
    "NEXTEST_TEST_THREADS",
    // CMake: jobs `cmake --build` runs at once when `--parallel` is not
    // given. https://cmake.org/cmake/help/latest/envvar/CMAKE_BUILD_PARALLEL_LEVEL.html
    "CMAKE_BUILD_PARALLEL_LEVEL",
    // Go: threads running Go code; `go build`/`go test -p` and `go test
    // -parallel` default to it. https://pkg.go.dev/runtime#GOMAXPROCS
    // https://pkg.go.dev/cmd/go
    "GOMAXPROCS",
    // pytest-xdist: the workers `-n auto` and `-n logical` start; an
    // explicit `-n N` is not changed.
    // https://pytest-xdist.readthedocs.io/en/latest/distribution.html
    "PYTEST_XDIST_AUTO_NUM_WORKERS",
    // Rayon: the global pool's threads, unless the program sets a number.
    // https://docs.rs/rayon/latest/rayon/struct.ThreadPoolBuilder.html#method.num_threads
    "RAYON_NUM_THREADS",
    // OpenMP: threads per parallel region, unless the program sets a number.
    // https://www.openmp.org/spec-html/6.1/openmpsu11.html
    "OMP_NUM_THREADS",
];

/// The environment a job is started with under the reserve rule: its
/// booking in `PACE_CORES`, and in each tool variable `existing` does not
/// set. `existing` looks a variable up in the environment the job would
/// otherwise inherit.
pub fn job_env(booking: u32, existing: impl Fn(&str) -> bool) -> Vec<(OsString, OsString)> {
    // A job is never told it may use no core at all: one that used none
    // (a sleep) still needs one to run.
    let n = booking.max(1);
    let mut env = vec![(OsString::from(CORES_ENV), OsString::from(n.to_string()))];
    for &name in TOOL_VARIABLES {
        if !existing(name) {
            env.push((name.into(), n.to_string().into()));
        }
    }
    env
}
