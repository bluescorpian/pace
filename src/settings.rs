//! Tunable numbers, each a documented setting with its starting value.
//!
//! Settings are read from `config.toml` in the state directory (see
//! [`crate::paths`]). The file is optional and every key in it is optional;
//! a missing key keeps its starting value. It lives beside the state rather
//! than in a separate config directory so that one `PACE_DIR` moves both:
//! peers that share a queue then also share the rules they apply to it.
//!
//! To add a setting: add a field here with a doc comment saying what it does
//! and why it starts where it does, and give it a value in `Default`.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cpu::CpuRule;
use crate::priority::Pattern;
use crate::record::Priority;
use crate::size::ByteSize;

/// The settings file's name inside the state directory.
pub const FILE_NAME: &str = "config.toml";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Memory a job is expected to need when nothing better is known: no
    /// `--mem` and no usable history (decision 11). Starting value
    /// 4 GiB, deliberately on the high side: single type-check and test
    /// processes of 2.6 to 3.7 GB were what the kernel killed on Harry's
    /// machines, and vitest suites with their database peak at 3.5 to 4.5 GB
    /// (docs/design/research/system-metrics.md, Q3 and Q5).
    pub default_mem: ByteSize,

    /// How often a waiting job re-reads the queue and decides whether it may
    /// start, in milliseconds. Starting value 1000: decision 5 accepts about a
    /// second of admission latency in exchange for having no daemon.
    pub poll_interval_ms: u64,

    /// A waiting job that has not refreshed its record for this many seconds
    /// is skipped when others decide, so a stopped waiter (for example one
    /// suspended with Ctrl-Z) cannot hold the queue. Starting value 30.
    pub stale_after_secs: u64,

    /// How often a waiting job refreshes its record (the heartbeat
    /// `stale_after_secs` reads), in seconds; keep it well under
    /// `stale_after_secs`. Every refresh is a write and a rename under the
    /// global lock, and on a disk saturated by builds each can take seconds:
    /// 34 waiters refreshing every poll kept the lock out of reach for 10 s
    /// at a time (seen in the public benchmark, `bench/`). Starting value 10: a third of
    /// `stale_after_secs`, so a live waiter missing a refresh or two is not
    /// taken for stopped.
    pub refresh_secs: u64,

    /// How often a waiting job repeats its "still queued" line on stderr, in
    /// seconds. Starting value 60: often enough that an agent polling a
    /// backgrounded command's output sees the job is alive, rare enough that
    /// a long wait stays readable.
    pub notice_interval_secs: u64,

    /// How long to wait for the global lock, in seconds, before a job not yet
    /// in the queue gives up and runs its command unqueued. The lock is held
    /// only while deciding, but a decision's writes can stall that long on a
    /// disk saturated by builds, so a job already queued does not give up
    /// here: it retries until `lock_give_up_secs`. Starting value 10.
    pub lock_timeout_secs: u64,

    /// How long, in seconds, a job already in the queue goes on retrying the
    /// global lock before it runs its command unqueued. A queued job that
    /// gives up runs exactly when the machine is busiest, so this is far
    /// longer than `lock_timeout_secs`; it exists for a peer that hangs
    /// while holding the lock. Starting value 120.
    pub lock_give_up_secs: u64,

    /// How long, in seconds, a job whose wrapper is gone goes on being
    /// counted while every check of its root process is inconclusive (the OS
    /// will not say whether that pid still runs, or with what start time).
    /// The root was the user's own process, which the user can query; an
    /// answer that stays inconclusive most likely means the pid now belongs
    /// to someone else's process, and counting it would pin the job's memory
    /// until the pid is freed, perhaps until reboot. Starting value 60:
    /// dozens of peer checks, enough to ride out a transient failure.
    pub unknown_root_grace_secs: u64,

    /// How many recent runs history keeps per command (decision 14), and so
    /// how many the estimates draw on. Starting value 20: enough for the 90th
    /// percentile to mean something, few enough that an estimate follows a
    /// command whose memory has changed within a few days of work.
    pub history_runs: usize,

    /// How many runs history keeps in all, across every command; the oldest
    /// go first. History is read whenever a job joins the queue, so this
    /// bounds that read. Starting value 5000: about two megabytes.
    pub history_total_runs: usize,

    /// The percentile of recent peaks a job is expected to need (decision
    /// 11), from 1 to 100. Starting value 90: covers a command whose memory
    /// varies from run to run without letting one outlier hold it back.
    pub mem_percentile: u32,

    /// A run that fails within this many seconds teaches nothing about the
    /// command (decision 14): it is recorded but feeds no estimate, since a
    /// fast failure (a typo, a missing dependency) never reached the work
    /// whose memory and length are being learned. Starting value 30.
    pub fast_failure_secs: u64,

    /// How often a running job's process tree is measured, in milliseconds
    /// (decision 15). Each sample reads every process's entry once. Starting
    /// value 1000: a spike shorter than this can be missed, but the largest
    /// single process's own peak, which the OS keeps, is counted as well.
    pub sample_interval_ms: u64,

    /// Memory pressure, as the share of the last ten seconds in which some
    /// task stalled waiting for memory (Linux PSI `some avg10`, in percent),
    /// at or above which starts are blocked, but only while available memory
    /// is also under `pressure_floor_pct` (decision 12). Starting value 10:
    /// on Harry's laptop pressure above 10 % covered about three hours in
    /// three weeks, and every kill and freeze went through it
    /// (docs/design/research/system-metrics.md). No reading on macOS and
    /// Windows, so this guard does not act there.
    pub pressure_pct: f64,

    /// Available memory, in percent of physical memory, below which memory
    /// pressure blocks starts (decision 12). Pressure alone can come from a
    /// burst that reclaim will settle; with this much memory still available
    /// a job that fits its reservation is let through. Starting value 15.
    pub pressure_floor_pct: f64,

    /// Seconds between starts of jobs never seen before (decision 12). Their
    /// memory is a guess and a new job's measured memory takes a while to
    /// grow, so several starting at once could all fit on paper and then
    /// overrun together. Starting value 15.
    pub cold_spacing_secs: u64,

    /// How long a guard may hold a job that has nothing else running, in
    /// seconds, before it starts anyway with a warning (decision 12a), so
    /// that pressure from outside the queue cannot stop work for good.
    /// Starting value 300.
    pub lone_hold_secs: u64,

    /// A job is stopped once it has run this many times longer than its
    /// command's longest recorded success, or than its longest run stopped
    /// at a limit (decision 24; see `estimate::runtime_limit`). Starting
    /// value 5:
    /// a command's length varies with the machine's load and with what
    /// changed, and stopping a run that would have passed costs a whole
    /// rerun.
    pub limit_factor: f64,

    /// The shortest runtime limit history can set, in seconds, so that a
    /// command that usually takes seconds is not stopped by a slow run on a
    /// loaded machine. Starting value 600.
    pub limit_floor_secs: u64,

    /// The runtime limit, in seconds, of a command with no recorded success
    /// in this repository (decision 24): generous, since nothing is known
    /// about it. Starting value 10800 (three hours). Each run stopped at it
    /// raises the next limit `limit_factor`-fold; for a command with a
    /// recorded success, stops raise it no further than this or
    /// `limit_factor` times that success, whichever is longer (see
    /// `estimate::runtime_limit`). `--timeout` sets one directly.
    pub limit_ceiling_secs: u64,

    /// When a job is stopped for passing its runtime limit, how long its
    /// processes have between the polite signal and the kill, in seconds.
    /// Windows has no polite signal for a process tree, so it kills at once.
    /// Starting value 10.
    pub stop_grace_secs: u64,

    /// A waiting job rises one priority class for every this many seconds it
    /// has waited since it arrived, up to `urgent` (decision 21), so that
    /// `bulk` work is not held back for good by a stream of `normal` work.
    /// Counted from arrival even after `pace bump`: a job lowered by hand
    /// keeps the rise it has earned. 0 turns aging off. Starting value 600.
    pub aging_secs: u64,

    /// A job that has waited this many seconds since it arrived goes to the
    /// head of the order whatever its class or length, and another job starts
    /// only if it cannot delay it (decision 22), so that a large job cannot
    /// be passed by smaller ones for ever. 0 turns the limit off. Starting
    /// value 1800: twice the median wait an earlier per-repository
    /// first-in-first-out gate queue recorded (docs/design/research/session-workload.md).
    pub starvation_secs: u64,

    /// A job whose recorded runs in its directory or repository show it this
    /// short (the median of its recent successes, in seconds) and no larger
    /// than `fast_lane_mem` starts ahead of the queue (decision 23); memory
    /// reservation and the guards still apply. Runs of the same program
    /// elsewhere do not qualify it (see [`crate::order::fast_lane`]). Starting value 60: narrowed gates typically take 20 to 60 s,
    /// and those were what waited behind hour-long runs
    /// (docs/design/research/existing-queues.md).
    pub fast_lane_secs: u64,

    /// The largest expected memory, from recorded runs, of a job in the fast
    /// lane (see `fast_lane_secs`). Starting value 1 GiB: a quarter of the
    /// default guess, small enough that letting such jobs past costs a large
    /// one little.
    pub fast_lane_mem: ByteSize,

    /// Per-pattern default priority classes (decision 19), tried in order;
    /// see [`crate::priority`] for the pattern syntax. `--priority` and
    /// `PACE_PRIORITY` take precedence. Starting value: none.
    pub priority: Vec<Pattern>,

    /// Which rule holds starts for CPU (decision 16): `reserve`, `live` or
    /// `off`. Under `reserve` each job books the mean cores its recent runs
    /// used, rounded up (a job never seen books every core; one whose newest
    /// run was held by its cores, one more: `cpu_capped_pct`), and a job
    /// starts only if its booking fits beside the others'. Under `live` a
    /// job starts while measured CPU use, counting jobs started in the last
    /// `cpu_settle_secs` at their typical size, is under `cpu_line_pct`.
    /// `off` leaves CPU out and admits by memory alone. Starting value
    /// `reserve` (decision 16), until the replay on Harry's
    /// desktop (examples/replay.rs) shows him both and he sets the default.
    pub cpu_rule: CpuRule,

    /// Under the reserve rule, the share of the cores a job was told, in
    /// percent, that its mean use must reach for the run to count as held
    /// by them (see `estimate::typical_cores`). When a job's newest run was
    /// held, its next booking is at least one core more than it was told:
    /// a job told N cores that honours it cannot use more, so without this
    /// its booking could only hold or fall, and one run slowed by load from
    /// outside the queue would lower it for good. Starting value 90: a fully
    /// parallel job's mean is pulled a little under its cores by starting
    /// up and by its last stragglers, while one well under what it was
    /// given was not short of cores. Erring low books one core more than
    /// needed for one run.
    pub cpu_capped_pct: f64,

    /// Under the live rule, the line measured CPU use must be under for a
    /// job to start, in percent of the machine's cores. Starting value 80:
    /// headroom for the person at the machine and for jobs that burst above
    /// their mean, which a reading taken over a second does not see.
    pub cpu_line_pct: f64,

    /// Under the live rule, for how many seconds after its start a job is
    /// counted at its typical size on top of the measured reading, since its
    /// own use does not show in that reading yet: a reading spans the last
    /// poll, and a job spends its first seconds starting up (loading a
    /// runtime, resolving dependencies) before its workers spin up.
    /// Starting value 10.
    pub cpu_settle_secs: u64,

    /// The shortest span, in milliseconds, over which the machine's CPU use
    /// is measured when no earlier reading is at hand (a job's first poll,
    /// `pace why`): use is the share of time the cores were busy between two
    /// readings, and a span much shorter than this is mostly noise.
    /// Starting value 250.
    pub cpu_window_ms: u64,

    /// Whether jobs run at lowered CPU priority (decision 18), so that the
    /// person at the machine, and whatever runs outside the tool, keep
    /// their share when jobs fill every core. On Unix the job's root is
    /// given the nice value `nice_level`, which its processes inherit; on
    /// Windows it is started in the below-normal priority class, which its
    /// children inherit. Starting value true.
    pub lower_priority: bool,

    /// The nice value jobs run at on Unix when `lower_priority` is on, from
    /// 1 (barely lowered) to 19 (lowest). Starting value 10, the increment
    /// nice(1) applies when given none. Windows has one below-normal class
    /// and ignores this.
    pub nice_level: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            default_mem: ByteSize(4 << 30),
            poll_interval_ms: 1000,
            stale_after_secs: 30,
            refresh_secs: 10,
            notice_interval_secs: 60,
            lock_timeout_secs: 10,
            lock_give_up_secs: 120,
            unknown_root_grace_secs: 60,
            history_runs: 20,
            history_total_runs: 5000,
            mem_percentile: 90,
            fast_failure_secs: 30,
            sample_interval_ms: 1000,
            pressure_pct: 10.0,
            pressure_floor_pct: 15.0,
            cold_spacing_secs: 15,
            lone_hold_secs: 300,
            limit_factor: 5.0,
            limit_floor_secs: 600,
            limit_ceiling_secs: 3 * 3600,
            stop_grace_secs: 10,
            aging_secs: 600,
            starvation_secs: 1800,
            fast_lane_secs: 60,
            fast_lane_mem: ByteSize(1 << 30),
            priority: vec![],
            cpu_rule: CpuRule::Reserve,
            cpu_capped_pct: 90.0,
            cpu_line_pct: 80.0,
            cpu_settle_secs: 10,
            cpu_window_ms: 250,
            lower_priority: true,
            nice_level: 10,
        }
    }
}

