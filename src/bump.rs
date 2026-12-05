//! `pace bump JOB [CLASS]`: changes the priority class of a job already
//! waiting (decision 19), `urgent` unless another class is named, which is
//! how a person lets urgent work past. The record belongs to another copy of
//! the tool, so only its class is patched, under the global lock; that copy
//! takes the change in on its next poll, and every other copy orders by it
//! from their next decision. A job keeps the aging it has earned (see
//! `aging_secs`), so one bumped down can still order above the class named;
//! the line printed then says the class it orders as.

use std::io::{self, Write};
use std::time::Duration;

use crate::msg;
use crate::order;
use crate::paths;
use crate::record::{Priority, State, now_ms};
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
    let mut line = if was == opts.class {
        format!("job {} was already {}", opts.seq, opts.class)
    } else {
        format!("job {} is now {} (was {was})", opts.seq, opts.class)
    };
    // It keeps the aging it has earned, so it may order above the class
    // just set (decision 21): say so rather than let "bulk" mislead.
    let now = now_ms();
    let ordered = order::class(&record, now, &settings);
    if ordered != opts.class {
        let waited = Duration::from_millis(now.saturating_sub(record.arrived_ms));
        line.push_str(&format!(
            ", but it has waited {}, so it orders as {ordered}",
            msg::duration(waited)
        ));
    }
    line.push('\n');
    io::stdout()
        .write_all(line.as_bytes())
        .map_err(|err| err.to_string())
}
