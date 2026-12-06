//! `pace setup`: tells each coding agent harness this user has to run heavy
//! commands under pace (decision 31).
//!
//! Claude Code gets the plugin, which wraps the commands itself, so it gets
//! no rule. Amp gets pace's plugin (decision 34) and the rule as well, since
//! the plugin is off until the user turns it on, and stands down beside
//! another plugin that handles tool calls.
//! The other harnesses get the rule in `setup/rule.md`, the one copy
//! of it, in their global instructions file: as a marker-fenced block in a
//! file the user may also write in ([`block`]), or as a file of pace's own
//! where the harness loads every file in a directory. A harness counts as
//! present when its config directory exists; setup never creates one, since
//! that would change what the harness loads.
//!
//! Every path is from `docs/design/research/distribution.md` section 7, with
//! the grade of its evidence there.

mod block;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output, Stdio};

use crate::store::Store;
use crate::{msg, paths};

const USAGE: &str = "\
Usage: pace setup [--dry-run] [--remove]
       pace setup --print

Tells each coding agent harness found for this user to run heavy commands
under pace, and creates pace's state directory. Prints one line per harness:
what was done, skipped and why, or not found.

  Claude Code    installs the pace plugin with `claude plugin install`
  Codex, Gemini CLI, Copilot CLI, OpenCode, Amp, Junie
                 keeps the rule in a marked block in the harness's global
                 instructions file (for Gemini CLI, GEMINI.md: a name set
                 by its context.fileName setting is not followed)
  Amp plugin     writes pace's plugin to plugins/pace/ in Amp's config
                 directory, replacing an older version's; it is off until
                 pace.enabled is set to true in Amp's settings
  Kiro, Roo Code writes the rule to pace.md in the harness's rules directory
  Cursor         says how to paste the rule into its settings

A harness is found by its config directory, which is never created. Running
it again replaces the block with this version's rule and leaves the rest of
the file as it is.

Options:
  --print        print the rule on stdout and change nothing
  --remove       take the rule out of every file above and delete pace's
                 Amp plugin; says how to uninstall the Claude Code plugin
                 rather than doing it
  --dry-run      say what would be done and change nothing
  -h, --help     show this help
";

/// The rule for agents. Its only copy: the README and docs/install.md
/// link here.
const RULE: &str = include_str!("setup/rule.md");

/// The plugin's name and the marketplace it is installed from, as the
/// README's Install section has them.
const PLUGIN: &str = "pace";
const MARKETPLACE: &str = "bluescorpian/pace";

pub enum Opts {
    Help,
    Print,
    Run { remove: bool, dry_run: bool },
}

/// Parses the arguments after `setup`.
pub fn parse(args: Vec<OsString>) -> Result<Opts, String> {
    let (mut print, mut remove, mut dry_run) = (false, false, false);
    for arg in args {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Opts::Help),
            Some("--print") => print = true,
            Some("--remove") => remove = true,
            Some("--dry-run") => dry_run = true,
            _ => {
                return Err(format!(
                    "setup: unexpected argument `{}`",
                    arg.to_string_lossy()
                ));
            }
        }
    }
    match (print, remove || dry_run) {
        (true, true) => Err("setup: --print takes no other option".into()),
        (true, false) => Ok(Opts::Print),
        (false, _) => Ok(Opts::Run { remove, dry_run }),
    }
}

/// Runs `pace setup` as parsed by [`parse`]. Exits non-zero when any
/// change it tried failed, so that a caller reading only the exit status
/// sees it.
pub fn setup(parsed: Result<Opts, String>) -> ExitCode {
    let (remove, dry_run) = match parsed {
        Ok(Opts::Run { remove, dry_run }) => (remove, dry_run),
        Ok(Opts::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Opts::Print) => {
            return match io::stdout().write_all(RULE.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    msg::say(format_args!("setup: {err}"));
                    ExitCode::FAILURE
                }
            };
        }
        Err(err) => {
            msg::say(err);
            msg::say("run `pace setup --help` for usage");
            return ExitCode::from(2);
        }
    };
    let mut report = Report::default();
    let home = dirs::home_dir();
    report.line("pace state", state_dir(remove, dry_run));
    report.line(
        "Claude Code",
        if remove {
            claude_remove()
        } else {
            claude_install(dry_run)
        },
    );
    for target in targets(home.as_deref()) {
        let outcome = match &target {
            Err(_) => Outcome::Failed("cannot find your home directory".into()),
            Ok(target) if !target.dir.is_dir() => {
                Outcome::Absent(format!("not found (no {})", target.dir.display()))
            }
            Ok(target) if remove => unwire(target, dry_run),
            Ok(target) => wire(target, dry_run),
        };
        let name = match &target {
            Ok(target) => target.harness,
            Err(name) => name,
        };
        report.line(name, outcome);
    }
    report.line("Amp plugin", amp_plugin(home.as_deref(), remove, dry_run));
    report.line("Cursor", cursor(home.as_deref(), remove));
    if report.failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// What happened for one harness.
