//! macOS: `proc_pidinfo` for processes, Mach VM statistics for memory.

use std::ffi::CStr;
use std::io;
use std::mem::{size_of, zeroed};
use std::sync::OnceLock;
use std::time::Duration;

use super::{MAX_DEPTH, Probe, TreeUsage};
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
    // compressing or swapping. On a CI Mac this matched `vm_stat`'s free plus
    // file-backed plus purgeable pages to within 0.2%. `memory_pressure`'s
    // far higher "free percentage" (`kern.memorystatus_level`) is not this:
    // on macOS it counts active, inactive, free and speculative pages (XNU
    // osfmk/vm/vm_page.h, `AVAILABLE_NON_COMPRESSED_MEMORY`), so it calls
    // other programs' anonymous memory free because it could be compressed.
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

/// The host port. One send right for the life of the process: each
/// `mach_host_self` call adds a reference, and waiters read memory and CPU
/// every poll.
fn host() -> libc::mach_port_t {
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    #[allow(deprecated)] // libc points at the `mach2` crate; the call is the same.
    // SAFETY: no arguments; returns a port name.
    *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
}

/// `HOST_CPU_LOAD_INFO`: ticks spent in each of the user, system, idle and
/// nice states, cumulative since boot and summed over every processor (XNU
/// osfmk/mach/host_info.h, osfmk/kern/host.c). The counters are 32 bits
/// and can wrap; a reading across a wrap is discarded by `cpu::Meter`.
pub fn cpu_times() -> io::Result<super::CpuTimes> {
    // SAFETY: an all-zero host_cpu_load_info is valid (plain integers).
    let mut info: libc::host_cpu_load_info = unsafe { zeroed() };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: `info` holds `count` integers, as HOST_CPU_LOAD_INFO requires.
    let rc = unsafe {
        libc::host_statistics(
            host(),
            libc::HOST_CPU_LOAD_INFO,
            (&raw mut info).cast(),
            &mut count,
        )
    };
    if rc != libc::KERN_SUCCESS {
        return Err(io::Error::other(format!("host_statistics failed ({rc})")));
    }
    let tick = |state: libc::c_int| u64::from(info.cpu_ticks[state as usize]);
    let busy =
        tick(libc::CPU_STATE_USER) + tick(libc::CPU_STATE_SYSTEM) + tick(libc::CPU_STATE_NICE);
    Ok(super::CpuTimes {
        busy,
        total: busy + tick(libc::CPU_STATE_IDLE),
    })
}

fn vm_statistics() -> io::Result<libc::vm_statistics64> {
    let host = host();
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

/// No pressure reading on this OS (see `sys::pressure`).
pub fn pressure() -> Option<f64> {
    None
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

/// Every pid, from `proc_listallpids`, which returns a count of pids (not
/// bytes, unlike `proc_listpids`) and 0 on failure (XNU libproc.c).
fn all_pids() -> io::Result<Vec<libc::c_int>> {
    let mut capacity = 1024usize;
    loop {
        let mut pids: Vec<libc::c_int> = vec![0; capacity];
        let bytes =
            libc::c_int::try_from(capacity * size_of::<libc::c_int>()).map_err(io::Error::other)?;
        // SAFETY: `pids` holds `bytes` bytes of c_int slots.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        let count = usize::try_from(count).unwrap_or(0);
        // A full buffer may have been cut short: try again, larger.
        if count < capacity {
            pids.truncate(count);
            return Ok(pids);
        }
        capacity *= 2;
    }
}

/// Mach absolute time units per nanosecond, as numerator and denominator:
/// `ri_user_time` and `ri_system_time` are in those units (XNU
/// `fill_task_rusage` copies them from `rm_time_mach`).
#[allow(deprecated)] // libc points at the `mach2` crate; the call is the same.
fn timebase() -> (u64, u64) {
    static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        // SAFETY: an all-zero mach_timebase_info is valid (two integers).
        let mut info: libc::mach_timebase_info = unsafe { zeroed() };
        // SAFETY: `info` is a valid mach_timebase_info to fill.
        let rc = unsafe { libc::mach_timebase_info(&mut info) };
        if rc == 0 && info.denom != 0 {
            (u64::from(info.numer), u64::from(info.denom))
        } else {
            (1, 1)
        }
    })
}

/// `proc_pid_rusage` with flavor RUSAGE_INFO_V4, the first to carry
/// `ri_lifetime_max_phys_footprint` (XNU bsd/sys/resource.h).
fn rusage(pid: u32) -> io::Result<libc::rusage_info_v4> {
    let pid = libc::c_int::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: an all-zero rusage_info_v4 is valid (integers only).
    let mut info: libc::rusage_info_v4 = unsafe { zeroed() };
    // SAFETY: `info` is the structure RUSAGE_INFO_V4 fills; the function
    // takes it through a `rusage_info_t *` (a `void **`) by convention.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            (&raw mut info).cast::<libc::rusage_info_t>(),
        )
    };
    if rc == 0 {
        Ok(info)
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn tree(root: u32) -> io::Result<TreeUsage> {
    let mut procs = vec![];
    for pid in all_pids()? {
        let Ok(pid) = u32::try_from(pid) else {
            continue;
        };
        if let Ok(info) = bsdinfo(pid) {
            procs.push((pid, info.pbi_ppid, info.pbi_pgid));
        }
    }
    if !procs.iter().any(|&(pid, _, _)| pid == root) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the root has exited",
        ));
    }
    let (numer, denom) = timebase();
    let mut usage = TreeUsage::default();
    let mut mach_time: u128 = 0;
    for pid in super::members(root, &procs) {
        if let Ok(info) = rusage(pid) {
            usage.mem += info.ri_phys_footprint;
            usage.top_peak = usage.top_peak.max(info.ri_lifetime_max_phys_footprint);
            mach_time += u128::from(info.ri_user_time)
                + u128::from(info.ri_system_time)
                + u128::from(info.ri_child_user_time)
                + u128::from(info.ri_child_system_time);
        }
        usage.pids.push(pid);
    }
    let nanos = mach_time * u128::from(numer) / u128::from(denom);
    usage.cpu = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
    Ok(usage)
}
