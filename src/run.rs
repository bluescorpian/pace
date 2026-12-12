//! Running a command under the scheduler: the bare-prefix form,
//! `pace [--mem SIZE] [--name NAME] [--priority CLASS] [--timeout DURATION]
//! [--] COMMAND...`.
//!
//! Fail-open: if anything about scheduling fails before the command starts,
//! the command runs unqueued and a `pace: warning:` line says why, every
//! time. Once the command has started, nothing the scheduler does can stop
//! it.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::capacity;
use crate::child::{self, JOB_ENV};
use crate::cpu::{self, CpuRule};
use crate::decide::{CpuWait, Decision, Waiting, decide};
use crate::duration;
use crate::estimate::{
    self, CoresEstimate, DurationEstimate, Limit, LimitFrom, MemEstimate, MemFrom,
};
use crate::guard::{self, Held, Verdict};
use crate::history::{self, Run};
use crate::identity::{Identity, Tier};
use crate::measure::{self, Tracker};
use crate::msg;
use crate::paths;
use crate::priority::{self, Class, PRIORITY_ENV};
use crate::record::{MemSource, Priority, ProcId, RULES, Record, State, now_ms};
use crate::settings::Settings;
use crate::size;
use crate::store::{Job, Locked, Store};
use crate::sys;

/// Environment form of `--timeout` (decision 24), which a session or a
/// worktree's environment can set; the flag wins.
pub const TIMEOUT_ENV: &str = "PACE_TIMEOUT";

/// `PACE=0` turns the tool off (decision 29): the command runs directly, as
/// if pace were not there. The repo shims (src/shim) and the Claude Code mod
/// (claude-code/) test the same exact value.
pub const OFF_ENV: &str = "PACE";

/// Whether `PACE=0` is set.
pub fn is_off() -> bool {
    std::env::var_os(OFF_ENV).is_some_and(|v| v == "0")
}

/// The exit status of a job stopped for passing its runtime limit, as
/// `timeout(1)` uses.
pub const TIMED_OUT: i32 = 124;

#[derive(Debug, Clone, PartialEq)]
pub struct RunOpts {
    /// The command and its arguments; never empty.
    pub command: Vec<OsString>,
    /// `--mem`, in bytes.
    pub mem: Option<u64>,
    /// `--name`: the key history knows the job by, in place of its command
    /// line.
    pub name: Option<String>,
    /// `--timeout`: the job's runtime limit; zero for none.
    pub timeout: Option<Duration>,
    /// `--priority`: the job's class.
    pub priority: Option<Priority>,
}

impl RunOpts {
    /// The job's identity, run from the current directory.
    pub fn identity(&self) -> Identity {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let command = self
            .command
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        Identity::new(command, self.name.clone(), &cwd)
    }

    /// `--timeout`, else `PACE_TIMEOUT`; a bad value of the latter is warned
    /// about and ignored.
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout.or_else(|| {
            let text = std::env::var(TIMEOUT_ENV)
                .ok()
                .filter(|t| !t.trim().is_empty())?;
            duration::parse(&text)
                .map_err(|err| msg::warn(format_args!("{TIMEOUT_ENV} ignored: {err}")))
                .ok()
        })
    }

    /// The job's class (decision 19): `--priority`, else `PACE_PRIORITY`,
    /// else the user's per-pattern defaults, else `normal`. A bad value of
    /// `PACE_PRIORITY` is warned about and ignored.
    pub fn class(&self, identity: &Identity, settings: &Settings) -> Class {
        let env = std::env::var(PRIORITY_ENV)
            .ok()
            .filter(|t| !t.trim().is_empty())
            .and_then(|text| {
                let class = Priority::parse(&text);
                if class.is_none() {
                    msg::warn(format_args!(
                        "{PRIORITY_ENV} ignored: `{text}` is not urgent, normal or bulk"
                    ));
                }
                class
            });
        priority::choose(self.priority, env, identity, &settings.priority)
    }
}