enum Outcome {
    /// Changed, or would have with `--dry-run`.
    Done(String),
    /// Already as it should be.
    Unchanged(String),
    /// A change was attempted and failed.
    Failed(String),
    /// Present, but deliberately left alone.
    Skipped(String),
    /// Not on this machine.
    Absent(String),
    /// Something for the user to do; nothing was attempted.
    Note(String),
}

#[derive(Default)]
struct Report {
    failed: usize,
}

impl Report {
    fn line(&mut self, harness: &str, outcome: Outcome) {
        let text = match outcome {
            Outcome::Failed(text) => {
                self.failed += 1;
                format!("failed: {text}")
            }
            Outcome::Skipped(text) => format!("skipped: {text}"),
            Outcome::Done(text)
            | Outcome::Unchanged(text)
            | Outcome::Absent(text)
            | Outcome::Note(text) => text,
        };
        println!("{harness}: {text}");
    }
}

/// Creates the state directory as a first run would, so that a sandboxed
/// agent can be allowed to write to it before its first heavy command.
fn state_dir(remove: bool, dry_run: bool) -> Outcome {
    let dir = match paths::state_dir() {
        Ok(dir) => dir,
        Err(err) => return Outcome::Failed(err),
    };
    let shown = dir.display();
    if remove {
        return Outcome::Note(format!(
            "left {shown} in place; delete it yourself to drop pace's history"
        ));
    }
    if dir.is_dir() {
        return Outcome::Unchanged(format!("{shown} exists"));
    }
    if dry_run {
        return Outcome::Done(format!("would create {shown}"));
    }
    match Store::open(&dir) {
        Ok(_) => Outcome::Done(format!("created {shown}")),
        Err(err) => Outcome::Failed(format!("cannot create {shown}: {err}")),
    }
}

/// Installs the plugin at user scope, `claude plugin install`'s default
/// (checked against Claude Code 2.1.334's `--help`). No `-y`: that only
/// accepts a command the marketplace declares, and this one declares none.
fn claude_install(dry_run: bool) -> Outcome {
    let Some(claude) = on_path("claude") else {
        return Outcome::Absent("not found (no `claude` on PATH)".into());
    };
    let args = ["plugin", "install", PLUGIN, "--marketplace", MARKETPLACE];
    let shown = format!("`claude {}`", args.join(" "));
    if dry_run {
        return Outcome::Done(format!("would run {shown}"));
    }
    match quiet(Command::new(&claude).args(args)) {
        Ok(out) if out.status.success() => {
            Outcome::Done(format!("ran {shown}: {}", last_line(&out)))
        }
        Ok(out) => Outcome::Failed(format!(
            "{shown} failed ({}): {}",
            out.status,
            last_line(&out)
        )),
        Err(err) => Outcome::Failed(format!("cannot run {}: {err}", claude.display())),
    }
}

/// Says how to uninstall the plugin if it is installed; uninstalling it is
/// left to the user (decision 31).
fn claude_remove() -> Outcome {
    let Some(claude) = on_path("claude") else {
        return Outcome::Absent("not found (no `claude` on PATH)".into());
    };
    let uninstall = format!("run `claude plugin uninstall {PLUGIN}` to remove the plugin");
    match quiet(Command::new(&claude).args(["plugin", "list", "--json"])) {
        Ok(out) if out.status.success() => match plugin_installed(&out.stdout) {
            Some(true) => Outcome::Note(format!("the {PLUGIN} plugin is installed; {uninstall}")),
            Some(false) => Outcome::Note(format!("the {PLUGIN} plugin is not installed")),
            None => Outcome::Note(format!(
                "cannot read `claude plugin list --json`; if the plugin is installed, {uninstall}"
            )),
        },
        _ => Outcome::Note(format!(
            "cannot list Claude Code's plugins; if the plugin is installed, {uninstall}"
        )),
    }
}

