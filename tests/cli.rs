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

/// The one JSON document a `--json` report printed, checked for its schema
/// version.
fn json_doc(out: &Output) -> serde_json::Value {
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).expect(&stdout);
    assert_eq!(doc["version"], 1, "{stdout}");
    doc
}

const GIB: u64 = 1 << 30;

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
    let doc = json_doc(&run(pace(&dir, "8G/16G").args(["status", "--json"])));
    assert_eq!(doc["jobs"], serde_json::json!([]));
}

#[test]
fn json_is_a_flag_of_the_reports_only() {
    let dir = state("json-flag");
    // Before the command or `--` it is pace's; after, the command's.
    let doc = json_doc(&run(pace(&dir, "8G/16G")
        .env("PACE_PRESSURE", "none")
        .args(["why", "--json", "--", PACE, "--version"])));
    assert_eq!(doc["command"], serde_json::json!([PACE, "--version"]));
    let out = run(pace(&dir, "8G/16G")
        .env("PACE_PRESSURE", "none")
        .args(["why", PACE, "--json"]));
    assert!(out.status.success(), "{}", text(&out.stderr));
    let report = text(&out.stdout);
    assert!(
        serde_json::from_str::<serde_json::Value>(&report).is_err(),
        "{report}"
    );
    assert!(report.contains("--json"), "{report}");

    // The run form warns and still runs the command.
    let out = run(pace(&dir, "8G/16G").args(["--json", PACE, "--version"]));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        format!("pace {}\n", env!("CARGO_PKG_VERSION"))
    );
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("warning") && stderr.contains("--json"),
        "{stderr}"
    );
    assert_only_pace_lines(&stderr);

    for args in [
        &["status", "--json", "extra"][..],
        &["status", "--bogus"],
        &["history", "--json", "--json"],
        &["history", "x"],
    ] {
        let out = run(pace(&dir, "8G/16G").args(args));
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert_only_pace_lines(&text(&out.stderr));
    }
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
    // Unknown, unbuilt and malformed flags warn; working ones do not.
    let warns = |flag: &str| {
        stderr
            .lines()
            .any(|l| l.contains("warning") && l.contains(flag))
    };
    for flag in ["--frobnicate", "--mem", "--colour"] {
        assert!(warns(flag), "no warning for {flag}: {stderr}");
    }
    for flag in ["--name", "--priority", "--timeout"] {
        assert!(!warns(flag), "warning for working {flag}: {stderr}");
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

    let doc = json_doc(&run(pace(&dir, "6G/16G").args(["status", "--json"])));
    let jobs_json = doc["jobs"].as_array().unwrap();
    assert_eq!(jobs_json.len(), 2, "{doc}");
    let states: Vec<&str> = jobs_json
        .iter()
        .map(|j| j["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["running", "waiting"], "{doc}");
    for job in jobs_json {
        assert!(job["id"].is_u64(), "{doc}");
        assert_eq!(job["class"], "normal", "{doc}");
        assert_eq!(job["expected_mem"], 4 * GIB, "{doc}");
        assert!(job["arrived_ms"].as_u64().unwrap() <= doc["now_ms"].as_u64().unwrap());
        // The OS may spell the directory another way (a symlinked temp
        // directory on macOS, 8.3 names on Windows): its own name is fixed.
        let cwd = Path::new(job["cwd"].as_str().unwrap());
        assert_eq!(cwd.file_name(), work.file_name(), "{doc}");
        assert!(job["command"].is_array(), "{doc}");
        assert!(job.get("started_ms").is_some() && job.get("measured_mem").is_some());
    }
    assert!(jobs_json[0]["started_ms"].is_u64(), "{doc}");
    assert!(jobs_json[1]["started_ms"].is_null(), "{doc}");
    assert_eq!(
        jobs_json[1]["command"],
        serde_json::json!(shell(&touch("b.ran"))),
        "{doc}"
    );
    assert_eq!(doc["memory"]["total"], 16 * GIB, "{doc}");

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
fn status_json_reports_a_jobs_expected_duration_once_it_has_a_success() {
    let dir = state("expected-duration");
    let work = scratch("expected-duration-work");
    let expected = |dir: &Path| {
        let doc = json_doc(&run(pace(dir, "6G/16G").args(["status", "--json"])));
        let jobs = doc["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 1, "{doc}");
        jobs[0]["expected_duration_ms"].clone()
    };

    // No recorded run: the field is present and null.
    let first = held(&dir, &work, "a", "1G");
    assert!(expected(&dir).is_null());
    release(&work, "a");
    assert!(finish(first).status.success());

    // The same command again, now with one successful run behind it.
    for ext in ["started", "release"] {
        std::fs::remove_file(work.join(format!("a.{ext}"))).unwrap();
    }
    let second = held(&dir, &work, "a", "1G");
    let ms = expected(&dir);
    assert!(ms.as_u64().is_some_and(|ms| ms > 0), "{ms}");
    release(&work, "a");
    assert!(finish(second).status.success());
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

#[test]
fn pace_0_runs_the_command_directly_and_any_other_value_changes_nothing() {
    // The held job takes 4G of 6G, so a second 4G job would queue.
    let dir = state("off");
    let work = scratch("off-work");
    let outer = held(&dir, &work, "a", "4G");

    let out = run(pace(&dir, "6G/16G")
        .env("PACE", "0")
        .args(["--mem", "4G", PACE, "status"]));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        !text(&out.stderr).contains("queued"),
        "{}",
        text(&out.stderr)
    );
    // The listing shows only the held job: the command is not in the queue.
    assert_eq!(status_rows(&text(&out.stdout)), 1, "{}", text(&out.stdout));

    let other = pace(&dir, "6G/16G")
        .env("PACE", "1")
        .args(["--mem", "4G", PACE, "--version"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("PACE=1 job to queue", || jobs(&dir) == 2);
    release(&work, "a");
    assert!(finish(outer).status.success());
    assert!(finish(other).status.success());

    let listing = text(&run(pace(&dir, "6G/16G").arg("history")).stdout);
    assert!(listing.contains("--version"), "{listing}");
    assert!(!listing.contains("status"), "{listing}");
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

// The repo shim (`pace init`, decision 25). "Absent" is a PATH with no
// directory holding a pace binary; "present" puts the built one in front.

const PACE_EXE: &str = if cfg!(windows) { "pace.exe" } else { "pace" };

fn path_without_pace() -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap();
    std::env::join_paths(std::env::split_paths(&path).filter(|d| !d.join(PACE_EXE).exists()))
        .unwrap()
}

fn path_with(dir: &Path) -> std::ffi::OsString {
    let rest = path_without_pace();
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&rest)))
        .unwrap()
}

fn built_pace_dir() -> PathBuf {
    Path::new(PACE).parent().unwrap().to_path_buf()
}

fn init(form: &str, dest: &Path) -> PathBuf {
    let out = run(Command::new(PACE).args(["init", form]).arg(dest));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(dest.is_file());
    dest.to_path_buf()
}

/// A command that prints whether it runs as a pace job.
fn job_probe() -> Vec<String> {
    if cfg!(windows) {
        // `set PACE` lists every PACE* variable and exits 0 while one is set;
        // PACE_DIR always is, so it succeeds bare and under pace alike.
        // (`set PACE_JOB` alone exits 1 when PACE_JOB is unset.)
        ["cmd", "/c", "set", "PACE"].map(String::from).to_vec()
    } else {
        shell("echo job=${PACE_JOB:-none}")
    }
}

fn saw_job(stdout: &str) -> bool {
    if cfg!(windows) {
        assert!(
            stdout.contains("PACE_DIR="),
            "probe did not run: {stdout:?}"
        );
        stdout.contains("PACE_JOB=")
    } else {
        assert!(stdout.contains("job="), "probe did not run: {stdout:?}");
        !stdout.contains("job=none")
    }
}

/// Runs `cmd` with `input` on stdin.
fn run_with_stdin(cmd: &mut Command, input: &[u8]) -> Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child.stdin.take().unwrap().write_all(input).unwrap();
    finish(child)
}

/// What every shim relies on from every later pace (src/init.rs): `pace
/// --version` prints `pace ` first on stdout, and `pace -- CMD` runs CMD.
#[test]
fn the_contract_shims_rely_on_holds() {
    let out = run(Command::new(PACE).arg("--version"));
    assert!(out.status.success());
    assert!(
        text(&out.stdout).starts_with("pace "),
        "{}",
        text(&out.stdout)
    );

    let dir = state("contract");
    let out = run(pace(&dir, "8G/16G").args(["--"]).args(job_probe()));
    assert!(saw_job(&text(&out.stdout)), "{}", text(&out.stderr));
}

#[test]
fn init_never_replaces_an_existing_file_unless_forced() {
    let work = scratch("init-force");
    let printed = run(Command::new(PACE).args(["init", "sh", "-"]));
    assert!(printed.status.success());
    assert!(text(&printed.stdout).starts_with("#!/bin/sh"));

    let dest = work.join("pace.sh");
    std::fs::write(&dest, "mine\n").unwrap();
    let out = run(Command::new(PACE).args(["init", "sh"]).arg(&dest));
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "mine\n");

    let out = run(Command::new(PACE)
        .args(["init", "--force", "sh"])
        .arg(&dest));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(std::fs::read(&dest).unwrap(), printed.stdout);

    // A directory gets the form's default name.
    let out = run(Command::new(PACE).args(["init", "node"]).arg(&work));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(work.join("pace.mjs").is_file());
}

#[test]
fn node_snippet_runs_the_step_under_pace_only_when_pace_is_usable() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("SKIPPED: node not found on PATH");
        return;
    }
    let dir = state("shim-node");
    let work = scratch("shim-node-work");
    init("node", &work.join("pace.mjs"));
    std::fs::write(
        work.join("gate.mjs"),
        "import { spawnSync } from \"node:child_process\";\n\
         import { withPace } from \"./pace.mjs\";\n\
         const [cmd, args] = withPace(process.argv[2], process.argv.slice(3));\n\
         const r = spawnSync(cmd, args, { stdio: \"inherit\" });\n\
         process.exit(r.status ?? 99);\n",
    )
    .unwrap();
    let gate = |path: std::ffi::OsString, pace_off: bool| {
        let mut cmd = Command::new(which("node"));
        cmd.current_dir(&work)
            .env("PATH", path)
            .env("PACE_DIR", &dir)
            .env("PACE_CAPACITY", "8G/16G")
            .env_remove("PACE_JOB")
            .env_remove("PACE")
            .arg("gate.mjs")
            .args(job_probe());
        if pace_off {
            cmd.env("PACE", "0");
        }
        run(&mut cmd)
    };

    let out = gate(path_without_pace(), false);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!saw_job(&text(&out.stdout)), "ran under pace while absent");

    let out = gate(path_with(&built_pace_dir()), false);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(saw_job(&text(&out.stdout)), "did not run under pace");

    let out = gate(path_with(&built_pace_dir()), true);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!saw_job(&text(&out.stdout)), "PACE=0 still ran under pace");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = scratch("shim-node-fake");
        let fake = bin.join("pace");
        std::fs::write(&fake, "#!/bin/sh\necho 'other tool 1.0'\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = gate(path_with(&bin), false);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert!(!saw_job(&text(&out.stdout)), "ran under an unrelated pace");
    }
}

