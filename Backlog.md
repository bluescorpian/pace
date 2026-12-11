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

## Public throughput benchmark for the README

The README makes no speed claim until this has numbers. Harry wants it to
show that pace gets more work done in the same time than not using it.
Decided: a fixed batch of test, typecheck and build commands from
open-source repositories pinned to commits, so the results and commands
can be published and anyone can re-run them. Modes: unrestricted (every
command started at once, no pace, no memory cap: Harry chose the honest
baseline over a cgroup cap, accepting that it may take the desktop down),
pace, and one at a time. Count wall-clock time, kills and failures that
pass when re-run alone. Desktop only. This differs from the replay
(`examples/replay.rs`), which never runs unrestricted and uses private
history; it can reuse the replay's runner. Likely blocked on the reserve
item below, since it changes how pace books CPU.

## Live check of the plugin's binary fetch

The binary fetch (decision 33), once a public release exists: a session
with no pace fetches `v<version>` and wraps later commands; GitHub's
redirect to its asset host; a second session reusing it; extraction on
macOS and Windows. `register.ts`'s fetch path has no automated test, only
a scratch harness run by hand.

## Live check of the Amp plugin

Written from Amp's docs and run only under Node against a stand-in API
(`amp/index.ts`, decision 34). Unchecked, needing Amp: that a directory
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
3. Decide repo visibility.

Optional: macOS signing and notarisation.

## Live check of `pace setup`

Tested only against a fake `claude` in a scratch home, and only on
Linux. Unchecked: the real `claude plugin install` output (and a re-run
when the plugin is already installed), the Windows `claude.cmd` lookup,
and an agent running `pace setup` inside its own sandbox, which may block
writes to `~/.codex` and the like.

## Agent-first packaging

Evidence: `docs/design/research/distribution.md`. The README now leads
with a paste-in setup prompt that ends in `pace setup`. What is left to
make adoption easier:

- **Copilot CLI: live-test whether `modifiedArgs` is judged before or
  after approval** (`docs/design/research/distribution.md` 8). After
  approval, it can take an adapter like Amp's (decision 34); before, it
  keeps the rule only.
- **Codex/Gemini: harness-scoped PATH shims, untested idea** (research
  8): a directory of shims on the harness's own PATH (Codex's
  `shell_environment_policy`) that run matching argv under pace, leaving
  approval on the typed command.
- **A Homebrew tap**, beside `install.sh` and the cargo-binstall metadata.
- **Differentiation**: diff pace's features against the dozen neighbours
  in the research file before the README claims what they lack.

## Unverified paths

- Tests leak processes when an assertion fails: `tests/cli.rs`'s
  holder jobs (`sh -c '... while [ ! -f a.release ]'` under `pace`) wait
  forever if the test panics before releasing them; 27 were found after
  the test-writers' deliberate breaks. The helper should kill them on drop.

- Shared `PACE_DIR` across two accounts: the Linux steps in `docs/usage.md`
  (Two accounts on one machine) come from reading the code and have not
  been tried with a second account; macOS steps are unwritten (check
  `dseditgroup` on a Mac).
- Claude Code paths stated in `claude-code/README.md` but never run live:
  a wrapped command inside the sandbox (and the claim that Linux's sandbox
  ignores an allow-listed path that does not exist yet), a subagent's
  command running in its own worktree under `isolation: "worktree"`, and
  the desktop app's Plugins > Add marketplace steps.
- Windows lowered priority: CI runners already run below normal, so the
  probe cannot tell set from inherited priority.
- `nix build` tried on x86_64-linux only, and CI does not run it: the
  package's source filter once missed files `pace setup` compiles in, and
  only a dotfiles rebuild noticed. A Linux CI job running `nix build`
  would catch it.

## Laptop trial

The week-long trial (`docs/design/README.md`, Destination) needs work
outside this repo: dotfiles installs the binary and the mod; the work
repositories shim their gates' heavy steps (`pace init`), and one whose
gate runs its own queue drops it first (until then its gates stay out of
the mod's patterns, as they are by default).
