//! Running a command under the scheduler: the bare-prefix form,
//! `pace [--mem SIZE] [--] COMMAND...`.
//!
//! Fail-open: if anything about scheduling fails before the command starts,
//! the command runs unqueued and a `pace: warning:` line says why, every
//! time. Once the command has started, nothing the scheduler does can stop
//! it.

use std::ffi::OsString;
use std::io;
use std::time::{Duration, Instant};

use crate::capacity;
use crate::child::{self, JOB_ENV};
use crate::decide::{Decision, Waiting, decide};
use crate::msg;
use crate::paths;
use crate::record::{MemSource, Priority, ProcId, RULES, Record, State, now_ms};
use crate::settings::Settings;
use crate::size;
use crate::store::{Job, Locked, Store};
use crate::sys;

pub struct RunOpts {
    /// The command and its arguments; never empty.
    pub command: Vec<OsString>,
    /// `--mem`, in bytes.
    pub mem: Option<u64>,
}

pub fn run(opts: RunOpts) -> ! {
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
        Ok(Joined::Queued(job, record)) => queue.wait_and_run(job, record),
        Err(err) => failed(err.to_string()),
    }
}

enum Joined {
    /// A copy of the tool inside a live job: run there and record nothing.
    Nested,
    /// In the queue, as this job and record.
    Queued(Job, Record),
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
        let (expected_mem, mem_source) = match self.opts.mem {
            Some(mem) => (mem, MemSource::Flag),
            None => (self.settings.default_mem.0, MemSource::Default),
        };
        let wrapper = sys::current()?;
        let cwd = std::env::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        let now = now_ms();
        let (job, record) = locked.create(|seq| Record {
            rules: RULES,
            seq,
            state: State::Waiting,
            priority: Priority::Normal,
            arrived_ms: now,
            refreshed_ms: now,
            started_ms: None,
            command: self
                .opts
                .command
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            cwd,
            expected_mem,
            mem_source: Some(mem_source),
            wrapper,
            root: None,
            measured_mem: None,
            runtime_limit_secs: None,
        })?;
        Ok(Joined::Queued(job, record))
    }

    /// Whether this copy runs inside a live job (decision 10): the job its
    /// environment names, or failing that one whose root is this process or
    /// an ancestor of it.
    fn nested(&self, locked: &Locked<'_>) -> io::Result<bool> {
        let marked = std::env::var(JOB_ENV)
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
        if let Some(seq) = marked
            && locked.find(seq)?.is_some()
        {
            return Ok(true);
        }
        let roots: Vec<ProcId> = locked
            .entries(self.settings.default_mem.0)?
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
    fn wait_and_run(&self, job: Job, mut record: Record) -> ! {
        let (waited, locked) = match self.wait_turn(&mut record) {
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
        let running = match child::spawn(&self.opts.command, job.seq()) {
            Ok(running) => running,
            Err(err) => {
                locked.remove(job);
                child::exit_spawn_error(&self.opts.command[0], &err)
            }
        };
        if let sys::Probe::Alive { start } = sys::process(running.pid()) {
            record.root = Some(ProcId {
                pid: running.pid(),
                start,
            });
        }
        if let Err(err) = locked.write(&record) {
            msg::warn(format_args!(
                "could not record the job's root process ({err})"
            ));
        }
        drop(locked);
        let status = running.wait();
        self.leave(job);
        match status {
            Ok(status) => child::exit_like(status),
            Err(err) => {
                msg::say(format_args!("lost track of the command: {err}"));
                std::process::exit(1)
            }
        }
    }

    /// Polls until the job may start, then marks `record` as running, on
    /// disk too, before anything is spawned: a record still saying waiting
    /// would be skipped as a stale waiter, its memory uncounted, if the
    /// wrapper died or a write failed after the spawn. Returns how long it
    /// waited (None if it started at once) and the global lock, still held so
    /// that the caller records the root under the same lock as the decision.
    fn wait_turn(&self, record: &mut Record) -> Result<(Option<Duration>, Locked<'_>), Stop> {
        let began = Instant::now();
        let mut next_notice: Option<Instant> = None;
        loop {
            let locked = self.lock()?;
            let records: Vec<Record> = locked
                .entries(self.settings.default_mem.0)?
                .into_iter()
                .map(|e| e.record)
                .collect();
            let capacity = capacity::read().map_err(io::Error::other)?;
            let now = now_ms();
            match decide(&records, record, capacity, now, self.settings.stale_after()) {
                Decision::Start => {
                    record.state = State::Running;
                    record.started_ms = Some(now);
                    record.refreshed_ms = now;
                    locked.write(record)?;
                    return Ok((next_notice.map(|_| began.elapsed()), locked));
                }
                Decision::Wait(why) => {
                    record.refreshed_ms = now;
                    locked.write(record)?;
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
    fn announce(&self, seq: u64, why: &Waiting, waited: Option<Duration>) {
        let running = match why.running {
            1 => "1 running job".to_string(),
            n => format!("{n} running jobs"),
        };
        let ahead = match why.ahead {
            0 => String::new(),
            1 => ", 1 job ahead".to_string(),
            n => format!(", {n} jobs ahead"),
        };
        let state = match waited {
            None => format!("queued as job {seq}"),
            Some(waited) => format!("job {seq} still queued after {}", msg::duration(waited)),
        };
        msg::say(format_args!(
            "{state}: needs {}, {} free after {running}{ahead}. It starts by itself when memory \
             allows; do not run this command again.",
            size::format(why.need),
            size::format_signed(why.free),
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
