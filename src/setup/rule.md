## Heavy commands

Run test suites, typechecks, builds and lints under pace when it is
installed: `pace pnpm test`, `pace cargo build`. Wrap the single heavy
step, not a script that runs several; a `pace` inside a command already
running under pace starts at once. A `pace: queued as job N` or `pace: job
N still queued` line means the command is waiting its turn and starts by
itself: do not run it again, kill it, or poll `pace status`. Exit status
124 after `pace: job N was stopped at its runtime limit` means pace
stopped it; re-run with `--timeout 0` only if a long run is expected. Time
in the queue counts toward your own command timeout: give heavy commands a
long one, or run them in the background. With `PACE=0` set, pace runs
commands directly, unqueued.
