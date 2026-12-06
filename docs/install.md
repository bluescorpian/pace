# Installing pace

Every route to the `pace` binary, how `pace setup` wires your coding
agents, and how to take it all out again. The short version is in the
[README](../README.md#install).

## Claude Code: the plugin

```
/plugin install pace --marketplace bluescorpian/pace
```

The plugin fetches the pace binary of its own version the first time it
finds none, so in Claude Code alone you need nothing else. Its install
options (shell, desktop app, a local checkout), how it finds or fetches
pace, its sandbox setup and its limits are in
[claude-code/README.md](../claude-code/README.md). Install the binary as
below as well if you want `pace status` and the other subcommands in your
own terminal; the plugin then uses that binary and fetches nothing.

## The binary

### One line

On Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/bluescorpian/pace/main/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/bluescorpian/pace/main/install.ps1 | iex
```

Each picks this machine's archive from the latest release, checks it
against its `.sha256`, and installs `pace` to `~/.local/bin` (Windows:
`%LOCALAPPDATA%\Programs\pace`, added to the user `Path`). It needs no
root and edits no shell startup file: it warns if the directory is not on
`PATH`. `PACE_VERSION=0.1.0` installs that release instead and
`PACE_INSTALL_DIR` picks the directory; the rest are in the scripts'
headers ([install.sh](../install.sh), [install.ps1](../install.ps1)).

The checksum is an integrity check against a damaged download: it comes
from the same place as the archive, so it proves nothing about who
published it.

### By hand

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

The release workflow runs these by-hand steps and the one-line
installers, against the archives it has just built, on fresh Linux, macOS
and Windows machines before each release
([release.yml](../.github/workflows/release.yml)).

### Other routes

- **Nix**: `nix profile add github:bluescorpian/pace`, or `nix run
  github:bluescorpian/pace -- pnpm test`. The flake builds from source.
- **cargo-binstall**: `cargo binstall --git
  https://github.com/bluescorpian/pace pace` installs the release archive
  for the version on `main` (metadata in `Cargo.toml`), without building.
- **From source**, with a Rust toolchain:
  `cargo install --locked --git https://github.com/bluescorpian/pace`.

Check any of them with `pace --version`.

## Wiring your agents: `pace setup`

`pace setup` finds the coding agents you use by their config directories
(it never creates one, since that would change what the agent loads) and
wires each, printing a line per agent for what it did, skipped (and why)
or did not find. It also creates pace's state directory, so a sandboxed
agent can be allowed to write there before its first heavy command.
`pace setup --dry-run` shows all of that and changes nothing.

| Agent | What `pace setup` does | How commands reach pace |
| ----- | ---------------------- | ----------------------- |
| Claude Code | Runs `claude plugin install pace --marketplace bluescorpian/pace` | The [plugin](../claude-code/README.md) rewrites heavy Bash calls Claude Code has approved |
| Codex | Keeps the rule in a marked block in `~/.codex/AGENTS.md` (`AGENTS.override.md` if that exists; `CODEX_HOME` moves both) | The agent follows the rule |
| Gemini CLI | The same, in `~/.gemini/GEMINI.md` (a name set by its `context.fileName` setting is not followed) | The agent follows the rule |
| Copilot CLI | The same, in `~/.copilot/copilot-instructions.md` | The agent follows the rule |
| Junie | The same, in `~/.junie/AGENTS.md` | The agent follows the rule |
| OpenCode | The same, in `~/.config/opencode/AGENTS.md`, but only if it exists: creating it would stop OpenCode loading `~/.claude/CLAUDE.md` | The agent follows the rule |
| Amp | The same, in `~/.config/amp/AGENTS.md`, and writes pace's [Amp plugin](amp.md), off until you turn it on | The agent follows the rule; once you enable the plugin, it rewrites heavy shell commands, and where it stands down the rule still applies |
| Kiro, Roo Code | Writes the rule to `~/.kiro/steering/pace.md` or `~/.roo/rules/pace.md` | The agent follows the rule |
| Cursor | Says to paste the rule into Cursor's user rules, which live in its settings, not a file | The agent follows the rule |
| Scripts, CI, a person | Nothing | `pace COMMAND`, or [repo shims](usage.md#repo-shims) |

The rule is [src/setup/rule.md](../src/setup/rule.md), built into the
binary so that it matches the version installed; `pace setup --print`
prints it, for an agent `pace setup` does not know. Running `pace setup`
after an upgrade replaces the block with the new version's rule and
leaves the rest of the file as it was. The paths above honour the agents'
own relocating variables where they have one (`CODEX_HOME`,
`GEMINI_CLI_HOME`, `COPILOT_HOME`, `OPENCODE_CONFIG_DIR`,
`XDG_CONFIG_HOME` for OpenCode); `pace setup --dry-run` prints the exact
files on your machine.

In an agent that loads [Agent Skills](https://agentskills.io), `npx
skills add bluescorpian/pace` installs [a skill](../skills/pace/SKILL.md)
that holds no rule of its own: it has the agent print the installed
binary's (`pace setup --print`) and suggests `pace setup`, or points to
these install steps when pace is missing.

## Uninstalling

1. **Claude Code**: `/plugin uninstall pace`, or `claude plugin uninstall
   pace` from a shell. Claude Code deletes the plugin's data folder with
   it, and with it any pace binary the plugin fetched;
   `claude plugin uninstall --keep-data pace` keeps it.
2. **Other agents**: `pace setup --remove` takes the rule out of every
   file above and deletes pace's Amp plugin. It leaves the rest of each
   file alone, and for Claude Code and Cursor says what to do by hand.
3. **The binary**: delete `pace` from where you installed it
   (`~/.local/bin/pace`, or `%LOCALAPPDATA%\Programs\pace` on Windows,
   which you can also take off the user `Path`). For Nix, `nix profile
   remove` it under the name `nix profile list` shows; for Cargo and
   cargo-binstall, `cargo uninstall pace`.
4. **State**: delete the state directory, which holds the queue, the
   recorded runs and `config.toml`. It is `PACE_DIR` if you set it,
   otherwise:
   - Linux: `$XDG_STATE_HOME/pace`, else `~/.local/state/pace`
   - macOS: `~/Library/Application Support/pace`
   - Windows: `%LOCALAPPDATA%\pace`

Repo shims you checked into a repository run commands as typed once pace
is gone, so they can stay or go.
