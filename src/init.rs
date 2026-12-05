//! `pace init`: writes the repo shim (decision 25), the few lines a repo
//! checks in around a heavy step so that the step runs under pace where pace
//! is installed and directly everywhere else.
//!
//! The shims are in `src/shim/`, one per form: a POSIX shell script, a
//! Windows command script, and a snippet for a Node gate script. A repo
//! carrying one must run on a machine that has never had pace, so a shim
//! falls back to running the command directly whenever pace is not usable,
//! never the other way round (the fail-open constraint). Each decides by
//! running `pace --version` and checking that it prints a line starting
//! `pace `: that rules out a missing binary, one that cannot execute here,
//! and an unrelated program of the same name. `PACE=0` (decision 29) makes a
//! shim skip pace without asking it.
//!
//! What a shim relies on is therefore the whole contract between shims and
//! every later version of pace, and must not change: `pace --version` prints
//! `pace ` first on stdout and exits, and `pace -- COMMAND [ARGS...]` runs the
//! command as its prefix form does.
//!
//! The shims call `pace` by name, not the script's own name, so a shim named
//! `pace` on PATH would call itself; the default names are `pace.sh`,
//! `pace.cmd` and `pace.mjs`. The command script calls `pace.exe` for the
//! same reason, since Windows finds a `pace.cmd` through PATHEXT and in the
//! current directory first.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::msg;

const USAGE: &str = "\
Usage: pace init [--force] FORM [PATH]

Writes a shim to check into a repo, which runs a heavy step under pace where
pace is installed and directly where it is not, or when PACE=0. Wrap each
heavy step (a test run, a typecheck, a build), not the script that runs them.

Forms:
  sh     POSIX shell script, run as `scripts/pace.sh pnpm test`
  cmd    Windows command script, run as `scripts\\pace.cmd pnpm test`
  node   ES module snippet for a Node gate script: withPace(command, args)
         returns the [command, args] to pass to spawn

PATH is where to write it; a directory gets the form's default name (pace.sh,
pace.cmd, pace.mjs) inside it. Without PATH, sh and cmd write that name in the
current directory and node prints the snippet. `-` prints any form on stdout.

Options:
  -f, --force    replace PATH if it exists
  -h, --help     show this help
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Sh,
    Cmd,
    Node,
}

impl Form {
    fn parse(name: &str) -> Option<Form> {
        match name {
            "sh" => Some(Form::Sh),
            "cmd" => Some(Form::Cmd),
            "node" => Some(Form::Node),
            _ => None,
        }
    }

    /// The shim's text, with the line endings its interpreter wants.
    pub fn text(self) -> String {
        match self {
            Form::Sh => include_str!("shim/pace.sh").to_owned(),
            // `src/shim/*` is checked out with LF on every OS
            // (`.gitattributes`). cmd.exe misreads labels in LF-only scripts.
            Form::Cmd => include_str!("shim/pace.cmd").replace('\n', "\r\n"),
            Form::Node => include_str!("shim/pace.mjs").to_owned(),
        }
    }

    fn default_name(self) -> &'static str {
        match self {
            Form::Sh => "pace.sh",
            Form::Cmd => "pace.cmd",
            Form::Node => "pace.mjs",
        }
    }
}

pub enum Opts {
    Help,
    Write {
        form: Form,
        /// `None` means stdout.
        path: Option<PathBuf>,
        force: bool,
    },
}

/// Parses the arguments after `init`.
pub fn parse(args: Vec<OsString>) -> Result<Opts, String> {
    let mut force = false;
    let mut only_operands = false;
    let mut operands = vec![];
    for arg in args {
        match arg.to_str() {
            Some("--") if !only_operands => only_operands = true,
            Some("-f" | "--force") if !only_operands => force = true,
            Some("-h" | "--help") if !only_operands => return Ok(Opts::Help),
            Some(flag) if !only_operands && flag.starts_with('-') && flag != "-" => {
                return Err(format!("init: unknown option `{flag}`"));
            }
            _ => operands.push(arg),
        }
    }
    let mut operands = operands.into_iter();
    let Some(name) = operands.next() else {
        return Err("init: which form? sh, cmd or node".into());
    };
    let form = name.to_str().and_then(Form::parse).ok_or_else(|| {
        format!(
            "init: unknown form `{}`; use sh, cmd or node",
            name.to_string_lossy()
        )
    })?;
    let path = match operands.next() {
        Some(path) if path == "-" => None,
        Some(path) => Some(PathBuf::from(path)),
        None if form == Form::Node => None,
        None => Some(PathBuf::from(form.default_name())),
    };
    if let Some(extra) = operands.next() {
        return Err(format!(
            "init: unexpected argument `{}`",
            extra.to_string_lossy()
        ));
    }
    Ok(Opts::Write { form, path, force })
}