/// Whether `claude plugin list --json` lists the plugin: an array of
/// objects whose `id` is `NAME@MARKETPLACE` (as Claude Code 2.1.334 prints
/// it). `None` if the output is not that shape.
fn plugin_installed(json: &[u8]) -> Option<bool> {
    let list: Vec<serde_json::Value> = serde_json::from_slice(json).ok()?;
    let mut ids = list.iter().map(|plugin| plugin.get("id")?.as_str());
    ids.try_fold(false, |found, id| {
        Some(found || id?.split('@').next() == Some(PLUGIN))
    })
}

/// Runs `cmd` with no stdin, collecting its output.
fn quiet(cmd: &mut Command) -> io::Result<Output> {
    cmd.stdin(Stdio::null()).output()
}

/// The last non-empty line a command wrote, stderr first.
fn last_line(out: &Output) -> String {
    [&out.stderr, &out.stdout]
        .iter()
        .find_map(|bytes| {
            String::from_utf8_lossy(bytes)
                .lines()
                .rev()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "no output".into())
}

/// The program `name` on PATH. On Windows, with each PATHEXT extension, so
/// that an npm install's `claude.cmd` is found as well as `claude.exe`; the
/// standard library runs a `.cmd` given by path.
fn on_path(name: &str) -> Option<PathBuf> {
    let dirs = std::env::var_os("PATH")?;
    let names: Vec<OsString> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| OsString::from(format!("{name}{ext}")))
            .collect()
    } else {
        vec![OsString::from(name)]
    };
    std::env::split_paths(&dirs)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| executable(path))
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(path: &Path) -> bool {
    path.is_file()
}

/// How a harness's file is kept.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A file the user may also write in: a block in it, the file created if
    /// absent and deleted if the block was all it held.
    Shared,
    /// OpenCode's `AGENTS.md`: written only if it exists, and never deleted,
    /// since while it is absent OpenCode loads `~/.claude/CLAUDE.md` instead.
    OnlyIfPresent,
    /// pace's own file in a directory the harness loads every file of.
    Own,
}

struct Target {
    harness: &'static str,
    /// The harness's config directory: present means the harness is.
    dir: PathBuf,
    /// The file to write the rule to.
    file: PathBuf,
    /// Every file the harness may read the rule from: `--remove` takes it
    /// out of each, and writing `file` takes it out of the others.
    all: Vec<PathBuf>,
    kind: Kind,
}

