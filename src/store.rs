//! The state directory: one record per waiting or running job, a lock file
//! per job held by its wrapper, and the global lock that every read and write
//! of records happens under.
//!
//! Layout:
//!
//! ```text
//! <dir>/lock             global lock (decision 7)
//! <dir>/seq              next sequence number
//! <dir>/config.toml      settings (optional)
//! <dir>/history.jsonl    recorded runs (see crate::history)
//! <dir>/jobs/<seq>.json  a job's record
//! <dir>/jobs/<seq>.lock  held by the job's wrapper for its whole life (decision 6)
//! <dir>/jobs/<seq>.unknown  when checks of an orphaned job's root began to be
//!                        inconclusive, in ms since the Unix epoch; written
//!                        by peers, so that the job's record stays its
//!                        wrapper's alone
//! ```
//!
//! Liveness comes from the kernel: a wrapper holds an exclusive lock on its
//! job's lock file through a handle its child does not inherit (the standard
//! library opens files close-on-exec on Unix and non-inheritable on Windows),
//! so the lock is free exactly when the wrapper is gone. A record whose lock
//! is free is kept only while its job's root process is alive (decision 9),
//! or for a bounded time while the OS will not say whether it is (the
//! `unknown_root_grace_secs` setting).

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::record::{MemSource, Priority, ProcId, Record, State, now_ms};
use crate::settings::Settings;
use crate::sys::{self, Liveness};

pub struct Store {
    dir: PathBuf,
    jobs: PathBuf,
}

/// Who keeps a record alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// The wrapper holds the job's lock.
    Wrapper,
    /// The wrapper is gone but the job's root process is still running.
    Orphan,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub record: Record,
    pub owner: Owner,
}

/// A job's place in the queue: dropping it releases the job's lock, which
/// tells peers the wrapper is gone.
pub struct Job {
    seq: u64,
    _lock: File,
}

impl Job {
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// The global lock, held while this value lives.
pub struct Locked<'a> {
    store: &'a Store,
    _file: File,
}

impl Store {
    /// Opens the state directory at `dir`, creating it (readable only by its
    /// user on Unix, since records hold command lines) if needed.
    pub fn open(dir: &Path) -> io::Result<Store> {
        let jobs = dir.join("jobs");
        create_private_dir(&jobs)?;
        Ok(Store {
            dir: dir.to_path_buf(),
            jobs,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Takes the global lock, giving up after `timeout`.
    pub fn lock(&self, timeout: Duration) -> io::Result<Locked<'_>> {
        let path = self.dir.join("lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Locked {
                        store: self,
                        _file: file,
                    });
                }
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "{} stayed locked for {}s",
                            path.display(),
                            timeout.as_secs()
                        ),
                    ));
                }
                Err(TryLockError::Error(err)) => return Err(err),
            }
        }
    }

    fn record_path(&self, seq: u64) -> PathBuf {
        self.jobs.join(format!("{seq}.json"))
    }

    fn lock_path(&self, seq: u64) -> PathBuf {
        self.jobs.join(format!("{seq}.lock"))
    }

    fn unknown_path(&self, seq: u64) -> PathBuf {
        self.jobs.join(format!("{seq}.unknown"))
    }
}