/// The full path of `program` on PATH.
fn which(program: &str) -> PathBuf {
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{program}.exe"), format!("{program}.cmd")]
    } else {
        vec![program.to_owned()]
    };
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{program} not on PATH"))
}

#[cfg(unix)]
mod sh_shim {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const STEP: &str = "cat; printf '%s|' \"$@\"; echo \"job=${PACE_JOB:-none}\"; exit 3";

    fn shim(name: &str) -> (PathBuf, PathBuf) {
        let work = scratch(name);
        (init("sh", &work.join("pace.sh")), work)
    }

    fn step(shim: &Path, path: std::ffi::OsString, dir: &Path) -> Command {
        let mut cmd = Command::new(shim);
        cmd.env("PATH", path)
            .env("PACE_DIR", dir)
            .env("PACE_CAPACITY", "8G/16G")
            .env_remove("PACE_JOB")
            .env_remove("PACE")
            .args(["sh", "-c", STEP, "step", "a b", "c"]);
        cmd
    }

    /// A directory holding an executable `pace` with this script body.
    fn fake_pace(name: &str, body: &str) -> PathBuf {
        let bin = scratch(name);
        let file = bin.join("pace");
        std::fs::write(&file, body).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[test]
    fn without_pace_the_step_runs_bare_with_its_status_args_stdin_and_output() {
        let dir = state("sh-absent");
        let (shim, _) = shim("sh-absent-work");
        let out = run_with_stdin(&mut step(&shim, path_without_pace(), &dir), b"in\n");
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(text(&out.stdout), "in\na b|c|job=none\n");
        assert_eq!(text(&out.stderr), "");
    }

    #[test]
    fn with_pace_the_step_runs_under_it_intact() {
        let dir = state("sh-present");
        let (shim, _) = shim("sh-present-work");
        let mut cmd = step(&shim, path_with(&built_pace_dir()), &dir);
        let out = run_with_stdin(&mut cmd, b"in\n");
        assert_eq!(out.status.code(), Some(3));
        let stdout = text(&out.stdout);
        assert!(stdout.starts_with("in\na b|c|job="), "{stdout}");
        assert!(saw_job(&stdout), "{stdout}");
        assert_only_pace_lines(&text(&out.stderr));
    }

    #[test]
    fn pace_0_runs_the_step_bare_even_with_pace_present() {
        let dir = state("sh-off");
        let (shim, _) = shim("sh-off-work");
        let mut cmd = step(&shim, path_with(&built_pace_dir()), &dir);
        let out = run_with_stdin(cmd.env("PACE", "0"), b"in\n");
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(text(&out.stdout), "in\na b|c|job=none\n");
        assert_eq!(jobs(&dir), 0);
    }

    #[test]
    fn a_broken_or_unrelated_pace_never_stops_the_step() {
        let dir = state("sh-broken");
        let (shim, _) = shim("sh-broken-work");
        let fakes = [
            fake_pace(
                "sh-fake-other",
                "#!/bin/sh\necho 'other tool 1.0'\nexit 0\n",
            ),
            fake_pace("sh-fake-fails", "#!/bin/sh\nexit 1\n"),
            fake_pace("sh-fake-noexec", "\x7fELF garbage"),
        ];
        for bin in &fakes {
            let out = run_with_stdin(&mut step(&shim, path_with(bin), &dir), b"in\n");
            assert_eq!(out.status.code(), Some(3), "{bin:?}: {}", text(&out.stderr));
            assert_eq!(text(&out.stdout), "in\na b|c|job=none\n", "{bin:?}");
        }
    }

    #[test]
    fn a_shimmed_step_queues_like_any_job() {
        let dir = state("sh-queue");
        let (shim, work) = shim("sh-queue-work");
        let first = held(&dir, &work, "a", "4G");
        // No --mem: the shim's step takes the default size, which does not
        // fit beside the held job.
        let second = Command::new(&shim)
            .current_dir(&work)
            .env("PATH", path_with(&built_pace_dir()))
            .env("PACE_DIR", &dir)
            .env("PACE_CAPACITY", "6G/16G")
            .env_remove("PACE_JOB")
            .env_remove("PACE")
            .args(shell(&touch("b.ran")))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_for("shimmed step to queue", || jobs(&dir) == 2);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!work.join("b.ran").exists(), "shimmed step ran alongside");
        release(&work, "a");
        assert!(finish(first).status.success());
        let out = finish(second);
        assert!(out.status.success());
        assert!(work.join("b.ran").exists());
        assert!(
            text(&out.stderr).contains("queued"),
            "{}",
            text(&out.stderr)
        );
    }
}

