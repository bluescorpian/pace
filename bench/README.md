# Throughput benchmark

This benchmark asks one question: when a batch of heavy commands is
started the way several coding agents start them, does pace get the batch
done sooner, with fewer kills and fewer false failures, than starting
everything at once or running one command at a time?

The batch is made only of public repositories pinned to commits, so
anyone can run it and check the numbers. The results are in the main
README's [Does it help?](../README.md#does-it-help) section.

## The batch

Each repository is checked out into several git worktrees, as agents
working in parallel would have it, and every worktree gets the same
commands: six copies of vue and of the GitHub CLI, four of React and two
of typst, 38 commands across 18 worktrees.

Without React, the batch only oversubscribed CPU: the other jobs' peaks,
measured one at a time, add up to about 46 GB, but they are short and do
not coincide, so started all at once on a 12-core, 32 GB machine memory
topped out near 19 GB and never reached swap, while the load average
passed 380. React's test suite is what fills memory: Jest starts a worker
per core and the suite holds 8 to 14 GB for its whole run, about 80
seconds alone. Four of them started together fill 31 GB of RAM and 15 GB
of swap, take about 400 seconds each, and fail tests that pass alone.
typst has only two copies because each copy's build output takes about
20 GB of disk.

| Repository | Commit | Commands per worktree |
|---|---|---|
| [vuejs/core](https://github.com/vuejs/core) (TypeScript) | `c38f697f17840716c2ce6cdaba26ed7853b1c1e3` | `pnpm check` (tsc), `pnpm test-unit --run` (vitest), `pnpm build` |
| [typst/typst](https://github.com/typst/typst) (Rust) | `1af45c6794f447ea298468aaf4fe651997987d3d` | `cargo test --workspace`, `cargo clippy --workspace --all-targets` |
| [cli/cli](https://github.com/cli/cli) (Go) | `402901daf95f1035868ff9b3ca73ed4e5a9c9e5c` | `go test ./...`, `go vet ./...` |
| [facebook/react](https://github.com/facebook/react) (JavaScript) | `bd1b10d8245dafb4aa78bd459ea546464fd0faa0` | `yarn test --ci` (Jest) |

Why these: they are well known, their tests pass offline once
dependencies are installed, and between them they cover the three
toolchains agents run most. Vue gives the short, frequent TypeScript
commands; typst gives a large Rust workspace whose cold test build takes
minutes and several gigabytes; the GitHub CLI gives a Go build and test
run of a few hundred packages; React gives a test suite that holds
gigabytes for over a minute.

The commands are in [`jobs/`](jobs), the repositories, commits and
numbers of copies in [`setup`](setup).

## Running it

You need Linux with Nix (flakes on), about 55 GB of free disk (each
typst copy's build takes about 20 GB, each React copy's dependencies
1.5 GB, the others under 400 MB), and a machine you can afford to lose
for a while: the `unrestricted` mode runs it out of memory. Run it from a checkout of this repository.

1. Set up the worktrees and write the batch. This is the only step that
   uses the network:

   ```sh
   nix develop .#bench -c bench/setup ~/pace-bench
   ```

   `COPIES_vue=`, `COPIES_typst=`, `COPIES_gh=` and `COPIES_react=` change a repository's
   number of copies, for a machine with more or less memory.

2. Build pace and the harness from the same checkout:

   ```sh
   nix develop .#bench -c cargo build --release --bins --examples
   ```

3. Run every mode:

   ```sh
   nix develop .#bench -c target/release/examples/replay run \
       ~/pace-bench/batch.toml --confirm --host "$(hostname)" \
       --modes serial,reserve,live,unrestricted \
       --out ~/pace-bench/results/run-1
   ```

   `--host` must be the machine's own hostname; it is there so a command
   pasted on the wrong machine is refused. Each run needs a fresh
   `--out`.

The harness prints the table at the end and leaves it in
`table.md`, with every command's timings in `results.json` and its
output in `<mode>/logs/`. The harness itself is `examples/replay.rs`;
the top of that file describes every option and column.

The `serial` mode takes the batch's whole one-at-a-time length, and each
of the other three up to that again, plus the re-runs of any failures.
Leave the machine otherwise idle while it runs.

## The modes

- `serial`: one command at a time, under pace. The slow but safe
  baseline, and where pace records how long and how much memory each
  command takes.
- `reserve` and `live`: every command started at once under pace, which
  decides what runs together. The two differ in how pace counts CPU (see
  [how it decides](../docs/how-it-decides.md)).
- `unrestricted`: every command started at once, directly, with no pace
  and no memory cap. This is what happens when agents launch their
  commands with nothing in between. It only runs when `--modes` names it.

## Making it fair

- **Every mode starts cold.** Before each mode, each job's `reset`
  command removes what earlier runs left behind: `cargo clean`, the Go
  build cache, Vue's build output, tsc's incremental build info and
  vitest's cache. Installed dependencies stay. Resets run one at a time
  and are not timed. A failed command is reset again before it is re-run
  alone.
- **Go gets a build cache per worktree.** Go's cache is otherwise shared
  by every checkout of the user, so the first `go test` would warm it
  for the others. Each copy's jobs set their own `GOCACHE`.
- **Everything is offline.** Cargo, Go and pnpm only read what setup
  fetched, so the network does not add noise. Cargo and Go are told so
  (`CARGO_NET_OFFLINE`, `GOPROXY=off`).
- **pace runs warm.** The `reserve` and `live` modes start from the
  history the `serial` run recorded, so pace already knows each
  command's duration and memory. That is how pace runs day to day, after
  it has seen a command once. The cold start, where pace knows nothing,
  is not what this measures.
- **The same environment for every mode.** Every mode runs from the same
  shell, with the same toolchains from the flake. pace sets parallelism
  variables such as `CARGO_BUILD_JOBS` for the commands it starts; the
  unrestricted mode leaves them unset, as an agent would.
- **`unrestricted` runs last.** It is the mode most likely to take the
  machine down, so it runs after the others, and the harness writes its
  results after every mode: if it crashes the machine, the earlier rows
  are already on disk. On Linux with systemd-oomd, the harness sits in
  the same cgroup as the commands and can be killed with them; if that
  happens, the unrestricted row is missing, and its logs and
  `journalctl -u systemd-oomd` show how far it got. The same goes for a
  systemd unit's default `OOMPolicy=stop`: one kernel OOM kill stops the
  whole unit, harness included. To see the mode through, as agents in
  separate terminals would, run the harness in a unit with
  `systemd-run --user -p OOMPolicy=continue`.
- **What is not controlled.** The page cache is warm for every mode
  after the first, since dropping it needs root; the commands read
  source and dependencies from it, not build outputs, which the resets
  remove. Run-to-run variation is not measured by one run; repeat the
  whole run to see it.

## Reading the result

A command that fails in a concurrent mode is run again alone. If it
passes then, it is counted as a false failure: it failed because of what
ran beside it, not because of the code. SIGKILLs and the kernel's and
systemd-oomd's kill counts show memory running out.
