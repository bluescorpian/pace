//! Tunable numbers, each a documented setting with its starting value.
//!
//! Settings are read from `config.toml` in the state directory (see
//! [`crate::paths`]). The file is optional and every key in it is optional;
//! a missing key keeps its starting value. It lives beside the state rather
//! than in a separate config directory so that one `PACE_DIR` moves both:
//! peers that share a queue then also share the rules they apply to it.
//!
//! To add a setting: add a field here with a doc comment saying what it does
//! and why it starts where it does, and give it a value in `Default`.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::size::ByteSize;

/// The settings file's name inside the state directory.
pub const FILE_NAME: &str = "config.toml";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Memory a job is expected to need when nothing better is known: no
    /// `--mem`, and (until measured memory lands) no history. Starting value
    /// 4 GiB, deliberately on the high side: single type-check and test
    /// processes of 2.6 to 3.7 GB were what the kernel killed on Harry's
    /// machines, and vitest suites with their database peak at 3.5 to 4.5 GB
    /// (docs/design/research/system-metrics.md, Q3 and Q5).
    pub default_mem: ByteSize,

    /// How often a waiting job re-reads the queue and decides whether it may
    /// start, in milliseconds. Starting value 1000: the spec accepts about a
    /// second of admission latency in exchange for having no daemon.
    pub poll_interval_ms: u64,

    /// A waiting job that has not refreshed its record for this many seconds
    /// is skipped when others decide, so a stopped waiter (for example one
    /// suspended with Ctrl-Z) cannot hold the queue. Starting value 30.
    pub stale_after_secs: u64,

    /// How often a waiting job repeats its "still queued" line on stderr, in
    /// seconds. Starting value 60: often enough that an agent polling a
    /// backgrounded command's output sees the job is alive, rare enough that
    /// a long wait stays readable.
    pub notice_interval_secs: u64,

    /// How long to wait for the global lock before giving up and running the
    /// command unqueued, in seconds. The lock is held only while deciding, so
    /// a wait this long means a peer is stuck while holding it. Starting
    /// value 10.
    pub lock_timeout_secs: u64,

    /// How long, in seconds, a job whose wrapper is gone goes on being
    /// counted while every check of its root process is inconclusive (the OS
    /// will not say whether that pid still runs, or with what start time).
    /// The root was the user's own process, which the user can query; an
    /// answer that stays inconclusive most likely means the pid now belongs
    /// to someone else's process, and counting it would pin the job's memory
    /// until the pid is freed, perhaps until reboot. Starting value 60:
    /// dozens of peer checks, enough to ride out a transient failure.
    pub unknown_root_grace_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            default_mem: ByteSize(4 << 30),
            poll_interval_ms: 1000,
            stale_after_secs: 30,
            notice_interval_secs: 60,
            lock_timeout_secs: 10,
            unknown_root_grace_secs: 60,
        }
    }
}

impl Settings {
    pub fn poll_interval(&self) -> Duration {
        Duration::from_millis(self.poll_interval_ms.max(10))
    }

    pub fn stale_after(&self) -> Duration {
        Duration::from_secs(self.stale_after_secs)
    }

    pub fn notice_interval(&self) -> Duration {
        Duration::from_secs(self.notice_interval_secs.max(1))
    }

    pub fn lock_timeout(&self) -> Duration {
        Duration::from_secs(self.lock_timeout_secs)
    }

    pub fn unknown_root_grace(&self) -> Duration {
        Duration::from_secs(self.unknown_root_grace_secs)
    }

    /// Reads the settings file in `dir`. A missing file gives the starting
    /// values. Problems with the file never stop a command: they come back as
    /// warnings, alongside the starting values for whatever could not be read.
    pub fn load(dir: &Path) -> (Settings, Vec<String>) {
        let path = dir.join(FILE_NAME);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text, &path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Settings::default(), vec![]),
            Err(err) => (
                Settings::default(),
                vec![format!(
                    "cannot read {}: {err}; using starting values",
                    path.display()
                )],
            ),
        }
    }

    fn parse(text: &str, path: &Path) -> (Settings, Vec<String>) {
        let mut warnings = vec![];
        let table: toml::Table = match toml::from_str(text) {
            Ok(table) => table,
            Err(err) => {
                let msg = format!(
                    "{} is not valid TOML ({err}); using starting values",
                    path.display()
                );
                return (Settings::default(), vec![msg]);
            }
        };
        // A key this version does not know is reported, not fatal: it may be
        // a typo, or a setting from a newer version sharing this directory.
        let known = toml::Table::try_from(Settings::default()).unwrap_or_default();
        for key in table.keys().filter(|key| !known.contains_key(*key)) {
            warnings.push(format!(
                "{}: unknown setting `{key}` ignored",
                path.display()
            ));
        }
        let settings = match table.try_into::<Settings>() {
            Ok(settings) => settings,
            Err(err) => {
                warnings.push(format!("{}: {err}; using starting values", path.display()));
                Settings::default()
            }
        };
        (settings, warnings)
    }
}
