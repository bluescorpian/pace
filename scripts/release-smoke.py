"""Queueing, nesting, a killed wrapper's place and fail-open, checked against an
installed pace: the first `pace` on PATH.

The release workflow runs this on fresh runners, after installing pace from
the built archives by the by-hand steps in docs/install.md. It needs Python 3
and nothing else: the jobs it queues are this same script (`hold`, `touch`,
`nested`), so they behave alike on Linux, macOS and Windows. The cargo tests
cover the same ground against the binary cargo builds (tests/cli.rs).

Usage: python release-smoke.py
"""

import os
import shutil
import subprocess
import sys
import tempfile
import time

SELF = os.path.abspath(__file__)
WINDOWS = os.name == "nt"
TIMEOUT = 30


# The jobs, run under pace as `python release-smoke.py MODE ...`.


def hold(work, tag):
    """Write this root's pid, mark started, run until released, or for
    twice the checks' timeout so that a failed check leaves nothing behind."""
    with open(os.path.join(work, tag + ".pid"), "w") as f:
        f.write(str(os.getpid()))
    open(os.path.join(work, tag + ".started"), "w").close()
    deadline = time.monotonic() + 2 * TIMEOUT
    while not os.path.exists(os.path.join(work, tag + ".release")) and time.monotonic() < deadline:
        time.sleep(0.05)


def touch(path):
    open(path, "w").close()


def nested(pace, *args):
    """Run pace again from inside a job, with the job's mark stripped."""
    env = dict(os.environ)
    env.pop("PACE_JOB", None)
    sys.exit(subprocess.run([pace, *args], env=env).returncode)


# The checks.


def wait_for(what, cond):
    deadline = time.monotonic() + TIMEOUT
    while not cond():
        if time.monotonic() > deadline:
            raise AssertionError("timed out waiting for " + what)
        time.sleep(0.02)


def check(cond, message):
    if not cond:
        raise AssertionError(message)


class Smoke:
    def __init__(self, pace, root):
        self.pace = pace
        self.root = root

    def scratch(self, name):
        path = os.path.join(self.root, name)
        os.makedirs(path)
        return path

    def state(self, name):
        """A state directory with a fast poll."""
        path = self.scratch(name)
        with open(os.path.join(path, "config.toml"), "w") as f:
            f.write("poll_interval_ms = 50\n")
        return path

    def env(self, state, capacity, **extra):
        env = dict(os.environ)
        for name in ("PACE", "PACE_JOB", "PACE_PRIORITY", "PACE_TIMEOUT"):
            env.pop(name, None)
        env.update(PACE_DIR=state, PACE_CAPACITY=capacity, **extra)
        return env

    def start(self, state, capacity, args, cwd=None, output=subprocess.PIPE, **extra):
        return subprocess.Popen(
            [self.pace, *args],
            env=self.env(state, capacity, **extra),
            cwd=cwd,
            stdin=subprocess.DEVNULL,
            stdout=output,
            stderr=output,
            text=True,
        )

    def run(self, state, capacity, args, cwd=None, **extra):
        proc = self.start(state, capacity, args, cwd, **extra)
        return finish(proc)

    def job(self, mode, *args):
        return ["--", sys.executable, SELF, mode, *args]

    def held(self, state, work, tag, mem):
        # No pipes: a job that outlives its killed wrapper would hold them open.
        proc = self.start(
            state, "6G/16G", ["--mem", mem, *self.job("hold", work, tag)], work, output=subprocess.DEVNULL
        )
        wait_for(tag + " to start", lambda: os.path.exists(os.path.join(work, tag + ".started")))
        return proc

    def two_jobs_that_cannot_both_fit_run_in_turn(self):
        state, work = self.state("in-turn"), self.scratch("in-turn-work")
        first = self.held(state, work, "a", "4G")
        ran = os.path.join(work, "b.ran")
        second = self.start(state, "6G/16G", ["--mem", "4G", *self.job("touch", ran)], work)
        wait_for("the second job to queue", lambda: jobs(state) == 2)
        time.sleep(0.5)  # several polls
        check(not os.path.exists(ran), "the second job ran alongside the first")
        listing = self.run(state, "6G/16G", ["status"]).stdout
        check("running" in listing and "waiting" in listing, listing)
        release(work, "a")
        check(first.wait(TIMEOUT) == 0, "first job failed")
        out = finish(second)
        check(out.returncode == 0 and os.path.exists(ran), "second job did not run: " + out.stderr)
        only_pace_lines(out.stderr)
        check("queued" in out.stderr and "starting" in out.stderr, out.stderr)
        check(jobs(state) == 0, "records left behind")

    def a_job_started_inside_another_starts_at_once(self):
        # The outer job holds 4G of 6G, so a second 4G job would queue were
        # it not inside the first.
        state, work = self.state("nested"), self.scratch("nested-work")
        outer = self.held(state, work, "a", "4G")
        out = self.run(state, "6G/16G", ["--mem", "4G", self.pace, "status"], PACE_JOB=only_seq(state))
        check(out.returncode == 0, out.stderr)
        check("queued" not in out.stderr, out.stderr)
        check(status_rows(out.stdout) == 1, out.stdout)
        release(work, "a")
        check(outer.wait(TIMEOUT) == 0, "outer job failed")

        # Mark stripped: the inner copy finds the outer job among its ancestors.
        state = self.state("nested-stripped")
        out = self.run(
            state, "6G/16G", ["--mem", "4G", *self.job("nested", self.pace, "--mem", "4G", self.pace, "status")], work
        )
        check(out.returncode == 0, out.stderr)
        check("queued" not in out.stderr, out.stderr)
        check(status_rows(out.stdout) == 1, out.stdout)

    def killing_a_wrapper_frees_its_place_once_its_processes_are_gone(self):
        state, work = self.state("killed"), self.scratch("killed-work")
        first = self.held(state, work, "a", "4G")
        with open(os.path.join(work, "a.pid")) as f:
            root = int(f.read())
        first.kill()  # SIGKILL, or TerminateProcess: the wrapper cannot act
        first.wait(TIMEOUT)
        ran = os.path.join(work, "b.ran")
        second = self.start(state, "6G/16G", ["--mem", "4G", *self.job("touch", ran)], work)
        if alive(root):
            # The tree outlived its wrapper (Unix): the place stays taken.
            time.sleep(0.5)
            check(not os.path.exists(ran) or not alive(root), "started while the killed job's root was alive")
            release(work, "a")
        wait_for("the killed job's root to exit", lambda: not alive(root))
        out = finish(second)
        check(out.returncode == 0 and os.path.exists(ran), "second job did not run: " + out.stderr)

    def a_job_larger_than_the_machine_starts_alone(self):
        state = self.state("oversize")
        out = self.run(state, "1G/1G", ["--mem", "64G", "--", self.pace, "--version"])
        check(out.returncode == 0, out.stderr)
        check("queued" not in out.stderr, out.stderr)

    def an_unwritable_state_directory_runs_the_command_with_the_warning(self):
        # A regular file where the state directory should be.
        state = os.path.join(self.scratch("unwritable"), "not-a-dir")
        touch(state)
        for _ in range(2):
            out = self.run(state, "8G/16G", ["--", self.pace, "--version"])
            check(out.returncode == 0 and out.stdout.startswith("pace "), out.stdout + out.stderr)
            check("pace: warning:" in out.stderr, out.stderr)
            only_pace_lines(out.stderr)


