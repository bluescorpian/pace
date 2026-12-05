//! Unix: process groups and signal forwarding. See the parent module.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

use signal_hook::consts::signal::{SIGCONT, SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::record::ProcId;
use crate::sys::{Liveness, Probe};

/// A termination signal received while no child was running; 0 for none.
static PENDING: AtomicI32 = AtomicI32::new(0);
/// Where signals go: 0 while no child runs, the child's pid when it shares
/// the wrapper's process group, minus its process group id when it leads
/// its own.
static TARGET: AtomicI32 = AtomicI32::new(0);

pub fn install_handlers() -> io::Result<()> {
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP, SIGQUIT])?;
    std::thread::Builder::new()
        .name("pace-signals".into())
        .spawn(move || {
            for signal in signals.forever() {
                deliver(signal);
            }
        })?;
    Ok(())
}

fn deliver(signal: i32) {
    let target = TARGET.load(Ordering::SeqCst);
    if target == 0 {
        PENDING.store(signal, Ordering::SeqCst);
        // `spawn` may have set the target since it was read above; then it
        // may also have looked for a pending signal already.
        forward_pending();
    } else if target < 0 || signal == SIGTERM {
        send(target, signal);
    }
    // Otherwise the child shares the terminal's foreground group and the
    // terminal sent it the same signal already.
}

/// Sends a signal that arrived while no child ran to the child, if there is
/// one now. Whatever the signal, it goes to the child (its group, if it leads
/// one) directly: in a terminal's foreground the terminal's Ctrl-C reached
/// only the wrapper, since the child did not exist yet. `PENDING` is taken
/// with a swap, so `spawn` and the signal thread never both send it.
fn forward_pending() {
    let target = TARGET.load(Ordering::SeqCst);
    if target == 0 {
        return;
    }
    let signal = PENDING.swap(0, Ordering::SeqCst);
    if signal != 0 {
        send(target, signal);
    }
}

/// Sends `signal` to `target` (see [`TARGET`]). A child that leads its own
/// group is continued afterwards: if it was stopped, for instance by
/// reading the terminal after `pace cmd &` and `fg` (see the parent
/// module), it would otherwise hold the signal until continued.
fn send(target: i32, signal: i32) {
    // SAFETY: kill has no memory-safety preconditions.
    unsafe { libc::kill(target, signal) };
    if target < 0 {
        // SAFETY: as above.
        unsafe { libc::kill(target, SIGCONT) };
    }
}

pub fn pending_signal() -> Option<i32> {
    match PENDING.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    }
}

/// Unix resolves the program through `PATH` at exec, as a shell does.
pub fn resolve(program: &OsStr) -> OsString {
    program.to_owned()
}

/// Sets the child's nice value in the child itself, between fork and exec:
/// Linux keeps a nice value per thread, so setting it on the child's pid
/// from outside would reach only its first thread, and only once it runs;
/// set before exec, while the child has one thread, it holds for the
/// program and everything it starts, which inherit it (setpriority(2)).
/// Failing to lower it does not stop the command.
///
/// It only ever lowers: a caller already niced above `nice` keeps its value.
/// setpriority sets the value absolutely, and as root (CAP_SYS_NICE) or with
/// a RLIMIT_NICE allowance it would raise such a job's priority
/// (setpriority(2)), which the Transparent constraint forbids. If the
/// current value cannot be read, it is left as it is.
pub fn lower_priority(cmd: &mut Command, nice: i32) {
    // SAFETY: the closure only writes and reads errno and calls getpriority
    // and setpriority, system calls that are async-signal-safe and allocate
    // nothing.
    unsafe {
        cmd.pre_exec(move || {
            if current_nice().is_some_and(|current| current < nice) {
                libc::setpriority(libc::PRIO_PROCESS, 0, nice);
            }
            Ok(())
        });
    }
}

/// This process's nice value, None if it cannot be read. getpriority can
/// return -1 as a value, so errno is cleared before the call and read after
/// it to tell a -1 that is an error (getpriority(2), Linux and Apple alike).
/// Async-signal-safe: it runs between fork and exec.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn current_nice() -> Option<i32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    use libc::__errno_location as errno;
    #[cfg(target_vendor = "apple")]
    use libc::__error as errno;
    // SAFETY: errno() returns the calling thread's errno, valid to write and
    // read; getpriority has no memory-safety preconditions.
    unsafe {
        *errno() = 0;
        let value = libc::getpriority(libc::PRIO_PROCESS, 0);
        (value != -1 || *errno() == 0).then_some(value)
    }
}

/// Elsewhere errno is not reached, so a -1 counts as unreadable: the value is
/// then left as it is rather than risk raising it.
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn current_nice() -> Option<i32> {
    // SAFETY: getpriority has no memory-safety preconditions.
    let value = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
    (value != -1).then_some(value)
}

pub struct JobState {
    own_group: bool,
}

pub fn spawn(mut cmd: Command) -> io::Result<(Child, JobState)> {
    let own_group = !in_terminal_foreground();
    if own_group {
        cmd.process_group(0);
    }
    let child = cmd.spawn()?;
    let pid = i32::try_from(child.id()).map_err(io::Error::other)?;
    TARGET.store(if own_group { -pid } else { pid }, Ordering::SeqCst);
    // A signal that arrived between the caller's last check and now.
    forward_pending();
    Ok((child, JobState { own_group }))
}

pub struct Monitor {
    pid: u32,
    own_group: bool,
    /// In the shared-group case, every process of the tree a stop has
    /// signalled, by pid and start time: once the root has exited, its
    /// descendants are no longer found under it, and a later stop signals
    /// these instead.
    signalled: Mutex<Vec<ProcId>>,
}

