//! Windows: `GlobalMemoryStatusEx` for memory, process handles and a
//! Toolhelp snapshot for processes.

use std::collections::HashMap;
use std::io;
use std::mem::size_of;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, GetSystemTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use super::{MAX_DEPTH, Probe};
use crate::capacity::Capacity;
use crate::record::ProcId;

pub fn memory() -> io::Result<Capacity> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a MEMORYSTATUSEX with dwLength set, as required.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Capacity {
        total: status.ullTotalPhys,
        available: status.ullAvailPhys,
    })
}

/// Closes a handle when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Windows measures a job's tree through its job object (`child::Monitor`).
pub fn tree(_root: u32) -> io::Result<super::TreeUsage> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "use the job object",
    ))
}

/// `GetSystemTimes`: idle, kernel and user time summed over every
/// processor, in 100 ns units. Kernel time includes idle time.
pub fn cpu_times() -> io::Result<super::CpuTimes> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: three valid FILETIMEs to fill.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    let total = ticks(kernel) + ticks(user);
    Ok(super::CpuTimes {
        busy: total.saturating_sub(ticks(idle)),
        total,
    })
}

/// No pressure reading on this OS (see `sys::pressure`).
pub fn pressure() -> Option<f64> {
    None
}

pub fn process(pid: u32) -> Probe {
    // SAFETY: plain call; a null handle means failure.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // OpenProcess reports a pid with no process as an invalid parameter.
        // Any other failure (access denied, typically: another user's or a
        // protected process) says nothing either way, but a Toolhelp
        // snapshot lists every process without opening it, so a pid absent
        // from it is gone.
        return match io::Error::last_os_error().raw_os_error() {
            Some(code) if code as u32 == ERROR_INVALID_PARAMETER => Probe::Gone,
            _ => match parents() {
                Some(parents) if !parents.contains_key(&pid) => Probe::Gone,
                _ => Probe::Unknown,
            },
        };
    }
    let handle = Owned(handle);
    let mut code = 0u32;
    // SAFETY: valid handle with query rights; `code` receives the exit code.
    if unsafe { GetExitCodeProcess(handle.0, &mut code) } == 0 {
        return Probe::Unknown;
    }
    // A process object outlives its process while anyone holds a handle to
    // it; it has exited once its exit code is no longer STILL_ACTIVE.
    if code != STILL_ACTIVE as u32 {
        return Probe::Gone;
    }
    let mut times = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: valid handle; four FILETIMEs to fill.
    if unsafe { GetProcessTimes(handle.0, created, exited, kernel, user) } == 0 {
        return Probe::Unknown;
    }
    let start = (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime);
    Probe::Alive { start }
}

/// Every process's parent pid, from one Toolhelp snapshot; None if the
/// snapshot cannot be taken.
fn parents() -> Option<HashMap<u32, u32>> {
    let mut map = HashMap::new();
    // SAFETY: plain call; INVALID_HANDLE_VALUE means failure.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let snapshot = Owned(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: valid snapshot; `entry` has dwSize set, as required.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more {
        map.insert(entry.th32ProcessID, entry.th32ParentProcessID);
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    Some(map)
}

pub fn ancestors() -> Vec<ProcId> {
    let parents = parents().unwrap_or_default();
    let mut found = vec![];
    let mut pid = std::process::id();
    let Probe::Alive {
        start: mut child_start,
    } = process(pid)
    else {
        return found;
    };
    while found.len() < MAX_DEPTH {
        let Some(&parent) = parents.get(&pid) else {
            break;
        };
        if parent == 0 || parent == pid {
            break;
        }
        // Windows keeps a dead parent's pid in the child's entry, and the pid
        // may since have been reused: a real parent started before its child.
        let Probe::Alive { start } = process(parent) else {
            break;
        };
        if start > child_start {
            break;
        }
        found.push(ProcId { pid: parent, start });
        pid = parent;
        child_start = start;
    }
    found
}