impl Settings {
    pub fn poll_interval(&self) -> Duration {
        Duration::from_millis(self.poll_interval_ms.max(10))
    }

    pub fn stale_after(&self) -> Duration {
        Duration::from_secs(self.stale_after_secs)
    }

    pub fn notice_interval(&self) -> Duration {
        Duration::from_secs(self.notice_interval_secs.max(1))
    }

    pub fn lock_timeout(&self) -> Duration {
        Duration::from_secs(self.lock_timeout_secs)
    }

    pub fn lock_give_up(&self) -> Duration {
        Duration::from_secs(self.lock_give_up_secs)
    }

    pub fn refresh(&self) -> Duration {
        Duration::from_secs(self.refresh_secs)
    }

    pub fn unknown_root_grace(&self) -> Duration {
        Duration::from_secs(self.unknown_root_grace_secs)
    }

    pub fn sample_interval(&self) -> Duration {
        Duration::from_millis(self.sample_interval_ms.max(10))
    }

    pub fn stop_grace(&self) -> Duration {
        Duration::from_secs(self.stop_grace_secs)
    }

    pub fn cpu_window(&self) -> Duration {
        Duration::from_millis(self.cpu_window_ms.max(10))
    }

    /// The nice value jobs start at; None: they run at normal priority.
    pub fn nice(&self) -> Option<i32> {
        self.lower_priority.then(|| self.nice_level.clamp(1, 19))
    }

