# Backlog

Open work on pace. Design and reasons: `docs/design/README.md`.

## Shortest-first leaves the longest job for last

In the memory benchmark (`bench/`, runs 6 and 7 in
`~/pace-bench/results` on the desktop), the batch's longest command,
typst's `cargo test` (about 6 minutes alone), waited behind shorter
jobs: over 13 minutes in both `live` runs and 23 minutes in run 6's
`reserve`, then ran nearly alone at the end: in run 6's `reserve` mode it started last and the batch took 105%
of one-at-a-time. Shortest-first minimises mean wait but not the time
to finish a batch, where starting the longest job early is the usual
rule. Worth weighing against decision 21 (order) with these runs as
evidence; aging (`aging_secs`) raises a class, not a job's place within
it, and `starvation_secs` (30 min) was not reached.

## Live check of the plugin's binary fetch

The binary fetch (decision 33), now that v0.1.0 is public: a session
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

## macOS signing and notarisation

Optional. Release binaries for macOS are unsigned.
