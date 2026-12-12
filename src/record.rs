//! The record each waiting or running job keeps in the state directory.
//!
//! Records are read by every copy of the tool, including older and newer
//! versions than the one that wrote them. The rules for that:
//!
//! - A field added after rules version 1 must be an `Option` with
//!   `#[serde(default)]`: a reader treats a missing field as unknown, never as
//!   zero.
//! - A reader ignores fields it does not know (serde's default; do not add
//!   `deny_unknown_fields`), and a writer keeps them: they are held in
//!   [`Record::extra`] and written back, so a copy rewriting a record another
//!   version created (`pace bump`, decision 19) does not drop its fields.
//! - An enum value a reader does not know parses as `Unknown`.

use serde::{Deserialize, Serialize};

/// The version of the scheduling rules this build applies. Bump it when the
/// start decision changes in a way older copies would not follow; a copy
/// never lets a waiter running older rules hold the queue for it.
///
/// 2: the guards of decision 12 (memory pressure, spacing never-seen starts)
/// hold starts that rules 1 would make.
///
/// 3: waiters are ordered by priority class, aging, expected duration, the
/// starvation limit and the fast lane (decisions 19 to 23), not by arrival.
///
/// 4: CPU holds starts too, by the `cpu_rule` setting (decision 16), and a
/// job's typical cores are on its record.
///
/// 5: a booking is at least one core, so a peer whose typical cores are 0
/// holds one that rules 4 left free.
pub const RULES: u32 = 5;

/// A process, identified so that a reused pid is not mistaken for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcId {
    pub pid: u32,
    /// The process's start time in an OS-specific unit, compared only for
    /// equality: clock ticks since boot on Linux, microseconds since the
    /// epoch on macOS, a FILETIME on Windows.
    pub start: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Running,
    /// A state from a newer version. Counted as holding its memory, never as
    /// a waiter.
    #[serde(other)]
    Unknown,
}

/// Priority class (decision 19). A waiting job's class can be changed by
/// `pace bump`, and rises with waiting (decision 21; see [`crate::order`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Urgent,
    Normal,
    Bulk,
    /// A class from a newer version, ordered as `Normal`.
    #[serde(other)]
    Unknown,
}

impl Priority {
    /// The classes a user can name, most urgent first.
    pub const CLASSES: [Priority; 3] = [Priority::Urgent, Priority::Normal, Priority::Bulk];

    /// The class named `text` (`urgent`, `normal` or `bulk`, any case).
    pub fn parse(text: &str) -> Option<Priority> {
        let text = text.trim();
        Priority::CLASSES
            .into_iter()
            .find(|class| class.name().eq_ignore_ascii_case(text))
    }

    pub fn name(self) -> &'static str {
        match self {
            Priority::Urgent => "urgent",
            Priority::Normal => "normal",
            Priority::Bulk => "bulk",
            Priority::Unknown => "unknown",
        }
    }

    /// Where the class sorts: 0 for `Urgent`, 2 for `Bulk`.
    pub fn rank(self) -> u8 {
        match self {
            Priority::Urgent => 0,
            Priority::Normal | Priority::Unknown => 1,
            Priority::Bulk => 2,
        }
    }

    /// The class `steps` above this one, at most `Urgent`.
    pub fn raised(self, steps: u64) -> Priority {
        let rank = u64::from(self.rank()).saturating_sub(steps);
        Priority::CLASSES[usize::try_from(rank).unwrap_or(0)]
    }
}

impl std::fmt::Display for Priority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Where a job's expected memory came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemSource {
    /// The `default_mem` setting.
    Default,
    /// `--mem` on the command line.
    Flag,
    /// The job's recorded runs (decision 11). Added in rules 2.
    History,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The rules version of the copy that wrote this record.
    pub rules: u32,
    /// Arrival order, assigned under the global lock. Also the job's id.
    pub seq: u64,
    pub state: State,
    pub priority: Priority,
    /// When the job joined the queue, in milliseconds since the Unix epoch.
    pub arrived_ms: u64,
    /// When the job last rewrote its record, in milliseconds since the Unix
    /// epoch. Waiters refresh every `refresh_secs`; see `stale_after_secs`.
    pub refreshed_ms: u64,
    /// When the job was admitted, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    /// Identity (decision 13): the command line as typed after the tool's own
    /// flags, and the directory it runs in. History tiers add to this.
    pub command: Vec<String>,
    pub cwd: String,
    /// Memory the job is expected to need, in bytes.
    pub expected_mem: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_source: Option<MemSource>,
    /// The wrapper: the copy of the tool that owns this record.
    pub wrapper: ProcId,
    /// The job's root process, once it has started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ProcId>,
    /// The job's last measured memory, in bytes: its process tree, sampled
    /// by its wrapper every `sample_interval_ms` (decision 15). Unknown
    /// until the first sample, when the job is assumed not to have grown
    /// into any of its promise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_mem: Option<u64>,
    /// The runtime limit, in seconds, counted from the start (decision 24).
    /// None: no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_limit_secs: Option<u64>,
    /// How long the job is expected to run, in milliseconds: the median of
    /// its recent successful runs (decision 20). Unknown for a job with no
    /// recorded success. Every copy orders waiters by it, so it is kept here
    /// rather than worked out by each from history. Added in rules 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_duration_ms: Option<u64>,
    /// Whether the expected duration and the expected memory both come from
    /// runs in the job's directory or another worktree of its repository
    /// (history tiers 1 and 2), not from the same program elsewhere. Only
    /// such a job can take the fast lane (decision 23). Unknown counts as
    /// no. Added in rules 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_nearby: Option<bool>,
    /// The cores the job is expected to use: the mean, over its recent
    /// runs, of the cores each used on average, or one more than its newest
    /// run was told if that run kept nearly all of them busy (decision 16; see
    /// `estimate::typical_cores`). Every copy books it as written, whichever
    /// way it was worked out. Unknown for a job never seen, and in a record
    /// from before rules 4: such a job books every core under the reserve
    /// rule, and counts as every core while it settles under the live rule.
    /// Added in rules 4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typical_cores: Option<f64>,
    /// Fields this version does not know, from a newer one: kept as read
    /// and written back unchanged.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Record {
    /// Memory promised to this job and not yet grown into: what the start
    /// decision subtracts from available memory on its behalf.
    pub fn outstanding_mem(&self) -> u64 {
        self.expected_mem
            .saturating_sub(self.measured_mem.unwrap_or(0))
    }
}

/// Milliseconds since the Unix epoch: the clock every record's times use.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
