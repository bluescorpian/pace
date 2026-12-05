//! Probes of OS behaviour the design rests on (decisions 6, 9 and 15). Each prints
//! what it observed; none asserts, because the point is to learn what the OS
//! does. CI runs them on Linux, macOS and Windows.
//!
//! ```text
//! probe capacity                 the free-memory reading and its parts
//! probe start-time               whether a process's start time reads stably
//! probe lock-release             how soon a killed holder's file lock frees
//! probe kill-tree PACE_BINARY    what happens to a job's tree when its
//!                                wrapper is killed, and when its place frees
//! probe tree-memory              what a job's tree reads as while it holds
//!                                known amounts of memory, and the run's totals
//! probe stop-tree                whether stopping a job's tree (the runtime
//!                                limit) ends it and spares the caller
//! probe cpu                      the machine's CPU reading (decision 16), and
//!                                the priority a job and its child run at
//! probe all PACE_BINARY          every probe above
//! ```
//!
//! The remaining arguments are the probe's own helpers, run as children.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use pace::record::ProcId;
use pace::sys::{self, Probe};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    match arg(0) {
        Some("capacity") => capacity(),
        Some("start-time") => start_time(),
        Some("lock-release") => lock_release(),
        Some("kill-tree") => kill_tree(Path::new(arg(1).expect("kill-tree needs the pace binary"))),
        Some("all") => {
            let pace = Path::new(arg(1).expect("all needs the pace binary"));
            capacity();
            start_time();
            lock_release();
            kill_tree(pace);
            tree_memory();
            stop_tree();
            cpu();
        }
        Some("tree-memory") => tree_memory(),
        Some("stop-tree") => stop_tree(),
        Some("cpu") => cpu(),
        // priority FILE: write this process's priority to FILE, and have a
        // child started plainly write its own to FILE.child.
        Some("priority") => {
            let file = arg(1).unwrap();
            fs::write(file, own_priority()).unwrap();
            let _ = helper(&["priority-leaf", &format!("{file}.child")]).status();
        }
        Some("priority-leaf") => fs::write(arg(1).unwrap(), own_priority()).unwrap(),
        Some("alloc") => {
            // alloc READY MB [CHILD_MB]: hold MB of touched memory, start a
            // grandchild holding CHILD_MB, then say so in READY.
            let ready = arg(1).unwrap().to_string();
            let mb: usize = arg(2).and_then(|s| s.parse().ok()).unwrap_or(0);
            let held = vec![1u8; mb << 20];
            let mut grandchild = arg(3).map(|child_mb| {
                let child_ready = format!("{ready}.child");
                let child = helper(&["alloc", &child_ready, child_mb]).spawn().unwrap();
                wait_for(Path::new(&child_ready), Duration::from_secs(20));
                child
            });
            fs::write(&ready, std::process::id().to_string()).unwrap();
            sleep(Duration::from_secs(20));
            std::hint::black_box(&held);
            if let Some(child) = grandchild.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        // Helpers.
        Some("sleep") => sleep(Duration::from_secs(
            arg(1).and_then(|s| s.parse().ok()).unwrap_or(30),
        )),
        Some("hold") => {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(arg(1).unwrap())
                .unwrap();
            file.lock().unwrap();
            fs::write(format!("{}.ready", arg(1).unwrap()), b"").unwrap();
            sleep(Duration::from_secs(60));
        }
        Some("tree") => {
            let mut grandchild = Command::new(std::env::current_exe().unwrap())
                .args(["sleep", "20"])
                .spawn()
                .unwrap();
            let pids = format!("{} {}", std::process::id(), grandchild.id());
            fs::write(arg(1).unwrap(), pids).unwrap();
            let _ = grandchild.wait();
        }
        _ => {
            eprintln!(
                "usage: probe capacity | start-time | lock-release | kill-tree PACE | tree-memory | stop-tree | cpu | all PACE"
            );
            std::process::exit(2);
        }
    }
}

fn say(probe: &str, line: impl std::fmt::Display) {
    println!("probe {probe}: {line}");
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pace-probe-{}-{name}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn helper(args: &[&str]) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(args).stdin(Stdio::null());
    cmd
}

fn wait_for(path: &Path, limit: Duration) -> bool {
    let began = Instant::now();
    while !path.exists() {
        if began.elapsed() > limit {
            return false;
        }
        sleep(Duration::from_millis(10));
    }
    true
}