/// What history says about a job, worked out when it joins the queue.
pub struct Plan {
    pub identity: Identity,
    pub class: Class,
    pub mem: MemEstimate,
    pub cores: Option<CoresEstimate>,
    pub duration: Option<DurationEstimate>,
    pub limit: Limit,
}

impl Plan {
    /// Reads history under `locked` and works out the job's plan. History
    /// that cannot be read is warned about and the job treated as never
    /// seen: it never stops the command.
    pub fn make(locked: &Locked<'_>, opts: &RunOpts, settings: &Settings) -> Plan {
        let runs = history::load(locked).unwrap_or_else(|err| {
            msg::warn(format_args!("cannot read history ({err}); using defaults"));
            vec![]
        });
        let identity = opts.identity();
        let class = opts.class(&identity, settings);
        let mem = estimate::expected_mem(&runs, &identity, opts.mem, settings);
        let cores = estimate::typical_cores(&runs, &identity, settings);
        let duration = estimate::expected_duration(&runs, &identity, settings);
        let limit = estimate::runtime_limit(&runs, &identity, opts.timeout(), settings);
        Plan {
            identity,
            class,
            mem,
            cores,
            duration,
            limit,
        }
    }
}

impl Plan {
    /// Whether both the expected duration and the expected memory come from
    /// runs in this directory or another worktree of the repository.
    fn history_nearby(&self) -> bool {
        let near = |tier| matches!(tier, Tier::Dir | Tier::Repo);
        matches!(self.mem.from, MemFrom::History { tier, .. } if near(tier))
            && self.duration.is_some_and(|d| near(d.tier))
    }

    /// The record of a job with this plan joining the queue as `seq` at
    /// `now_ms`.
    pub fn record(&self, seq: u64, wrapper: ProcId, now_ms: u64) -> Record {
        let mem_source = match self.mem.from {
            MemFrom::Flag => MemSource::Flag,
            MemFrom::History { .. } => MemSource::History,
            MemFrom::Default => MemSource::Default,
        };
        Record {
            rules: RULES,
            seq,
            state: State::Waiting,
            priority: self.class.class,
            arrived_ms: now_ms,
            refreshed_ms: now_ms,
            started_ms: None,
            command: self.identity.command.clone(),
            cwd: self.identity.cwd.clone(),
            expected_mem: self.mem.bytes,
            mem_source: Some(mem_source),
            wrapper,
            root: None,
            measured_mem: None,
            runtime_limit_secs: self.limit.after.map(|d| d.as_secs().max(1)),
            expected_duration_ms: self
                .duration
                .map(|d| u64::try_from(d.duration.as_millis()).unwrap_or(u64::MAX)),
            history_nearby: Some(self.history_nearby()),
            typical_cores: self.cores.map(|c| c.cores),
            extra: Default::default(),
        }
    }
}

/// How `pace why` and the queue lines describe where an expected size came
/// from.
pub fn describe_mem(mem: &MemEstimate, settings: &Settings) -> String {
    match mem.from {
        MemFrom::Flag => "from --mem".into(),
        MemFrom::History { tier, runs } => format!(
            "the {}th percentile of the peaks of {runs} recent run{} {}",
            settings.mem_percentile,
            if runs == 1 { "" } else { "s" },
            tier.describe()
        ),
        MemFrom::Default => "the default for a job never seen".into(),
    }
}

/// How `pace why` describes a job's typical cores and what it books or
/// counts as under the CPU rule, on a machine of `cores` cores.
pub fn describe_cores(estimate: Option<&CoresEstimate>, cores: u32, settings: &Settings) -> String {
    let typical = match estimate {
        Some(c) if let Some(probe) = c.probe => format!(
            "{:.1}: of {} recent run{} {}, the newest kept nearly all the {} core{} it was \
             told busy, so it is given one more",
            c.cores,
            c.runs,
            if c.runs == 1 { "" } else { "s" },
            c.tier.describe(),
            probe - 1,
            if probe == 2 { "" } else { "s" },
        ),
        Some(c) => format!(
            "{:.1}, the mean of {} recent run{} {}",
            c.cores,
            c.runs,
            if c.runs == 1 { "" } else { "s" },
            c.tier.describe()
        ),
        None => "unknown: never seen".into(),
    };
    let books = cpu::booking(estimate.map(|c| c.cores), cores);
    match settings.cpu_rule {
        CpuRule::Reserve => format!("{typical}; books {books} of {cores} cores"),
        CpuRule::Live if estimate.is_none() => {
            format!("{typical}; counts as all {cores} cores while it starts up")
        }
        CpuRule::Live | CpuRule::Off => typical,
    }
}

