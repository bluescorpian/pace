# Using pace

`pace [OPTIONS] [--] COMMAND [ARGS...]` runs a command under the
scheduler; `pace status`, `pace why`, `pace history` and `pace bump` show
and change the queue. `pace --help` describes every option, subcommand
and environment variable. How pace picks what starts when, with its
numbers: [how-it-decides.md](how-it-decides.md).

## What to wrap

Wrap the heavy step, not the script that runs several steps: a wrapped
gate holds its worst step's memory for its whole run.

Nested calls are fine. A `pace` inside a command already running under
pace runs at once, inside the outer job's place, so a wrapped script that
calls pace again neither queues behind itself nor books a second place.

## Memory and runtime

Memory a command needs is learned from its recorded runs. For one pace
cannot measure (its work runs in a container or another service), say it
with `--mem`, e.g. `pace --mem 6G cargo build --release`.

A command that runs far longer than its longest recorded success is
stopped with exit status 124, and the `pace:` line before it says how to
raise the limit. One never seen before gets a generous ceiling
(`limit_ceiling_secs`). Give a legitimately longer run `--timeout` or
`PACE_TIMEOUT` (`0` for no limit).

## Priorities

Jobs wait in three classes, `urgent`, `normal` and `bulk`. A job's class
comes from `--priority`, else `PACE_PRIORITY` (which a session's settings
or a worktree's environment file can set), else the first matching
pattern in `config.toml`, else `normal`:

```toml
[[priority]]
pattern = "pnpm test:e2e*"
class = "bulk"
```

A pattern is a character glob over the command line (`*` any run of
characters, `?` any one), so `pnpm test*` also matches `pnpm test:e2e`;
the details are in [src/priority.rs](../src/priority.rs). `pace bump JOB
[CLASS]` moves a waiting job to another class, `urgent` by default.

## Reading the queue from a script

`pace status --json`, `pace why --json COMMAND` and `pace history --json`
give the queue, a verdict and recorded runs as one JSON document, with a
schema `version`; the fields are documented in
[src/status.rs](../src/status.rs), [src/why.rs](../src/why.rs) and
[src/history.rs](../src/history.rs).

## Repo shims

`pace init` writes a few lines to check into a repository, around a heavy
step, that run the step under pace when pace is installed and as it is
otherwise, so the repository still works on machines without it:

```sh
pace init sh scripts/        # POSIX shell: scripts/pace.sh
pace init cmd scripts\       # Windows command script
pace init node scripts/      # a module for a Node gate script
```

Then run the step as `scripts/pace.sh pnpm test`. `pace init --help` has
the details.

## Settings and state

All state is one directory: `PACE_DIR` if set, otherwise `pace` under
`$XDG_STATE_HOME` or `~/.local/state` on Linux, `~/Library/Application
Support` on macOS, and `%LOCALAPPDATA%` on Windows. Pace creates it on
first use, readable only by you on Linux and macOS, since recorded command
lines can carry secrets. A sandboxed agent needs the directory created
beforehand, which `pace setup` does, and allow-listed (for Claude Code,
see the plugin's [Sandbox](../claude-code/README.md#sandbox) section).

Settings go in `config.toml` in that directory. Every one is documented,
with its default and the reason for it, in
[src/settings.rs](../src/settings.rs); a key pace does not know is warned
about and ignored.

`PACE=0` in the environment makes pace run commands directly,
unscheduled, and makes the repo shims and the agent plugins leave
commands alone.

## Two accounts on one machine

Two accounts schedule separately, each blind to the other's memory use,
unless both point `PACE_DIR` at one directory. That directory must be
writable by both, and so must the files pace creates in it, but pace
creates its directories readable only by their owner. So make them
beforehand, owned by a group both accounts are in. On Linux:

```sh
sudo groupadd pace && sudo usermod -aG pace alice && sudo usermod -aG pace bob
sudo mkdir -p /var/lib/pace/jobs
sudo chgrp -R pace /var/lib/pace && sudo chmod -R 2770 /var/lib/pace
```

Both accounts then set `PACE_DIR=/var/lib/pace` and run pace with
`umask 002`, so that each new file in it stays group-writable. Other
systems need the same shape (a shared group, directories at mode 2770)
made with their own tools. The run history stays private to the account
that wrote it first: the other account's commands are still queued, but
each warns that history cannot be read and is estimated as never seen.

## Troubleshooting

- **`pace: warning: scheduling failed (...); running the command
  unqueued`**: pace could not use its state directory (missing, not
  writable, a lock error) and ran the command anyway, as it always will.
  The reason is in the brackets; it repeats on every run until fixed.
  Inside an agent's sandbox, it usually means the directory is not
  allow-listed or did not exist when the sandbox started.
- **Nothing ever queues, and `pace history` is empty**: commands are not
  reaching pace. Check `PACE` is not `0`, that `pace` is on the `PATH`
  the shim or plugin sees, and, for the Claude Code plugin, its
  [README](../claude-code/README.md).
- **A command was stopped with exit status 124**: it passed its runtime
  limit. Pass `--timeout` (`0` for none).
- **`pace status` lists a job nobody is running**: its wrapper was killed
  while the command's processes lived on. The place is freed once the
  command's root process exits; `pace status` shows its process id.
- **`pace why COMMAND`** says what a command would wait on right now, with
  the numbers, without starting it.