fn capacity() {
    match sys::memory() {
        Ok(cap) => say(
            "capacity",
            format_args!(
                "total {} bytes ({}), available {} bytes ({}, {:.1}% of total)",
                cap.total,
                pace::size::format(cap.total),
                cap.available,
                pace::size::format(cap.available),
                cap.available as f64 * 100.0 / cap.total as f64
            ),
        ),
        Err(err) => say("capacity", format_args!("FAILED to read: {err}")),
    }
}

fn start_time() {
    let me = sys::current().expect("own start time");
    let stable = (0..1000).all(|_| sys::current().map(|p| p == me).unwrap_or(false));
    say(
        "start-time",
        format_args!(
            "own start {} read 1000 times: {}",
            me.start,
            if stable { "stable" } else { "UNSTABLE" }
        ),
    );

    // The child outlives the reads and is killed after them. Reads are timed
    // by the clock, not counted: a loaded runner can stretch each short
    // sleep several times over, and a child that exits mid-loop reads as
    // Gone, which is not a changed start time.
    let mut child = helper(&["sleep", "60"]).spawn().unwrap();
    let pid = child.id();
    let first = sys::process(pid);
    let (mut reads, mut differed, mut not_alive) = (0, 0, 0);
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(1) {
        match sys::process(pid) {
            now if now == first => {}
            Probe::Alive { .. } => differed += 1,
            _ => not_alive += 1,
        }
        reads += 1;
        sleep(Duration::from_millis(20));
    }
    let verdict = match first {
        Probe::Alive { .. } if differed == 0 && not_alive == 0 => "stable",
        Probe::Alive { .. } => "UNSTABLE",
        _ => "FAILED: the child did not read as alive",
    };
    say(
        "start-time",
        format_args!(
            "child {pid} read {first:?} {reads} times over {:?}: {verdict} \
             ({differed} other start times, {not_alive} reads not alive)",
            began.elapsed()
        ),
    );
    // Ended but not yet waited for: a zombie on Unix, a process object
    // still held open on Windows. Either way it must read as gone.
    child.kill().unwrap();
    let killed = Instant::now();
    let mut gone_after = None;
    while killed.elapsed() < Duration::from_secs(10) {
        if sys::process(pid) == Probe::Gone {
            gone_after = Some(killed.elapsed());
            break;
        }
        sleep(Duration::from_millis(1));
    }
    say(
        "start-time",
        format_args!(
            "child after kill, before reaping: {:?} (Gone after {gone_after:?}; None: not within 10s)",
            sys::process(pid)
        ),
    );
    child.wait().unwrap();
    say(
        "start-time",
        format_args!("child after reaping: {:?}", sys::process(pid)),
    );
    if let Probe::Alive { start } = first {
        say(
            "start-time",
            format_args!(
                "is_alive(child) after exit: {}",
                sys::is_alive(ProcId { pid, start })
            ),
        );
    }
}

fn lock_release() {
    let dir = scratch("lock");
    let file = dir.join("held.lock");
    let mut holder = helper(&["hold", file.to_str().unwrap()]).spawn().unwrap();
    if !wait_for(&dir.join("held.lock.ready"), Duration::from_secs(10)) {
        say("lock-release", "FAILED: holder never took the lock");
        let _ = holder.kill();
        let _ = holder.wait();
        return;
    }
    let probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&file)
        .unwrap();
    say(
        "lock-release",
        format_args!(
            "while holder lives, try_lock: {:?}",
            probe.try_lock().map_err(|e| e.to_string())
        ),
    );
    holder.kill().unwrap();
    let killed = Instant::now();
    let mut freed = None;
    while killed.elapsed() < Duration::from_secs(10) {
        if probe.try_lock().is_ok() {
            freed = Some(killed.elapsed());
            break;
        }
        sleep(Duration::from_millis(1));
    }
    match freed {
        Some(after) => say(
            "lock-release",
            format_args!("lock free {after:?} after the holder was killed (before it was reaped)"),
        ),
        None => say(
            "lock-release",
            "lock still held 10s after the holder was killed",
        ),
    }
    let _ = holder.wait();
    let _ = fs::remove_dir_all(dir);
}