#[cfg(windows)]
mod cmd_shim {
    use super::*;

    /// Arguments cmd.exe likes to rewrite.
    const AWKWARD: [&str; 6] = ["two words", "100%", "%PATH%", "bang!", "say \"hi\"", "(x)"];

    fn json(args: &[&str]) -> String {
        let quoted: Vec<String> = args
            .iter()
            .map(|a| format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect();
        format!("[{}]", quoted.join(","))
    }

    fn runs(file: &Path) -> usize {
        std::fs::read_to_string(file).map_or(0, |s| s.lines().count())
    }

    #[test]
    fn awkward_arguments_reach_the_step_exactly_once_with_its_status() {
        if Command::new("node").arg("--version").output().is_err() {
            eprintln!("SKIPPED: node not found on PATH (it echoes argv exactly)");
            return;
        }
        let dir = state("cmd-args");
        let work = scratch("cmd-args-work");
        let shim = init("cmd", &work.join("pace.cmd"));
        let echo = work.join("argv.js");
        std::fs::write(
            &echo,
            "require('fs').appendFileSync(process.env.RUNS_FILE, 'x\\n');\n\
             console.log(JSON.stringify(process.argv.slice(2)));\n\
             process.exit(3);\n",
        )
        .unwrap();
        let node = which("node");
        let node = node.to_str().unwrap();
        let echo = echo.to_str().unwrap();
        for (name, path) in [
            ("absent", path_without_pace()),
            ("present", path_with(&built_pace_dir())),
        ] {
            let count = work.join(format!("{name}.runs"));
            // Launched as a user or gate script would, through cmd with
            // the line given verbatim. Rust's std quoting for a .cmd target
            // (`%` as `%%cd:~,%`) relies on cmd re-expanding the line, which
            // nothing a user types does; testing through it would pin std's
            // escaping, not the shim. At the prompt `%PATH%` expands before
            // anything runs, so it is typed `^%PATH^%` to reach the shim.
            let line = format!(
                "\"\"{}\" \"{node}\" \"{echo}\" \"two words\" 100% ^%PATH^% bang! \"say \\\"hi\\\"\" (x)\"",
                shim.display()
            );
            let mut cmd = Command::new("cmd");
            std::os::windows::process::CommandExt::raw_arg(cmd.args(["/d", "/s", "/c"]), line);
            cmd.env("PATH", path)
                .env("PACE_DIR", &dir)
                .env("PACE_CAPACITY", "8G/16G")
                .env_remove("PACE_JOB")
                .env_remove("PACE")
                .env("RUNS_FILE", &count);
            let out = run(&mut cmd);
            assert_eq!(out.status.code(), Some(3), "{name}: {}", text(&out.stderr));
            assert_eq!(text(&out.stdout).trim_end(), json(&AWKWARD), "{name}");
            assert_eq!(runs(&count), 1, "{name}: step ran other than once");
        }
    }

    #[test]
    fn a_command_script_step_runs_once_and_returns_its_status() {
        let dir = state("cmd-target");
        let work = scratch("cmd-target-work");
        let shim = init("cmd", &work.join("pace.cmd"));
        let target = work.join("step.cmd");
        std::fs::write(
            &target,
            "@echo off\r\necho ran>>\"%RUNS_FILE%\"\r\nexit /b 4\r\n",
        )
        .unwrap();
        for (name, path) in [
            ("absent", path_without_pace()),
            ("present", path_with(&built_pace_dir())),
        ] {
            let count = work.join(format!("{name}.runs"));
            let out =
                run(step(&shim, path, &dir, &[target.to_str().unwrap()]).env("RUNS_FILE", &count));
            assert_eq!(out.status.code(), Some(4), "{name}: {}", text(&out.stderr));
            assert_eq!(runs(&count), 1, "{name}: step ran other than once");
        }
    }

    fn shim(name: &str) -> PathBuf {
        init("cmd", &scratch(name).join("pace.cmd"))
    }

    fn step(shim: &Path, path: std::ffi::OsString, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(shim);
        cmd.env("PATH", path)
            .env("PACE_DIR", dir)
            .env("PACE_CAPACITY", "8G/16G")
            .env_remove("PACE_JOB")
            .env_remove("PACE")
            .args(args);
        cmd
    }

    const PROBE: [&str; 4] = ["cmd", "/c", "set", "PACE"];

    /// A directory holding a `pace.exe` with these bytes, or a copy of
    /// `copy_of` when given.
    fn fake_pace(name: &str, copy_of: Option<&Path>, bytes: &[u8]) -> PathBuf {
        let bin = scratch(name);
        match copy_of {
            Some(src) => std::fs::copy(src, bin.join("pace.exe")).map(drop).unwrap(),
            None => std::fs::write(bin.join("pace.exe"), bytes).unwrap(),
        }
        bin
    }

    #[test]
    fn without_pace_the_step_runs_bare_with_its_status_stdin_and_output() {
        let dir = state("cmd-absent");
        let shim = shim("cmd-absent-work");
        let out = run(&mut step(&shim, path_without_pace(), &dir, &PROBE));
        assert!(!saw_job(&text(&out.stdout)));
        let out = run(&mut step(
            &shim,
            path_without_pace(),
            &dir,
            &["cmd", "/c", "exit", "3"],
        ));
        assert_eq!(out.status.code(), Some(3));
        let out = run_with_stdin(
            &mut step(&shim, path_without_pace(), &dir, &["findstr", "x"]),
            b"x1\r\ny2\r\n",
        );
        assert_eq!(text(&out.stdout).trim_end(), "x1");
    }

    #[test]
    fn with_pace_the_step_runs_under_it_and_pace_0_turns_that_off() {
        let dir = state("cmd-present");
        let shim = shim("cmd-present-work");
        let path = path_with(&built_pace_dir());
        let out = run(&mut step(&shim, path.clone(), &dir, &PROBE));
        assert!(saw_job(&text(&out.stdout)), "{}", text(&out.stderr));
        let out = run(&mut step(
            &shim,
            path.clone(),
            &dir,
            &["cmd", "/c", "exit", "3"],
        ));
        assert_eq!(out.status.code(), Some(3));
        let out = run(step(&shim, path, &dir, &PROBE).env("PACE", "0"));
        assert!(!saw_job(&text(&out.stdout)));
        assert_eq!(jobs(&dir), 0);
    }

    #[test]
    fn a_broken_or_unrelated_pace_never_stops_the_step() {
        let dir = state("cmd-broken");
        let shim = shim("cmd-broken-work");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let fakes = [
            fake_pace("cmd-fake-other", Some(&system.join("whoami.exe")), b""),
            fake_pace("cmd-fake-garbage", None, b"not a program"),
        ];
        for bin in &fakes {
            let out = run(&mut step(
                &shim,
                path_with(bin),
                &dir,
                &["cmd", "/c", "exit", "3"],
            ));
            assert_eq!(out.status.code(), Some(3), "{bin:?}: {}", text(&out.stderr));
        }
    }
}

// Measured memory, history, runtime limits. `PACE_PEAK` stands in
// for every memory measurement, so nothing here uses real memory.

/// A shell command that exits with the code in `$CODE`.
fn exit_code_script() -> Vec<String> {
    shell(if cfg!(windows) {
        "exit [int]$env:CODE"
    } else {
        "exit $CODE"
    })
}

fn why(dir: &Path, work: &Path, cmd: &[String]) -> String {
    let out = run(pace(dir, "6G/16G")
        .current_dir(work)
        .env("PACE_PRESSURE", "none")
        .arg("why")
        .args(cmd));
    assert!(out.status.success(), "{}", text(&out.stderr));
    text(&out.stdout)
}

#[test]
fn a_seen_peak_sets_the_expected_memory_and_why_starts_nothing() {
    let dir = state("known-peak");
    let work = scratch("known-peak-work");
    let cmd = exit_code_script();
    let out = run(pace(&dir, "6G/16G")
        .current_dir(&work)
        .env("PACE_PEAK", "5G")
        .env("CODE", "0")
        .args(&cmd));
    assert!(out.status.success(), "{}", text(&out.stderr));

    let report = why(&dir, &work, &cmd);
    assert!(report.contains("expected memory: 5.0 GiB"), "{report}");
    assert!(report.contains("would start now"), "{report}");
    let doc = json_doc(&run(pace(&dir, "6G/16G")
        .current_dir(&work)
        .env("PACE_PRESSURE", "none")
        .args(["why", "--json"])
        .args(&cmd)));
    assert_eq!(doc["verdict"], "start", "{doc}");
    assert!(doc["wait"].is_null(), "{doc}");
    assert_eq!(doc["expected_mem"]["bytes"], 5 * GIB, "{doc}");

    // Beside a running 2G job, 4G of 6G is free: the 5G job would wait.
    let first = held(&dir, &work, "a", "2G");
    let report = why(&dir, &work, &cmd);
    assert!(report.contains("would wait"), "{report}");
    let doc = json_doc(&run(pace(&dir, "6G/16G")
        .current_dir(&work)
        .env("PACE_PRESSURE", "none")
        .args(["why", "--json"])
        .args(&cmd)));
    assert_eq!(doc["verdict"], "wait", "{doc}");
    assert_eq!(doc["expected_mem"]["bytes"], 5 * GIB, "{doc}");
    assert_eq!(doc["expected_mem"]["from"], "history", "{doc}");
    let wait = &doc["wait"];
    assert_eq!(wait["reason"], "memory", "{doc}");
    assert_eq!(wait["need"], 5 * GIB, "{doc}");
    assert!(wait["free"].as_i64().unwrap() < (5 * GIB) as i64, "{doc}");
    assert_eq!(wait["running_jobs"], 1, "{doc}");
    // And a real run of it queues.
    let second = pace(&dir, "6G/16G")
        .current_dir(&work)
        .env("CODE", "0")
        .args(&cmd)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("second job to queue", || jobs(&dir) == 2);
    release(&work, "a");
    assert!(finish(first).status.success());
    let out = finish(second);
    assert!(
        text(&out.stderr).contains("queued"),
        "{}",
        text(&out.stderr)
    );

    // `why` starts nothing and records nothing. The listing is compared
    // without its age column, which ticks over between the two reads.
    let history = || -> Vec<String> {
        text(&run(pace(&dir, "6G/16G").arg("history")).stdout)
            .lines()
            .map(|l| {
                l.split_once(" ago ")
                    .map_or(l, |(_, rest)| rest)
                    .trim_start()
                    .to_owned()
            })
            .collect()
    };
    let before = history();
    let touched = work.join("why.ran");
    why(&dir, &work, &shell(&touch("why.ran")));
    assert!(!touched.exists());
    assert_eq!(jobs(&dir), 0);
    assert_eq!(history(), before);
}

#[test]
fn a_fast_failure_leaves_the_estimate_alone() {
    let dir = state("fast-failure");
    let work = scratch("fast-failure-work");
    let cmd = exit_code_script();
    for (code, peak) in [("0", "1G"), ("3", "9G")] {
        run(pace(&dir, "6G/16G")
            .current_dir(&work)
            .env("PACE_PEAK", peak)
            .env("CODE", code)
            .args(&cmd));
    }
    let report = why(&dir, &work, &cmd);
    assert!(report.contains("expected memory: 1.0 GiB"), "{report}");
}

#[test]
fn a_new_worktree_of_a_known_repository_is_not_cold() {
    let dir = state("worktree");
    let repo = scratch("worktree-repo");
    let git = |cwd: &Path, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(cwd)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
    };
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let cmd = exit_code_script();
    run(pace(&dir, "6G/16G")
        .current_dir(&repo)
        .env("PACE_PEAK", "3G")
        .env("CODE", "0")
        .args(&cmd));
    let tree = repo.parent().unwrap().join("worktree-repo-feature");
    let _ = std::fs::remove_dir_all(&tree);
    git(&repo, &["worktree", "add", "-q", tree.to_str().unwrap()]);
    // Found through the repository, not merely by program name.
    let report = why(&dir, &tree, &cmd);
    assert!(report.contains("expected memory: 3.0 GiB"), "{report}");
    assert!(report.contains("another worktree"), "{report}");
}

