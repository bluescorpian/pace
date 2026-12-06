# Backlog

Open work on pace. Design and reasons: `docs/design/README.md`.

## Reserve CPU bookings can only hold or fall

Under the reserve rule (decision 16) a job is told its booking through
`PACE_CORES` and the tool variables, so a tool that honours them cannot use
more; its mean cores stay at or below the booking and `ceil(mean)` can only
hold or fall. One contended run lowers it until that run ages out of
`history_runs`. Two fixes were tried and backed out (88a6cc8 under-booked
tools that ignore the variables; 3ff2505 over-booked, about
`ceil(N/0.8)+1`; both reverted in 48af770). Candidates: a floor from the
newest capped run only; count a run as capped only when used ≥ told − 1;
estimate from `peak_cores`. Settle before the replay: it changes how
reserve compares with live.

## Run the CPU replay on the desktop and set the `cpu_rule` default

Decision 16. Harness and instructions: `examples/replay.rs` (refuses
without `--confirm` and a matching `--host`). The batch is exported from
pace's own history of real runs, so it needs real usage first, and is
agreed with Harry before it runs. Desktop only, never the laptop. Blocked
on the item above.

## Live check of the Claude Code mod in an interactive session

Headless probes passed. Unchecked, needing an interactive session with the
mod installed (`claude-code/README.md`):

- Esc on a wrapped command: `$.tool.call` takes no abort signal, so pace
  and its child may keep running and holding their place.
- Live output: a `tool.run` hook matching Bash may turn it off for every
  Bash call, wrapped or not. Check both.
- A wrapped command passing the Bash tool timeout: does it move to the
  background, and do Ctrl+B and the task row attach to the visible call?

## Live check of the Amp plugin

Written from Amp's docs and run only under Node against a stand-in API
(`amp/index.ts`, decision 33). Unchecked, needing Amp: that a directory
plugin in the system location loads and imports `./line.ts`; the shell
tool's name and the input field holding the command; that `modify` runs
the rewritten line in the call's own directory, for a `Task` subagent
too; Bun's `node:` modules and `import.meta.url` as used; that
`pace.enabled` in `settings.json` reaches `amp.configuration` under that
key, and that a `tool.call` handler's `unsubscribe` takes effect; and what
`amp plugins list` shows, which might let the plugin see hosted plugins.

## Release v0.1.0

1. `git tag v0.1.0 && git push origin v0.1.0`; the release workflow checks
   the tag against `Cargo.toml` and `plugin.json` and makes a draft.
2. Publish the draft.
3. Decide repo visibility: while private, every install route needs
   GitHub credentials.

Optional: macOS signing and notarisation.

## Live check of `pace setup`

Tested only against a fake `claude` in a scratch home, and only on
Linux. Unchecked: the real `claude plugin install` output (and a re-run
when the plugin is already installed), the Windows `claude.cmd` lookup,
and an agent running `pace setup` inside its own sandbox, which may block
writes to `~/.codex` and the like.

## Agent-first packaging

Evidence: `docs/design/research/distribution.md`. The README now leads
with a paste-in setup prompt that ends in `pace setup`; these would make
that setup one step and enforced. All but `--json` need the repo public.

- **One-step Claude Code install**: the plugin fetches the release binary
  into `${CLAUDE_PLUGIN_DATA}` on first use (or ships it in `bin/`), so
  installing the plugin is the whole setup.
- **Copilot CLI: live-test whether `modifiedArgs` is judged before or
  after approval** (`docs/design/research/distribution.md` 8). After
  approval, it can take an adapter like Amp's (decision 33); before, it
  keeps the rule only.
- **Codex/Gemini: harness-scoped PATH shims, untested idea** (research
  8): a directory of shims on the harness's own PATH (Codex's
  `shell_environment_policy`) that run matching argv under pace, leaving
  approval on the typed command.
- **A Homebrew tap**, beside `install.sh` and the cargo-binstall metadata.
- **`--json` for `status`, `why` and `history`**, so an agent reads the
  queue without parsing text.
- **Differentiation**: diff pace's features against the dozen neighbours
  in the research file before the README claims what they lack.

## Unverified paths

- Shared `PACE_DIR` across two accounts: the README's Linux steps come from
  reading the code and have not been tried with a second account; macOS
  steps are unwritten (check `dseditgroup` on a Mac).
- Windows lowered priority: CI runners already run below normal, so the
  probe cannot tell set from inherited priority.
- `nix build` tried on x86_64-linux only.

## Laptop trial

The week-long trial (`docs/design/README.md`, Destination) needs work
outside this repo: dotfiles installs the binary and the mod;
project-b's `check.mjs` and project-c's `verify` shim their heavy
steps (`pace init`); project-a's `gate.mjs` drops its own queue and shims
its steps, and until then its gates stay out of the mod's patterns (they
are by default).
