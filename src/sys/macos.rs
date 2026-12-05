//! macOS: `proc_pidinfo` for processes, Mach VM statistics for memory.

use std::ffi::CStr;
use std::io;
use std::mem::{size_of, zeroed};
use std::sync::OnceLock;

use super::{MAX_DEPTH, Probe};
use crate::capacity::Capacity;
use crate::record::ProcId;

pub fn memory() -> io::Result<Capacity> {
    let total = sysctl_u64(c"hw.memsize")?;
    let stats = vm_statistics()?;
    // SAFETY: `vm_page_size` is a plain value the system sets before main.
    let page = unsafe { libc::vm_page_size } as u64;
    // Activity Monitor's "Memory Used" is app memory (anonymous pages less
    // purgeable ones) plus wired plus compressed; what remains, file cache
    // and purgeable memory included, is what new work can have without
    // compressing or swapping. Unverified on a real Mac: the CI probe prints
    // this beside `vm_stat` and `memory_pressure` to check it.
    let app = u64::from(stats.internal_page_count).saturating_sub(u64::from(stats.purgeable_count));
    let used = (app + u64::from(stats.wire_count) + u64::from(stats.compressor_page_count)) * page;
    Ok(Capacity {
        total,
        available: total.saturating_sub(used),
    })
}

fn sysctl_u64(name: &CStr) -> io::Result<u64> {
    let mut value: u64 = 0;
    let mut len = size_of::<u64>();
    // SAFETY: `value` is a u64 and `len` says so; no new value is set.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut value).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value)
}

fn vm_statistics() -> io::Result<libc::vm_statistics64> {
    // One send right for the life of the process: each `mach_host_self` call
    // adds a reference, and waiters read memory every poll.
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    #[allow(deprecated)] // libc points at the `mach2` crate; the call is the same.
    // SAFETY: no arguments; returns a port name.
    let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });
    // SAFETY: an all-zero vm_statistics64 is valid (plain integers).
    let mut stats: libc::vm_statistics64 = unsafe { zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: `stats` holds `count` integers, as HOST_VM_INFO64 requires.
    let rc = unsafe {
        libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&raw mut stats).cast(),
            &mut count,
        )
    };
    if rc != libc::KERN_SUCCESS {
        return Err(io::Error::other(format!("host_statistics64 failed ({rc})")));
    }
    Ok(stats)
}

fn bsdinfo(pid: u32) -> Result<libc::proc_bsdinfo, io::Error> {
    // SAFETY: an all-zero proc_bsdinfo is valid (integers and char arrays).
    let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let pid = libc::c_int::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: `info` is `size` bytes, which PROC_PIDTBSDINFO fills.
    let filled =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if filled == size {
        Ok(info)
    } else if filled <= 0 {
        Err(io::Error::last_os_error())
    } else {
        Err(io::Error::other("short proc_pidinfo read"))
    }
}

fn start_of(info: &libc::proc_bsdinfo) -> u64 {
    info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec
}

pub fn process(pid: u32) -> Probe {
    match bsdinfo(pid) {
        Ok(info) if info.pbi_status == libc::SZOMB => Probe::Gone,
        Ok(info) => Probe::Alive {
            start: start_of(&info),
        },
        Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Probe::Gone,
        Err(_) => Probe::Unknown,
    }
}

pub fn ancestors() -> Vec<ProcId> {
    let mut found = vec![];
    let Ok(mut current) = bsdinfo(std::process::id()) else {
        return found;
    };
    while current.pbi_ppid != 0 && found.len() < MAX_DEPTH {
        let pid = current.pbi_ppid;
        let Ok(parent) = bsdinfo(pid) else { break };
        found.push(ProcId {
            pid,
            start: start_of(&parent),
        });
        current = parent;
    }
    found
}