impl Locked<'_> {
    /// The state directory, for other files kept under the global lock.
    pub fn dir(&self) -> &Path {
        &self.store.dir
    }

    /// Every live job's record, removing the records of jobs that are gone.
    ///
    /// A record that cannot be parsed but whose wrapper is alive (written by
    /// a newer, incompatible version, say) is reported as a job of unknown
    /// state holding the `default_mem` setting, so that it is counted rather
    /// than ignored.
    pub fn entries(&self, settings: &Settings) -> io::Result<Vec<Entry>> {
        let mut entries = vec![];
        for item in fs::read_dir(&self.store.jobs)? {
            let path = item?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.ends_with(".tmp") {
                // Left by a writer that died between write and rename; no
                // one else writes while we hold the global lock.
                let _ = fs::remove_file(&path);
                continue;
            }
            let Some(seq) = name
                .strip_suffix(".lock")
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            if let Some((record, owner)) = self.check(seq, settings)? {
                let record = record.unwrap_or_else(|| unreadable(seq, settings.default_mem.0));
                entries.push(Entry { record, owner });
            }
        }
        entries.sort_by_key(|e| e.record.seq);
        Ok(entries)
    }

    /// The live job with sequence number `seq`, if there is one and its
    /// record can be read.
    pub fn find(&self, seq: u64, settings: &Settings) -> io::Result<Option<Entry>> {
        Ok(match self.check(seq, settings)? {
            Some((Some(record), owner)) => Some(Entry { record, owner }),
            _ => None,
        })
    }

    /// Reads job `seq` and decides whether it is alive, removing it if not.
    fn check(&self, seq: u64, settings: &Settings) -> io::Result<Option<(Option<Record>, Owner)>> {
        let record = self.read(seq);
        let wrapper_alive = self.lock_held(seq)?;
        let alive = match (record, wrapper_alive) {
            (record, true) => Some((record, Owner::Wrapper)),
            (Some(record), false) => match record.root {
                Some(root)
                    if record.state != State::Waiting
                        && self.root_alive(seq, root, settings.unknown_root_grace()) =>
                {
                    Some((Some(record), Owner::Orphan))
                }
                _ => None,
            },
            (None, false) => None,
        };
        if alive.is_none() {
            let _ = fs::remove_file(self.store.record_path(seq));
            let _ = fs::remove_file(self.store.lock_path(seq));
            let _ = fs::remove_file(self.store.unknown_path(seq));
        }
        Ok(alive)
    }

    /// Whether orphaned job `seq`'s root process still runs, by
    /// [`root_verdict`], keeping its marker of inconclusive checks.
    fn root_alive(&self, seq: u64, root: ProcId, grace: Duration) -> bool {
        let marker = self.store.unknown_path(seq);
        let liveness = sys::liveness(root);
        let unknown_since = match liveness {
            Liveness::Unknown => fs::read_to_string(&marker)
                .ok()
                .and_then(|text| text.trim().parse::<u64>().ok()),
            _ => None,
        };
        let now = now_ms();
        match root_verdict(liveness, unknown_since, now, grace) {
            RootVerdict::Running => {
                let _ = fs::remove_file(&marker);
                true
            }
            RootVerdict::FirstUnknown => {
                // If this cannot be written, the next check tries again; the
                // job stays counted meanwhile.
                let _ = write_atomic(&marker, format!("{now}\n").as_bytes());
                true
            }
            RootVerdict::WithinGrace => true,
            RootVerdict::Gone => false,
        }
    }

    /// Whether job `seq`'s wrapper still holds its lock.
    fn lock_held(&self, seq: u64) -> io::Result<bool> {
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.store.lock_path(seq))
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err),
        };
        match file.try_lock() {
            // Taking it proves the holder is gone; closing `file` releases it.
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(err)) => Err(err),
        }
    }

    fn read(&self, seq: u64) -> Option<Record> {
        let text = fs::read(self.store.record_path(seq)).ok()?;
        serde_json::from_slice(&text).ok()
    }

    /// Joins the queue: assigns the next sequence number, takes the new job's
    /// lock, and writes the record `make` builds for that number.
    pub fn create(&self, make: impl FnOnce(u64) -> Record) -> io::Result<(Job, Record)> {
        let seq = self.next_seq()?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(self.store.lock_path(seq))?;
        lock.try_lock().map_err(io::Error::from)?;
        let job = Job { seq, _lock: lock };
        let record = make(seq);
        if let Err(err) = self.write(&record) {
            self.remove(job);
            return Err(err);
        }
        Ok((job, record))
    }

    fn next_seq(&self) -> io::Result<u64> {
        let path = self.store.dir.join("seq");
        let stored = fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        let seq = match stored {
            Some(seq) => seq,
            // Lost or corrupt counter: continue after the highest job seen.
            None => self.highest_seq()? + 1,
        };
        write_atomic(&path, format!("{}\n", seq + 1).as_bytes())?;
        Ok(seq)
    }

    fn highest_seq(&self) -> io::Result<u64> {
        let mut highest = 0;
        for item in fs::read_dir(&self.store.jobs)? {
            let name = item?.file_name();
            let seq = name
                .to_str()
                .and_then(|n| n.split('.').next())
                .and_then(|s| s.parse::<u64>().ok());
            highest = highest.max(seq.unwrap_or(0));
        }
        Ok(highest)
    }

    /// Writes a job's record, replacing the previous one atomically.
    pub fn write(&self, record: &Record) -> io::Result<()> {
        let text = serde_json::to_vec_pretty(record).map_err(io::Error::other)?;
        write_atomic(&self.store.record_path(record.seq), &text)
    }

    /// Changes some fields of a job record: applies `change` to the record
    /// as it is on disk now, writes it back, and leaves `mine`, the caller's
    /// copy, equal to what was written. Fields other copies of the tool
    /// changed meanwhile (`pace bump`, decision 19) are kept, and the caller
    /// sees them; writing `mine` whole would undo them. `mine` stands in
    /// when the record on disk cannot be read.
    pub fn update(&self, mine: &mut Record, change: impl Fn(&mut Record)) -> io::Result<()> {
        let mut current = self.read(mine.seq).unwrap_or_else(|| mine.clone());
        change(&mut current);
        self.write(&current)?;
        *mine = current;
        Ok(())
    }

    /// Replaces `mine`, the caller's copy of a job record, with the record
    /// on disk, which other copies of the tool may have changed (`pace
    /// bump`). `mine` is kept when the record on disk cannot be read.
    pub fn reload(&self, mine: &mut Record) {
        if let Some(current) = self.read(mine.seq) {
            *mine = current;
        }
    }

    /// Leaves the queue: removes the record, then releases and removes the
    /// job's lock.
    pub fn remove(&self, job: Job) {
        let seq = job.seq;
        let _ = fs::remove_file(self.store.record_path(seq));
        drop(job);
        let _ = fs::remove_file(self.store.lock_path(seq));
    }
}