#[test]
fn a_name_is_the_key_history_knows_a_job_by() {
    let dir = state("named");
    let work = scratch("named-work");
    run(pace(&dir, "6G/16G")
        .current_dir(&work)
        .env("PACE_PEAK", "3G")
        .args(["--name", "build", "--", PACE, "--version"]));
    let named = |args: &[&str]| {
        let out = run(pace(&dir, "6G/16G")
            .current_dir(&work)
            .env("PACE_PRESSURE", "none")
            .arg("why")
            .args(args));
        text(&out.stdout)
    };
    let report = named(&["--name", "build", "--", PACE, "status"]);
    assert!(report.contains("expected memory: 3.0 GiB"), "{report}");
    let report = named(&["--", PACE, "--version"]);
    assert!(!report.contains("3.0 GiB"), "{report}");
}

#[test]
fn a_job_past_its_limit_is_stopped_and_exits_124() {
    let dir = state("timeout");
    let script = if cfg!(windows) {
        "Start-Sleep 30"
    } else {
        "sleep 30"
    };
    for via_env in [false, true] {
        let mut cmd = pace(&dir, "8G/16G");
        if via_env {
            cmd.env("PACE_TIMEOUT", "1");
        } else {
            cmd.args(["--timeout", "1s"]);
        }
        let started = Instant::now();
        let out = run(cmd.args(shell(script)));
        assert_eq!(out.status.code(), Some(124), "{}", text(&out.stderr));
        assert!(started.elapsed() < Duration::from_secs(15));
        // The stop line says how to change or turn off the limit.
        let stderr = text(&out.stderr);
        let line = stderr
            .lines()
            .find(|l| l.contains("runtime limit"))
            .unwrap_or_else(|| panic!("no stop line: {stderr}"));
        for word in ["--timeout", "PACE_TIMEOUT", "0"] {
            assert!(line.contains(word), "{word} not named: {line}");
        }
    }
}

