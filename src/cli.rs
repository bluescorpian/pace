//! Command-line parsing and dispatch.
//!
//! The tool is a bare prefix (decision 3): its own flags come first, then
//! the command. The first argument that does not start with `-` starts the
//! command, and `--` ends the flags explicitly. A subcommand name as the
//! first argument means the subcommand; `pace -- status` runs a command
//! called `status`.
//!
//! Pace never refuses to run a command over its own flags (the fail-open
//! constraint): a shim or adapter written for a newer version must still run
//! its command under an older one. So a flag this version cannot use is
//! warned about and ignored, and the command runs. That only works if an
//! older copy can tell where an unknown flag ends, hence the rule for adding
//! flags:
//!
//! - A flag that takes a separate value (`--name VALUE`) must be listed in
//!   [`VALUE_FLAGS`] in every version from this one on. The flags later
//!   slices of the spec plan are listed already.
//! - Any other new flag takes no value, or takes it only as `--flag=VALUE`.
//! - A flag that takes a value is long-form only. A short alias such as
//!   `-p urgent` would be read by an older copy as an unknown flag with no
//!   value, followed by the command `urgent`.
//!
//! An unknown flag is then read as taking no value, `--flag=VALUE` as one
//! argument. Only an invocation with no command at all is a usage error.

use std::ffi::OsString;
use std::process::ExitCode;

use crate::run::{self, RunOpts};
use crate::{init, msg, size, status};

const USAGE: &str = "\
Usage: pace [--mem SIZE] [--] COMMAND [ARGS...]
       pace status
       pace init [--force] sh|cmd|node [PATH]

Runs COMMAND once the machine has memory for it, queueing it behind other
heavy commands until then. The command's exit status, stdin, stdout and
stderr pass through untouched; pace writes only `pace:` lines on stderr.

Options:
  --mem SIZE     memory the command needs, e.g. 6G or 512M
                 (default: the default_mem setting, 4G)
  -h, --help     show this help
  -V, --version  show the version

An option this version does not know, or a bad value for one, is ignored
with a warning; the command still runs.

Commands:
  status         list running and waiting jobs
  init           write a repo shim for heavy steps (`pace init --help`)

Environment:
  PACE_DIR       state directory (default: the OS's per-user state directory)
  PACE_CAPACITY  replace the memory reading: AVAILABLE/TOTAL, e.g. 6G/16G
";

/// Subcommands of later versions. They already take precedence over a
/// command of the same name, so that adding them changes nothing.
const RESERVED: [&str; 3] = ["why", "history", "bump"];

/// Flags that take a separate value: `--mem` and those later slices add
/// (`--name`, decision 13; `--priority`, decision 19; `--timeout`, decision
/// 24). A version that does not use one still skips its value, so that the
/// value is not mistaken for the command. See the module docs before adding
/// a flag.
const VALUE_FLAGS: [&str; 4] = ["--mem", "--name", "--priority", "--timeout"];

enum Invocation {
    Run(RunOpts),
    Status,
    Init(Result<init::Opts, String>),
    Help,
    Version,
}

pub fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut warnings = vec![];
    let parsed = parse(args, &mut warnings);
    for warning in warnings {
        msg::warn(warning);
    }
    match parsed {
        Ok(Invocation::Run(opts)) => run::run(opts),
        Ok(Invocation::Status) => match status::status() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                msg::say(format_args!("status: {err}"));
                ExitCode::FAILURE
            }
        },
        Ok(Invocation::Init(opts)) => init::init(opts),
        Ok(Invocation::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        // Repo shims check for this line's `pace ` prefix (src/init.rs).
        Ok(Invocation::Version) => {
            println!("pace {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Err(err) => {
            msg::say(err);
            msg::say("run `pace --help` for usage");
            ExitCode::from(2)
        }
    }
}

/// Parses the arguments. Problems with the tool's own flags never stop the
/// command: they come back in `warnings` and the flag is ignored.
fn parse(args: Vec<OsString>, warnings: &mut Vec<String>) -> Result<Invocation, String> {
    let mut args = args.into_iter();
    let mut mem = None;
    let mut first = true;
    while let Some(arg) = args.next() {
        let text = arg.to_str().unwrap_or("");
        if first {
            first = false;
            if text == "status" {
                return match args.next() {
                    None => Ok(Invocation::Status),
                    Some(extra) => Err(format!(
                        "status takes no arguments, got `{}`",
                        extra.to_string_lossy()
                    )),
                };
            }
            if text == "init" {
                return Ok(Invocation::Init(init::parse(args.collect())));
            }
            if RESERVED.contains(&text) {
                return Err(format!(
                    "`pace {text}` is not in this version; to run a command named {text}, use `pace -- {text}`"
                ));
            }
        }
        match text {
            "--" => return command(args.collect(), mem),
            "-h" | "--help" => return Ok(Invocation::Help),
            "-V" | "--version" => return Ok(Invocation::Version),
            _ if VALUE_FLAGS.contains(&text) => {
                let Some(value) = args.next() else {
                    return Err(format!("{text} needs a value, and no command was given"));
                };
                flag(text, &value.to_string_lossy(), &mut mem, warnings);
            }
            _ if text.starts_with("--") && text.contains('=') => {
                let (name, value) = text.split_once('=').unwrap_or((text, ""));
                flag(name, value, &mut mem, warnings);
            }
            _ if text.starts_with('-') && text.len() > 1 => warnings.push(format!(
                "unknown option `{text}` ignored; put `--` before a command that starts with `-`"
            )),
            // A flag that is not valid Unicode cannot be one of the tool's.
            _ if arg.as_encoded_bytes().first() == Some(&b'-') && arg.len() > 1 => warnings.push(
                format!("unknown option `{}` ignored", arg.to_string_lossy()),
            ),
            _ => return command(std::iter::once(arg).chain(args).collect(), mem),
        }
    }
    Err("no command given".into())
}

/// Applies flag `name` with `value`, or warns that it is ignored.
fn flag(name: &str, value: &str, mem: &mut Option<u64>, warnings: &mut Vec<String>) {
    match name {
        "--mem" => match size::parse(value) {
            Ok(bytes) => *mem = Some(bytes),
            Err(err) => warnings.push(format!("--mem ignored: {err}")),
        },
        _ if VALUE_FLAGS.contains(&name) => {
            warnings.push(format!("{name} is not in this version of pace; ignored"))
        }
        _ => warnings.push(format!("unknown option `{name}` ignored")),
    }
}

fn command(command: Vec<OsString>, mem: Option<u64>) -> Result<Invocation, String> {
    if command.is_empty() {
        return Err("no command given".into());
    }
    Ok(Invocation::Run(RunOpts { command, mem }))
}
