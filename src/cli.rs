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
//!   [`VALUE_FLAGS`] in every version from this one on.
//! - Any other new flag takes no value, or takes it only as `--flag=VALUE`.
//! - A flag that takes a value is long-form only. A short alias such as
//!   `-p urgent` would be read by an older copy as an unknown flag with no
//!   value, followed by the command `urgent`.
//!
//! An unknown flag is then read as taking no value, `--flag=VALUE` as one
//! argument. Only an invocation with no command at all is a usage error.
//!
//! `--json` (decision 32) is one such flag: `pace status` and `pace history`
//! take it as their only argument, and `pace why` among its flags, before
//! the command. The run form warns that it is ignored.

use std::ffi::OsString;
use std::process::ExitCode;

use std::time::Duration;

use crate::json::Format;
use crate::record::Priority;
use crate::run::{self, RunOpts};
use crate::{bump, duration, history, init, msg, setup, size, status, why};

const USAGE: &str = "\
Usage: pace [OPTIONS] [--] COMMAND [ARGS...]
       pace status [--json]
       pace init [--force] sh|cmd|node [PATH]
       pace why [OPTIONS] [--json] [--] COMMAND [ARGS...]
       pace history [--json]
       pace bump JOB [urgent|normal|bulk]
       pace setup [--dry-run] [--remove] | --print

Runs COMMAND once the machine has memory for it, queueing it behind other
heavy commands until then. The command's exit status, stdin, stdout and
stderr pass through untouched; pace writes only `pace:` lines on stderr.

Options:
  --mem SIZE     memory the command needs, e.g. 6G or 512M
                 (default: learned from its recorded runs, else 4G)
  --name NAME    the name history knows the command by, in place of its
                 command line
  --priority CLASS
                 urgent, normal or bulk (default: PACE_PRIORITY, else the
                 first matching [[priority]] pattern in config.toml, else
                 normal); a waiting job rises a class every aging_secs
                 (config.toml)
  --timeout DUR  stop the command after DUR, e.g. 90s, 15m or 2h, exiting
                 124; 0 for no limit (default: from its recorded runs)
  -h, --help     show this help
  -V, --version  show the version

An option this version does not know, or a bad value for one, is ignored
with a warning; the command still runs.

Commands:
  status         list running and waiting jobs
  init           write a repo shim for heavy steps (`pace init --help`)
  why            say what COMMAND would wait on now, starting nothing
  history        list recorded runs
  bump           change a waiting job's class (default urgent), so that
                 urgent work goes past
  setup          tell this user's coding agents to run heavy commands under
                 pace (`pace setup --help`)

--json after status, why or history writes one JSON document on stdout in
place of the text, with a schema `version` field first.

Environment:
  PACE=0         run the command directly, unscheduled
  PACE_DIR       state directory (default: the OS's per-user state directory)
  PACE_CAPACITY  replace the memory reading: AVAILABLE/TOTAL, e.g. 6G/16G
  PACE_TIMEOUT   the default for --timeout
  PACE_PRIORITY  the default for --priority
";

/// Flags that take a separate value: `--mem`, `--name` (decision 13),
/// `--priority` (decision 19) and `--timeout` (decision 24). A version that
/// does not use one still skips its value, so that the value is not mistaken
/// for the command. See the module docs before adding a flag.
const VALUE_FLAGS: [&str; 4] = ["--mem", "--name", "--priority", "--timeout"];

enum Invocation {
    Run(RunOpts),
    Status(Format),
    Init(Result<init::Opts, String>),
    Why(RunOpts, Format),
    History(Format),
    Bump(bump::Opts),
    Setup(Result<setup::Opts, String>),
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
        Ok(Invocation::Status(format)) => report("status", status::status(format)),
        Ok(Invocation::Init(opts)) => init::init(opts),
        Ok(Invocation::Why(opts, format)) => report("why", why::why(&opts, format)),
        Ok(Invocation::History(format)) => report("history", history::print(format)),
        Ok(Invocation::Bump(opts)) => report("bump", bump::bump(&opts)),
        Ok(Invocation::Setup(opts)) => setup::setup(opts),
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

/// Prints a subcommand's failure, if any, and gives its exit code.
fn report(what: &str, result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            msg::say(format_args!("{what}: {err}"));
            ExitCode::FAILURE
        }
    }
}