#[test]
fn every_run_is_recorded_and_history_is_bounded_per_command() {
    let dir = state("history");
    std::fs::write(
        dir.join("config.toml"),
        "poll_interval_ms = 50\nhistory_runs = 2\n",
    )
    .unwrap();
    let work = scratch("history-work");
    let cmd = exit_code_script();
    for code in ["0", "4", "5"] {
        run(pace(&dir, "8G/16G")
            .current_dir(&work)
            .env("PACE_PEAK", "1G")
            .env("CODE", code)
            .args(&cmd));
    }
    run(pace(&dir, "8G/16G").args([PACE, "--version"]));
    let out = run(pace(&dir, "8G/16G").arg("history"));
    assert!(out.status.success());
    let listing = text(&out.stdout);
    assert_eq!(listing.lines().count(), 4, "{listing}");
    assert!(listing.contains("--version"), "{listing}");
    // The oldest run of the bounded command (exit 0) was dropped; each row
    // shows its exit status and peak.
    let exits: Vec<&str> = listing
        .lines()
        .filter(|r| r.contains("CODE"))
        .inspect(|r| assert!(r.contains("1.0 GiB"), "{listing}"))
        .filter_map(|r| r.split_whitespace().nth(2))
        .collect();
    assert_eq!(exits, ["4", "5"], "{listing}");

    let doc = json_doc(&run(pace(&dir, "8G/16G").args(["history", "--json"])));
    let runs = doc["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 3, "{doc}");
    let shell_runs: Vec<&serde_json::Value> = runs
        .iter()
        .filter(|r| r["command"] == serde_json::json!(cmd))
        .collect();
    let codes: Vec<i64> = shell_runs
        .iter()
        .map(|r| r["exit_code"].as_i64().unwrap())
        .collect();
    assert_eq!(codes, [4, 5], "{doc}");
    for r in &shell_runs {
        assert_eq!(r["peak_mem"], GIB, "{doc}");
        assert!(r["ended_ms"].is_u64() && r["duration_ms"].is_u64(), "{doc}");
        assert!(r["name"].is_null(), "{doc}");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("history.jsonl"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "history readable by others: {mode:o}");
    }
}

#[test]
fn fields_another_copy_changed_or_added_survive_the_wrappers_samples() {
    use pace::record::Priority;
    use pace::settings::Settings;
    use pace::store::Store;

    let dir = state("record-update");
    std::fs::write(
        dir.join("config.toml"),
        "poll_interval_ms = 50\nsample_interval_ms = 20\n",
    )
    .unwrap();
    let work = scratch("record-update-work");
    let job = held(&dir, &work, "a", "1G");
    let store = Store::open(&dir).unwrap();
    let settings = Settings::default();
    let read = || {
        let locked = store.lock(Duration::from_secs(5)).unwrap();
        locked.entries(&settings).unwrap().remove(0).record
    };
    let changed_at = {
        let locked = store.lock(Duration::from_secs(5)).unwrap();
        let mut record = locked.entries(&settings).unwrap().remove(0).record;
        record.priority = Priority::Bulk;
        // A field from a newer version, which this one does not know.
        record
            .extra
            .insert("from_the_future".into(), serde_json::json!(7));
        locked.write(&record).unwrap();
        record.refreshed_ms
    };
    // Several samples are written after the change.
    wait_for("samples after the change", || {
        read().refreshed_ms > changed_at + 200
    });
    let after = read();
    assert_eq!(after.priority, Priority::Bulk);
    assert_eq!(
        after.extra.get("from_the_future"),
        Some(&serde_json::json!(7))
    );
    release(&work, "a");
    assert!(finish(job).status.success());
}

#[cfg(unix)]
mod unix_limits {
    use super::*;

    #[test]
    fn a_stopped_job_s_descendant_that_ignores_term_is_still_killed() {
        let dir = state("stop-ignored-term");
        std::fs::write(
            dir.join("config.toml"),
            "poll_interval_ms = 50\nstop_grace_secs = 1\n",
        )
        .unwrap();
        let work = scratch("stop-ignored-term-work");
        let script = "trap '' TERM; sleep 30 & echo $! > child.pid; wait";
        let out = run(pace(&dir, "8G/16G").current_dir(&work).args([
            "--timeout",
            "1s",
            "sh",
            "-c",
            script,
        ]));
        assert_eq!(out.status.code(), Some(124), "{}", text(&out.stderr));
        let child: u32 = std::fs::read_to_string(work.join("child.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        wait_for("TERM-ignoring child to be killed", || !exists(child));
    }

    #[test]
    fn a_wider_history_file_is_tightened_to_owner_only_on_the_next_write() {
        use std::os::unix::fs::PermissionsExt;
        let dir = state("history-mode");
        let file = dir.join("history.jsonl");
        std::fs::write(&file, "").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let out = run(pace(&dir, "8G/16G").args([PACE, "--version"]));
        assert!(out.status.success());
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "history readable by others: {mode:o}");
    }
}

#[test]
fn the_class_comes_from_the_flag_then_the_environment_then_a_config_pattern() {
    let dir = state("class-source");
    let work = scratch("class-source-work");
    std::fs::write(
        dir.join("config.toml"),
        "poll_interval_ms = 50\n[[priority]]\npattern = \"*nightly*\"\nclass = \"bulk\"\n\
         [[priority]]\npattern = \"cargo build*\"\nclass = \"bulk\"\n",
    )
    .unwrap();
    let report_line = |env: Option<&str>, flag: Option<&str>, line: &[&str]| {
        let mut cmd = pace(&dir, "6G/16G");
        cmd.current_dir(&work).env("PACE_PRESSURE", "none");
        match env {
            Some(v) => cmd.env("PACE_PRIORITY", v),
            None => cmd.env_remove("PACE_PRIORITY"),
        };
        cmd.arg("why");
        if let Some(f) = flag {
            cmd.args(["--priority", f]);
        }
        cmd.args(line);
        let out = run(&mut cmd);
        assert!(out.status.success(), "{}", text(&out.stderr));
        let report = text(&out.stdout);
        report
            .lines()
            .find(|l| l.starts_with("priority:"))
            .unwrap_or_else(|| panic!("no priority line: {report}"))
            .to_owned()
    };
    let report = |env: Option<&str>, flag: Option<&str>, name: &str| {
        report_line(env, flag, &["--name", name, PACE, "--version"])
    };
    let class = |line: String| line.split([' ', ',']).nth(1).unwrap().to_owned();
    assert_eq!(class(report(None, None, "build")), "normal");
    assert_eq!(class(report(None, None, "nightly-e2e")), "bulk");
    assert_eq!(class(report(Some("urgent"), None, "nightly-e2e")), "urgent");
    assert_eq!(class(report(Some("urgent"), Some("bulk"), "build")), "bulk");
    // A pattern matches the line with its launchers skipped.
    let wrapped = report_line(None, None, &["timeout", "60", "cargo", "build"]);
    assert_eq!(class(wrapped), "bulk");
}

#[test]
fn bump_changes_the_class_of_a_waiting_job() {
    let dir = state("bump");
    std::fs::write(
        dir.join("config.toml"),
        "poll_interval_ms = 50\naging_secs = 1\n",
    )
    .unwrap();
    let work = scratch("bump-work");
    let first = held(&dir, &work, "a", "4G");
    let second = pace(&dir, "6G/16G")
        .current_dir(&work)
        .args(["--priority", "bulk", "--mem", "4G"])
        .args(shell(&touch("b.ran")))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("second job to queue", || jobs(&dir) == 2);
    let class_of = |state: &str| {
        let listing = text(&run(pace(&dir, "6G/16G").arg("status")).stdout);
        listing
            .lines()
            .find(|l| l.contains(state))
            .unwrap_or_else(|| panic!("no {state} row: {listing}"))
            .to_owned()
    };
    assert!(class_of("waiting").contains("bulk"));
    let seq = class_of("waiting")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let out = run(pace(&dir, "6G/16G").args(["bump", &seq, "urgent"]));
    assert!(out.status.success(), "{}", text(&out.stderr));
    let row = class_of("waiting");
    assert!(row.contains("urgent") && !row.contains("bulk"), "{row}");
    // Two aging steps on, a job bumped down to bulk still orders as urgent,
    // and bump says so.
    std::thread::sleep(Duration::from_millis(2100));
    let out = run(pace(&dir, "6G/16G").args(["bump", &seq, "bulk"]));
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = text(&out.stdout);
    assert!(said.contains("orders as urgent"), "{said}");

    release(&work, "a");
    assert!(finish(first).status.success());
    assert!(finish(second).status.success());
}

#[test]
fn runs_of_the_same_program_elsewhere_never_put_a_job_in_the_fast_lane() {
    let dir = state("fast-lane-tier");
    let here = scratch("fast-lane-here");
    let elsewhere = scratch("fast-lane-elsewhere");
    let cmd = exit_code_script();
    let out = run(pace(&dir, "6G/16G")
        .current_dir(&here)
        .env("PACE_PEAK", "100M")
        .env("CODE", "0")
        .args(&cmd));
    assert!(out.status.success(), "{}", text(&out.stderr));
    let report = why(&dir, &here, &cmd);
    assert!(report.contains("fast lane"), "{report}");
    let report = why(&dir, &elsewhere, &cmd);
    assert!(!report.contains("fast lane"), "{report}");
}

// CPU (decisions 17 and 18).

fn config(dir: &Path, extra: &str) {
    std::fs::write(
        dir.join("config.toml"),
        format!("poll_interval_ms = 50\n{extra}"),
    )
    .unwrap();
}

/// A command that prints `PACE_CORES`, `CARGO_BUILD_JOBS` and
/// `RUST_TEST_THREADS` as it sees them.
fn cores_probe() -> Vec<String> {
    if cfg!(windows) {
        shell("\"cores=$env:PACE_CORES cargo=$env:CARGO_BUILD_JOBS test=$env:RUST_TEST_THREADS\"")
    } else {
        shell("echo cores=$PACE_CORES cargo=$CARGO_BUILD_JOBS test=$RUST_TEST_THREADS")
    }
}

fn probe_cores(dir: &Path) -> String {
    let out = run(pace(dir, "6G/16G")
        .env("PACE_CPU", "4")
        .env_remove("PACE_CORES")
        .env_remove("CARGO_BUILD_JOBS")
        .env("RUST_TEST_THREADS", "3")
        .args(cores_probe()));
    assert!(out.status.success(), "{}", text(&out.stderr));
    text(&out.stdout)
}

#[test]
fn under_reserve_a_job_is_told_its_booking_and_a_callers_own_variable_is_kept() {
    let dir = state("cores-reserve");
    // Never seen: it books all 4 cores.
    let seen = probe_cores(&dir);
    assert!(seen.contains("cores=4 cargo=4 test=3"), "{seen}");

    let dir = state("cores-live");
    config(&dir, "cpu_rule = \"live\"\n");
    let seen = probe_cores(&dir);
    assert!(seen.contains("cores= cargo= test=3"), "{seen}");
}

#[cfg(unix)]
fn niceness(cmd: &mut Command) -> i32 {
    let out = run(cmd.args(shell("ps -o nice= -p $$")));
    assert!(out.status.success(), "{}", text(&out.stderr));
    text(&out.stdout).trim().parse().unwrap()
}

#[cfg(unix)]
#[test]
fn jobs_run_at_lowered_priority_unless_turned_off() {
    let own = niceness(&mut Command::new("env"));
    let dir = state("nice-on");
    assert!(niceness(&mut pace(&dir, "6G/16G")) > own);
    let dir = state("nice-off");
    config(&dir, "lower_priority = false\n");
    assert_eq!(niceness(&mut pace(&dir, "6G/16G")), own);
}

// `pace setup`, against a private home: HOME, the harnesses' relocating
// variables, PACE_DIR and PATH all point into the scratch directory, and
// `claude` is a fake that logs its arguments.

#[cfg(unix)]
const RULE: &str = include_str!("../src/setup/rule.md");

/// A home with no harnesses, and a setup command confined to it.
#[cfg(unix)]
fn setup_home(name: &str, claude_status: i32) -> (PathBuf, Command) {
    let root = scratch(name);
    setup_home_in(root, claude_status)
}

/// A fresh setup command over a home [`setup_home`] already made.
#[cfg(unix)]
fn setup_home_keep(root: &Path) -> (PathBuf, Command) {
    setup_home_in(root.to_owned(), 0)
}

#[cfg(unix)]
fn setup_home_in(root: PathBuf, claude_status: i32) -> (PathBuf, Command) {
    use std::os::unix::fs::PermissionsExt;
    let home = root.join("home");
    let bin = root.join("bin");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\necho '[{{\"id\":\"pace@pace\"}}]'\nexit {claude_status}\n",
            root.join("claude.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = Command::new(PACE);
    cmd.arg("setup")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", root.join("xdg"))
        .env("CODEX_HOME", root.join("codex"))
        .env("GEMINI_CLI_HOME", root.join("gemini-home"))
        .env("COPILOT_HOME", root.join("copilot"))
        .env_remove("OPENCODE_CONFIG_DIR")
        .env("PACE_DIR", root.join("state"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    (root, cmd)
}

#[cfg(unix)]
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

#[cfg(unix)]
#[test]
fn setup_wires_each_present_harness_once_and_leaves_the_rest_of_its_file() {
    let (root, mut cmd) = setup_home("setup-wire", 0);
    let home = root.join("home");
    // Present: every harness but Cursor, Codex with an override file in CRLF,
    // Amp with an older block between the user's lines, OpenCode without
    // its AGENTS.md.
    for dir in [
        root.join("codex"),
        root.join("gemini-home/.gemini"),
        root.join("copilot"),
        root.join("xdg/opencode"),
        home.join(".config/amp"),
        home.join(".junie"),
        home.join(".kiro"),
        home.join(".roo"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let codex_override = root.join("codex/AGENTS.override.md");
    std::fs::write(&codex_override, "# Mine\r\nkeep me\r\n").unwrap();
    let amp = home.join(".config/amp/AGENTS.md");
    std::fs::write(
        &amp,
        "before\n<!-- pace:begin old wording -->\nold rule\n<!-- pace:end -->\nafter\n",
    )
    .unwrap();

    let out = run(&mut cmd);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    // pace state, Claude Code, Amp plugin, eight file harnesses, Cursor.
    assert_eq!(stdout.lines().count(), 12, "{stdout}");
    assert!(root.join("state").is_dir());
    assert_eq!(
        read(&root.join("claude.log")),
        "plugin install pace --marketplace bluescorpian/pace\n"
    );

    let first_rule_line = RULE.lines().next().unwrap();
    let override_text = read(&codex_override);
    assert!(
        override_text.starts_with("# Mine\r\nkeep me\r\n"),
        "{override_text:?}"
    );
    assert!(override_text.contains(&format!("\r\n{first_rule_line}\r\n")));
    assert!(!override_text.replace("\r\n", "").contains('\n'));
    assert!(!root.join("codex/AGENTS.md").exists());
    for file in [
        root.join("gemini-home/.gemini/GEMINI.md"),
        root.join("copilot/copilot-instructions.md"),
        home.join(".junie/AGENTS.md"),
        home.join(".kiro/steering/pace.md"),
        home.join(".roo/rules/pace.md"),
    ] {
        assert!(read(&file).contains(RULE.trim_end()), "{}", file.display());
    }
    let amp_text = read(&amp);
    assert!(
        amp_text.starts_with("before\n<!-- pace:begin"),
        "{amp_text}"
    );
    assert!(
        amp_text.ends_with("<!-- pace:end -->\nafter\n"),
        "{amp_text}"
    );
    assert!(amp_text.contains(RULE.trim_end()) && !amp_text.contains("old rule"));
    assert!(!root.join("xdg/opencode/AGENTS.md").exists());
    assert!(
        stdout.lines().any(|l| l.starts_with("OpenCode: skipped")),
        "{stdout}"
    );
    // Absent harnesses' directories are not created.
    for dir in [
        ".codex",
        ".gemini",
        ".copilot",
        ".cursor",
        ".config/opencode",
    ] {
        assert!(!home.join(dir).exists(), "created {dir}");
    }

    // Again: every file byte for byte as it was.
    let files = [
        codex_override.clone(),
        amp.clone(),
        home.join(".junie/AGENTS.md"),
    ];
    let before: Vec<String> = files.iter().map(|f| read(f)).collect();
    let out = run(&mut cmd);
    assert!(out.status.success());
    let after: Vec<String> = files.iter().map(|f| read(f)).collect();
    assert_eq!(before, after);

    // Remove: the user's text is back as it was, pace's own files are gone,
    // and the plugin is only listed, not uninstalled.
    let out = run(cmd.arg("--remove"));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(read(&codex_override), "# Mine\r\nkeep me\r\n");
    assert_eq!(read(&amp), "before\nafter\n");
    assert!(!home.join(".junie/AGENTS.md").exists());
    assert!(!home.join(".kiro/steering/pace.md").exists());
    assert!(!home.join(".roo/rules/pace.md").exists());
    let log = read(&root.join("claude.log"));
    assert!(!log.contains("uninstall"), "{log}");
    assert!(text(&out.stdout).contains("claude plugin uninstall pace"));
}

#[cfg(unix)]
#[test]
fn setup_print_and_dry_run_change_nothing_and_bad_flags_exit_2() {
    let (root, mut cmd) = setup_home("setup-dry", 0);
    let junie = root.join("home/.junie");
    std::fs::create_dir_all(&junie).unwrap();

    let out = run(Command::new(PACE)
        .args(["setup", "--print"])
        .envs(cmd.get_envs().filter_map(|(k, v)| Some((k, v?)))));
    assert!(out.status.success());
    assert_eq!(text(&out.stdout), RULE);

    let out = run(cmd.arg("--dry-run"));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!junie.join("AGENTS.md").exists());
    assert!(!root.join("state").exists());
    assert!(!root.join("claude.log").exists());

    let out = run(Command::new(PACE).args(["setup", "--bogus"]));
    assert_eq!(out.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn setup_exits_1_on_a_failed_plugin_install_and_still_wires_the_rest() {
    let (root, mut cmd) = setup_home("setup-claude-fails", 1);
    let junie = root.join("home/.junie");
    std::fs::create_dir_all(&junie).unwrap();
    let out = run(&mut cmd);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.lines().any(|l| l.starts_with("Claude Code: failed")),
        "{stdout}"
    );
    assert!(read(&junie.join("AGENTS.md")).contains(RULE.trim_end()));
}

#[cfg(unix)]
#[test]
fn setup_does_not_take_quoted_or_look_alike_markers_for_its_block() {
    let (root, mut cmd) = setup_home("setup-quoted", 0);
    let junie = root.join("home/.junie");
    std::fs::create_dir_all(&junie).unwrap();
    let mine = "# Notes\n\n```\n<!-- pace:begin -->\nquoted\n<!-- pace:end -->\n```\n\
                <!-- pace:beginning of my own -->\nmine\n<!-- pace:end -->\n";
    let file = junie.join("AGENTS.md");
    std::fs::write(&file, mine).unwrap();
    let out = run(&mut cmd);
    assert!(out.status.success(), "{}", text(&out.stdout));
    let wired = read(&file);
    assert!(wired.starts_with(mine), "{wired}");
    assert!(wired.contains(RULE.trim_end()));
    let out = run(cmd.arg("--remove"));
    assert!(out.status.success());
    assert_eq!(read(&file), mine);
}

/// Whether `out` exited 0 with a `harness: skipped:` line that names the
/// file as read-only and points at `pace setup --print`.
#[cfg(unix)]
fn skipped_read_only(out: &Output, harness: &str) -> bool {
    out.status.success()
        && text(&out.stdout).lines().any(|l| {
            l.starts_with(&format!("{harness}: skipped:"))
                && l.contains("read-only")
                && l.contains("pace setup --print")
        })
}

// A read-only file (a home-manager link into the Nix store, say) is the
// user's to change where it is managed: setup and --remove leave it alone,
// say so, and do not fail the run.
#[cfg(unix)]
#[test]
fn setup_skips_a_read_only_file_and_leaves_it_whole() {
    use std::os::unix::fs::PermissionsExt;
    let read_only = |file: &Path| {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o444)).unwrap()
    };
    let (root, mut cmd) = setup_home("setup-readonly", 0);
    let junie = root.join("home/.junie");
    std::fs::create_dir_all(&junie).unwrap();
    let file = junie.join("AGENTS.md");
    std::fs::write(&file, "mine\n").unwrap();
    read_only(&file);
    let out = run(&mut cmd);
    assert!(skipped_read_only(&out, "Junie"), "{}", text(&out.stdout));
    assert_eq!(read(&file), "mine\n");
    let names: Vec<_> = std::fs::read_dir(&junie)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["AGENTS.md"]);

    // --remove on a read-only file holding the block.
    let (root, mut cmd) = setup_home("setup-readonly-remove", 0);
    let junie = root.join("home/.junie");
    std::fs::create_dir_all(&junie).unwrap();
    assert!(run(&mut cmd).status.success());
    let file = junie.join("AGENTS.md");
    let wired = read(&file);
    read_only(&file);
    let out = run(cmd.arg("--remove"));
    assert!(out.status.success(), "{}", text(&out.stdout));
    assert!(
        text(&out.stdout)
            .lines()
            .any(|l| l.starts_with("Junie: skipped:") && l.contains("read-only")),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(read(&file), wired);

    // A read-only Codex override: AGENTS.md keeps the block, so Codex is not
    // left with no rule at all.
    let (root, mut cmd) = setup_home("setup-readonly-codex", 0);
    let codex = root.join("codex");
    std::fs::create_dir_all(&codex).unwrap();
    assert!(run(&mut cmd).status.success());
    let agents = read(&codex.join("AGENTS.md"));
    let over = codex.join("AGENTS.override.md");
    std::fs::write(&over, "over\n").unwrap();
    read_only(&over);
    let out = run(&mut cmd);
    assert!(skipped_read_only(&out, "Codex"), "{}", text(&out.stdout));
    assert_eq!(read(&codex.join("AGENTS.md")), agents);
    assert_eq!(read(&over), "over\n");
}

#[cfg(unix)]
#[test]
fn setup_into_codex_override_takes_a_stale_block_out_of_agents_md() {
    let (root, mut cmd) = setup_home("setup-codex-stale", 0);
    let codex = root.join("codex");
    std::fs::create_dir_all(&codex).unwrap();
    // A first run, before any override, writes AGENTS.md.
    assert!(run(&mut cmd).status.success());
    let agents = codex.join("AGENTS.md");
    assert!(read(&agents).contains(RULE.trim_end()));
    std::fs::write(&agents, format!("mine\n\n{}", read(&agents))).unwrap();
    std::fs::write(codex.join("AGENTS.override.md"), "over\n").unwrap();
    assert!(run(&mut cmd).status.success());
    assert_eq!(read(&agents), "mine\n");
    assert!(read(&codex.join("AGENTS.override.md")).contains(RULE.trim_end()));

    // Where the block was all AGENTS.md held, the file goes.
    let (root, mut cmd) = setup_home("setup-codex-stale-only", 0);
    let codex = root.join("codex");
    std::fs::create_dir_all(&codex).unwrap();
    assert!(run(&mut cmd).status.success());
    std::fs::write(codex.join("AGENTS.override.md"), "over\n").unwrap();
    assert!(run(&mut cmd).status.success());
    assert!(!codex.join("AGENTS.md").exists());
}

#[cfg(unix)]
#[test]
fn setup_installs_updates_and_removes_pace_amp_plugin_and_leaves_a_foreign_one() {
    const INDEX: &str = include_str!("../amp/index.ts");
    const LINE: &str = include_str!("../claude-code/hooks/line.ts");
    let (root, mut cmd) = setup_home("setup-amp-plugin", 0);
    let plugin = root.join("xdg/amp/plugins/pace");
    // Amp is found by ~/.config/amp alone; the plugin goes under XDG.
    std::fs::create_dir_all(root.join("home/.config/amp")).unwrap();
    std::fs::create_dir_all(root.join("xdg/amp")).unwrap();

    let out = run(cmd.arg("--dry-run"));
    assert!(out.status.success());
    assert!(!plugin.exists());

    let (_, mut cmd) = setup_home_keep(&root);
    let out = run(&mut cmd);
    assert!(out.status.success());
    // The plugin is installed off, and the line says how to turn it on.
    assert!(
        text(&out.stdout)
            .lines()
            .any(|l| l.starts_with("Amp plugin: installed") && l.contains("\"pace.enabled\": true")),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(read(&plugin.join("index.ts")), INDEX);
    assert_eq!(read(&plugin.join("line.ts")), LINE);

    // An older version's file is replaced.
    std::fs::write(plugin.join("line.ts"), "// old\n").unwrap();
    assert!(run(&mut cmd).status.success());
    assert_eq!(read(&plugin.join("line.ts")), LINE);

    let out = run(cmd.arg("--remove"));
    assert!(out.status.success(), "{}", text(&out.stdout));
    assert!(!plugin.exists());
    assert!(root.join("xdg/amp/plugins").is_dir());

    // A plugin of the user's own named pace is neither replaced nor removed.
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(plugin.join("index.ts"), "// mine\n").unwrap();
    for args in [&[][..], &["--remove"][..]] {
        let (_, mut cmd) = setup_home_keep(&root);
        let out = run(cmd.args(args));
        assert!(out.status.success(), "{}", text(&out.stdout));
        assert!(
            text(&out.stdout)
                .lines()
                .any(|l| l.starts_with("Amp plugin: skipped:")),
            "{}",
            text(&out.stdout)
        );
        assert_eq!(read(&plugin.join("index.ts")), "// mine\n");
        assert!(!plugin.join("line.ts").exists());
    }

    // --remove on a plugins/pace that links elsewhere (a dotfiles repo, say)
    // leaves the link and what it points at.
    std::fs::remove_dir_all(&plugin).unwrap();
    let elsewhere = root.join("dotfiles/pace");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("index.ts"), INDEX).unwrap();
    std::fs::write(elsewhere.join("line.ts"), LINE).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &plugin).unwrap();
    let (_, mut cmd) = setup_home_keep(&root);
    let out = run(cmd.arg("--remove"));
    assert!(out.status.success(), "{}", text(&out.stdout));
    assert!(
        text(&out.stdout)
            .lines()
            .any(|l| l.starts_with("Amp plugin: skipped:")),
        "{}",
        text(&out.stdout)
    );
    assert!(
        std::fs::symlink_metadata(&plugin)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(read(&elsewhere.join("index.ts")), INDEX);
    assert_eq!(read(&elsewhere.join("line.ts")), LINE);
}

// The global lock held by a peer (decision: `lock_give_up_secs`).

/// Releases holder job `tag` and kills `child` when dropped, so a failed
/// assertion leaves no process waiting behind it.
struct Reaped<'a> {
    work: &'a Path,
    tag: &'static str,
    child: Option<Child>,
}

impl Reaped<'_> {
    fn take(&mut self) -> Child {
        self.child.take().unwrap()
    }
}

impl Drop for Reaped<'_> {
    fn drop(&mut self) {
        let _ = std::fs::write(self.work.join(format!("{}.release", self.tag)), "");
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A 4G holder `a` and a 4G job queued behind it that touches `b.ran`.
fn holder_and_waiter<'a>(dir: &Path, work: &'a Path) -> (Reaped<'a>, Reaped<'a>) {
    let holder = Reaped {
        work,
        tag: "a",
        child: Some(held(dir, work, "a", "4G")),
    };
    let waiter = Reaped {
        work,
        tag: "b",
        child: Some(
            pace(dir, "6G/16G")
                .current_dir(work)
                .args(["--mem", "4G"])
                .args(shell(&touch("b.ran")))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        ),
    };
    wait_for("second job to queue", || jobs(dir) == 2);
    (holder, waiter)
}

#[test]
fn a_queued_job_outwaits_a_held_lock_and_stays_queued() {
    let dir = state("lock-outwait");
    config(&dir, "lock_timeout_secs = 1\nlock_give_up_secs = 60\n");
    let work = scratch("lock-outwait-work");
    let (mut holder, mut waiter) = holder_and_waiter(&dir, &work);

    let store = pace::store::Store::open(&dir).unwrap();
    let locked = store.lock(Duration::from_secs(5)).unwrap();
    // Well past lock_timeout_secs.
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!work.join("b.ran").exists(), "queued job ran unqueued");
    drop(locked);

    std::thread::sleep(Duration::from_millis(400));
    assert!(!work.join("b.ran").exists(), "ran alongside the holder");
    release(&work, "a");
    assert!(finish(holder.take()).status.success());
    let out = finish(waiter.take());
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(work.join("b.ran").exists());
    assert!(!stderr.contains("unqueued"), "{stderr}");
    assert!(stderr.contains("starting"), "{stderr}");
}

#[test]
fn a_queued_job_runs_unqueued_once_the_lock_stays_out_of_reach_past_give_up() {
    let dir = state("lock-give-up");
    config(&dir, "lock_timeout_secs = 1\nlock_give_up_secs = 2\n");
    let work = scratch("lock-give-up-work");
    let (_holder, mut waiter) = holder_and_waiter(&dir, &work);

    let store = pace::store::Store::open(&dir).unwrap();
    let locked = store.lock(Duration::from_secs(5)).unwrap();
    wait_for("the waiter to give up and run", || {
        work.join("b.ran").exists()
    });
    drop(locked);
    let out = finish(waiter.take());
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("scheduling failed") && stderr.contains("running the command unqueued"),
        "{stderr}"
    );
}

#[test]
fn a_job_not_yet_queued_runs_unqueued_after_the_lock_timeout() {
    let dir = state("lock-join");
    config(&dir, "lock_timeout_secs = 1\nlock_give_up_secs = 60\n");
    let work = scratch("lock-join-work");
    let store = pace::store::Store::open(&dir).unwrap();
    let locked = store.lock(Duration::from_secs(5)).unwrap();
    let began = Instant::now();
    let out = run(pace(&dir, "6G/16G")
        .current_dir(&work)
        .args(shell(&touch("ran"))));
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "waited for give-up"
    );
    drop(locked);
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(work.join("ran").exists());
    assert!(stderr.contains("running the command unqueued"), "{stderr}");
}

