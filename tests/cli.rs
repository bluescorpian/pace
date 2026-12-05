//! The binary end to end, against a private state directory (`PACE_DIR`) and
//! an injected capacity (`PACE_CAPACITY`). Commands are tiny: the tool itself
//! where a portable command will do, `sh` on Unix where a job must be held
//! open until the test releases it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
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

#[cfg(unix)]
mod unix {
    use super::*;
    use std::process::Child;

    fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A job that marks `<tag>.started` and runs until `<tag>.release` exists.
    fn held(dir: &Path, work: &Path, tag: &str, mem: &str) -> Child {
        let script = format!(
            "echo $$ > {tag}.pid; touch {tag}.started; \
             while [ ! -f {tag}.release ]; do sleep 0.05; done"
        );
        let child = pace(dir, "6G/16G")
            .current_dir(work)
            .args(["--mem", mem, "sh", "-c", &script])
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

    fn finish(mut child: Child) -> Output {
        let deadline = Instant::now() + Duration::from_secs(20);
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

    #[test]
    fn two_jobs_that_cannot_both_fit_run_in_turn() {
        let dir = state("in-turn");
        let work = scratch("in-turn-work");
        let first = held(&dir, &work, "a", "4G");

        let second = pace(&dir, "6G/16G")
            .current_dir(&work)
            .args(["--mem", "4G", "sh", "-c", "touch b.ran"])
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

    /// The seq of the only job in the queue.
    fn only_seq(dir: &Path) -> String {
        let entry = std::fs::read_dir(dir.join("jobs"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|x| x == "json"))
            .unwrap();
        entry.file_stem().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn a_job_started_inside_another_runs_at_once_and_records_nothing() {
        // Marked: the outer job holds 4G of 6G, so this would queue were it
        // not inside that job.
        let dir = state("nested");
        let work = scratch("nested-work");
        let outer = held(&dir, &work, "a", "4G");
        let listing = format!("ls {}/jobs", dir.display());
        let out = run(pace(&dir, "6G/16G")
            .env("PACE_JOB", only_seq(&dir))
            .args(["--mem", "4G", "sh", "-c", &listing]));
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout).matches(".json").count(), 1);
        assert!(!text(&out.stderr).contains("queued"));
        release(&work, "a");
        assert!(finish(outer).status.success());

        // Mark stripped: the nested copy finds the outer root among its
        // ancestors.
        let dir = state("nested-stripped");
        let script = format!(
            "env -u PACE_JOB {PACE} --mem 4G sh -c 'ls {}/jobs > inner.txt'",
            dir.display()
        );
        let out = run(pace(&dir, "6G/16G")
            .current_dir(&work)
            .args(["--mem", "4G", "sh", "-c", &script]));
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert!(!text(&out.stderr).contains("queued"));
        let listing = std::fs::read_to_string(work.join("inner.txt")).unwrap();
        assert_eq!(listing.matches(".json").count(), 1, "{listing}");
    }

    #[test]
    fn killing_a_wrapper_frees_its_place_only_once_its_processes_are_gone() {
        let dir = state("killed");
        let work = scratch("killed-work");
        let mut first = held(&dir, &work, "a", "4G");
        let root: i32 = std::fs::read_to_string(work.join("a.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        first.kill().unwrap(); // SIGKILL: the wrapper cannot pass it on.
        first.wait().unwrap();

        let second = pace(&dir, "6G/16G")
            .current_dir(&work)
            .args(["--mem", "4G", "sh", "-c", "touch b.ran"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !work.join("b.ran").exists(),
            "started while the killed job's root was alive"
        );

        release(&work, "a");
        // SAFETY: signal 0 only checks that the process exists.
        wait_for(
            "orphaned root to exit",
            || unsafe { libc::kill(root, 0) } != 0,
        );
        let out = finish(second);
        assert!(out.status.success());
        assert!(work.join("b.ran").exists());
    }
}
