//! The tool's own lines on stderr. Every one starts `pace:`, so that it
//! cannot be mistaken for the command's output (the Transparent constraint).

use std::fmt::Display;
use std::io::Write;
use std::time::Duration;

/// Writes one `pace:` line. A failed write is ignored: the tool's messages
/// never change what happens to the command.
pub fn say(line: impl Display) {
    let _ = writeln!(std::io::stderr(), "pace: {line}");
}

/// Writes one `pace: warning:` line.
pub fn warn(line: impl Display) {
    say(format_args!("warning: {line}"));
}

/// Formats a duration as `45s`, `3m05s` or `2h03m`.
pub fn duration(d: Duration) -> String {
    let secs = d.as_secs();
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
    }
}
