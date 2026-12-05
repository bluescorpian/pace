//! Windows: a kill-on-close job object and console control handling. See
//! the parent module.

use std::ffi::{OsStr, OsString};
use std::io;
use std::mem::size_of;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::ptr::null;

use std::os::windows::io::AsRawHandle;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentProcessId, GetPriorityClass,
    IDLE_PRIORITY_CLASS, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows_sys::core::BOOL;

use crate::child::Totals;
use crate::msg;
use crate::sys::TreeUsage;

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
/// Finds a bare program name the way a Windows shell would. The standard
/// library searches `PATH` for `NAME.exe` only, so `pnpm`, which npm installs
/// as `pnpm.cmd`, would not be found although the shell runs it. A bare name
/// with no extension is looked up with each `PATHEXT` extension in each
/// `PATH` directory; the first file found is run by its full path, which the
/// standard library starts correctly whether it is an executable or a batch
/// file. Anything else is passed through for the standard library to
/// resolve.
pub fn resolve(program: &OsStr) -> OsString {
    let path = Path::new(program);
    let bare = path.components().count() == 1 && path.extension().is_none();
    if !bare {
        return program.to_owned();
    }
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let Some(dirs) = std::env::var_os("PATH") else {
        return program.to_owned();
    };
    for dir in std::env::split_paths(&dirs).filter(|d| !d.as_os_str().is_empty()) {
        for ext in exts.split(';').filter(|e| !e.is_empty()) {
            let mut name = program.to_owned();
            name.push(ext);
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate.into_os_string();
            }
        }
    }
    program.to_owned()
}

/// Starts the child in the below-normal priority class. A process started
/// without a priority class flag by one in that class gets it too, so the
/// whole tree runs below normal (CreateProcess, Process Creation Flags).
/// Windows has no finer levels to map `nice` onto.
///
/// It only ever lowers: when the wrapper already runs below normal or idle,
/// no flag is passed, and by the same rule the child gets the wrapper's
/// class rather than being raised from idle to below normal. If the class
/// cannot be read (GetPriorityClass returns 0), it is left as it is.
pub fn lower_priority(cmd: &mut Command, _nice: i32) {
    use std::os::windows::process::CommandExt;
    // SAFETY: GetCurrentProcess returns a pseudo handle valid for the call.
    let own = unsafe { GetPriorityClass(GetCurrentProcess()) };
    if ![0, BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS].contains(&own) {
        cmd.creation_flags(BELOW_NORMAL_PRIORITY_CLASS);
    }
}

pub struct JobState {
    job: Option<JobObject>,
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
    Ok((child, JobState { job }))
}

/// Waits until the child has exited. Its handle, which `Child` holds open,
/// keeps its pid from being reused until it is reaped.
pub fn exited(child: &Child) {
    // SAFETY: the handle is valid while `child` lives.
    unsafe { WaitForSingleObject(child.as_raw_handle() as HANDLE, INFINITE) };
}

/// The job object's and the child's handles, copied for the monitoring
/// thread. Both outlive every use: see `child::Monitor`.
pub struct Monitor {
    job: Option<usize>,
    child: usize,
}

pub fn monitor(child: &Child, state: &JobState) -> Monitor {
    Monitor {
        job: state.job.as_ref().map(|job| job.0 as usize),
        child: child.as_raw_handle() as usize,
    }
}

impl Monitor {
    fn job(&self) -> io::Result<HANDLE> {
        self.job
            .map(|job| job as HANDLE)
            .ok_or_else(|| io::Error::other("the job's processes are not in a job object"))
    }

    /// Memory is each process's commit charge (`PrivateUsage`, the memory
    /// the system has committed to it), summed over the job's processes
    /// other than the wrapper. CPU time and the peak come from the job
    /// object, the wrapper's small share included.
    pub fn sample(&self) -> io::Result<TreeUsage> {
        let job = self.job()?;
        // SAFETY: no preconditions.
        let me = unsafe { GetCurrentProcessId() };
        let pids: Vec<u32> = job_pids(job)?.into_iter().filter(|&p| p != me).collect();
        let mem = pids.iter().filter_map(|&pid| private_usage(pid)).sum();
        let totals = job_totals(job);
        Ok(TreeUsage {
            pids,
            mem,
            cpu: totals.cpu.unwrap_or_default(),
            top_peak: totals.peak_mem.unwrap_or(0),
        })
    }