pub fn monitor(child: &Child, state: &JobState) -> Monitor {
    Monitor {
        pid: child.id(),
        own_group: state.own_group,
        signalled: Mutex::new(Vec::new()),
    }
}

impl Monitor {
    pub fn sample(&self) -> io::Result<crate::sys::TreeUsage> {
        crate::sys::tree(self.pid)
    }

    /// The child's group gets the signal when it leads one. Otherwise it
    /// shares the wrapper's group, and each process of the tree as read now,
    /// together with every process an earlier stop signalled that is still
    /// alive with the same start time, gets it, the root last. A process
    /// other than the root can exit and its pid be reused between the check
    /// and the signal, a window of microseconds that the shared-group case
    /// accepts.
    pub fn stop(&self, force: bool) {
        let signal = if force { libc::SIGKILL } else { SIGTERM };
        let Ok(pid) = i32::try_from(self.pid) else {
            return;
        };
        if self.own_group {
            send(-pid, signal);
            return;
        }
        let mut signalled = self.signalled.lock().unwrap_or_else(|e| e.into_inner());
        let tree = crate::sys::tree(self.pid)
            .map(|t| t.pids)
            .unwrap_or_default();
        for other in tree.into_iter().filter(|&p| p != self.pid) {
            if let Probe::Alive { start } = crate::sys::process(other) {
                let id = ProcId { pid: other, start };
                if !signalled.contains(&id) {
                    signalled.push(id);
                }
            }
        }
        signalled.retain(|&id| crate::sys::liveness(id) != Liveness::Gone);
        for id in signalled.iter() {
            if let Ok(other) = i32::try_from(id.pid) {
                // SAFETY: kill has no memory-safety preconditions.
                unsafe { libc::kill(other, signal) };
            }
        }
        // SAFETY: as above; the root is unreaped, so its pid is its own.
        unsafe { libc::kill(pid, signal) };
    }

    /// Whether the root has exited (it is not reaped until the monitor is
    /// done with, so its pid is still its own).
    pub fn exited(&self) -> bool {
        exited_now(self.pid)
    }
}

/// Whether the child `pid` has exited, leaving it waitable.
fn exited_now(pid: u32) -> bool {
    // SAFETY: zeroed is a valid siginfo_t for waitid to fill.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid siginfo_t; WNOWAIT leaves the child waitable,
    // WNOHANG returns at once. With WNOHANG, a child that has not exited
    // leaves `si_pid` zero (waitid(2)).
    let rc = unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            &mut info,
            libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
        )
    };
    // SAFETY: waitid filled `info` (or left it zeroed).
    rc == 0 && unsafe { info.si_pid() } != 0
}

/// The run's totals from getrusage(2) RUSAGE_CHILDREN: the wrapper's only
/// child is the job's root. `ru_maxrss` is in KiB on Linux and in bytes on
/// macOS.
pub fn totals(_state: &JobState) -> crate::child::Totals {
    // SAFETY: an all-zero rusage is valid (integers and timevals).
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a valid rusage to fill.
    if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) } != 0 {
        return crate::child::Totals::default();
    }
    let time = |tv: libc::timeval| {
        std::time::Duration::from_secs(u64::try_from(tv.tv_sec).unwrap_or(0))
            + std::time::Duration::from_micros(u64::try_from(tv.tv_usec).unwrap_or(0))
    };
    let maxrss = u64::try_from(usage.ru_maxrss).unwrap_or(0);
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    crate::child::Totals {
        cpu: Some(time(usage.ru_utime) + time(usage.ru_stime)),
        peak_mem: Some(maxrss * unit),
    }
}

/// Waits until the child has exited, without reaping it, then stops passing
/// signals on. Until the child is reaped its pid, and so its group id, cannot
/// be reused, so a signal arriving after this is never sent to a stranger.
pub fn exited(child: &Child) {
    let pid: libc::id_t = child.id();
    loop {
        // SAFETY: zeroed is a valid siginfo_t for waitid to fill.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is a valid siginfo_t; WNOWAIT leaves the child
        // waitable for `Child::wait`.
        let rc =
            unsafe { libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT) };
        if rc == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    TARGET.store(0, Ordering::SeqCst);
}

pub fn finish(_state: JobState) {}

/// Whether stdin is a terminal and this process is in its foreground group.
fn in_terminal_foreground() -> bool {
    // SAFETY: isatty, tcgetpgrp and getpgrp only read process state.
    unsafe { libc::isatty(0) == 1 && libc::tcgetpgrp(0) == libc::getpgrp() }
}

/// Replaces this process with the command, so that nothing stands between
/// it and its caller. Returns only on failure.
pub fn run_direct(mut cmd: Command) -> io::Result<ExitStatus> {
    Err(cmd.exec())
}

pub fn signal_of(status: &ExitStatus) -> Option<i32> {
    status.signal()
}

pub fn exit_like(status: ExitStatus) -> ! {
    if let Some(code) = status.code() {
        std::process::exit(code);
    }
    match status.signal() {
        Some(signal) => die_by(signal),
        None => std::process::exit(1),
    }
}

pub fn die_by(signal: i32) -> ! {
    // The child may have dumped core already; the wrapper should not add a
    // core of its own when it re-raises the signal.
    let no_core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `no_core` is a valid rlimit.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &no_core) };
    let _ = signal_hook::low_level::emulate_default_handler(signal);
    // A signal whose default action does not end the process.
    std::process::exit(128 + signal)
}
