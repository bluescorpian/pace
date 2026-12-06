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
/// of its end line, terminator included. A marker counts only as a whole
/// line of its own, outside fenced code, so that a file quoting the markers
/// (this tool's docs, say) is not cut at the quote. A begin line without an
/// end line after it is an error, so that a hand-edited block is not half
/// replaced.
fn find(text: &str) -> Result<Option<Range<usize>>, String> {
    let mut start = None;
    let mut fence = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end();
        fence = fenced_after(fence, content);
        if fence.is_none() {
            match start {
                None if is_marker(content, BEGIN) => start = Some(at),
                Some(start) if is_marker(content, END) => {
                    return Ok(Some(start..at + line.len()));
                }
                _ => {}
            }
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

/// Whether `line` is the marker starting `prefix`: the prefix, then `:`, a
/// space or the comment's close, with the line ending in the close.
fn is_marker(line: &str, prefix: &str) -> bool {
    line.strip_prefix(prefix).is_some_and(|rest| {
        (rest.starts_with([':', ' ']) || rest.starts_with("-->")) && rest.ends_with("-->")
    })
}

/// The open code fence after `line`, given the one open before it: its
/// character and length, as CommonMark has it (three or more backticks or
/// tildes, indented at most three spaces; closed by a run of the same
/// character at least as long, with nothing after it).
fn fenced_after(open: Option<(char, usize)>, line: &str) -> Option<(char, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let body = &line[indent..];
    let Some(ch) = body.chars().next().filter(|c| matches!(c, '`' | '~')) else {
        return open;
    };
    let run = body.len() - body.trim_start_matches(ch).len();
    if indent > 3 || run < 3 {
        return open;
    }
    match open {
        None => Some((ch, run)),
        Some((open_ch, open_run))
            if ch == open_ch && run >= open_run && body[run..].trim().is_empty() =>
        {
            None
        }
        Some(open) => Some(open),
    }
}