    /// None: aging is off.
    pub fn aging(&self) -> Option<Duration> {
        (self.aging_secs > 0).then(|| Duration::from_secs(self.aging_secs))
    }

    /// None: there is no starvation limit.
    pub fn starvation(&self) -> Option<Duration> {
        (self.starvation_secs > 0).then(|| Duration::from_secs(self.starvation_secs))
    }

    /// Reads the settings file in `dir`. A missing file gives the starting
    /// values. Problems with the file never stop a command: they come back as
    /// warnings, alongside the starting values for whatever could not be read.
    pub fn load(dir: &Path) -> (Settings, Vec<String>) {
        let path = dir.join(FILE_NAME);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text, &path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Settings::default(), vec![]),
            Err(err) => (
                Settings::default(),
                vec![format!(
                    "cannot read {}: {err}; using starting values",
                    path.display()
                )],
            ),
        }
    }

    fn parse(text: &str, path: &Path) -> (Settings, Vec<String>) {
        let mut warnings = vec![];
        let table: toml::Table = match toml::from_str(text) {
            Ok(table) => table,
            Err(err) => {
                let msg = format!(
                    "{} is not valid TOML ({err}); using starting values",
                    path.display()
                );
                return (Settings::default(), vec![msg]);
            }
        };
        // A key this version does not know is reported, not fatal: it may be
        // a typo, or a setting from a newer version sharing this directory.
        let known = toml::Table::try_from(Settings::default()).unwrap_or_default();
        for key in table.keys().filter(|key| !known.contains_key(*key)) {
            warnings.push(format!(
                "{}: unknown setting `{key}` ignored",
                path.display()
            ));
        }
        let settings = match table.try_into::<Settings>() {
            Ok(settings) => settings,
            Err(err) => {
                warnings.push(format!("{}: {err}; using starting values", path.display()));
                Settings::default()
            }
        };
        for pattern in settings
            .priority
            .iter()
            .filter(|p| p.class == Priority::Unknown)
        {
            warnings.push(format!(
                "{}: the priority pattern `{}` names no class this version knows (urgent, \
                 normal or bulk); ignored",
                path.display(),
                pattern.pattern
            ));
        }
        (settings, warnings)
    }
}
