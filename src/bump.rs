//! `pace bump JOB [CLASS]`: changes the priority class of a job already
//! waiting (decision 19), `urgent` unless another class is named, which is
//! how a person lets urgent work past. The record belongs to another copy of
//! the tool, so only its class is patched, under the global lock; that copy
//! takes the change in on its next poll, and every other copy orders by it
//! from their next decision. A job keeps the aging it has earned (see
//! `aging_secs`).

use std::io::{self, Write};

use crate::msg;
use crate::paths;
use crate::record::{Priority, State};
use crate::settings::Settings;
use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opts {
    pub seq: u64,
    pub class: Priority,
}

/// Parses `JOB [CLASS]`.
pub fn parse(args: Vec<std::ffi::OsString>) -> Result<Opts, String> {
    let args: Vec<String> = args
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (job, class) = match args.as_slice() {
        [job] => (job, None),
        [job, class] => (job, Some(class)),
        [] => return Err("needs a job number (see `pace status`)".into()),
        _ => return Err("takes a job number and at most one class".into()),
    };
    let seq = job
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("`{job}` is not a job number (see `pace status`)"))?;
    let class = match class {
        None => Priority::Urgent,
        Some(text) => Priority::parse(text)
            .ok_or_else(|| format!("`{text}` is not urgent, normal or bulk"))?,
    };
    Ok(Opts { seq, class })
}

pub fn bump(opts: &Opts) -> Result<(), String> {
    let dir = paths::state_dir()?;
    let store = Store::open(&dir)
        .map_err(|err| format!("cannot use state directory {}: {err}", dir.display()))?;
    let (settings, warnings) = Settings::load(&dir);
    for warning in warnings {
        msg::warn(warning);
    }
    let locked = store
        .lock(settings.lock_timeout())
        .map_err(|err| err.to_string())?;
    let Some(entry) = locked
        .find(opts.seq, &settings)
        .map_err(|err| err.to_string())?
    else {
        return Err(format!(
            "no job {} is waiting (see `pace status`)",
            opts.seq
        ));
    };
    let mut record = entry.record;
    if record.state != State::Waiting {
        return Err(format!(
            "job {} has already started; only a waiting job can be bumped",
            opts.seq
        ));
    }
    let was = record.priority;
    locked
        .update(&mut record, |r| r.priority = opts.class)
        .map_err(|err| err.to_string())?;
    drop(locked);
    let line = if was == opts.class {
        format!("job {} was already {}\n", opts.seq, opts.class)
    } else {
        format!("job {} is now {} (was {was})\n", opts.seq, opts.class)
    };
    io::stdout()
        .write_all(line.as_bytes())
        .map_err(|err| err.to_string())
}
