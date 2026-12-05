# pace

A machine-wide scheduler for heavy developer commands: test suites,
typechecks, builds, lints. Put `pace` in front of a command and it starts
as soon as the machine has the memory and CPU for it, queued by priority
behind the other heavy commands running across your projects, worktrees
and agent sessions. There is no daemon and no service; every copy of
`pace` coordinates through one state directory.

```sh
pace pnpm test
pace --mem 6G cargo build --release
pace status
```

The command's exit status, stdin, stdout and stderr pass through untouched;
pace writes only `pace:` lines on stderr. If scheduling itself fails, the
command runs anyway (see [Troubleshooting](#troubleshooting)).

## Install

Each [release](https://github.com/bluescorpian/pace/releases) has an
archive per platform, with a `.sha256` file beside it:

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
[Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ";$dir", 'User')
```

Then open a new terminal.

**Nix**: `nix profile add github:bluescorpian/pace`, or `nix run
github:bluescorpian/pace -- pnpm test`. The flake builds from source.

**From source**, with a Rust toolchain:
`cargo install --locked --git https://github.com/bluescorpian/pace`.

While the repository is private, these need your GitHub access: download
the archives with `gh release download --repo bluescorpian/pace --pattern
'pace-<target>*'`, and give Nix and Cargo the SSH URL
(`git+ssh://git@github.com/bluescorpian/pace`,
`ssh://git@github.com/bluescorpian/pace`).

Check it with `pace --version`. The release workflow runs these same steps
on fresh Linux, macOS and Windows machines before each release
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

## Claude Code

The `claude-code/` folder is a Claude Code mod that runs the heavy Bash
commands agents and subagents type under pace, once Claude Code has
allowed them as typed. Install it from this repository:

```
/plugin install pace --marketplace bluescorpian/pace
```

[claude-code/README.md](claude-code/README.md) covers what it wraps, its
options, the sandbox setup, and its limitations: Esc may not stop a
wrapped command, and live output may not show until the command ends.

## Settings and state

All state is one directory: `PACE_DIR` if set, otherwise `pace` under
`$XDG_STATE_HOME` or `~/.local/state` on Linux, `~/Library/Application
Support` on macOS, and `%LOCALAPPDATA%` on Windows. Pace creates it on
first use, readable only by you on Linux and macOS, since recorded command
lines can carry secrets. A sandboxed agent needs the directory created
beforehand and allow-listed (see the mod's README).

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
and makes the repo shims and the Claude Code mod leave commands alone.

## Troubleshooting

- **`pace: warning: scheduling failed (...); running the command
  unqueued`**: pace could not use its state directory (missing, not
  writable, a lock error) and ran the command anyway, as it always will.
  The reason is in the brackets; it repeats on every run until fixed.
  Inside an agent's sandbox, it usually means the directory is not
  allow-listed or did not exist when the sandbox started.
- **Nothing ever queues, and `pace history` is empty**: commands are not
  reaching pace. Check `PACE` is not `0`, that `pace` is on the `PATH`
  the shim or mod sees, and, for the mod, its README.
- **A command was stopped with exit status 124**: it passed its runtime
  limit. Pass `--timeout` (`0` for none).
- **`pace status` lists a job nobody is running**: its wrapper was killed
  while the command's processes lived on. The place is freed once the
  command's root process exits; `pace status` shows its process id.
- **`pace why COMMAND`** says what a command would wait on right now, with
  the numbers, without starting it.

## Licence

Dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at
your option.
