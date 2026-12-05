//! Command-line parsing and dispatch.
//!
//! The tool is a bare prefix (decision 3): its own flags come first, then
//! the command. The first argument that is not one of the tool's flags
//! starts the command, and `--` ends the flags explicitly. A subcommand name
//! as the first argument means the subcommand; `pace -- status` runs a
//! command called `status`.

use std::ffi::OsString;
use std::process::ExitCode;

use crate::run::{self, RunOpts};
use crate::{msg, size, status};

const USAGE: &str = "\
Usage: pace [--mem SIZE] [--] COMMAND [ARGS...]
       pace status

Runs COMMAND once the machine has memory for it, queueing it behind other
heavy commands until then. The command's exit status, stdin, stdout and
stderr pass through untouched; pace writes only `pace:` lines on stderr.

Options:
  --mem SIZE     memory the command needs, e.g. 6G or 512M
                 (default: the default_mem setting, 4G)
  -h, --help     show this help
  -V, --version  show the version

Commands:
  status         list running and waiting jobs

Environment:
  PACE_DIR       state directory (default: the OS's per-user state directory)
  PACE_CAPACITY  replace the memory reading: AVAILABLE/TOTAL, e.g. 6G/16G
";

/// Subcommands of later versions. They already take precedence over a
/// command of the same name, so that adding them changes nothing.
const RESERVED: [&str; 4] = ["why", "history", "bump", "init"];

enum Invocation {
    Run(RunOpts),
    Status,
    Help,
    Version,
}

pub fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match parse(args) {
        Ok(Invocation::Run(opts)) => run::run(opts),
        Ok(Invocation::Status) => match status::status() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                msg::say(format_args!("status: {err}"));
                ExitCode::FAILURE
            }
        },
        Ok(Invocation::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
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

fn parse(args: Vec<OsString>) -> Result<Invocation, String> {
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
            "--mem" => {
                let value = args.next().ok_or("--mem needs a size, e.g. --mem 6G")?;
                mem =
                    Some(size::parse(&value.to_string_lossy()).map_err(|e| format!("--mem: {e}"))?);
            }
            _ if text.starts_with("--mem=") => {
                mem =
                    Some(size::parse(&text["--mem=".len()..]).map_err(|e| format!("--mem: {e}"))?);
            }
            _ if text.starts_with('-') && text.len() > 1 => {
                return Err(format!(
                    "unknown option `{text}`; put `--` before a command that starts with `-`"
                ));
            }
            _ => return command(std::iter::once(arg).chain(args).collect(), mem),
        }
    }
    Err("no command given".into())
}

fn command(command: Vec<OsString>, mem: Option<u64>) -> Result<Invocation, String> {
    if command.is_empty() {
        return Err("no command given".into());
    }
    Ok(Invocation::Run(RunOpts { command, mem }))
}