fn kill_tree(pace: &Path) {
    let dir = scratch("tree");
    let state = dir.join("state");
    let pids_file = dir.join("pids");
    let probe_exe: OsString = std::env::current_exe().unwrap().into();
    let mut wrapper = Command::new(pace)
        .env("PACE_DIR", &state)
        .env("PACE_CAPACITY", "8G/8G")
        .args(["--mem", "1G", "--"])
        .arg(&probe_exe)
        .args(["tree".as_ref(), pids_file.as_os_str()])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    if !wait_for(&pids_file, Duration::from_secs(20)) {
        say("kill-tree", "FAILED: the job never started");
        let _ = wrapper.kill();
        let _ = wrapper.wait();
        return;
    }
    let text = fs::read_to_string(&pids_file).unwrap();
    let pids: Vec<u32> = text
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    let (root, grandchild) = (pids[0], pids[1]);
    let id = |pid| match sys::process(pid) {
        Probe::Alive { start } => Some(ProcId { pid, start }),
        _ => None,
    };
    let (root_id, grandchild_id) = (id(root).unwrap(), id(grandchild).unwrap());
    let job_lock = fs::read_dir(state.join("jobs"))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == "lock"))
        .unwrap();

    wrapper.kill().unwrap();
    let killed = Instant::now();
    let _ = wrapper.wait();
    let lock_free = || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&job_lock)
            .map(|f| f.try_lock().is_ok())
            .unwrap_or(true)
    };
    let mut lock_freed = None;
    while killed.elapsed() < Duration::from_secs(5) {
        if lock_free() {
            lock_freed = Some(killed.elapsed());
            break;
        }
        sleep(Duration::from_millis(5));
    }
    say(
        "kill-tree",
        format_args!("wrapper killed; job lock free after {lock_freed:?}"),
    );
    sleep(Duration::from_millis(500));
    say(
        "kill-tree",
        format_args!(
            "500ms later: root alive {}, grandchild alive {}",
            sys::is_alive(root_id),
            sys::is_alive(grandchild_id)
        ),
    );
    let status = Command::new(pace)
        .env("PACE_DIR", &state)
        .arg("status")
        .output()
        .unwrap();
    for line in String::from_utf8_lossy(&status.stdout).lines() {
        say("kill-tree", format_args!("status | {line}"));
    }
    // Wait for the root to end on its own, then see the place freed.
    let began = Instant::now();
    while sys::is_alive(root_id) && began.elapsed() < Duration::from_secs(30) {
        sleep(Duration::from_millis(100));
    }
    let status = Command::new(pace)
        .env("PACE_DIR", &state)
        .arg("status")
        .output()
        .unwrap();
    say(
        "kill-tree",
        format_args!(
            "once the root ended (or 30s passed): root alive {}, status says: {}",
            sys::is_alive(root_id),
            String::from_utf8_lossy(&status.stdout)
                .lines()
                .last()
                .unwrap_or("")
        ),
    );
    let _ = fs::remove_dir_all(dir);
}

/// Starts a job (as the wrapper would) whose root holds `root_mb` and whose
/// grandchild holds `child_mb`, and waits until both have touched it.
fn alloc_job(name: &str, root_mb: &str, child_mb: &str) -> Option<(pace::child::Job, PathBuf)> {
    let dir = scratch(name);
    let ready = dir.join("ready");
    let command: Vec<OsString> = vec![
        std::env::current_exe().unwrap().into(),
        "alloc".into(),
        ready.clone().into(),
        root_mb.into(),
        child_mb.into(),
    ];
    let job = match pace::child::spawn(&command, 0, &pace::child::Setup::default()) {
        Ok(job) => job,
        Err(err) => {
            say(name, format_args!("FAILED to start the job: {err}"));
            return None;
        }
    };
    if !wait_for(&ready, Duration::from_secs(30)) {
        say(name, "FAILED: the job never got ready");
        job.monitor().stop(true);
        let _ = job.wait(|| ());
        return None;
    }
    Some((job, dir))
}

fn tree_memory() {
    const ROOT_MB: &str = "96";
    const CHILD_MB: &str = "48";
    let Some((job, dir)) = alloc_job("tree-memory", ROOT_MB, CHILD_MB) else {
        return;
    };
    say(
        "tree-memory",
        format_args!("root holds {ROOT_MB} MiB, grandchild {CHILD_MB} MiB, both touched"),
    );
    let monitor = job.monitor();
    for i in 0..3 {
        match monitor.sample() {
            Ok(usage) => say(
                "tree-memory",
                format_args!(
                    "sample {i}: {} processes {:?}, mem {} ({}), largest single peak {}, cpu {:?}",
                    usage.pids.len(),
                    usage.pids,
                    usage.mem,
                    pace::size::format(usage.mem),
                    pace::size::format(usage.top_peak),
                    usage.cpu
                ),
            ),
            Err(err) => say("tree-memory", format_args!("sample {i} FAILED: {err}")),
        }
        sleep(Duration::from_millis(300));
    }
    monitor.stop(true);
    let (ended, ()) = job.wait(|| ());
    say(
        "tree-memory",
        format_args!(
            "after the run: totals cpu {:?}, peak {:?} ({}); status {:?}",
            ended.totals.cpu,
            ended.totals.peak_mem,
            ended.totals.peak_mem.map_or("?".into(), pace::size::format),
            ended.status.map_err(|e| e.to_string())
        ),
    );
    let _ = fs::remove_dir_all(dir);
}

