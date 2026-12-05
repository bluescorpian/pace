//! Running the command: as a supervised job, or directly.
//!
//! A supervised job's process tree is tied to its wrapper where the OS
//! allows (decision 9):
//!
//! - Unix: unless the wrapper is in the foreground of a terminal, the child
//!   leads a process group of its own, and the termination signals the
//!   wrapper receives (INT, TERM, HUP, QUIT) are passed to the whole group.
//!   In a terminal's foreground the child stays in the wrapper's group, so
//!   the terminal's own Ctrl-C and Ctrl-Z reach the tree and job control
//!   keeps working; only TERM, which is aimed at the wrapper alone, is
//!   passed on, to the child. A SIGKILLed wrapper cannot pass anything on:
//!   the tree outlives it, and peers count it until its root exits.
//!
//!   Known gap: the choice is made once, at spawn. `pace cmd &` in an
//!   interactive shell starts in the background, so the child gets its own
//!   group; a later `fg` hands the terminal to the wrapper's group only, and
//!   a child that then reads the terminal is stopped (SIGTTIN) and stays
//!   stopped, with the wrapper waiting on it. Ctrl-C still ends it: the
//!   wrapper passes the signal to the child's group and then continues the
//!   group, since a stopped process would hold the signal until continued.
//!   Not fixed: following the terminal would mean moving the child's group
//!   into the foreground on every `fg` and relaying Ctrl-Z back to the
//!   shell, a job-control proxy; sharing the group whenever stdin is a
//!   terminal would lose the tree kill for background jobs.
//! - Windows: the wrapper puts itself in a job object that kills every
//!   process in it when the last handle closes, then starts the child, which
//!   inherits the job. If the wrapper dies, however it dies, the tree dies
//!   with it. On a normal exit the wrapper lifts that limit first, so
//!   processes the command meant to leave behind survive as they would
//!   without the tool.
//!
//! Either way the wrapper ends the way its child did: same exit code, or on
//! Unix the same signal.
//!
//! While the job runs, a [`Monitor`] measures its tree and can stop it (the
//! runtime limit, decision 24):
//!
//! - Unix: the tree is read from the OS's process table (`sys::tree`). It is
//!   stopped with SIGTERM and, after a grace period, SIGKILL, sent to the
//!   child's process group when it leads one, else to each process of the
//!   tree as last read.
//! - Windows: the tree is the job object. The wrapper is in that job too,
//!   so the job cannot be terminated as a whole without killing the
//!   wrapper; every other process in it is terminated instead, in passes until
//!   none is left.

use std::ffi::OsString;
use std::io;
use std::process::{Child, Command, ExitStatus};

use std::time::Duration;

use crate::msg;
use crate::sys::TreeUsage;

#[cfg(unix)]
#[path = "child/unix.rs"]
mod os;
#[cfg(windows)]
#[path = "child/windows.rs"]
mod os;

/// Environment variable through which a job marks its child, so that a
/// nested copy of the tool runs inside the outer job (decision 10).
pub const JOB_ENV: &str = "PACE_JOB";

/// Prepares for supervising a job. Call before joining the queue, so that a
/// termination signal while waiting is caught (see [`pending_signal`]).
pub fn install_handlers() -> io::Result<()> {
    os::install_handlers()
}

/// A termination signal that arrived while no child was running, if any.
/// The caller leaves the queue and then calls [`die_by`] with it.
pub fn pending_signal() -> Option<i32> {
    os::pending_signal()
}

/// Ends the process as if `signal` had killed it.
pub fn die_by(signal: i32) -> ! {
    os::die_by(signal)
}

pub struct Job {
    child: Child,
    os: os::JobState,
}

/// How a job's root is started beyond its command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Setup {
    /// Variables added to the environment it inherits.
    pub env: Vec<(OsString, OsString)>,
    /// Run it at lowered CPU priority (decision 18): on Unix at this nice
    /// value, which its processes inherit; on Windows in the below-normal
    /// priority class, which its children inherit, whatever the value.
    /// Never raised: a caller already at or below it keeps its own.
    /// None: normal priority.
    pub nice: Option<i32>,
}

