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

## Set up with your agent

**Claude Code alone**: install the [plugin](claude-code/README.md) and you
are done. It fetches the pace binary of its own version the first time it
finds none ([Finding pace](claude-code/README.md#finding-pace)):

```
/plugin install pace --marketplace bluescorpian/pace
```

For other harnesses, or to have `pace` in your own terminal too, paste
this into your coding agent:

```text
Install pace, a machine-wide queue for heavy dev commands, from
https://github.com/bluescorpian/pace, following its README:
1. Install the binary with the Install section's one-line installer
   (`install.sh`, or `install.ps1` on Windows). If its downloads fail with
   404, the repository is private: use the `gh release download` route
   that section gives.
2. Make sure `pace --version` prints `pace <version>` from your own shell
   tool, not only from a login shell; fix PATH if it does not.
3. If your shell runs in a sandbox, allow writes to pace's state
   directory (Settings and state section); step 4 creates it.
4. Run `pace setup`.
Then tell me what you installed, where, and anything you could not do.
```

`pace setup` finds the coding agents this user has, by their config
directories, and wires each, printing a line per harness for what it did,
skipped (and why) or did not find. `pace setup --dry-run` shows that
without changing anything; `pace setup --remove` undoes it.

| Harness | What `pace setup` does | How commands reach pace |
| ------- | ---------------------- | ----------------------- |
| Claude Code | Installs the [plugin](claude-code/README.md) | The plugin rewrites approved heavy Bash calls, fetching pace itself if none is installed |
| Amp | Keeps the rule in a marked block in `~/.config/amp/AGENTS.md`, and writes pace's [plugin](#amp-plugin), off until you turn it on, to Amp's plugins directory | The agent follows the rule; once you enable the plugin, it rewrites heavy shell commands, and where it stands down the rule still applies |
| Codex, Gemini CLI, Copilot CLI, Junie | Keeps the rule in a marked block in the global instructions file | The agent follows the rule |
| OpenCode | The same, but only if its global `AGENTS.md` exists: creating it would stop OpenCode loading `~/.claude/CLAUDE.md` | The agent follows the rule |
| Kiro, Roo Code | Writes the rule to `pace.md` in the global rules directory | The agent follows the rule |
| Cursor | Says to paste the rule into Cursor's settings | The agent follows the rule |
| Scripts, CI, a person | Nothing | `pace COMMAND`, or [repo shims](#repo-shims) |

In Claude Code the plugin does the rest: once Claude Code has approved a
Bash call, from any session or subagent, the plugin runs it under pace if
it is one heavy command (a test, typecheck, lint or build from its
pattern list), optionally after `cd DIR &&` or `timeout`, with pipes and
redirections allowed. No rule for the agent to remember. Compound lines
(`a && b`, `CI=1 cmd`, `bash -c`) run as typed. Its rules, options and
known limits, including that Esc may not stop a wrapped command, are in
[claude-code/README.md](claude-code/README.md).

The rule the other harnesses get is
[src/setup/rule.md](src/setup/rule.md), built into the binary so that it
matches the version installed; `pace setup --print` prints it, for a
harness `pace setup` does not know. Running `pace setup` after an upgrade
replaces the block with the new version's rule and leaves the rest of the
file as it was.

In a harness that loads [Agent Skills](https://agentskills.io), `npx
skills add bluescorpian/pace` installs [a skill](skills/pace/SKILL.md)
that holds no rule of its own: it has the agent print the installed
binary's (`pace setup --print`) and suggests `pace setup`, or points to
Install when pace is missing.

## What an agent sees

- The command's exit status, stdin, stdout and stderr pass through
  untouched. pace adds only `pace:` lines on stderr: that a job is queued
  and why (`pace: queued as job 12: ... It starts by itself; do not run
  this command again.`), that it is still queued, that it started.
- The command runs at lowered priority (nice 10 on Linux and macOS,
  below normal on Windows), with `PACE_CORES` and a few tools' own
  parallelism variables (`CARGO_BUILD_JOBS`, `GOMAXPROCS` and others in
  `src/cpu.rs`) set to its booked cores, unless already set.
- Exit status 124 means pace stopped the command at its runtime limit,
  learned from its recorded runs; the `pace:` line before it says how to
  raise it.
- If scheduling itself fails, the command runs anyway with a
  `pace: warning:` line (see [Troubleshooting](#troubleshooting)).
- A `pace` inside a command already running under pace runs at once,
  inside the outer job's place.
- `PACE=0` turns it all off: pace, the shims and the plugin run commands
  as typed.
- `pace status --json`, `pace why --json COMMAND` and `pace history --json`
  give the queue, a verdict and recorded runs as one JSON document, with a
  schema `version`; the fields are documented in `src/status.rs`,
  `src/why.rs` and `src/history.rs`.

## How it decides

Not a fixed number of slots: a slot count either wastes a large machine
or overloads it with one big build.

- **Memory from history.** Each command's need is learned from the peaks
  of its recorded runs, looked up by directory, repository, then program;
  a command never seen gets a default (4G) or `--mem`.
- **CPU.** Each job is booked cores from its recorded use, told that
  count through `PACE_CORES` and the tools' own variables (Cargo's, Go's,
  nextest's and others), and run at lowered priority.
- **Order.** Priority classes (urgent, normal, bulk), then shortest
  first, with aging so nothing starves; `pace bump` moves a job up.
- **Guards.** On Linux, memory pressure (PSI) holds new starts while
  available memory is also low, and commands never seen before start at
  least 15 seconds apart. A job with nothing else running is held at
  most 5 minutes, then starts with a warning.
- **Limits.** A run past 5 times its command's longest recorded success
  (at least 10 minutes; 3 hours for a command never seen) is stopped, so
  a hung test does not hold its place forever.

Why each of these went the way it did, and what was rejected:
[docs/design/README.md](docs/design/README.md).

## Install

**One line**, on Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/bluescorpian/pace/main/install.sh | sh
```

and on Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/bluescorpian/pace/main/install.ps1 | iex
```

Each picks this machine's archive from the latest release, checks it
against its `.sha256` (an integrity check against a damaged download: the
checksum comes from the same place as the archive, so it proves nothing
about who published it), and installs `pace` to `~/.local/bin` (Windows:
`%LOCALAPPDATA%\Programs\pace`, added to the user `Path`). It needs no
root and edits no shell startup file: it warns if the directory is not on
`PATH`. `PACE_VERSION=0.1.0` installs that release instead and
`PACE_INSTALL_DIR` picks the directory; the rest are in the scripts'
headers ([install.sh](install.sh), [install.ps1](install.ps1)). These work
only once the repository is public; until then, use the `gh` route below.

**By hand**: each [release](https://github.com/bluescorpian/pace/releases)
has an archive per platform, with a `.sha256` file beside it:

| Platform              | Archive                                   |
| --------------------- | ----------------------------------------- |
| Linux x86_64 (static) | `pace-x86_64-unknown-linux-musl.tar.gz`   |
| Linux arm64 (static)  | `pace-aarch64-unknown-linux-musl.tar.gz`  |
| macOS Intel           | `pace-x86_64-apple-darwin.tar.gz`         |
| macOS Apple silicon   | `pace-aarch64-apple-darwin.tar.gz`        |
| Windows x86_64        | `pace-x86_64-pc-windows-msvc.zip`         |

**Linux and macOS** (set `target` from the table):

```sh
target=x86_64-unknown-linux-musl
base=https://github.com/bluescorpian/pace/releases/latest/download
curl -fL -O "$base/pace-$target.tar.gz" -O "$base/pace-$target.tar.gz.sha256"
sha256sum -c "pace-$target.tar.gz.sha256"     # macOS: shasum -a 256 -c ...
tar xzf "pace-$target.tar.gz" pace
mkdir -p ~/.local/bin && mv pace ~/.local/bin/
```

Add `~/.local/bin` to `PATH` if it is not there already. The macOS
binaries are not notarised: download them with `curl` as above, since a
browser download is quarantined and Gatekeeper refuses to run it.

**Windows** (PowerShell, in the folder holding the download):

```powershell
$archive = "pace-x86_64-pc-windows-msvc.zip"
if ((Get-FileHash $archive -Algorithm SHA256).Hash -ne (Get-Content "$archive.sha256").Split(' ')[0]) { throw "checksum mismatch" }
$dir = "$env:LOCALAPPDATA\Programs\pace"
Expand-Archive $archive -DestinationPath $dir -Force
# Add $dir to the user Path, kept unexpanded (REG_EXPAND_SZ), once;
# clearing an unset variable tells Explorer the environment changed.
$key = Get-Item HKCU:\Environment
$path = @($key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') -split ';' -ne '')
if ($path -notcontains $dir) {
  Set-ItemProperty $key.PSPath Path (($path + $dir) -join ';') -Type ExpandString
  [Environment]::SetEnvironmentVariable('PACE_INSTALL_UNUSED', $null, 'User')
}
```

Then open a new terminal.

**Nix**: `nix profile add github:bluescorpian/pace`, or `nix run
github:bluescorpian/pace -- pnpm test`. The flake builds from source.

**cargo-binstall**: `cargo binstall --git
https://github.com/bluescorpian/pace pace` installs the release archive
for the version on `main` (metadata in `Cargo.toml`), without building.

**From source**, with a Rust toolchain:
`cargo install --locked --git https://github.com/bluescorpian/pace`.

While the repository is private, these need your GitHub access: download
the archives with `gh release download --repo bluescorpian/pace --pattern
'pace-<target>*'`, and give Nix and Cargo the SSH URL
(`git+ssh://git@github.com/bluescorpian/pace`,
`ssh://git@github.com/bluescorpian/pace`). The Claude Code plugin's own
fetch of the binary needs public release assets, so until then it fails
with a 404, says so, and leaves commands unqueued: install the binary by
one of these routes.

Check it with `pace --version`. The release workflow runs the by-hand
steps and the one-line installers, against the archives it has just
built, on fresh Linux, macOS and Windows machines before each release
(`.github/workflows/release.yml`).

## Use

`pace [OPTIONS] [--] COMMAND [ARGS...]` runs a command under the
scheduler; `pace status`, `pace why`, `pace history` and `pace bump` show
and change the queue. `pace --help` describes every option, subcommand
and environment variable.

Wrap the heavy step, not the script that runs several steps: a wrapped
gate holds its worst step's memory for its whole run. Nested calls are
fine; a `pace` inside a wrapped command runs at once, inside the outer
job's place.

Memory a command needs is learned from its recorded runs. For one pace
cannot measure (its work runs in a container or another service), say it
with `--mem`. A command that runs far longer than its longest recorded
success is stopped with exit status 124; one never seen before gets a
generous ceiling (`limit_ceiling_secs`). Give a legitimately
longer run `--timeout` or `PACE_TIMEOUT`.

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

## Claude Code plugin

The `claude-code/` folder is a Claude Code plugin that runs the heavy Bash
commands agents and subagents type under pace, once Claude Code has
allowed them as typed. Installing it is the whole setup: with no `pace`
on `PATH`, it fetches the release binary of its own version. Install it
from this repository:

```
/plugin install pace --marketplace bluescorpian/pace
```

[claude-code/README.md](claude-code/README.md) covers what it wraps, its
options, the sandbox setup, and its limitations: Esc may not stop a
wrapped command, and live output may not show until the command ends.

## Amp plugin

`pace setup` writes pace's Amp plugin to `pace/` in Amp's system plugins
directory (`$XDG_CONFIG_HOME/amp/plugins`, else `~/.config/amp/plugins`)
when Amp's config directory, `~/.config/amp`, exists, and replaces it with
each upgrade's version; `pace setup --remove` deletes it. It rewrites the
same lines as the Claude Code plugin, by the same rules, before Amp runs
them; Amp asks no approval, so there is none for it to sit after.

It is off until you turn it on. Amp's permission control is a plugin on
the same tool-call event, often a workspace or personal one kept in Amp's
hosted repositories, which pace's plugin cannot see; Amp does not define
the order in which plugins see a tool call, and a permission plugin must
judge the command as the agent typed it. So first check that no workspace
or personal plugin of yours judges shell commands, then set
`"pace.enabled": true` in Amp's settings and run Reload Configuration in a
running thread. Other settings: `pace.patterns` and `pace.binary`, as the
Claude Code plugin's `patterns` and `binary` options. `PACE=0` turns it
off.

Even when on, it stands down, registering nothing, while any other plugin
in the system or project plugin directory mentions `tool.call`, loads code
from outside its own directory, or cannot be read. By Amp's precedence
(project, system, personal, workspace), a plugin named `pace` in a
project's `.amp/plugins/` replaces this one there, and this one replaces
any personal or workspace plugin named `pace`. It does nothing on
Windows, where Amp's shell is not documented. The plugin and its reasons:
[amp/index.ts](amp/index.ts), decision 34 in
[the design](docs/design/README.md).

## Settings and state

All state is one directory: `PACE_DIR` if set, otherwise `pace` under
`$XDG_STATE_HOME` or `~/.local/state` on Linux, `~/Library/Application
Support` on macOS, and `%LOCALAPPDATA%` on Windows. Pace creates it on
first use, readable only by you on Linux and macOS, since recorded command
lines can carry secrets. A sandboxed agent needs the directory created
beforehand, which `pace setup` does, and allow-listed (for Claude Code,
see the plugin's README).

Settings go in `config.toml` in that directory. Every one is documented,
with its default and the reason for it, in
[`src/settings.rs`](src/settings.rs); a key pace does not know is warned
about and ignored.

**Two accounts on one machine** schedule separately, each blind to the
other's memory use, unless both point `PACE_DIR` at one directory. That
directory must be writable by both, and so must the files pace creates in
it, but pace creates its directories readable only by their owner. So make
them beforehand, owned by a group both accounts are in. On Linux:

```sh
sudo groupadd pace && sudo usermod -aG pace alice && sudo usermod -aG pace bob
sudo mkdir -p /var/lib/pace/jobs
sudo chgrp -R pace /var/lib/pace && sudo chmod -R 2770 /var/lib/pace
```

Both accounts then set `PACE_DIR=/var/lib/pace` and run pace with
`umask 002`, so that each new file in it stays group-writable. Other
systems need the same shape (a shared group, directories at mode 2770)
made with their own tools. The run
history stays private to the account that wrote it first: the other
account's commands are still queued, but each warns that history cannot
be read and is estimated as never seen.

## Turning it off

`PACE=0` in the environment makes pace run commands directly, unscheduled,
and makes the repo shims and the Claude Code plugin leave commands alone.

## Troubleshooting

- **`pace: warning: scheduling failed (...); running the command
  unqueued`**: pace could not use its state directory (missing, not
  writable, a lock error) and ran the command anyway, as it always will.
  The reason is in the brackets; it repeats on every run until fixed.
  Inside an agent's sandbox, it usually means the directory is not
  allow-listed or did not exist when the sandbox started.
- **Nothing ever queues, and `pace history` is empty**: commands are not
  reaching pace. Check `PACE` is not `0`, that `pace` is on the `PATH`
  the shim or plugin sees, and, for the plugin, its README.
- **A command was stopped with exit status 124**: it passed its runtime
  limit. Pass `--timeout` (`0` for none).
- **`pace status` lists a job nobody is running**: its wrapper was killed
  while the command's processes lived on. The place is freed once the
  command's root process exits; `pace status` shows its process id.
- **`pace why COMMAND`** says what a command would wait on right now, with
  the numbers, without starting it.

## Licence

[MIT](LICENSE).
