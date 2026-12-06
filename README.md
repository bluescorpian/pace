# pace

A machine-wide queue for the heavy commands your coding agents run: test
suites, typechecks, builds, lints. Ten agents across five worktrees each
start `pnpm test` at once, and the machine swaps until something is
OOM-killed. pace starts each command once there is memory and CPU for it,
and queues the rest by priority. One Rust binary, no daemon, Linux,
macOS and Windows.

```sh
pace pnpm test
pace --mem 6G cargo build --release
pace status
```

A person at one terminal rarely needs this; they run one thing at a time.
It is for setups where agents, subagents and parallel sessions run the
commands.

## What it does to your commands

- Exit status, stdin, stdout and stderr pass through untouched. pace adds
  only `pace:` lines on stderr.
- A queued command starts by itself once there is room. Its `pace:` line
  tells the agent so, and not to run the command again.
- It runs at lowered CPU priority, with `PACE_CORES` and a few tools' own
  parallelism variables (`CARGO_BUILD_JOBS`, `GOMAXPROCS` and others) set
  to the cores it may use, unless you set them yourself.
- A command that runs far past its usual time is stopped with exit status
  124: past 5 times its longest recorded success (at least 10 minutes),
  or after 3 hours for a command with no recorded success. Set your own
  limit with `--timeout 2h` or `PACE_TIMEOUT`, or none with `--timeout 0`.
- It fails open: if pace cannot schedule (say its state directory is not
  writable), the command runs anyway, with a `pace: warning:` line.
- A `pace` inside a command already running under pace runs at once, in
  the outer job's place.

`PACE=0` turns everything off: pace, its plugins and its repo shims (a few
lines checked into a repository that run a step under pace when it is
installed) all run commands as typed.

## How it works

No daemon: every pace process coordinates with the others under a lock on
one per-user state directory, starting its command once the memory and
cores it needs are free, else waiting by priority, then shortest first.
What a command needs is learned from its own past runs, so there is
nothing to configure per project
([the rules and numbers](docs/how-it-decides.md)).

## Install

pace reaches your agent's commands through its harness: the program the
agent runs in, such as Claude Code, Codex or Amp.

**Claude Code**: install the plugin. It fetches the pace binary itself the
first time it needs one.

```
/plugin install pace --marketplace bluescorpian/pace
```

Claude Code still decides which Bash calls run (your permission rules,
your answer to its prompt, or auto mode); pace never approves anything.
Once a call is approved, the plugin runs it under pace if it is a single
heavy command such as `pnpm test`; compound lines run as typed. One
difference from an unwrapped call: its output shows only when it ends, or
live in the task's output file once backgrounded
([what it wraps, options, limits](claude-code/README.md)).

**Every other harness**, or to have `pace` in your own terminal: install
the binary, then run `pace setup`.

```sh
curl -fsSL https://raw.githubusercontent.com/bluescorpian/pace/main/install.sh | sh
pace setup
```

On Windows, in PowerShell, the first line is `irm
https://raw.githubusercontent.com/bluescorpian/pace/main/install.ps1 | iex`.
Manual downloads, Nix and Cargo: [docs/install.md](docs/install.md). In
scripts and CI, write `pace COMMAND`, or check in a [repo
shim](docs/usage.md#repo-shims).

### What `pace setup` changes

It edits your agents' global instruction files, in a marked block, and
for Claude Code installs a plugin that rewrites heavy commands after
Claude Code approves them. It finds harnesses by their config
directories, prints what it did for each, and creates pace's state
directory.

- **Claude Code**: installs the plugin.
- **Codex, Gemini CLI, Copilot CLI, Junie, OpenCode, Amp**: keeps
  [pace's rule](src/setup/rule.md) ("run heavy commands under pace") in a
  marked block in the global instructions file, such as
  `~/.codex/AGENTS.md`, leaving the rest of the file alone; for OpenCode,
  only if its `AGENTS.md` already exists. Amp also gets pace's
  [plugin](docs/amp.md), off until you turn it on.
- **Kiro, Roo Code**: writes the rule to `pace.md` in the rules directory.
- **Cursor**: says to paste the rule (`pace setup --print`) into settings.

`pace setup --dry-run` names every file and changes nothing; `pace setup
--remove` undoes it. Each file, per harness:
[docs/install.md](docs/install.md#wiring-your-agents-pace-setup).

The installer downloads this machine's release archive from GitHub,
checks it against its `.sha256` (an integrity check), copies the one
binary into place and edits no shell startup file. The Claude Code plugin
fetches the same archive and checks it the same way. pace itself makes no
network calls; `pace setup` runs `claude plugin install`, which does.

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

1. Claude Code: `/plugin uninstall pace` (this also deletes a binary the
   plugin fetched). Elsewhere: `pace setup --remove`.
2. Delete the binary: `~/.local/bin/pace`, or
   `%LOCALAPPDATA%\Programs\pace` on Windows.
3. Delete the state directory: `PACE_DIR` if set, else
   `~/.local/state/pace` on Linux (or `$XDG_STATE_HOME/pace`),
   `~/Library/Application Support/pace` on macOS, `%LOCALAPPDATA%\pace`
   on Windows.

## More

- [Install](docs/install.md): every route, each file `pace setup` touches,
  the Agent Skill.
- [Usage](docs/usage.md): what to wrap, `--mem`, `--timeout`, priorities,
  JSON output, repo shims, settings, two accounts, troubleshooting.
- [How it decides](docs/how-it-decides.md), with the numbers.
- The [Claude Code](claude-code/README.md) and [Amp](docs/amp.md) plugins.
- [The design](docs/design/README.md): why each choice went the way it
  did, and what was rejected.

## Licence

[MIT](LICENSE).
