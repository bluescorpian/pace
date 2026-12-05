//! Where a job's priority class comes from (decision 19), in order:
//! `--priority`; `PACE_PRIORITY`, which a session's settings or a worktree's
//! environment file can set; the first of the user's per-pattern defaults in
//! `config.toml` that matches the job; else `normal`.
//!
//! A pattern is a glob over the whole command line as typed after pace's own
//! flags, its arguments joined by single spaces, or over that line with the
//! launchers in front of it skipped (`timeout 120 pnpm test` is tried as
//! `pnpm test` too; see [`crate::identity::without_launchers`]), or over the
//! job's `--name`: `*` matches any run of characters, `?` any one. These are
//! character globs, unlike the Claude Code mod's heavy patterns, which match
//! whole words (`claude-code/README.md`). In `config.toml`:
//!
//! ```toml
//! [[priority]]
//! pattern = "pnpm test:e2e*"
//! class = "bulk"
//! ```

use serde::{Deserialize, Serialize};

use crate::identity::{Identity, without_launchers};
use crate::record::Priority;

/// The environment form of `--priority`; the flag wins.
pub const PRIORITY_ENV: &str = "PACE_PRIORITY";

/// One per-pattern default from the settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    pub pattern: String,
    /// A class this version does not know reads as `Unknown`, and the
    /// pattern is then skipped (and warned about when the settings load).
    pub class: Priority,
}

/// Where a job's class came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassFrom {
    Flag,
    Env,
    /// The per-pattern default with this pattern.
    Pattern(String),
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    pub class: Priority,
    pub from: ClassFrom,
}

/// The class of a job with identity `id`: `flag` (`--priority`), else `env`
/// (`PACE_PRIORITY`, already parsed), else the first of `patterns` matching
/// it, else `normal`.
pub fn choose(
    flag: Option<Priority>,
    env: Option<Priority>,
    id: &Identity,
    patterns: &[Pattern],
) -> Class {
    if let Some(class) = flag {
        return Class {
            class,
            from: ClassFrom::Flag,
        };
    }
    if let Some(class) = env {
        return Class {
            class,
            from: ClassFrom::Env,
        };
    }
    let line = id.command.join(" ");
    let launched = without_launchers(&id.command).join(" ");
    let found = patterns.iter().find(|p| {
        p.class != Priority::Unknown
            && (glob(&p.pattern, &line)
                || glob(&p.pattern, &launched)
                || id.name.as_deref().is_some_and(|n| glob(&p.pattern, n)))
    });
    match found {
        Some(p) => Class {
            class: p.class,
            from: ClassFrom::Pattern(p.pattern.clone()),
        },
        None => Class {
            class: Priority::Normal,
            from: ClassFrom::Default,
        },
    }
}

/// Whether `text` matches the whole of `pattern`, where `*` matches any run
/// of characters and `?` any one.
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    // The last `*` seen, and the text position its match currently ends at.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(&c) if c == '?' || c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                // Let the last `*` take one more character and retry.
                Some((sp, st)) => {
                    star = Some((sp, st + 1));
                    pi = sp + 1;
                    ti = st + 1;
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// How `pace why` describes where a class came from.
pub fn describe(from: &ClassFrom) -> String {
    match from {
        ClassFrom::Flag => "from --priority".into(),
        ClassFrom::Env => format!("from {PRIORITY_ENV}"),
        ClassFrom::Pattern(pattern) => {
            format!("from the pattern `{pattern}` in config.toml")
        }
        ClassFrom::Default => "the default".into(),
    }
}