def finish(proc):
    try:
        stdout, stderr = proc.communicate(timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        proc.kill()
        raise AssertionError("pace did not finish: " + " ".join(proc.args))
    return subprocess.CompletedProcess(proc.args, proc.returncode, stdout, stderr)


def release(work, tag):
    touch(os.path.join(work, tag + ".release"))


def records(state):
    try:
        return [n for n in os.listdir(os.path.join(state, "jobs")) if n.endswith(".json")]
    except FileNotFoundError:
        return []


def jobs(state):
    return len(records(state))


def only_seq(state):
    (name,) = records(state)
    return name[: -len(".json")]


def status_rows(listing):
    return sum(1 for line in listing.splitlines() if line[:1].isdigit())


def only_pace_lines(stderr):
    for line in stderr.splitlines():
        check(line.startswith("pace:"), "non-pace stderr line: " + repr(line))


def alive(pid):
    if WINDOWS:
        out = subprocess.run(
            ["tasklist", "/FI", "PID eq %d" % pid, "/NH", "/FO", "CSV"], capture_output=True, text=True
        ).stdout
        return '"%d"' % pid in out
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def main():
    pace = shutil.which("pace")
    if pace is None:
        sys.exit("release-smoke: no pace on PATH")
    version = subprocess.run([pace, "--version"], capture_output=True, text=True).stdout.strip()
    print("release-smoke: %s at %s" % (version, pace), flush=True)
    root = tempfile.mkdtemp(prefix="pace-smoke-")
    smoke = Smoke(pace, root)
    checks = [
        smoke.two_jobs_that_cannot_both_fit_run_in_turn,
        smoke.a_job_started_inside_another_starts_at_once,
        smoke.killing_a_wrapper_frees_its_place_once_its_processes_are_gone,
        smoke.a_job_larger_than_the_machine_starts_alone,
        smoke.an_unwritable_state_directory_runs_the_command_with_the_warning,
    ]
    failed = 0
    for c in checks:
        try:
            c()
            print("ok    " + c.__name__, flush=True)
        except Exception as e:
            failed += 1
            print("FAIL  %s: %s: %s" % (c.__name__, type(e).__name__, e), flush=True)
    shutil.rmtree(root, ignore_errors=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    modes = {"hold": hold, "touch": touch, "nested": nested}
    if len(sys.argv) > 1 and sys.argv[1] in modes:
        modes[sys.argv[1]](*sys.argv[2:])
    else:
        main()