/// How `pace why` describes a job's expected duration.
pub fn describe_duration(duration: Option<&DurationEstimate>) -> String {
    match duration {
        Some(d) => format!(
            "{}, the median of {} recent success{} {}",
            msg::duration(d.duration),
            d.runs,
            if d.runs == 1 { "" } else { "es" },
            d.tier.describe()
        ),
        None => "unknown: no recorded success, so it follows those with one in its class".into(),
    }
}

/// How `pace why` and the stop line describe where a runtime limit came from.
pub fn describe_limit(limit: &Limit, settings: &Settings) -> String {
    match limit.from {
        LimitFrom::Flag if limit.after.is_none() => "none (--timeout 0)".into(),
        LimitFrom::Flag => "set by --timeout or PACE_TIMEOUT".into(),
        LimitFrom::History {
            capped: true, tier, ..
        } => format!(
            "raised by runs stopped at their limit, up to the cap {}: the longer of {} and {}x \
             the longest recent success",
            tier.describe(),
            msg::duration(Duration::from_secs(settings.limit_ceiling_secs)),
            settings.limit_factor,
        ),
        LimitFrom::History {
            tier,
            longest,
            stopped,
            capped: false,
        } => format!(
            "{}x the longest recent {} {} ({}), at least {}",
            settings.limit_factor,
            if stopped {
                "run, one stopped at its limit,"
            } else {
                "success"
            },
            tier.describe(),
            msg::duration(longest),
            msg::duration(Duration::from_secs(settings.limit_floor_secs))
        ),
        LimitFrom::AfterStops { tier, longest } => format!(
            "{}x the longest recent run stopped at its limit {} ({}), at least the ceiling of {}",
            settings.limit_factor,
            tier.describe(),
            msg::duration(longest),
            msg::duration(Duration::from_secs(settings.limit_ceiling_secs))
        ),
        LimitFrom::Ceiling => "the ceiling for a command with no recorded run".into(),
    }
}

pub fn run(opts: RunOpts) -> ! {
    if is_off() {
        child::run_direct(&opts.command)
    }
    let failed = |err: String| -> ! {
        msg::warn(format_args!(
            "scheduling failed ({err}); running the command unqueued"
        ));
        child::run_direct(&opts.command)
    };
    let dir = paths::state_dir().unwrap_or_else(|err| failed(err));
    let store = Store::open(&dir).unwrap_or_else(|err| {
        failed(format!(
            "cannot use state directory {}: {err}",
            dir.display()
        ))
    });
    let (settings, warnings) = Settings::load(&dir);
    for warning in warnings {
        msg::warn(warning);
    }
    let queue = Queue {
        store: &store,
        settings: &settings,
        opts: &opts,
    };
    match queue.join() {
        Ok(Joined::Nested) => child::run_direct(&opts.command),
        Ok(Joined::Queued(job, queued)) => {
            let (record, plan) = *queued;
            queue.wait_and_run(job, record, plan)
        }
        Err(err) => failed(err.to_string()),
    }
}

enum Joined {
    /// A copy of the tool inside a live job: run there and record nothing.
    Nested,
    /// In the queue, as this job and record, with its plan.
    Queued(Job, Box<(Record, Plan)>),
}

struct Queue<'a> {
    store: &'a Store,
    settings: &'a Settings,
    opts: &'a RunOpts,
}

