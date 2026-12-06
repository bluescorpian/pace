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

use std::io::{self, Write};

use serde::Serialize;

/// The schema version of every `--json` document. See the module docs for
/// when it changes.
pub const VERSION: u32 = 1;

/// How a reporting subcommand writes its findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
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
