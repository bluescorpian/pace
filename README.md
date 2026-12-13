# pace

pace is a machine-wide queue for the heavy commands coding agents run:
tests, typechecks, builds and lints.

I built it because agents launch more of this work at once than a machine
can take. Memory runs out, the machine swaps, everything on it slows down,
and sooner or later something gets OOM-killed. pace starts each command
when there's memory and CPU free for it and queues the rest.

```sh
pace pnpm test
pace --mem 6G cargo build --release
pace status
```

It's a single Rust binary with no daemon, and it runs on Linux, macOS and
Windows. If you only ever run one thing at a time in one terminal, you
probably don't need it.

## What it does to your commands

Very little, on purpose.

- Exit codes, stdin, stdout and stderr pass through untouched. The only
  thing pace adds is the odd `pace:` line on stderr.
- If a command has to wait, it starts by itself once there's room, and
  the `pace:` line tells the agent not to run it again.
- Commands run at lower CPU priority. pace sets `PACE_CORES`, and
  parallelism variables like `CARGO_BUILD_JOBS` and `GOMAXPROCS`, to the
  number of cores the job gets, unless you've set them yourself.
- A command that runs far longer than usual is killed with exit code 124.
  "Far longer" means 5 times its slowest successful run (10 minutes at
  least), or 3 hours if it has never succeeded. Change the limit with
  `--timeout 2h` or `PACE_TIMEOUT`, or turn it off with `--timeout 0`.
- If pace can't schedule a command, for example because its state
  directory isn't writable, it prints a warning and runs the command
  anyway.
- Nested calls don't queue twice. A `pace` inside something already
  running under pace starts straight away.

Set `PACE=0` to switch everything off. pace, its plugins and its repo
shims will then run commands exactly as typed.

## How it works

There's no daemon. Each pace process takes a lock on a shared per-user
state directory and checks whether the memory and cores its command needs
are free. If they aren't, it waits, ordered by priority and then shortest
job first. pace learns what a command needs from its previous runs, so
there's nothing to configure per project.
[How it decides](docs/how-it-decides.md) has the rules and the numbers.

## Does it help?

I benchmarked it on my desktop (12 cores, 32 GB) with 38 commands across
18 worktrees of four open-source projects: vuejs/core, typst, the GitHub
CLI and React. That's tests, typechecks, builds and lints, all started at
once the way a handful of agents would. React's test suite alone holds
8 to 14 GB, so four of them at once run the machine out of memory. Each
setup ran twice.

| | Wall clock | Commands that failed only because of load |
|---|---|---|
| One at a time | 27m59s, 30m50s | none |
| Everything at once, no pace | killed by the OOM killer, 136% | 6 before the kill, 10 |
| pace | 105%, 93% | 1, none |

Without pace the machine filled its RAM and went 17 GB into swap. Every
Vue and React test run failed with tests that pass alone, and in one run
the kernel's OOM killer ended the whole batch. With pace the batch never
ran out of memory and finished in about the time of running one command
at a time, with at most one false failure.

pace isn't faster than one at a time here yet: it runs the shortest
jobs first, so the longest one (typst's six-minute test build) ends up
running alone at the end. On an earlier batch without React, where only
CPU was oversubscribed, pace finished in 89% and 93% of the
one-at-a-time time while no pace took 105% and 102%. The setup and how
to run it yourself are in [bench/](bench/README.md).

## Install

pace reaches your agent's commands through its harness (Claude Code,
Codex, Amp and so on), so how you install it depends on which one you
use.

### Claude Code

```
/plugin install pace --marketplace bluescorpian/pace
```

The plugin downloads the pace binary the first time it needs it. Claude
Code still decides which Bash calls run, through your permission rules,
your answer to a prompt, or auto mode. pace never approves anything. Once
a call is approved, the plugin runs it under pace if it's a single heavy
command like `pnpm test`. Compound lines run as typed.

One thing you'll notice: a wrapped command's output appears when it
finishes rather than as it runs (or in the task's output file, if it's
backgrounded). The [plugin README](claude-code/README.md) covers what
gets wrapped and the options.

### Everything else

Install the binary, then run `pace setup`:

```sh
curl -fsSL https://raw.githubusercontent.com/bluescorpian/pace/main/install.sh | sh
pace setup
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/bluescorpian/pace/main/install.ps1 | iex
pace setup
```

Manual downloads, Nix and Cargo are in [docs/install.md](docs/install.md).
In scripts and CI, write `pace COMMAND`, or check in a
[repo shim](docs/usage.md#repo-shims).

The installer downloads the release for your platform from GitHub, checks
it against its `.sha256` and copies the binary into place. It doesn't
touch your shell startup files. The Claude Code plugin fetches and checks
the same release. pace itself makes no network calls, apart from
`pace setup` running `claude plugin install`.

### What `pace setup` changes

`pace setup` finds the agent harnesses you have installed and tells each
one to run heavy commands under pace:

- **Claude Code**: installs the plugin.
- **Codex, Gemini CLI, Copilot CLI, Junie, OpenCode, Amp**: adds
  [a short rule](src/setup/rule.md) to the global instructions file
  (`~/.codex/AGENTS.md`, for example) inside a marked block, and leaves
  the rest of the file alone. OpenCode's file is only edited if it already
  exists. Amp also gets the [pace plugin](docs/amp.md), which stays off
  until you turn it on.
- **Kiro, Roo Code**: writes the rule to `pace.md` in the rules directory.
- **Cursor**: prints the rule for you to paste into settings
  (`pace setup --print`).

`pace setup --dry-run` lists the files it would touch without changing
anything, and `pace setup --remove` undoes it.
[docs/install.md](docs/install.md#wiring-your-agents-pace-setup) lists
every file per harness.

<details>
<summary>Or have your coding agent do it</summary>

```text
Install pace from https://github.com/bluescorpian/pace/blob/main/docs/install.md:
install the binary with the one-line installer, make sure `pace --version`
works from your own shell tool (and, if it is sandboxed, can write pace's
state directory), then run `pace setup`. Tell me what you changed and
anything you could not do.
```

</details>

## Uninstall

1. In Claude Code, run `/plugin uninstall pace`, which also deletes a
   binary the plugin downloaded. Everywhere else, run
   `pace setup --remove`.
2. Delete the binary: `~/.local/bin/pace`, or
   `%LOCALAPPDATA%\Programs\pace` on Windows.
3. Delete the state directory. That's `PACE_DIR` if you set it, otherwise
   `~/.local/state/pace` on Linux (or `$XDG_STATE_HOME/pace`),
   `~/Library/Application Support/pace` on macOS, or `%LOCALAPPDATA%\pace`
   on Windows.

## More

- [Install](docs/install.md): every install route, each file `pace setup`
  touches, and the Agent Skill.
- [Usage](docs/usage.md): what to wrap, `--mem`, `--timeout`, priorities,
  JSON output, repo shims, settings, sharing between two accounts, and
  troubleshooting.
- [How it decides](docs/how-it-decides.md), with the numbers.
- The [Claude Code](claude-code/README.md) and [Amp](docs/amp.md) plugins.

## Licence

[MIT](LICENSE).