/// Parses the arguments. Problems with the tool's own flags never stop the
/// command: they come back in `warnings` and the flag is ignored.
fn parse(args: Vec<OsString>, warnings: &mut Vec<String>) -> Result<Invocation, String> {
    let mut args = args.into_iter().peekable();
    let first = args.peek().and_then(|a| a.to_str()).map(str::to_owned);
    match first.as_deref() {
        Some(sub @ ("status" | "history")) => {
            args.next();
            let mut format = Format::Text;
            if args.peek().is_some_and(|a| a == "--json") {
                args.next();
                format = Format::Json;
            }
            if let Some(extra) = args.next() {
                return Err(format!(
                    "{sub} takes only --json, got `{}`",
                    extra.to_string_lossy()
                ));
            }
            return Ok(if sub == "status" {
                Invocation::Status(format)
            } else {
                Invocation::History(format)
            });
        }
        Some("init") => {
            args.next();
            return Ok(Invocation::Init(init::parse(args.collect())));
        }
        Some("setup") => {
            args.next();
            return Ok(Invocation::Setup(setup::parse(args.collect())));
        }
        Some("why") => {
            args.next();
            let mut format = Format::Text;
            return match run_args(args, warnings, Some(&mut format)) {
                Ok(Invocation::Run(opts)) => Ok(Invocation::Why(opts, format)),
                Err(err) => Err(format!("why: {err}")),
                other => other,
            };
        }
        Some("bump") => {
            args.next();
            return bump::parse(args.collect())
                .map(Invocation::Bump)
                .map_err(|err| format!("bump: {err}"));
        }
        _ => {}
    }
    run_args(args, warnings, None)
}

/// The tool's flags, then the command.
#[derive(Default)]
struct Flags {
    mem: Option<u64>,
    name: Option<String>,
    timeout: Option<Duration>,
    priority: Option<Priority>,
}

/// Parses the run form: flags, then the command. `format` is where `pace
/// why` takes `--json`; the run form has none, and warns that it is ignored.
fn run_args(
    mut args: impl Iterator<Item = OsString>,
    warnings: &mut Vec<String>,
    mut format: Option<&mut Format>,
) -> Result<Invocation, String> {
    let mut flags = Flags::default();
    while let Some(arg) = args.next() {
        let text = arg.to_str().unwrap_or("");
        match text {
            "--" => return command(args.collect(), flags),
            "-h" | "--help" => return Ok(Invocation::Help),
            "-V" | "--version" => return Ok(Invocation::Version),
            "--json" => match format.as_deref_mut() {
                Some(format) => *format = Format::Json,
                None => warnings.push(
                    "--json is for `pace status`, `pace why` and `pace history`; ignored".into(),
                ),
            },
            _ if VALUE_FLAGS.contains(&text) => {
                let Some(value) = args.next() else {
                    return Err(format!("{text} needs a value, and no command was given"));
                };
                flag(text, &value.to_string_lossy(), &mut flags, warnings);
            }
            _ if text.starts_with("--") && text.contains('=') => {
                let (name, value) = text.split_once('=').unwrap_or((text, ""));
                flag(name, value, &mut flags, warnings);
            }
            _ if text.starts_with('-') && text.len() > 1 => warnings.push(format!(
                "unknown option `{text}` ignored; put `--` before a command that starts with `-`"
            )),
            // A flag that is not valid Unicode cannot be one of the tool's.
            _ if arg.as_encoded_bytes().first() == Some(&b'-') && arg.len() > 1 => warnings.push(
                format!("unknown option `{}` ignored", arg.to_string_lossy()),
            ),
            _ => return command(std::iter::once(arg).chain(args).collect(), flags),
        }
    }
    Err("no command given".into())
}

/// Applies flag `name` with `value`, or warns that it is ignored.
fn flag(name: &str, value: &str, flags: &mut Flags, warnings: &mut Vec<String>) {
    match name {
        "--mem" => match size::parse(value) {
            Ok(bytes) => flags.mem = Some(bytes),
            Err(err) => warnings.push(format!("--mem ignored: {err}")),
        },
        "--name" if value.trim().is_empty() => warnings.push("--name ignored: empty".into()),
        "--name" => flags.name = Some(value.to_string()),
        "--priority" => match Priority::parse(value) {
            Some(class) => flags.priority = Some(class),
            None => warnings.push(format!(
                "--priority ignored: `{value}` is not urgent, normal or bulk"
            )),
        },
        "--timeout" => match duration::parse(value) {
            Ok(timeout) => flags.timeout = Some(timeout),
            Err(err) => warnings.push(format!("--timeout ignored: {err}")),
        },
        "--json" => warnings.push("--json takes no value; ignored".into()),
        _ if VALUE_FLAGS.contains(&name) => {
            warnings.push(format!("{name} is not in this version of pace; ignored"))
        }
        _ => warnings.push(format!("unknown option `{name}` ignored")),
    }
}

fn command(command: Vec<OsString>, flags: Flags) -> Result<Invocation, String> {
    if command.is_empty() {
        return Err("no command given".into());
    }
    Ok(Invocation::Run(RunOpts {
        command,
        mem: flags.mem,
        name: flags.name,
        timeout: flags.timeout,
        priority: flags.priority,
    }))
}
