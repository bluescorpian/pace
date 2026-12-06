# pace for Claude Code

A Claude Code mod that runs heavy Bash commands (test runs, typechecks,
lints, builds) under pace, the machine-wide scheduler (design: `docs/design/` in this
repository), so that the agents and subagents of every session on the
machine queue for memory instead of starting all at once.

## What it does

Claude Code first approves each Bash call as the agent typed it, exactly
as it would without the mod: your permission rules, a prompt to you, or
auto mode's classifier. The mod keeps no allow list and gives no verdict.
It acts only once a call has been allowed:

1. If the line has a simple shape and matches a heavy pattern, it runs
   under pace instead, with pace's absolute path after any `cd` and in
   front of any `timeout`, so the timeout counts from when the command
   starts, not while it waits in the queue:
   `cd web && /home/you/.cargo/bin/pace timeout 600 pnpm test 2>&1 | tail -50`.
   The shape is one command, optionally after a leading `cd DIR &&` and a
   `timeout`, optionally followed by redirections and pipes. Any other line
   runs as typed: `a && b`, `a; b`, `CI=1 pnpm test`, `$(...)`, heredocs,
   subshells, `bash -c '...'`, `nix develop -c ...`, and anything with
   `--watch`. The rules are in [`hooks/line.ts`](hooks/line.ts).
2. A command that is denied, or that you are asked about and decline, never
   reaches the mod, so it is never wrapped. Nothing needs adding to your
   rules for the mod to work.
3. A subagent's command runs in that subagent's own directory (its
   worktree, under `isolation: "worktree"`), as it would without the mod.
4. The line with pace in it is run by the mod and judged by nobody a
   second time. Your settings' PreToolUse hooks, if you have any, see it
   with pace's path in front.

This holds for the main agent, subagents and background commands. A queued
command prints `pace:` lines on stderr telling the agent it is waiting and
must not be run again. The agent may see pace's path in a background
command's notice; that is the mod, not something to undo.

If pace cannot be found, or anything in the mod fails before the command
starts, the command runs as typed, unqueued.

## Finding pace

The mod uses the `binary` option if it is set, else the first `pace` on
`PATH` whose `pace --version` prints `pace ...`. With neither, it fetches
the release binary of its own version for this OS and CPU from this
repository's releases, checks it against the release's `.sha256` and its
`--version`, and keeps it in the plugin's data folder, which survives
plugin updates; a line in the transcript says where. The fetch starts with
the session and takes a few seconds; until it ends, heavy commands run as
typed. If it fails (offline, no release for the version or platform, a
private repository) the transcript says why once, commands keep running
as typed, and a network failure is tried once more at the next heavy
command. A `binary` option that is not pace is never replaced by a fetch.
Decision 32 in `docs/design/` has the reasons.

The fetched binary is not on your shell's `PATH`: for `pace status` and
the other subcommands in a terminal, use the path the transcript gave, or
install pace as in step 2 below.

## Install

1. Install the mod from this repository, which is its marketplace. At the
   prompt of a terminal session:

   ```
   /plugin install pace --marketplace bluescorpian/pace
   ```

   Answer `y` to add the marketplace, then pick a scope (user, for every
   session). From a shell, the same is
   `claude plugin install pace --marketplace bluescorpian/pace`. In the
   desktop app, where `/plugin` does not run: + next to the prompt box,
   Plugins, Add marketplace with `bluescorpian/pace`, then Add plugin.

   While the repository is private, this works only for GitHub accounts
   that can read it, on a machine that already has a git credential for
   github.com (an SSH key, or `gh auth login` then `gh auth setup-git`);
   the install never asks for one. The binary fetch needs no credential
   but does need public release assets, so while the repository is
   private it fails with a 404 and step 2 is needed.
2. Optional: install the `pace` binary yourself and put it on `PATH` (or
   set the `binary` option below), see [Install](../README.md#install).
   The mod then uses it and fetches nothing, and `pace status` works in
   your own terminal.

To run the mod from a checkout instead, while changing it:
`claude --plugin-dir /path/to/pace/claude-code` for one session, or
`{ "env": { "CLAUDE_CODE_PLUGIN_DIRS": "/path/to/pace/claude-code" } }` in
`~/.claude/settings.json` for every session.

## Sandbox

With Claude Code's sandbox on, a wrapped command runs inside it, and pace
must be able to write its state directory. Create the directory beforehand
(on Linux, the sandbox ignores an allow-listed path that does not exist yet)
and allow-list it:

```sh
mkdir -p ~/.local/state/pace        # Linux; or wherever PACE_DIR points
```

```json
{ "sandbox": { "enabled": true, "filesystem": { "allowWrite": ["~/.local/state/pace"] } } }
```

The state directory is `PACE_DIR` if set, otherwise `pace` under
`$XDG_STATE_HOME` or `~/.local/state` on Linux, `~/Library/Application
Support` on macOS, and `%LOCALAPPDATA%` on Windows (`src/paths.rs`).

## Options

Set in `/config`, or under `pluginConfigs.pace.options` in settings:

- `patterns`: the heavy commands, one per line or comma-separated, e.g.
  `pnpm test, cargo test, pnpm exec vitest`. A word ending in `*` matches
  any word it starts; the first word also matches a path ending in it
  (`node_modules/.bin/vitest`). Empty: the defaults in
  [`hooks/line.ts`](hooks/line.ts), which name steps, never whole gate
  scripts, since a wrapped gate holds its worst step's memory for its whole
  run. These are word prefixes, not the character globs
  of pace's own `priority` patterns in `config.toml` (`src/priority.rs`),
  where `pnpm test*` also matches `pnpm test:e2e`.
- `binary`: pace's absolute path. Empty: the first `pace` on `PATH`, else
  the binary the mod fetches (Finding pace, above).

## Limitations

Not yet checked in a live interactive session:

- **Esc** may not stop a wrapped command: the mod runs it through a call
  that takes no abort signal, so pace and the command may keep running,
  and keep their place in the queue, after you interrupt. `pace status`
  shows them; stop them there by their process id if needed.
- **Live output** may not show while a wrapped command runs, and Claude
  Code may turn it off for every Bash call while the mod is loaded. The
  output arrives when the command ends.
- **Moving a long command to the background** (the Bash timeout, or
  Ctrl+B) may not work for a wrapped command, whose shell task belongs to
  the mod's inner call rather than the agent's.

## Turning it off

`PACE=0` in Claude Code's environment (exported before starting it, or in
the `env` block of your settings) makes the mod rewrite and fetch nothing,
and makes pace itself, and the repo shims, run commands directly.
