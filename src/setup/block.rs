//! The marker-fenced block `pace setup` keeps in an instructions file that is
//! not its own (decision 31).
//!
//! The markers are HTML comments, so the block's fences do not show where the
//! file is rendered as markdown. A block is found by its marker prefixes, not
//! the whole marker lines, so a later version can reword the comments and
//! still find an earlier version's block. Everything outside the block is
//! left byte for byte: the block takes the file's line endings (CRLF if the
//! file has any), and nothing else is reflowed.

use std::ops::Range;

const BEGIN: &str = "<!-- pace:begin";
const END: &str = "<!-- pace:end";
const BEGIN_LINE: &str = "<!-- pace:begin: kept by `pace setup`, which replaces it; `pace setup --remove` removes it -->";
const END_LINE: &str = "<!-- pace:end -->";

/// `rule` between the markers, each line ending in `eol`.
fn fenced(rule: &str, eol: &str) -> String {
    let mut out = String::new();
    for line in std::iter::once(BEGIN_LINE)
        .chain(rule.lines())
        .chain(std::iter::once(END_LINE))
    {
        out.push_str(line);
        out.push_str(eol);
    }
    out
}

/// `text` with its first pace block replaced by `rule`, and any further ones
/// removed; with no block, `text` with the block appended after a blank line.
pub fn upsert(text: &str, rule: &str) -> Result<String, String> {
    let eol = eol(text);
    let block = fenced(rule, eol);
    match find(text)? {
        Some(range) => {
            let rest = &text[range.end..];
            let rest = remove(rest)?.unwrap_or_else(|| rest.to_owned());
            Ok(format!("{}{block}{rest}", &text[..range.start]))
        }
        None => {
            let mut out = text.to_owned();
            if !out.is_empty() {
                if !out.ends_with('\n') {
                    out.push_str(eol);
                }
                out.push_str(eol);
            }
            out.push_str(&block);
            Ok(out)
        }
    }
}

/// `text` without its pace blocks, or `None` if it has none. A block at the
/// end of the file takes one blank line before it with it, the one
/// [`upsert`] put there.
pub fn remove(text: &str) -> Result<Option<String>, String> {
    let Some(range) = find(text)? else {
        return Ok(None);
    };
    let mut before = &text[..range.start];
    let after = &text[range.end..];
    if after.is_empty() {
        for blank in ["\r\n\r\n", "\n\n"] {
            if before.ends_with(blank) {
                before = &before[..before.len() - blank.len() / 2];
                break;
            }
        }
    }
    let after = remove(after)?.unwrap_or_else(|| after.to_owned());
    Ok(Some(format!("{before}{after}")))
}

/// Whether `text` has a complete pace block.
pub fn contains(text: &str) -> bool {
    matches!(find(text), Ok(Some(_)))
}

/// The line ending a file uses: CRLF if any line has one.
fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// The bytes of the first block, from the start of its begin line to the end
/// of its end line, terminator included. A begin line without an end line
/// after it is an error, so that a hand-edited block is not half replaced.
fn find(text: &str) -> Result<Option<Range<usize>>, String> {
    let mut start = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        match start {
            None if trimmed.starts_with(BEGIN) => start = Some(at),
            Some(start) if trimmed.starts_with(END) => {
                return Ok(Some(start..at + line.len()));
            }
            _ => {}
        }
        at += line.len();
    }
    match start {
        Some(_) => Err(format!(
            "it has a `{BEGIN}` line with no `{END}` line after it; fix the file by hand"
        )),
        None => Ok(None),
    }
}