fn stop_tree() {
    let Some((job, dir)) = alloc_job("stop-tree", "1", "1") else {
        return;
    };
    let ready = dir.join("ready");
    let read_pid = |path: &Path| {
        fs::read_to_string(path)
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok())
    };
    let ids: Vec<ProcId> = [read_pid(&ready), read_pid(&dir.join("ready.child"))]
        .into_iter()
        .flatten()
        .filter_map(|pid| match sys::process(pid) {
            Probe::Alive { start } => Some(ProcId { pid, start }),
            _ => None,
        })
        .collect();
    let monitor = job.monitor();
    let asked = Instant::now();
    monitor.stop(false);
    let mut gone = None;
    while asked.elapsed() < Duration::from_secs(10) {
        if ids.iter().all(|id| !sys::is_alive(*id)) {
            gone = Some(asked.elapsed());
            break;
        }
        sleep(Duration::from_millis(10));
    }
    say(
        "stop-tree",
        format_args!(
            "polite stop: root and grandchild gone after {gone:?} (None: still running after 10s)"
        ),
    );
    monitor.stop(true);
    let (ended, ()) = job.wait(|| ());
    say(
        "stop-tree",
        format_args!(
            "this process survived the stop; job status {:?}",
            ended.status.map_err(|e| e.to_string())
        ),
    );
    let _ = fs::remove_dir_all(dir);
}

/// The machine's CPU use over half a second, and whether a job started
/// with lowered priority (decision 18) runs lowered, and its child too.
fn cpu() {
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    match sys::cpu_times() {
        Ok(before) => {
            sleep(Duration::from_millis(500));
            match sys::cpu_times() {
                Ok(after) => {
                    let busy = after.busy.saturating_sub(before.busy);
                    let total = after.total.saturating_sub(before.total);
                    say(
                        "cpu",
                        format_args!(
                            "{cores} cores; over 0.5s {busy} of {total} units busy ({:.1} cores)",
                            if total == 0 {
                                0.0
                            } else {
                                busy as f64 / total as f64 * cores as f64
                            }
                        ),
                    );
                }
                Err(err) => say("cpu", format_args!("FAILED second reading: {err}")),
            }
        }
        Err(err) => say("cpu", format_args!("FAILED to read CPU times: {err}")),
    }
    say(
        "cpu",
        format_args!("this process: priority {}", own_priority()),
    );
    let dir = scratch("cpu");
    let file = dir.join("priority");
    let command: Vec<OsString> = vec![
        std::env::current_exe().unwrap().into(),
        "priority".into(),
        file.clone().into(),
    ];
    let setup = pace::child::Setup {
        env: vec![],
        nice: Some(10),
    };
    match pace::child::spawn(&command, 0, &setup) {
        Ok(job) => {
            let (ended, ()) = job.wait(|| ());
            let read = |p: &Path| fs::read_to_string(p).unwrap_or_else(|e| format!("unread ({e})"));
            let mut child = file.as_os_str().to_owned();
            child.push(".child");
            say(
                "cpu",
                format_args!(
                    "job started at nice 10: priority {}; its child: {}; status {:?}",
                    read(&file),
                    read(Path::new(&child)),
                    ended.status.map(|s| s.code())
                ),
            );
        }
        Err(err) => say("cpu", format_args!("FAILED to start the job: {err}")),
    }
    let _ = fs::remove_dir_all(dir);
}

/// This process's nice value on Unix; its priority class on Windows
/// (0x4000 is below normal, 0x20 normal).
#[cfg(unix)]
fn own_priority() -> String {
    // SAFETY: getpriority has no memory-safety preconditions.
    let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
    format!("nice {nice}")
}

#[cfg(windows)]
fn own_priority() -> String {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetPriorityClass};
    // SAFETY: the pseudo-handle is always valid.
    let class = unsafe { GetPriorityClass(GetCurrentProcess()) };
    format!("class {class:#x}")
}

#[cfg(not(any(unix, windows)))]
fn own_priority() -> String {
    "unknown".into()
}