    /// Terminates every process in the job but the wrapper, in passes until
    /// none is left (a process may start another while a pass runs). Windows
    /// has no polite request to send a tree, so `force` changes nothing.
    pub fn stop(&self, _force: bool) {
        let Ok(job) = self.job() else {
            // SAFETY: the child's handle is valid until it is reaped, and
            // has every access right.
            unsafe { TerminateProcess(self.child as HANDLE, 1) };
            return;
        };
        // SAFETY: no preconditions.
        let me = unsafe { GetCurrentProcessId() };
        for _ in 0..20 {
            let others: Vec<u32> = job_pids(job)
                .unwrap_or_default()
                .into_iter()
                .filter(|&p| p != me)
                .collect();
            if others.is_empty() {
                return;
            }
            for pid in others {
                terminate_in(job, pid);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Whether the child has exited (its handle, held until it is reaped,
    /// keeps answering after it has).
    pub fn exited(&self) -> bool {
        // SAFETY: the handle is valid until the child is reaped.
        unsafe { WaitForSingleObject(self.child as HANDLE, 0) == WAIT_OBJECT_0 }
    }
}

/// Terminates process `pid` if it is in `job`. The pid was read from the
/// job's list, and its process may have exited and the pid been reused
/// since; once a handle is open the process cannot go away under it, so the
/// check on that handle is the one that counts.
fn terminate_in(job: HANDLE, pid: u32) {
    // SAFETY: plain call; a null handle means failure.
    let handle = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if handle.is_null() {
        return;
    }
    let mut in_job: BOOL = 0;
    // SAFETY: valid process handle with PROCESS_QUERY_LIMITED_INFORMATION
    // and the job handle its creator holds (every access right, so
    // JOB_OBJECT_QUERY); `in_job` is a valid BOOL to fill.
    let ok = unsafe { IsProcessInJob(handle, job, &mut in_job) };
    // SAFETY: valid handle with PROCESS_TERMINATE, closed once.
    unsafe {
        if ok != 0 && in_job != 0 {
            TerminateProcess(handle, 1);
        }
        CloseHandle(handle);
    }
}

/// A process's commit charge, `PROCESS_MEMORY_COUNTERS_EX::PrivateUsage`;
/// PROCESS_QUERY_LIMITED_INFORMATION is enough to read it (GetProcessMemoryInfo
/// docs, after Windows XP).
fn private_usage(pid: u32) -> Option<u64> {
    // SAFETY: plain call; a null handle means failure.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: valid handle; `counters` is the _EX structure its size names,
    // which the function accepts in place of PROCESS_MEMORY_COUNTERS.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            handle,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    // SAFETY: valid handle, closed once.
    unsafe { CloseHandle(handle) };
    (ok != 0).then_some(counters.PrivateUsage as u64)
}

/// Reads a fixed-size job information structure.
fn query<T: Default>(job: HANDLE, class: JOBOBJECTINFOCLASS) -> io::Result<T> {
    let mut info = T::default();
    // SAFETY: `info` is the structure `class` names, and the length is its
    // size.
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            class,
            (&raw mut info).cast(),
            size_of::<T>() as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(info)
    }
}

/// The pids of every process in the job (and in jobs nested in it). The
/// list is variable-length: when it does not fit, the call is repeated with
/// room for the number of processes it reported.
fn job_pids(job: HANDLE) -> io::Result<Vec<u32>> {
    let header = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
    let header_words = header.div_ceil(size_of::<usize>());
    let mut room = 64usize;
    for _ in 0..8 {
        let mut buffer = vec![0usize; header_words + room];
        let bytes = u32::try_from(buffer.len() * size_of::<usize>()).map_err(io::Error::other)?;
        // SAFETY: `buffer` is `bytes` long and aligned for the structure,
        // whose fields are u32 and usize.
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                bytes,
                std::ptr::null_mut(),
            )
        };
        let more =
            ok == 0 && io::Error::last_os_error().raw_os_error() == Some(ERROR_MORE_DATA as i32);
        if ok == 0 && !more {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the buffer starts with the structure's header, which the
        // call filled (also when it reports more data).
        let list = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
        let assigned = list.NumberOfAssignedProcesses as usize;
        let listed = (list.NumberOfProcessIdsInList as usize).min(room);
        if !more && listed >= assigned {
            let start = header / size_of::<usize>();
            return Ok(buffer[start..start + listed]
                .iter()
                .map(|&pid| pid as u32)
                .collect());
        }
        room = assigned.max(room) * 2;
    }
    Err(io::Error::other("the job's process list kept growing"))
}

/// CPU time of every process ever in the job, in 100 ns ticks, and the
/// job's peak memory (JOBOBJECT_BASIC_ACCOUNTING_INFORMATION and
/// JOBOBJECT_EXTENDED_LIMIT_INFORMATION). Which memory the peak measures is
/// not documented; the limits beside it are commit limits.
fn job_totals(job: HANDLE) -> Totals {
    let cpu =
        query::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>(job, JobObjectBasicAccountingInformation)
            .ok()
            .map(|info| {
                let ticks = u64::try_from(info.TotalUserTime).unwrap_or(0)
                    + u64::try_from(info.TotalKernelTime).unwrap_or(0);
                Duration::from_nanos(ticks.saturating_mul(100))
            });
    let peak_mem =
        query::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(job, JobObjectExtendedLimitInformation)
            .ok()
            .map(|info| info.PeakJobMemoryUsed as u64);
    Totals { cpu, peak_mem }
}

/// Read before `finish` closes the job.
pub fn totals(state: &JobState) -> Totals {
    match &state.job {
        Some(job) => job_totals(job.0),
        None => Totals::default(),
    }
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

pub fn signal_of(_status: &ExitStatus) -> Option<i32> {
    None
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
