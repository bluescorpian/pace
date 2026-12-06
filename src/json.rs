//! `--json` on `pace status`, `pace why` and `pace history` (decision 32):
//! one JSON document on stdout in place of the text. Its fields are
//! documented on the struct each command serializes: [`crate::status`]'s
//! `Status`, [`crate::why`]'s `WhyJson`, [`crate::history`]'s `HistoryJson`.
//!
//! Every document's first field is `"version"`, [`VERSION`]. The rules it
//! stands for:
//!
//! - Adding a field keeps the version: a consumer ignores fields it does
//!   not know.
//! - Removing or renaming a field, changing its type or unit, or giving a
//!   string field a new value bumps it.
//! - Every field is always present; one with no value is `null`.
//! - Values are machine units, never text formatting: sizes in bytes, times
//!   in milliseconds since the Unix epoch, durations in the unit their name
//!   ends in (`_ms`, `_secs`), cores as plain numbers, commands as arrays of
//!   arguments, enum values as lowercase `snake_case` strings.
//!
//! Enum values are spelled by the functions below, not by the types' own
//! serde spellings: those belong to the records, history and config files,
//! and a change there must not change this schema unnoticed. Each is an
//! exhaustive match, so a new variant fails to compile until it is given a
//! spelling here (and the version is bumped).

use std::io::{self, Write};

use serde::{Serialize, Serializer};

use crate::cpu::CpuRule;
use crate::identity::Tier;
use crate::record::{Priority, State};

/// The schema version of every `--json` document. See the module docs for
/// when it changes.
pub const VERSION: u32 = 1;

/// How a reporting subcommand writes its findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
}

/// `waiting`, `running`, or `unknown`: a state from a newer version of
/// pace, which counts as holding its memory.
pub fn state(state: State) -> &'static str {
    match state {
        State::Waiting => "waiting",
        State::Running => "running",
        State::Unknown => "unknown",
    }
}

/// `urgent`, `normal`, `bulk`, or `unknown`: a class from a newer version
/// of pace, ordered as `normal`.
pub fn class(class: Priority) -> &'static str {
    match class {
        Priority::Urgent => "urgent",
        Priority::Normal => "normal",
        Priority::Bulk => "bulk",
        Priority::Unknown => "unknown",
    }
}

/// Where the runs an estimate comes from ran: `dir` (this directory),
/// `repo` (another worktree of its repository) or `program` (the same
/// program elsewhere).
pub fn tier(tier: Tier) -> &'static str {
    match tier {
        Tier::Dir => "dir",
        Tier::Repo => "repo",
        Tier::Program => "program",
    }
}

/// The `cpu_rule` setting: `reserve`, `live` or `off`.
pub fn cpu_rule(rule: CpuRule) -> &'static str {
    match rule {
        CpuRule::Reserve => "reserve",
        CpuRule::Live => "live",
        CpuRule::Off => "off",
    }
}

/// [`state`] for `#[serde(serialize_with)]`.
pub fn serialize_state<S: Serializer>(value: &State, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(state(*value))
}

/// [`class`] for `#[serde(serialize_with)]`.
pub fn serialize_class<S: Serializer>(value: &Priority, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(class(*value))
}

/// [`class`] of an optional class, for `#[serde(serialize_with)]`.
pub fn serialize_opt_class<S: Serializer>(
    value: &Option<Priority>,
    s: S,
) -> Result<S::Ok, S::Error> {
    value.map(class).serialize(s)
}

#[derive(Serialize)]
struct Document<'a, T> {
    version: u32,
    #[serde(flatten)]
    body: &'a T,
}

/// Writes `body`, with the version first, as one JSON document and a
/// newline on stdout.
pub fn print<T: Serialize>(body: &T) -> Result<(), String> {
    let document = Document {
        version: VERSION,
        body,
    };
    let mut text = serde_json::to_string(&document).map_err(|err| err.to_string())?;
    text.push('\n');
    io::stdout()
        .write_all(text.as_bytes())
        .map_err(|err| err.to_string())
}
