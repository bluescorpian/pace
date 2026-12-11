# pace

A machine-wide scheduler for heavy developer commands, one Rust binary.
Design and its reasons, by decision number (code cites "decision N"):
`docs/design/README.md`; the evidence it cites is in `docs/design/research/`.
`docs/design/` is git-ignored (it names private work); its tracked copy is
in the private `bluescorpian/pace-archive` repository.

## Done gate

`nix develop -c scripts/gate`: fmt check, clippy with warnings denied for
this host and, check-only, for `x86_64-pc-windows-msvc` and
`aarch64-apple-darwin`, the tests (the mod's `line.ts` under Node), actionlint, and shellcheck on the
shell shim, `install.sh` and `bench/setup`. The toolchain and its cross targets are pinned in
`rust-toolchain.toml`, which both the flake and CI's rustup read. CI
(`.github/workflows/ci.yml`) runs on Linux, macOS and Windows on every
push to `origin`; the local gate only type-checks macOS and Windows, so
OS-specific code is verified by pushing its branch and reading that run.

## Release

`.github/workflows/release.yml` builds the archives on a `v*` tag, or on
`workflow_dispatch` from any branch (artifacts only, no release). Its
`install` job installs them with `docs/install.md`'s by-hand steps and runs
`scripts/release-smoke.py` on fresh runners, then installs again with
`install.sh` / `install.ps1` and checks both installs match: a change to
the archive names or the install steps changes `docs/install.md`, the
scripts and the workflow together.

## Durable facts

- State is one directory: `PACE_DIR`, else the OS's per-user state
  directory (`src/paths.rs`). Its layout is documented in `src/store.rs`.
  Every read and write of job records happens under the global lock.
- Every named number is a setting in `src/settings.rs`, read from
  `config.toml` in the state directory; a new one goes there with its
  reason, not as a constant in the code that uses it.
- Records are read by older and newer copies of the tool at once: follow
  the compatibility rules at the top of `src/record.rs`.
- OS behaviour the design rests on is probed by `examples/probe.rs`, which
  CI runs on each OS and which reports rather than asserts.
- Load tests and benchmarks, the CPU-rule replay (`examples/replay.rs`)
  among them, run on Harry's desktop, never on the laptop he works on
  (`docs/design/README.md`, decision 16).