/// The harnesses that take the rule in a file, in report order; each is
/// `Err(harness)` without a home directory. Paths are from
/// `docs/design/research/distribution.md` section 7.
fn targets(home: Option<&Path>) -> Vec<Result<Target, &'static str>> {
    let names = [
        "Codex",
        "Gemini CLI",
        "Copilot CLI",
        "OpenCode",
        "Amp",
        "Junie",
        "Kiro",
        "Roo Code",
    ];
    let Some(home) = home else {
        return names.into_iter().map(Err).collect();
    };
    let target = |harness, dir: PathBuf, file: PathBuf, kind| Target {
        harness,
        all: vec![file.clone()],
        dir,
        file,
        kind,
    };
    // Codex reads AGENTS.override.md instead of AGENTS.md when it exists;
    // a block left in AGENTS.md would come back, stale, if it were deleted.
    let codex = env_dir("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
    let codex_override = codex.join("AGENTS.override.md");
    let codex_file = if codex_override.exists() {
        codex_override.clone()
    } else {
        codex.join("AGENTS.md")
    };
    let codex = Target {
        harness: "Codex",
        all: vec![codex_override, codex.join("AGENTS.md")],
        file: codex_file,
        dir: codex,
        kind: Kind::Shared,
    };
    // GEMINI_CLI_HOME stands in for the home directory, not for ~/.gemini.
    let gemini = env_dir("GEMINI_CLI_HOME")
        .unwrap_or_else(|| home.to_owned())
        .join(".gemini");
    let copilot = env_dir("COPILOT_HOME").unwrap_or_else(|| home.join(".copilot"));
    // XDG on every OS, Windows included.
    let opencode = env_dir("OPENCODE_CONFIG_DIR").unwrap_or_else(|| {
        env_dir("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("opencode")
    });
    let amp = amp_config(home);
    let junie = home.join(".junie");
    let kiro = home.join(".kiro");
    let roo = home.join(".roo");
    vec![
        Ok(codex),
        Ok(target(
            "Gemini CLI",
            gemini.clone(),
            gemini.join("GEMINI.md"),
            Kind::Shared,
        )),
        Ok(target(
            "Copilot CLI",
            copilot.clone(),
            copilot.join("copilot-instructions.md"),
            Kind::Shared,
        )),
        Ok(target(
            "OpenCode",
            opencode.clone(),
            opencode.join("AGENTS.md"),
            Kind::OnlyIfPresent,
        )),
        Ok(target(
            "Amp",
            amp.clone(),
            amp.join("AGENTS.md"),
            Kind::Shared,
        )),
        Ok(target(
            "Junie",
            junie.clone(),
            junie.join("AGENTS.md"),
            Kind::Shared,
        )),
        Ok(target(
            "Kiro",
            kiro.clone(),
            kiro.join("steering").join("pace.md"),
            Kind::Own,
        )),
        Ok(target(
            "Roo Code",
            roo.clone(),
            roo.join("rules").join("pace.md"),
            Kind::Own,
        )),
    ]
}

/// A directory named by `var`, if set and not empty.
fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// Puts the current rule in `target`'s file.
fn wire(target: &Target, dry_run: bool) -> Outcome {
    let file = &target.file;
    let shown = file.display();
    let old = match read(file) {
        Ok(old) => old,
        Err(err) => return Outcome::Failed(err),
    };
    if target.kind == Kind::OnlyIfPresent && old.is_none() {
        return Outcome::Skipped(format!(
            "{shown} does not exist, and creating it would stop OpenCode loading \
             ~/.claude/CLAUDE.md; create it yourself, then run `pace setup` again"
        ));
    }
    let new = match block::upsert(old.as_deref().unwrap_or(""), RULE) {
        Ok(new) => new,
        Err(err) => return Outcome::Failed(format!("{shown}: {err}")),
    };
    let done = match &old {
        Some(old) if *old == new => None,
        Some(old) if block::contains(old) => Some("updated the rule in"),
        Some(_) => Some("added the rule to"),
        None => Some("created"),
    };
    let Some(done) = done else {
        // The rule is already where the harness reads it, so a copy left in
        // its other files can go.
        return match strip_others(target, dry_run) {
            Ok(Some(others)) => {
                Outcome::Done(format!("{shown} already has this version's rule; {others}"))
            }
            Ok(None) => Outcome::Unchanged(format!("{shown} already has this version's rule")),
            Err(err) => Outcome::Failed(err),
        };
    };
    if read_only(file) {
        return Outcome::Skipped(format!(
            "{shown} is read-only, so something else manages it (a Nix store or \
             dotfiles link, say); add the rule where it is managed: `pace setup --print` \
             prints it"
        ));
    }
    if dry_run {
        return match strip_others(target, true) {
            Ok(Some(others)) => Outcome::Done(format!("would have {done} {shown}; {others}")),
            Ok(None) => Outcome::Done(format!("would have {done} {shown}")),
            Err(err) => Outcome::Failed(err),
        };
    }
    let written = match file.parent() {
        // A rules directory inside the harness's existing config directory.
        Some(parent) if target.kind == Kind::Own => fs::create_dir_all(parent),
        _ => Ok(()),
    }
    .and_then(|()| write(file, &new));
    if let Err(err) = written {
        return Outcome::Failed(format!("cannot write {shown}: {err}"));
    }
    // Only now: until the rule is in `file`, the copy in the others is the
    // one the harness would fall back to.
    match strip_others(target, false) {
        Ok(Some(others)) => Outcome::Done(format!("{done} {shown}; {others}")),
        Ok(None) => Outcome::Done(format!("{done} {shown}")),
        Err(err) => Outcome::Failed(format!("{done} {shown}, but {err}")),
    }
}

/// Takes the rule out of the files of `target` other than the one it is
/// written to, saying what was done, if anything.
fn strip_others(target: &Target, dry_run: bool) -> Result<Option<String>, String> {
    let mut done = vec![];
    for file in target.all.iter().filter(|file| **file != target.file) {
        match strip(file, target.kind, dry_run)? {
            Stripped::Nothing => {}
            Stripped::Done(text) => done.push(text),
            Stripped::ReadOnly(text) => done.push(format!("skipped: {text}")),
        }
    }
    Ok((!done.is_empty()).then(|| done.join("; ")))
}

/// What [`strip`] did to one file.
enum Stripped {
    /// The file holds no rule.
    Nothing,
    /// Took the rule out, or would have with `--dry-run`.
    Done(String),
    /// The file holds the rule but is read-only, so it was left alone.
    ReadOnly(String),
}

/// Takes the rule out of `file`, deleting the file if the rule was all it
/// held and `kind` allows it. A read-only file is left as it is: something
/// else manages it.
fn strip(file: &Path, kind: Kind, dry_run: bool) -> Result<Stripped, String> {
    let shown = file.display();
    let Some(old) = read(file)? else {
        return Ok(Stripped::Nothing);
    };
    let Some(new) = block::remove(&old).map_err(|err| format!("{shown}: {err}"))? else {
        return Ok(Stripped::Nothing);
    };
    if read_only(file) {
        return Ok(Stripped::ReadOnly(format!(
            "{shown} is read-only, so something else manages it (a Nix store or \
             dotfiles link, say); take the rule out where it is managed"
        )));
    }
    let delete = new.trim().is_empty() && kind != Kind::OnlyIfPresent;
    let (done, result) = match (delete, dry_run) {
        (true, true) => ("would delete", Ok(())),
        (false, true) => ("would remove the rule from", Ok(())),
        (true, false) => ("deleted", fs::remove_file(file)),
        (false, false) => ("removed the rule from", write(file, &new)),
    };
    result.map_err(|err| format!("cannot change {shown}: {err}"))?;
    Ok(Stripped::Done(format!("{done} {shown}")))
}

/// Takes the rule out of each of `target`'s files.
fn unwire(target: &Target, dry_run: bool) -> Outcome {
    let (mut changed, mut skipped) = (vec![], vec![]);
    for file in &target.all {
        match strip(file, target.kind, dry_run) {
            Ok(Stripped::Nothing) => {}
            Ok(Stripped::Done(text)) => changed.push(text),
            Ok(Stripped::ReadOnly(text)) => skipped.push(text),
            Err(err) => return Outcome::Failed(err),
        }
    }
    match (changed.is_empty(), skipped.is_empty()) {
        (true, true) => Outcome::Unchanged("no rule to remove".into()),
        (true, false) => Outcome::Skipped(skipped.join("; ")),
        (false, true) => Outcome::Done(changed.join("; ")),
        (false, false) => Outcome::Done(format!(
            "{}; skipped: {}",
            changed.join("; "),
            skipped.join("; ")
        )),
    }
}

/// pace's Amp plugin (decision 34): a directory plugin whose entry imports
/// the line rules, which come from the Claude Code plugin's file so that
/// both plugins wrap the same lines. Shipped in the binary, so the plugin
/// is the installed version's. Written in this order: `line.ts` before the
/// entry that imports it.
const AMP_PLUGIN: [(&str, &str); 2] = [
    ("line.ts", include_str!("../claude-code/hooks/line.ts")),
    ("index.ts", include_str!("../amp/index.ts")),
];

/// A line of the entry that marks the plugin directory as pace's, so that
/// setup never replaces or deletes a plugin of the user's named `pace`.
const AMP_MARK: &str = "// pace's Amp adapter";

/// Amp's config directory, `~/.config/amp` on every OS, where it keeps its
/// settings and reads the user's `AGENTS.md`
/// (https://ampcode.com/docs/cli/settings,
/// https://ampcode.com/docs/customize/agents-md): neither page follows
/// `XDG_CONFIG_HOME`, unlike plugins ([`amp_plugin`]). Amp counts as present
/// when it exists, for the rule and the plugin alike, so the two never
/// disagree on whether Amp is here.
fn amp_config(home: &Path) -> PathBuf {
    home.join(".config").join("amp")
}

/// Ends the Amp plugin's report line: it is off until the user turns it on.
const AMP_OFF: &str = "; it stays off until you set \"pace.enabled\": true in Amp's \
     settings, which you should do only once no personal or workspace plugin of \
     yours judges shell commands";

/// Installs, updates or (with `remove`) deletes pace's Amp plugin in the
/// system plugin location, which is `$XDG_CONFIG_HOME/amp/plugins`, else
/// `~/.config/amp/plugins` on every OS
/// (https://ampcode.com/docs/customize/plugins, "Plugin Locations and
/// Precedence"), when Amp is present ([`amp_config`]). The plugin acts only
/// once the user sets `pace.enabled` (decision 34), so the report says so.
fn amp_plugin(home: Option<&Path>, remove: bool, dry_run: bool) -> Outcome {
    let Some(home) = home else {
        return Outcome::Failed("cannot find your home directory".into());
    };
    let amp = amp_config(home);
    if !amp.is_dir() {
        return Outcome::Absent(format!("not found (no {})", amp.display()));
    }
    let config = env_dir("XDG_CONFIG_HOME")
        .unwrap_or_else(|| home.join(".config"))
        .join("amp");
    let dir = config.join("plugins").join(PLUGIN);
    let shown = dir.display();
    if let Some(foreign) = amp_foreign(&dir) {
        return Outcome::Skipped(format!(
            "{shown} holds {foreign}, which pace did not write; left alone"
        ));
    }
    let files: Vec<(PathBuf, &str)> = AMP_PLUGIN
        .iter()
        .map(|(name, text)| (dir.join(name), *text))
        .collect();
    let mut old = vec![];
    for (file, _) in &files {
        match read(file) {
            Ok(text) => old.push(text),
            Err(err) => return Outcome::Failed(err),
        }
    }
    let present = old.iter().any(Option::is_some);
    if remove {
        return amp_unplug(&dir, &files, present, dry_run);
    }
    if cfg!(windows) {
        return Outcome::Skipped(
            "the plugin's line rules are for a POSIX shell, and which shell Amp \
             runs on Windows is not documented"
                .into(),
        );
    }
    let stale: Vec<&(PathBuf, &str)> = files
        .iter()
        .zip(&old)
        .filter(|((_, text), old)| old.as_deref() != Some(*text))
        .map(|(file, _)| file)
        .collect();
    if stale.is_empty() {
        return Outcome::Unchanged(format!(
            "{shown} already has this version's plugin{AMP_OFF}"
        ));
    }
    if let Some((file, _)) = stale.iter().find(|(file, _)| read_only(file)) {
        return Outcome::Skipped(format!(
            "{} is read-only, so something else manages it (a Nix store or \
             dotfiles link, say); leave the plugin to it",
            file.display()
        ));
    }
    let done = if present { "updated" } else { "installed" };
    if dry_run {
        return Outcome::Done(format!("would have {done} the plugin in {shown}{AMP_OFF}"));
    }
    let written = fs::create_dir_all(&dir)
        .and_then(|()| stale.iter().try_for_each(|(file, text)| write(file, text)));
    match written {
        Ok(()) => Outcome::Done(format!("{done} the plugin in {shown}{AMP_OFF}")),
        Err(err) => Outcome::Failed(format!("cannot write the plugin in {shown}: {err}")),
    }
}

/// What in `dir` shows it is not pace's plugin directory, if anything: a
/// file pace does not write there, or an entry that does not start with
/// [`AMP_MARK`].
fn amp_foreign(dir: &Path) -> Option<String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
        Err(err) => return Some(format!("an entry that cannot be listed ({err})")),
    };
    for entry in entries {
        let name = match entry {
            Ok(entry) => entry.file_name(),
            Err(err) => return Some(format!("an entry that cannot be listed ({err})")),
        };
        if !AMP_PLUGIN.iter().any(|(own, _)| name == *own) {
            return Some(format!("`{}`", name.to_string_lossy()));
        }
    }
    match read(&dir.join("index.ts")) {
        Ok(Some(entry)) if !entry.starts_with(AMP_MARK) => {
            Some("an index.ts without pace's mark".into())
        }
        Ok(_) => None,
        Err(err) => Some(err),
    }
}

