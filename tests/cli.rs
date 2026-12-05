//! The binary end to end, against a private state directory (`PACE_DIR`) and
//! an injected capacity (`PACE_CAPACITY`). Commands are tiny: the tool itself
//! where it will do, else the OS's own shell (`sh`, or PowerShell on Windows).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const PACE: &str = env!("CARGO_BIN_EXE_pace");

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pace-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A state directory with a fast poll, and a pace command pointed at it.
fn state(name: &str) -> PathBuf {
    let dir = scratch(name).join("state");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "poll_interval_ms = 50\n").unwrap();
    dir
}

fn pace(dir: &Path, capacity: &str) -> Command {
    let mut cmd = Command::new(PACE);
    cmd.env("PACE_DIR", dir)
        .env("PACE_CAPACITY", capacity)
        .env_remove("PACE_JOB");
    cmd
}

/// Runs `cmd` to completion, failing the test rather than hanging if a job
/// that should start never does.
fn run(cmd: &mut Command) -> Output {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("command did not finish: {cmd:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn assert_only_pace_lines(stderr: &str) {
    for line in stderr.lines() {
        assert!(line.starts_with("pace:"), "non-pace stderr line: {line:?}");
    }
}

#[test]
fn runs_the_command_and_passes_its_output_and_exit_status_through() {
    let dir = state("passthrough");
    let out = run(pace(&dir, "8G/16G").args(["--", PACE, "--version"]));
    assert!(out.status.success());
    assert_eq!(
        text(&out.stdout),
        format!("pace {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert_only_pace_lines(&text(&out.stderr));

    // The inner copy exits 2 on a usage error; the wrapper exits the same.
    let out = run(pace(&dir, "8G/16G").args([PACE, "--mem"]));
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn a_job_larger_than_the_machine_starts_when_nothing_else_runs() {
    let dir = state("oversize");
    let out = run(pace(&dir, "1G/1G").args(["--mem", "64G", "--", PACE, "--version"]));
    assert!(out.status.success());
    assert!(
        !text(&out.stderr).contains("queued"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn an_unwritable_state_directory_runs_the_command_with_a_warning_every_time() {
    // A regular file where the state directory should be.
    let file = scratch("unwritable").join("not-a-dir");
    std::fs::write(&file, "").unwrap();
    for _ in 0..2 {
        let out = run(pace(&file, "8G/16G").args(["--", PACE, "--version"]));
        assert!(out.status.success());
        assert!(text(&out.stdout).starts_with("pace "));
        let stderr = text(&out.stderr);
        assert!(stderr.contains("pace: warning:"), "{stderr}");
        assert_only_pace_lines(&stderr);
    }
}

#[test]
fn status_lists_nothing_on_an_empty_queue() {
    let dir = state("status-empty");
    let out = run(pace(&dir, "8G/16G").arg("status"));
    assert!(out.status.success());
    assert!(text(&out.stdout).contains("no jobs running or waiting"));
}

#[test]
fn its_own_flags_never_stop_the_command_only_a_missing_command_does() {
    let dir = state("flags");
    let out = run(pace(&dir, "8G/16G").args([
        "--frobnicate",
        "--name",
        "build",
        "--priority",
        "bulk",
        "--timeout",
        "5m",
        "--mem",
        "lots",
        "--colour=never",
        PACE,
        "--version",
    ]));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        format!("pace {}\n", env!("CARGO_PKG_VERSION"))
    );
    let stderr = text(&out.stderr);
    assert_only_pace_lines(&stderr);
    for flag in [
        "--frobnicate",
        "--name",
        "--priority",
        "--timeout",
        "--mem",
        "--colour",
    ] {
        assert!(
            stderr
                .lines()
                .any(|l| l.contains("warning") && l.contains(flag)),
            "no warning for {flag}: {stderr}"
        );
    }
    let out = run(pace(&dir, "8G/16G").args(["--mem=lots", PACE, "--version"]));
    assert!(out.status.success(), "{}", text(&out.stderr));

    for args in [
        &["--frobnicate"][..],
        &["--name", "build"],
        &["--name"],
        &[],
    ] {
        let out = run(pace(&dir, "8G/16G").args(args));
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_only_pace_lines(&text(&out.stderr));
    }
}

// The rest hold a job open until the test releases it, through the OS's own
// shell: `sh` on Unix, PowerShell on Windows.

fn shell(script: &str) -> Vec<String> {
    if cfg!(windows) {
        [
            "powershell",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ]
    } else {
        ["sh", "-c", script, "", ""]
    }
    .into_iter()
    .filter(|a| !a.is_empty())
    .map(String::from)
    .collect()
}

/// A shell command that creates file `name` in the current directory.
fn touch(name: &str) -> String {
    if cfg!(windows) {
        format!("New-Item {name} | Out-Null")
    } else {
        format!("touch {name}")
    }
}

/// `path` quoted for the shell `shell` runs.
fn quote(path: &str) -> String {
    format!("'{path}'")
}

fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A job that writes its root's pid to `<tag>.pid`, marks `<tag>.started`
/// and runs until `<tag>.release` exists.
fn held(dir: &Path, work: &Path, tag: &str, mem: &str) -> Child {
    let script = if cfg!(windows) {
        format!(
            "$PID | Out-File -Encoding ascii {tag}.pid; New-Item {tag}.started | Out-Null; \
             while (!(Test-Path {tag}.release)) {{ Start-Sleep -Milliseconds 50 }}"
        )
    } else {
        format!(
            "echo $$ > {tag}.pid; touch {tag}.started; \
             while [ ! -f {tag}.release ]; do sleep 0.05; done"
        )
    };
    let child = pace(dir, "6G/16G")
        .current_dir(work)
        .args(["--mem", mem])
        .args(shell(&script))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = work.join(format!("{tag}.started"));
    wait_for("held job to start", || started.exists());
    child
}

fn release(work: &Path, tag: &str) {
    std::fs::write(work.join(format!("{tag}.release")), "").unwrap();
}

fn jobs(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("jobs"))
        .map(|d| {
            d.filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.path().extension().is_some_and(|x| x == "json"))
            })
            .count()
        })
        .unwrap_or(0)
}

/// The seq of the only job in the queue.
fn only_seq(dir: &Path) -> String {
    let entry = std::fs::read_dir(dir.join("jobs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "json"))
        .unwrap();
    entry.file_stem().unwrap().to_string_lossy().into_owned()
}

/// Job rows in `pace status` output.
fn status_rows(listing: &str) -> usize {
    listing
        .lines()
        .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()))
        .count()
}

fn finish(mut child: Child) -> Output {
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("job did not finish");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn two_jobs_that_cannot_both_fit_run_in_turn() {
    let dir = state("in-turn");
    let work = scratch("in-turn-work");
    let first = held(&dir, &work, "a", "4G");

    let second = pace(&dir, "6G/16G")
        .current_dir(&work)
        .args(["--mem", "4G"])
        .args(shell(&touch("b.ran")))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("second job to queue", || jobs(&dir) == 2);
    // Several polls pass and it is still held back.
    std::thread::sleep(Duration::from_millis(400));
    assert!(!work.join("b.ran").exists(), "second job ran alongside");

    let status = run(pace(&dir, "6G/16G").arg("status"));
    let listing = text(&status.stdout);
    assert!(listing.contains("running"), "{listing}");
    assert!(listing.contains("waiting"), "{listing}");

    release(&work, "a");
    assert!(finish(first).status.success());
    let out = finish(second);
    assert!(out.status.success());
    assert!(work.join("b.ran").exists());
    let stderr = text(&out.stderr);
    assert_only_pace_lines(&stderr);
    assert!(stderr.contains("queued"), "{stderr}");
    assert!(stderr.contains("do not run this command again"), "{stderr}");
    assert!(stderr.contains("starting"), "{stderr}");
    assert_eq!(jobs(&dir), 0);
}

#[test]
fn a_job_started_inside_another_runs_at_once_and_records_nothing() {
    // Marked: the outer job holds 4G of 6G, so this would queue were it not
    // inside that job. The inner command lists the queue.
    let dir = state("nested");
    let work = scratch("nested-work");
    let outer = held(&dir, &work, "a", "4G");
    let out = run(pace(&dir, "6G/16G")
        .env("PACE_JOB", only_seq(&dir))
        .args(["--mem", "4G", PACE, "status"]));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(status_rows(&text(&out.stdout)), 1, "{}", text(&out.stdout));
    assert!(!text(&out.stderr).contains("queued"));
    release(&work, "a");
    assert!(finish(outer).status.success());

    // Mark stripped: the nested copy finds the outer root among its
    // ancestors.
    let dir = state("nested-stripped");
    let inner = format!("{} --mem 4G {} status", quote(PACE), quote(PACE));
    let script = if cfg!(windows) {
        format!("Remove-Item Env:PACE_JOB; & {inner}")
    } else {
        format!("env -u PACE_JOB {inner}")
    };
    let out = run(pace(&dir, "6G/16G")
        .current_dir(&work)
        .args(["--mem", "4G"])
        .args(shell(&script)));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!text(&out.stderr).contains("queued"));
    assert_eq!(status_rows(&text(&out.stdout)), 1, "{}", text(&out.stdout));
}

/// Whether process `pid` still exists.
fn exists(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }
    #[cfg(windows)]
    {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .unwrap();
        text(&out.stdout).contains(&format!("\"{pid}\""))
    }
}

#[test]
fn killing_a_wrapper_frees_its_place_only_once_its_processes_are_gone() {
    let dir = state("killed");
    let work = scratch("killed-work");
    let mut first = held(&dir, &work, "a", "4G");
    let root: u32 = std::fs::read_to_string(work.join("a.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SIGKILL on Unix, TerminateProcess on Windows: the wrapper cannot act.
    first.kill().unwrap();
    first.wait().unwrap();

    let second = pace(&dir, "6G/16G")
        .current_dir(&work)
        .args(["--mem", "4G"])
        .args(shell(&touch("b.ran")))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    if exists(root) {
        // The tree outlived its wrapper (Unix): the place stays taken.
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !work.join("b.ran").exists() || !exists(root),
            "started while the killed job's root was alive"
        );
        release(&work, "a");
    }
    wait_for("killed job's root to exit", || !exists(root));
    let out = finish(second);
    assert!(out.status.success());
    assert!(work.join("b.ran").exists());
}

#[cfg(unix)]
mod unix {
    use super::*;

    #[test]
    fn stdin_reaches_the_command_and_stderr_passes_through() {
        let dir = state("stdin");
        let mut child = pace(&dir, "8G/16G")
            .args(["sh", "-c", "cat; echo err >&2; exit 7"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(b"hello\n").unwrap();
        let out = finish(child);
        assert_eq!(out.status.code(), Some(7));
        assert_eq!(text(&out.stdout), "hello\n");
        assert_eq!(text(&out.stderr), "err\n");
    }

    #[test]
    fn own_subcommand_wins_but_after_double_dash_a_command_named_status_runs() {
        let dir = state("status-cmd");
        let bin = scratch("status-cmd-bin");
        let script = bin.join("status");
        std::fs::write(&script, "#!/bin/sh\necho ran-status-command\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());

        let out = run(pace(&dir, "8G/16G").env("PATH", &path).arg("status"));
        assert!(!text(&out.stdout).contains("ran-status-command"));

        let out = run(pace(&dir, "8G/16G")
            .env("PATH", &path)
            .args(["--", "status"]));
        assert!(out.status.success());
        assert_eq!(text(&out.stdout), "ran-status-command\n");
    }
}