/// Runs `pace init` as parsed by [`parse`]; a usage error points at this
/// subcommand's own help.
pub fn init(parsed: Result<Opts, String>) -> ExitCode {
    let (form, path, force) = match parsed {
        Ok(Opts::Write { form, path, force }) => (form, path, force),
        Ok(Opts::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            msg::say(err);
            msg::say("run `pace init --help` for usage");
            return ExitCode::from(2);
        }
    };
    let text = form.text();
    let Some(path) = path else {
        return match io::stdout().write_all(text.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                msg::say(format_args!("init: {err}"));
                ExitCode::FAILURE
            }
        };
    };
    let path = if path.is_dir() {
        path.join(form.default_name())
    } else {
        path
    };
    match write(&path, &text, form, force) {
        Ok(()) => {
            msg::say(format_args!("wrote {}", path.display()));
            for line in next_steps(form, &path) {
                msg::say(line);
            }
            ExitCode::SUCCESS
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            msg::say(format_args!(
                "init: {} exists; pass --force to replace it",
                path.display()
            ));
            ExitCode::FAILURE
        }
        Err(err) => {
            msg::say(format_args!("init: cannot write {}: {err}", path.display()));
            ExitCode::FAILURE
        }
    }
}

/// Writes `text` to `path`, failing with `AlreadyExists` unless `force`.
/// A failed write leaves no partial file behind. With `force` the new file is
/// written beside `path` and renamed over it, so an existing file is either
/// kept whole or replaced whole, and a symlink at `path` is replaced rather
/// than its target overwritten.
fn write(path: &Path, text: &str, form: Form, force: bool) -> io::Result<()> {
    if !force {
        return write_new(path, text, form);
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    write_new(&temp, text, form)?;
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

/// Creates `path`, which must not exist, holding `text`; removes it again if
/// writing fails.
fn write_new(path: &Path, text: &str, form: Form) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let written = file.write_all(text.as_bytes()).and_then(|()| {
        if form == Form::Sh {
            make_executable(&file)
        } else {
            Ok(())
        }
    });
    if written.is_err() {
        drop(file);
        let _ = std::fs::remove_file(path);
    }
    written
}

#[cfg(unix)]
fn make_executable(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = file.metadata()?.permissions();
    // Executable wherever it is readable, as `chmod +x` does under a umask.
    let mode = permissions.mode();
    permissions.set_mode(mode | (mode & 0o444) >> 2);
    file.set_permissions(permissions)
}

#[cfg(not(unix))]
fn make_executable(_: &File) -> io::Result<()> {
    Ok(())
}

/// How to use what was just written.
fn next_steps(form: Form, path: &Path) -> Vec<String> {
    let shown = path.display();
    match form {
        Form::Sh => {
            // A bare file name would be looked up on PATH, not here.
            let run = if path.parent() == Some(Path::new("")) {
                format!("./{shown}")
            } else {
                shown.to_string()
            };
            let mut lines = vec![format!("run heavy steps as: {run} pnpm test")];
            if cfg!(not(unix)) {
                lines.push(format!(
                    "this OS keeps no executable bit; commit it with `git add --chmod=+x {shown}`"
                ));
            }
            lines
        }
        Form::Cmd => vec![
            format!("run heavy steps as: {shown} pnpm test"),
            format!(
                "keep its CRLF line endings: add `{} text eol=crlf` to .gitattributes",
                path.file_name().map_or(shown.to_string(), |name| name
                    .to_string_lossy()
                    .into_owned())
            ),
        ],
        Form::Node => vec![
            "import { withPace } from it, then spawn(...withPace(\"pnpm\", [\"test\"]), options)"
                .to_owned(),
        ],
    }
}