/// Deletes pace's Amp plugin: its files, then its directory. A directory
/// that is a link is left alone, as a read-only file is: something else,
/// a dotfiles repository say, manages it, and deleting through the link
/// would empty the directory it points to.
fn amp_unplug(dir: &Path, files: &[(PathBuf, &str)], present: bool, dry_run: bool) -> Outcome {
    let shown = dir.display();
    if !present && !dir.exists() {
        return Outcome::Unchanged("no plugin to remove".into());
    }
    if fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Outcome::Skipped(format!(
            "{shown} is a link, so something else manages it (a dotfiles \
             repository, say); remove the plugin where it is managed"
        ));
    }
    if let Some((file, _)) = files.iter().find(|(file, _)| read_only(file)) {
        return Outcome::Skipped(format!(
            "{} is read-only, so something else manages it (a Nix store or \
             dotfiles link, say); remove the plugin where it is managed",
            file.display()
        ));
    }
    if dry_run {
        return Outcome::Done(format!("would delete {shown}"));
    }
    let deleted = files
        .iter()
        .filter(|(file, _)| file.exists())
        .try_for_each(|(file, _)| fs::remove_file(file))
        .and_then(|()| fs::remove_dir(dir));
    match deleted {
        Ok(()) => Outcome::Done(format!("deleted {shown}")),
        Err(err) => Outcome::Failed(format!("cannot delete {shown}: {err}")),
    }
}

