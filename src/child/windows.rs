//! Windows: a kill-on-close job object and console control handling. See
//! the parent module.

use std::io;
use std::mem::size_of;
use std::process::{Child, Command, ExitStatus};
use std::ptr::null;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::core::BOOL;

use crate::msg;

/// While waiting, Ctrl-C ends the wrapper the default way; its lock is
/// released by the OS and peers remove its record.
pub fn install_handlers() -> io::Result<()> {
    Ok(())
}

pub fn pending_signal() -> Option<i32> {
    None
}

pub fn die_by(_signal: i32) -> ! {
    std::process::exit(1)
}

/// Held only to be dropped when the child has exited.
pub struct JobState {
    _job: Option<JobObject>,
}

pub fn spawn(mut cmd: Command) -> io::Result<(Child, JobState)> {
    let job = match JobObject::kill_on_close() {
        Ok(job) => Some(job),
        Err(err) => {
            msg::warn(format_args!(
                "cannot tie the job's processes to this wrapper ({err})"
            ));
            None
        }
    };
    let child = cmd.spawn()?;
    ignore_console_interrupts();
    Ok((child, JobState { _job: job }))
}

/// Lifts the kill-on-close limit and closes the job (see [`JobObject`]'s
/// `Drop`).
pub fn finish(state: JobState) {
    drop(state);
}

pub fn run_direct(mut cmd: Command) -> io::Result<ExitStatus> {
    let mut child = cmd.spawn()?;
    ignore_console_interrupts();
    child.wait()
}

pub fn exit_like(status: ExitStatus) -> ! {
    std::process::exit(status.code().unwrap_or(1))
}

/// Ctrl-C and Ctrl-Break reach every process on the console, the child
/// included; the wrapper outlives them so that it can end the way the child
/// chooses to. A handler, unlike ignoring the events outright, is not
/// inherited by the child.
fn ignore_console_interrupts() {
    unsafe extern "system" fn handler(event: u32) -> BOOL {
        BOOL::from(event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT)
    }
    // SAFETY: `handler` matches PHANDLER_ROUTINE and lives forever.
    unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
}

/// A job object containing the wrapper and, through inheritance, the
/// child's whole tree, killed when its last handle closes: when the wrapper
/// dies. Dropping it on the normal path lifts that limit first, so the
/// wrapper does not kill what the command left running on purpose (or
/// itself).
struct JobObject(HANDLE);

impl JobObject {
    fn kill_on_close() -> io::Result<JobObject> {
        // SAFETY: null attributes and name are allowed; null means failure.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = JobObject(handle);
        job.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        // SAFETY: valid job handle; the pseudo-handle has every access right.
        if unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    fn set_limits(&self, flags: JOB_OBJECT_LIMIT) -> io::Result<()> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: `info` is the structure JobObjectExtendedLimitInformation
        // names, and the length matches it.
        let ok = unsafe {
            SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        let _ = self.set_limits(0);
        // SAFETY: the handle is valid and closed once.
        unsafe { CloseHandle(self.0) };
    }
}
