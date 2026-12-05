//! What counts as "the same job" when looking up history (decision 13).
//!
//! History is searched in tiers, nearest first:
//!
//! 1. [`Tier::Dir`]: the same command line run in the same directory.
//! 2. [`Tier::Repo`]: the same command line run in the same directory
//!    relative to its worktree, in any worktree of the same repository, so a
//!    new worktree of a known repository is not cold.
//! 3. [`Tier::Program`]: the same program and subcommand anywhere.
//!
//! Every tier looks past launchers that only run another command
//! ([`without_launchers`]): `timeout 120 pnpm test` is the same command
//! line as `pnpm test`, since agents wrap their calls in `timeout` and would
//! otherwise never meet the history of the bare command. The comparison is
//! made when history is read, so runs recorded with their full command line
//! keep matching.
//!
//! The repository is the git common directory of the directory the command
//! starts in; outside git, that directory itself. `--name` replaces the
//! command line as the key in every tier. The key never includes the tool's
//! own flags, since it is built from the command after them.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Dir,
    Repo,
    Program,
}

impl Tier {
    pub const ALL: [Tier; 3] = [Tier::Dir, Tier::Repo, Tier::Program];

    /// How `pace why` and `pace history` describe runs found in this tier.
    pub fn describe(self) -> &'static str {
        match self {
            Tier::Dir => "in this directory",
            Tier::Repo => "in another worktree of this repository",
            Tier::Program => "of the same program elsewhere",
        }
    }
}

/// A job's identity, as recorded with each of its runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    /// The command line as typed after the tool's own flags.
    pub command: Vec<String>,
    /// `--name`, which replaces the command line as the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The directory the command runs in.
    pub cwd: String,
    /// The repository: git common directory, or `cwd` outside git.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// `cwd` relative to its worktree's top, `/`-separated; `.` at the top
    /// and outside git.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
    /// The program-tier key: see [`program_key`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
}

impl Identity {
    /// The identity of `command` run in `cwd`, finding its repository on
    /// disk.
    pub fn new(command: Vec<String>, name: Option<String>, cwd: &Path) -> Identity {
        let (repo, rel) = match find_repo(cwd) {
            Some(found) => (found.common, found.rel),
            None => (cwd.to_path_buf(), ".".to_string()),
        };
        let program = match &name {
            Some(name) => format!("name:{name}"),
            None => program_key(&command),
        };
        Identity {
            command,
            name,
            cwd: cwd.to_string_lossy().into_owned(),
            repo: Some(repo.to_string_lossy().into_owned()),
            rel: Some(rel),
            program: Some(program),
        }
    }

    /// Whether `other` is the same job as this one in `tier`. A field the
    /// other identity lacks (written by an older copy) never matches.
    pub fn matches(&self, other: &Identity, tier: Tier) -> bool {
        let same_key = self.name == other.name
            && (self.name.is_some()
                || without_launchers(&self.command) == without_launchers(&other.command));
        match tier {
            Tier::Dir => same_key && self.cwd == other.cwd,
            Tier::Repo => {
                same_key
                    && self.repo.is_some()
                    && self.repo == other.repo
                    && self.rel.is_some()
                    && self.rel == other.rel
            }
            Tier::Program => self.program.is_some() && self.program == other.program,
        }
    }

    /// The command as one line, or the name for a named job.
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.command.join(" ")),
            None => self.command.join(" "),
        }
    }
}

struct Repo {
    common: PathBuf,
    rel: String,
}