/// What one check of an orphaned job's root process decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootVerdict {
    /// It runs: count the job, and forget any run of inconclusive checks.
    Running,
    /// The first inconclusive check of a run: count the job, and note now as
    /// the run's start.
    FirstUnknown,
    /// Inconclusive, within `grace` of the run's start: count the job.
    WithinGrace,
    /// Gone, or inconclusive for longer than `grace`: the job is over.
    Gone,
}

/// The `unknown_root_grace_secs` rule: inconclusive checks of an orphaned
/// job's root count as running until `grace` has passed since the first of
/// an unbroken run of them (`unknown_since`, in ms since the Unix epoch),
/// then as gone.
pub fn root_verdict(
    liveness: Liveness,
    unknown_since: Option<u64>,
    now_ms: u64,
    grace: Duration,
) -> RootVerdict {
    match (liveness, unknown_since) {
        (Liveness::Alive, _) => RootVerdict::Running,
        (Liveness::Gone, _) => RootVerdict::Gone,
        (Liveness::Unknown, None) => RootVerdict::FirstUnknown,
        (Liveness::Unknown, Some(since)) => {
            let grace_ms = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX);
            if now_ms.saturating_sub(since) <= grace_ms {
                RootVerdict::WithinGrace
            } else {
                RootVerdict::Gone
            }
        }
    }
}

/// Stands in for a live job whose record cannot be parsed.
fn unreadable(seq: u64, expected_mem: u64) -> Record {
    Record {
        rules: 0,
        seq,
        state: State::Unknown,
        priority: Priority::Unknown,
        arrived_ms: 0,
        refreshed_ms: 0,
        started_ms: None,
        command: vec!["(unreadable record)".into()],
        cwd: String::new(),
        expected_mem,
        mem_source: Some(MemSource::Unknown),
        wrapper: ProcId { pid: 0, start: 0 },
        root: None,
        measured_mem: None,
        runtime_limit_secs: None,
        expected_duration_ms: None,
        history_nearby: None,
        // Unknown: it books every core, as a job never seen does.
        typical_cores: None,
        extra: Default::default(),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}
