# pace for Claude Code

A Claude Code mod that runs heavy Bash commands (test runs, typechecks,
lints, builds) under pace, the machine-wide scheduler (design: `docs/design/` in this
repository), so that the agents and subagents of every session on the
machine queue for memory instead of starting all at once.

## What it does

For each Bash call, from the main agent, a subagent or in the background:

1. If the line has a simple shape and matches a heavy pattern, it is a
   candidate. The shape is one command, optionally after a leading
   `cd DIR &&` and a `timeout`, optionally followed by redirections and
   pipes, as in `cd web && timeout 600 pnpm test 2>&1 | tail -50`. Any other
   line is left alone: `a && b`, `a; b`, `CI=1 pnpm test`, `$(...)`,
   heredocs, subshells, `bash -c '...'`, `nix develop -c ...`, and anything
   with `--watch`. The rules are in [`hooks/line.ts`](hooks/line.ts).
2. The mod asks Claude Code how your permission rules judge the line **as
   typed**. Only a line they allow outright is rewritten. A line they would
   ask about or deny is passed on untouched and runs unqueued, under the
   normal flow.
3. The allowed line runs with pace's absolute path in front of the heavy
   command, after any `cd` and `timeout`:
   `cd web && timeout 600 /home/you/.cargo/bin/pace pnpm test 2>&1 | tail -50`.
   Claude Code would judge that new line afresh and prompt for it, so the mod
   gives it the original's allow. A deny rule that matches the new line still
   denies it, and an ask raised by a settings hook or another mod still asks.

A queued command prints `pace:` lines on stderr telling the agent it is
waiting and must not be run again.

## Install

1. Install the `pace` binary and put it on `PATH` (or set the `binary`
   option below). The mod checks that `pace --version` prints `pace ...`
   and does nothing if it does not.
2. Load the mod. Until it can be installed from the repository, point
   Claude Code at this folder, for one session:

   ```sh
   claude --plugin-dir /path/to/pace/claude-code
   ```

   or for every session, in `~/.claude/settings.json`:

   ```json
   { "env": { "CLAUDE_CODE_PLUGIN_DIRS": "/path/to/pace/claude-code" } }
   ```

3. Allow the heavy commands you want scheduled, in your permission rules.
   The mod wraps only what your rules allow outright, so with no allow rule
   for a command, nothing of it is wrapped. That includes auto mode, where
   an unruled command goes to the classifier and so is never "allowed"
   ahead of time. For example, in `~/.claude/settings.json`:

   ```json
   { "permissions": { "allow": ["Bash(pnpm test:*)", "Bash(pnpm exec vitest:*)", "Bash(cargo test:*)"] } }
   ```

   In auto mode, Claude Code keeps narrow rules like these but sets broad
   ones aside (its permission-modes docs list them: blanket `Bash(*)`,
   wildcarded interpreters, a wrapper followed only by a wildcard such as
   `Bash(npx *)`, package-manager run commands). A command an allow rule
   covers also skips the auto-mode classifier's review. That is the trade
   this design makes: your rules, not a guess, decide what pace may wrap.

   Auto mode judges every part of a line, and sends even read-only commands
   to its classifier, so `cd web && pnpm test` or `pnpm test 2>&1 | tail -50`
   counts as allowed only if `cd` and `tail` are allowed too. To have such
   lines wrapped in auto mode, also allow the helpers your agents put around
   heavy commands, e.g. `Bash(cd:*)`, `Bash(tail:*)`, `Bash(head:*)`.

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
  run.
- `binary`: pace's absolute path. Empty: the first `pace` on `PATH`.

## Turning it off

`PACE=0` in Claude Code's environment (exported before starting it, or in
the `env` block of your settings) makes the mod rewrite nothing, and makes
pace itself, and the repo shims, run commands directly.