/// Finds the git repository `dir` is in: walks up to the first directory
/// holding `.git`, which is either the repository itself or a gitfile
/// (`gitdir: <path>`) pointing at it, as linked worktrees and submodules
/// have. The common directory is the one a `commondir` file in the git
/// directory names, relative to the git directory, or else the git
/// directory itself (gitrepository-layout(5)). `GIT_DIR` and the like are
/// not consulted: a job's history follows where it runs.
fn find_repo(dir: &Path) -> Option<Repo> {
    for top in dir.ancestors() {
        let dot_git = top.join(".git");
        let Ok(meta) = fs::metadata(&dot_git) else {
            continue;
        };
        let git_dir = if meta.is_dir() {
            dot_git
        } else {
            let text = fs::read_to_string(&dot_git).ok()?;
            let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
            top.join(target)
        };
        let common = match fs::read_to_string(git_dir.join("commondir")) {
            Ok(text) => git_dir.join(text.trim()),
            Err(_) => git_dir,
        };
        let common = fs::canonicalize(&common).unwrap_or(common);
        let rel = dir
            .strip_prefix(top)
            .ok()
            .map(|rel| {
                rel.components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .filter(|rel| !rel.is_empty())
            .unwrap_or_else(|| ".".into());
        return Some(Repo { common, rel });
    }
    None
}

/// How a launcher's own arguments are skipped to reach the command it runs.
struct Launcher {
    /// The launcher's name, and a subcommand it needs (`pnpm exec`).
    name: &'static str,
    sub: Option<&'static str>,
    /// Options that take a separate value.
    valued: &'static [&'static str],
    /// Positional arguments before the command (`timeout`'s duration).
    positional: usize,
    /// Whether `NAME=VALUE` arguments before the command are skipped
    /// (`env`).
    assignments: bool,
}

/// Launchers that only run another command. Their option lists are those
/// their documentation gives as taking a separate value; an option missing
/// here makes its value read as the program, which only weakens the
/// program tier.
const LAUNCHERS: &[Launcher] = &[
    Launcher {
        name: "env",
        sub: None,
        valued: &["-u", "--unset", "-C", "--chdir", "-S", "--split-string"],
        positional: 0,
        assignments: true,
    },
    Launcher {
        name: "timeout",
        sub: None,
        valued: &["-s", "--signal", "-k", "--kill-after"],
        positional: 1,
        assignments: false,
    },
    Launcher {
        name: "nice",
        sub: None,
        valued: &["-n", "--adjustment"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "nohup",
        sub: None,
        valued: &[],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "time",
        sub: None,
        valued: &["-f", "--format", "-o", "--output"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "npx",
        sub: None,
        valued: &["-p", "--package", "-c", "--call"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "pnpx",
        sub: None,
        valued: &[],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "bunx",
        sub: None,
        valued: &["-p", "--package"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "npm",
        sub: Some("exec"),
        valued: &["-p", "--package", "-c", "--call", "-w", "--workspace"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "pnpm",
        sub: Some("exec"),
        valued: &["-C", "--dir", "--filter", "-F"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "pnpm",
        sub: Some("dlx"),
        valued: &["--package"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "yarn",
        sub: Some("exec"),
        valued: &[],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "yarn",
        sub: Some("dlx"),
        valued: &["-p", "--package"],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "bun",
        sub: Some("x"),
        valued: &[],
        positional: 0,
        assignments: false,
    },
    Launcher {
        name: "uv",
        sub: Some("run"),
        valued: &[
            "--with",
            "--python",
            "-p",
            "--project",
            "--directory",
            "--package",
            "--group",
        ],
        positional: 0,
        assignments: false,
    },
];

/// Package managers whose `run SCRIPT` means the same as `SCRIPT`.
const SCRIPT_RUNNERS: [&str; 4] = ["npm", "pnpm", "yarn", "bun"];

/// The program tier's key: the program's name and its subcommand, looking
/// past launchers. `npx vitest run` and `timeout 600 vitest run` both give
/// `vitest run`; `pnpm run test` and `pnpm test` both give `pnpm test`.
pub fn program_key(command: &[String]) -> String {
    let rest = without_launchers(command);
    let Some((first, after)) = rest.split_first() else {
        return String::new();
    };
    let program = program_name(first);
    let mut words = after
        .iter()
        .filter(|a| !a.starts_with('-') && !a.starts_with('+'));
    let mut sub = words.next().cloned();
    if SCRIPT_RUNNERS.contains(&program.as_str())
        && matches!(sub.as_deref(), Some("run" | "run-script"))
    {
        sub = words.next().cloned();
    }
    match sub {
        Some(sub) => format!("{program} {sub}"),
        None => program,
    }
}

/// The command a line runs once the launchers in front of it are skipped:
/// `timeout 120 pnpm test` and `npx -p x vitest run` give `pnpm test` and
/// `vitest run`. A launcher whose command cannot be found is kept.
pub fn without_launchers(command: &[String]) -> &[String] {
    let mut rest = command;
    'outer: while let Some((first, after)) = rest.split_first() {
        let program = program_name(first);
        for launcher in LAUNCHERS.iter().filter(|l| l.name == program) {
            let args = match launcher.sub {
                None => after,
                Some(sub) => match after.split_first() {
                    Some((s, more)) if s == sub => more,
                    _ => continue,
                },
            };
            if let Some(inner) = skip_launcher(launcher, args)
                && !inner.is_empty()
            {
                rest = inner;
                continue 'outer;
            }
        }
        break;
    }
    rest
}

/// Skips a launcher's own arguments; None if the command cannot be found.
fn skip_launcher<'a>(launcher: &Launcher, mut args: &'a [String]) -> Option<&'a [String]> {
    let mut positional = launcher.positional;
    while let Some((arg, after)) = args.split_first() {
        if arg == "--" {
            args = after;
            break;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            let takes_value = launcher.valued.contains(&arg.as_str());
            args = if takes_value { after.get(1..)? } else { after };
            continue;
        }
        if launcher.assignments && arg.contains('=') {
            args = after;
            continue;
        }
        if positional > 0 {
            positional -= 1;
            args = after;
            continue;
        }
        break;
    }
    // Positionals after `--` (rare) are still owed.
    args.get(positional..)
}

/// A program's name without its directory or a Windows launcher extension.
fn program_name(program: &str) -> String {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = base.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".ps1"] {
        if lower.ends_with(ext) {
            return base[..base.len() - ext.len()].to_string();
        }
    }
    base.to_string()
}