#[test]
fn a_waiter_refreshes_its_heartbeat_every_refresh_secs_not_every_poll() {
    use pace::record::State;
    use pace::settings::Settings;
    use pace::store::Store;

    let dir = state("heartbeat");
    config(&dir, "refresh_secs = 1\nstale_after_secs = 3\n");
    let work = scratch("heartbeat-work");
    let (_holder, _waiter) = holder_and_waiter(&dir, &work);
    let store = Store::open(&dir).unwrap();
    let settings = Settings::default();
    let waiter_beat = || {
        let locked = store.lock(Duration::from_secs(5)).unwrap();
        locked
            .entries(&settings)
            .unwrap()
            .into_iter()
            .find(|e| e.record.state == State::Waiting)
            .expect("the waiter is still queued")
            .record
            .refreshed_ms
    };
    // Sample many 50 ms polls: the heartbeat moves about once a second.
    let mut beats = vec![waiter_beat()];
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(4500) {
        std::thread::sleep(Duration::from_millis(100));
        let beat = waiter_beat();
        if beat != *beats.last().unwrap() {
            beats.push(beat);
        }
    }
    // Moved, so a live waiter is never older than stale_after_secs...
    assert!(beats.len() >= 3, "heartbeat stalled: {beats:?}");
    // ...but not on every poll.
    assert!(beats.len() <= 7, "heartbeat on every poll: {beats:?}");
    for pair in beats.windows(2) {
        assert!(pair[1] - pair[0] >= 900, "refreshed too soon: {beats:?}");
    }
    // Past stale_after_secs, peers still count it as waiting.
    let listing = text(&run(pace(&dir, "6G/16G").arg("status")).stdout);
    assert!(listing.contains("waiting"), "{listing}");
}