/// Cursor keeps its user rules in its settings, not in a file.
fn cursor(home: Option<&Path>, remove: bool) -> Outcome {
    let Some(dir) = home.map(|home| home.join(".cursor")) else {
        return Outcome::Absent("cannot find your home directory".into());
    };
    if !dir.is_dir() {
        return Outcome::Absent(format!("not found (no {})", dir.display()));
    }
    Outcome::Note(if remove {
        "keeps its rules in its settings: remove the rule there if you added it".into()
    } else {
        "keeps its rules in its settings, not a file: paste the output of \
         `pace setup --print` into the user rules there"
            .into()
    })
}

/// The file's text, or `None` if it does not exist.
fn read(file: &Path) -> Result<Option<String>, String> {
    match fs::read(file) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| format!("{} is not UTF-8 text; left alone", file.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read {}: {err}", file.display())),
    }
}

/// Whether `file`, followed through any symlink, exists and is read-only,
/// as a home-manager or stow link into the Nix store is.
fn read_only(file: &Path) -> bool {
    fs::metadata(file).is_ok_and(|meta| meta.permissions().readonly())
}

/// Replaces the file's contents whole: written beside it, flushed to disk,
/// and renamed over it, so a crash leaves the old contents or the new, never
/// an empty file; then given the old file's permissions. A symlink is
/// written through, so a file kept in a dotfiles repo stays there rather
/// than being replaced by a copy. A read-only file is refused, not replaced;
/// callers check [`read_only`] first, to skip it rather than fail.
/// No temporary file is left behind.
fn write(file: &Path, text: &str) -> io::Result<()> {
    let existing = fs::canonicalize(file).ok();
    let target = existing.as_deref().unwrap_or(file);
    let permissions = match &existing {
        Some(existing) => Some(fs::metadata(existing)?.permissions()),
        None => None,
    };
    if permissions.as_ref().is_some_and(|p| p.readonly()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    let name = target.file_name().unwrap_or(OsStr::new("file"));
    let mut temp_name = OsString::from(".");
    temp_name.push(name);
    temp_name.push(format!(".{}.tmp", std::process::id()));
    let temp = target.with_file_name(temp_name);
    let written = fs::File::create(&temp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&temp, target));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
        return written;
    }
    match permissions {
        Some(permissions) => fs::set_permissions(target, permissions),
        None => Ok(()),
    }
}
