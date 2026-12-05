//! Unix: process groups and signal forwarding. See the parent module.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicI32, Ordering};

use signal_hook::consts::signal::{SIGCONT, SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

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

pub struct JobState;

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
    Ok((child, JobState))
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