/// Starts `command` as job `seq`.
pub fn spawn(command: &[OsString], seq: u64, setup: &Setup) -> io::Result<Job> {
    let mut cmd = Command::new(os::resolve(&command[0]));
    cmd.args(&command[1..])
        .envs(setup.env.iter().map(|(k, v)| (k, v)))
        .env(JOB_ENV, seq.to_string());
    if let Some(nice) = setup.nice {
        os::lower_priority(&mut cmd, nice);
    }
    let (child, os) = os::spawn(cmd)?;
    Ok(Job { child, os })
}

/// Measures a running job's process tree and stops it. Valid until the
/// job's `before_reap` step (see [`Job::wait`]) returns; it must not be used
/// after that, when the child's pid may be reused.
pub struct Monitor(os::Monitor);

impl Monitor {
    /// The tree's usage now.
    pub fn sample(&self) -> io::Result<TreeUsage> {
        self.0.sample()
    }

    /// Asks the tree to stop (SIGTERM on Unix); with `force`, kills it.
    /// Windows has no polite request for a tree and always kills.
    pub fn stop(&self, force: bool) {
        self.0.stop(force)
    }

    /// Whether the job's root process has exited.
    pub fn exited(&self) -> bool {
        self.0.exited()
    }
}

/// What the OS kept about a job's whole run, read once it has ended.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Totals {
    /// CPU time used by the tree: on Unix, the child and every descendant
    /// waited for by a process of the tree (getrusage(2), RUSAGE_CHILDREN);
    /// on Windows, every process ever in the job object, the wrapper
    /// included.
    pub cpu: Option<Duration>,
    /// On Unix, the largest resident peak of any one process of the tree
    /// that was waited for (RUSAGE_CHILDREN `ru_maxrss`); on Windows, the
    /// job object's peak memory (`PeakJobMemoryUsed`).
    pub peak_mem: Option<u64>,
}

/// How a job ended.
pub struct Ended {
    pub status: io::Result<ExitStatus>,
    pub totals: Totals,
}

impl Job {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn monitor(&self) -> Monitor {
        Monitor(os::monitor(&self.child, &self.os))
    }

    /// Waits for the child, passing signals on meanwhile. Once it has exited,
    /// and before it is reaped (while its pid cannot yet be reused), runs
    /// `before_reap`: the moment to stop using the job's [`Monitor`].
    pub fn wait<R>(mut self, before_reap: impl FnOnce() -> R) -> (Ended, R) {
        os::exited(&self.child);
        let result = before_reap();
        let status = self.child.wait();
        let totals = os::totals(&self.os);
        os::finish(self.os);
        (Ended { status, totals }, result)
    }
}

/// Runs `command` with no queueing and no record, ending the way it ends:
/// for nested calls, when scheduling has failed, and under `PACE=0`.
pub fn run_direct(command: &[OsString]) -> ! {
    let mut cmd = Command::new(os::resolve(&command[0]));
    cmd.args(&command[1..]);
    match os::run_direct(cmd) {
        Ok(status) => exit_like(status),
        Err(err) => exit_spawn_error(&command[0], &err),
    }
}

/// The exit code, and on Unix the signal, `status` records.
pub fn exit_parts(status: &ExitStatus) -> (Option<i32>, Option<i32>) {
    (status.code(), os::signal_of(status))
}

/// Ends the process the way `status` says the child ended.
pub fn exit_like(status: ExitStatus) -> ! {
    os::exit_like(status)
}

/// Reports a command that could not be started and exits the way a shell
/// would: 127 when it does not exist, 126 when it cannot be executed.
pub fn exit_spawn_error(program: &OsString, err: &io::Error) -> ! {
    let program = program.to_string_lossy();
    let code = match err.kind() {
        io::ErrorKind::NotFound => {
            msg::say(format_args!("{program}: command not found"));
            127
        }
        io::ErrorKind::PermissionDenied => {
            msg::say(format_args!("{program}: permission denied"));
            126
        }
        _ => {
            msg::say(format_args!("cannot run {program}: {err}"));
            126
        }
    };
    std::process::exit(code)
}