impl Queue<'_> {
    fn lock(&self) -> io::Result<Locked<'_>> {
        self.store.lock(self.settings.lock_timeout())
    }

    fn join(&self) -> io::Result<Joined> {
        let locked = self.lock()?;
        if self.nested(&locked)? {
            return Ok(Joined::Nested);
        }
        // Fail before joining if memory cannot be read at all.
        capacity::read().map_err(io::Error::other)?;
        child::install_handlers()?;
        let plan = Plan::make(&locked, self.opts, self.settings);
        let wrapper = sys::current()?;
        let now = now_ms();
        let (job, record) = locked.create(|seq| plan.record(seq, wrapper, now))?;
        Ok(Joined::Queued(job, Box::new((record, plan))))
    }

    /// Whether this copy runs inside a live job (decision 10): the job its
    /// environment names, or failing that one whose root is this process or
    /// an ancestor of it.
    fn nested(&self, locked: &Locked<'_>) -> io::Result<bool> {
        let marked = std::env::var(JOB_ENV)
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
        if let Some(seq) = marked
            && locked.find(seq, self.settings)?.is_some()
        {
            return Ok(true);
        }
        let roots: Vec<ProcId> = locked
            .entries(self.settings)?
            .into_iter()
            .filter_map(|e| e.record.root)
            .collect();
        if roots.is_empty() {
            return Ok(false);
        }
        // This process counts too: a root that execs the tool (`sh -c 'pace
        // ...'` runs its last command in place) makes the tool the root.
        let mut lineage = sys::ancestors();
        lineage.extend(sys::current().ok());
        Ok(lineage.iter().any(|p| roots.contains(p)))
    }

    /// Waits for admission, runs the command, leaves the queue and exits the
    /// way the command did.
    fn wait_and_run(&self, job: Job, mut record: Record, plan: Plan) -> ! {
        let (waited, reading, locked) = match self.wait_turn(&mut record) {
            Ok(admitted) => admitted,
            Err(Interrupted(signal)) => {
                self.leave(job);
                child::die_by(signal)
            }
            Err(Failed(err)) => {
                self.leave(job);
                msg::warn(format_args!(
                    "scheduling failed ({err}); running the command unqueued"
                ));
                child::run_direct(&self.opts.command)
            }
        };
        if let Some(waited) = waited {
            msg::say(format_args!(
                "job {} starting after {} in the queue",
                record.seq,
                msg::duration(waited)
            ));
        }
        // The record already says running (see `wait_turn`); the root is
        // added before the global lock is released: a nested copy that
        // cannot see its mark looks for the root among its ancestors, and
        // must find it there. If this write fails or never happens, the job
        // is still counted while its wrapper lives.
        let booking = self.booking(&record, reading);
        let setup = child::Setup {
            env: booking.map_or_else(Vec::new, |n| {
                cpu::job_env(n, |name| std::env::var_os(name).is_some())
            }),
            nice: self.settings.nice(),
        };
        let running = match child::spawn(&self.opts.command, job.seq(), &setup) {
            Ok(running) => running,
            Err(err) => {
                locked.remove(job);
                child::exit_spawn_error(&self.opts.command[0], &err)
            }
        };
        let root = match sys::process(running.pid()) {
            sys::Probe::Alive { start } => Some(ProcId {
                pid: running.pid(),
                start,
            }),
            _ => None,
        };
        if let Err(err) = locked.update(&mut record, |r| r.root = root) {
            msg::warn(format_args!(
                "could not record the job's root process ({err})"
            ));
        }
        drop(locked);
        let started = Instant::now();
        let (ended, supervised) = self.supervise(running, &record, &plan, started);
        let duration = started.elapsed();
        let measured = supervised.tracker.finish(duration, ended.totals);
        let (exit_code, signal) = match &ended.status {
            Ok(status) => child::exit_parts(status),
            Err(_) => (None, None),
        };
        let mut run = Run {
            ended_ms: now_ms(),
            id: plan.identity.clone(),
            duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            priority: Some(record.priority),
            wait_ms: record
                .started_ms
                .map(|started| started.saturating_sub(record.arrived_ms)),
            peak_mem: measured.peak_mem,
            mean_cores: measured.mean_cores,
            peak_cores: measured.peak_cores,
            told_cores: booking.filter(|&n| n < reading.cores),
            exit_code,
            signal,
            timed_out: Some(supervised.timed_out),
            expected_mem: Some(record.expected_mem),
        };
        match self.lock() {
            Ok(locked) => {
                // The class as it stands on disk: `pace bump` changes it in
                // the record, not in this copy.
                locked.reload(&mut record);
                run.priority = Some(record.priority);
                if let Err(err) = history::append(&locked, &run, self.settings) {
                    msg::warn(format_args!("could not record the run in history ({err})"));
                }
                locked.remove(job);
            }
            Err(err) => {
                msg::warn(format_args!("could not record the run in history ({err})"));
                drop(job);
            }
        }
        if supervised.timed_out {
            msg::say(format_args!(
                "job {} was stopped at its runtime limit; exiting {TIMED_OUT}",
                record.seq
            ));
            std::process::exit(TIMED_OUT);
        }
        match ended.status {
            Ok(status) => child::exit_like(status),
            Err(err) => {
                msg::say(format_args!("lost track of the command: {err}"));
                std::process::exit(1)
            }
        }
    }

    /// The cores the job is told it may use (decision 17), in `PACE_CORES`
    /// and the tool variables the caller has not set: under the reserve
    /// rule, its booking; None under the other rules, or when the machine's
    /// cores are unknown.
    fn booking(&self, record: &Record, reading: cpu::Reading) -> Option<u32> {
        (self.settings.cpu_rule == CpuRule::Reserve && reading.cores > 0)
            .then(|| cpu::booking(record.typical_cores, reading.cores))
    }

    /// Waits for the job while sampling its tree beside it, keeping the
    /// record's measured memory current and stopping the job at its runtime
    /// limit. The sampler is stopped before the child is reaped, so it never
    /// signals a pid that may have been reused.
    fn supervise(
        &self,
        running: child::Job,
        record: &Record,
        plan: &Plan,
        started: Instant,
    ) -> (child::Ended, measure::Supervised) {
        let monitor = &running.monitor();
        let fixed = std::env::var(measure::PEAK_ENV)
            .ok()
            .and_then(|text| size::parse(&text).ok());
        let (stop, stopped) = mpsc::channel::<()>();
        let mut live = record.clone();
        let seq = record.seq;
        let limit = plan.limit;
        std::thread::scope(|scope| {
            let sampler = scope.spawn(move || {
                measure::supervise(
                    monitor,
                    Tracker::new(fixed),
                    started,
                    self.settings.sample_interval(),
                    limit.after,
                    self.settings.stop_grace(),
                    stopped,
                    |mem| {
                        // A sample that cannot be written is replaced by the
                        // next; waiting long for the lock would delay the
                        // runtime limit.
                        if let Ok(locked) = self.store.lock(self.settings.poll_interval()) {
                            let now = now_ms();
                            let _ = locked.update(&mut live, |r| {
                                r.measured_mem = Some(mem);
                                r.refreshed_ms = now;
                            });
                        }
                    },
                    || {
                        let next = match limit.from {
                            LimitFrom::Flag | LimitFrom::History { capped: true, .. } => "",
                            _ => " The next run's limit allows for this one;",
                        };
                        msg::say(format_args!(
                            "job {seq} passed its runtime limit of {} ({}); stopping it.{next} \
                             --timeout DURATION or {TIMEOUT_ENV} sets the limit, and 0 turns it off.",
                            msg::duration(limit.after.unwrap_or_default()),
                            describe_limit(&limit, self.settings)
                        ))
                    },
                )
            });
            running.wait(|| {
                drop(stop);
                let supervised = sampler.join().unwrap_or_else(|_| measure::Supervised {
                    tracker: Tracker::new(fixed),
                    timed_out: false,
                });
                if supervised.timed_out {
                    // Whatever of the tree outlived its root.
                    monitor.stop(true);
                }
                supervised
            })
        })
    }

    /// Polls until the job may start, then marks `record` as running, on
    /// disk too, before anything is spawned: a record still saying waiting
    /// would be skipped as a stale waiter, its memory uncounted, if the
    /// wrapper died or a write failed after the spawn. Returns how long it
    /// waited (None if it started at once), the CPU reading it was admitted
    /// on, and the global lock, still held so that the caller records the
    /// root under the same lock as the decision.
    #[allow(clippy::type_complexity)]
    fn wait_turn(
        &self,
        record: &mut Record,
    ) -> Result<(Option<Duration>, cpu::Reading, Locked<'_>), Stop> {
        let began = Instant::now();
        let mut meter = cpu::Meter::default();
        let mut next_notice: Option<Instant> = None;
        // When the guards began holding this job while nothing else ran
        // (decision 12a).
        let mut lone_held_since: Option<u64> = None;
        // Since when the global lock has stayed out of reach, if it has.
        let mut locked_out_since: Option<Instant> = None;
        loop {
            // Outside the global lock: measuring CPU use can take a moment.
            let reading = cpu::read(self.settings, &mut meter);
            // Already queued, so a lock that stays taken is waited out
            // (`lock_give_up_secs`): giving up here would run the command
            // unqueued when the machine is busiest.
            let locked = match self.lock() {
                Ok(locked) => {
                    locked_out_since = None;
                    locked
                }
                Err(err) if err.kind() == io::ErrorKind::TimedOut => {
                    let since = *locked_out_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= self.settings.lock_give_up() {
                        return Err(Failed(err));
                    }
                    self.sleep()?;
                    continue;
                }
                Err(err) => return Err(Failed(err)),
            };
            // Take in what `pace bump` changed since the last poll.
            locked.reload(record);
            let records: Vec<Record> = locked
                .entries(self.settings)?
                .into_iter()
                .map(|e| e.record)
                .collect();
            let capacity = capacity::read().map_err(io::Error::other)?;
            let now = now_ms();
            let why = match decide(&records, record, capacity, reading, now, self.settings) {
                Decision::Wait(waiting) => {
                    lone_held_since = None;
                    Some(Why::Memory(waiting))
                }
                Decision::Start => {
                    let pressure = capacity::pressure();
                    let verdict = guard::check(
                        &records,
                        record,
                        capacity,
                        pressure,
                        now,
                        lone_held_since,
                        self.settings,
                    );
                    match verdict {
                        Verdict::Pass => None,
                        Verdict::Overridden(held) => {
                            msg::warn(format_args!(
                                "job {} starting although {}: nothing else is running and it has \
                                 been held for {}",
                                record.seq,
                                describe_held(&held),
                                msg::duration(Duration::from_secs(self.settings.lone_hold_secs))
                            ));
                            None
                        }
                        Verdict::Hold(held) => {
                            if guard::alone(&records, record) {
                                lone_held_since.get_or_insert(now);
                            } else {
                                lone_held_since = None;
                            }
                            Some(Why::Guard(held))
                        }
                    }
                }
            };
            match why {
                None => {
                    locked.update(record, |r| {
                        r.state = State::Running;
                        r.started_ms = Some(now);
                        r.refreshed_ms = now;
                    })?;
                    return Ok((next_notice.map(|_| began.elapsed()), reading, locked));
                }
                Some(why) => {
                    // The heartbeat, only as often as it is needed: each
                    // write under the lock can stall on a busy disk.
                    let refresh_ms =
                        u64::try_from(self.settings.refresh().as_millis()).unwrap_or(u64::MAX);
                    if now.saturating_sub(record.refreshed_ms) >= refresh_ms {
                        locked.update(record, |r| r.refreshed_ms = now)?;
                    }
                    drop(locked);
                    match next_notice {
                        None => self.announce(record.seq, &why, None),
                        Some(at) if Instant::now() >= at => {
                            self.announce(record.seq, &why, Some(began.elapsed()))
                        }
                        Some(_) => {}
                    }
                    if next_notice.is_none_or(|at| Instant::now() >= at) {
                        next_notice = Some(Instant::now() + self.settings.notice_interval());
                    }
                }
            }
            self.sleep()?;
        }
    }

    /// Sleeps one poll interval, waking early for a termination signal.
    fn sleep(&self) -> Result<(), Stop> {
        let until = Instant::now() + self.settings.poll_interval();
        loop {
            if let Some(signal) = child::pending_signal() {
                return Err(Interrupted(signal));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }

    /// The queue line (decision 28): what the job waits for, and that it
    /// will start by itself.
    fn announce(&self, seq: u64, why: &Why, waited: Option<Duration>) {
        let state = match waited {
            None => format!("queued as job {seq}"),
            Some(waited) => format!("job {seq} still queued after {}", msg::duration(waited)),
        };
        msg::say(format_args!(
            "{state}: {}. It starts by itself; do not run this command again.",
            why.describe()
        ));
    }

    /// Leaves the queue. If the global lock cannot be had, dropping the job
    /// still releases its lock, and peers remove the record.
    fn leave(&self, job: Job) {
        match self.lock() {
            Ok(locked) => locked.remove(job),
            Err(_) => drop(job),
        }
    }
}

enum Stop {
    Interrupted(i32),
    Failed(io::Error),
}
use Stop::{Failed, Interrupted};

impl From<io::Error> for Stop {
    fn from(err: io::Error) -> Stop {
        Failed(err)
    }
}

/// Why a job waits: the memory reservation, or a guard.
pub enum Why {
    Memory(Waiting),
    Guard(Held),
}

impl Why {
    pub fn describe(&self) -> String {
        match self {
            Why::Memory(Waiting {
                starved: Some(starved),
                ahead,
                ..
            }) => format!(
                "fits, but would delay job {starved}, which has waited past the starvation limit{}",
                match ahead {
                    0 => String::new(),
                    1 => "; 1 job ahead".to_string(),
                    n => format!("; {n} jobs ahead"),
                }
            ),
            Why::Memory(Waiting {
                cpu: Some(cpu),
                running,
                ahead,
                ..
            }) => {
                let running = match running {
                    1 => "1 running job".to_string(),
                    n => format!("{n} running jobs"),
                };
                let ahead = match ahead {
                    0 => String::new(),
                    1 => ", 1 job ahead".to_string(),
                    n => format!(", {n} jobs ahead"),
                };
                match cpu {
                    CpuWait::Reserve { need, free, cores } => format!(
                        "books {need:.0} of {cores} cores, {:.0} free after {running}{ahead}",
                        free.max(0.0)
                    ),
                    CpuWait::Live {
                        busy,
                        counted,
                        line,
                    } => format!(
                        "CPU use is {busy:.1} cores, {counted:.1} counting jobs that have just \
                         started{ahead}, and starts wait while it is at or over {line:.1}"
                    ),
                }
            }
            Why::Memory(why) => {
                let running = match why.running {
                    1 => "1 running job".to_string(),
                    n => format!("{n} running jobs"),
                };
                let ahead = match why.ahead {
                    0 => String::new(),
                    1 => ", 1 job ahead".to_string(),
                    n => format!(", {n} jobs ahead"),
                };
                format!(
                    "needs {}, {} free after {running}{ahead}",
                    size::format(why.need),
                    size::format_signed(why.free),
                )
            }
            Why::Guard(held) => describe_held(held),
        }
    }
}

/// A guard's hold, with its numbers.
pub fn describe_held(held: &Held) -> String {
    match held {
        Held::Pressure {
            pct,
            threshold,
            available,
            floor,
        } => format!(
            "memory pressure is {pct:.1}% (blocking from {threshold}%) with {} available, under \
             the floor of {}",
            size::format(*available),
            size::format(*floor)
        ),
        Held::ColdSpacing { ago, spacing } => format!(
            "a job never seen before started {} ago, and such starts are {} apart",
            msg::duration(*ago),
            msg::duration(*spacing)
        ),
    }
}
