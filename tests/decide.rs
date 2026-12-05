//! The start decision (spec slice 1's test seam): who starts, given a
//! snapshot of records and a capacity reading.

use std::time::Duration;

use pace::capacity::Capacity;
use pace::decide::{Decision, decide};
use pace::record::{Priority, ProcId, RULES, Record, State};

const G: u64 = 1 << 30;
const NOW: u64 = 1_000_000;
const STALE: Duration = Duration::from_secs(30);

fn job(seq: u64, state: State, mem: u64) -> Record {
    Record {
        rules: RULES,
        seq,
        state,
        priority: Priority::Normal,
        arrived_ms: NOW,
        refreshed_ms: NOW,
        started_ms: None,
        command: vec!["cmd".into()],
        cwd: String::new(),
        expected_mem: mem,
        mem_source: None,
        wrapper: ProcId {
            pid: 1000 + u32::try_from(seq).unwrap(),
            start: 1,
        },
        root: None,
        measured_mem: None,
        runtime_limit_secs: None,
        extra: Default::default(),
    }
}

fn cap(available: u64) -> Capacity {
    Capacity {
        total: 16 * G,
        available,
    }
}

fn starts(records: &[Record], me: &Record, available: u64) -> bool {
    decide(records, me, cap(available), NOW, STALE) == Decision::Start
}

#[test]
fn a_job_that_cannot_fit_beside_a_running_one_waits() {
    let running = job(1, State::Running, 4 * G);
    let me = job(2, State::Waiting, 4 * G);
    assert!(!starts(&[running, me.clone()], &me, 6 * G));
}

#[test]
fn a_job_that_fits_beside_a_running_one_starts() {
    let running = job(1, State::Running, 2 * G);
    let me = job(2, State::Waiting, 3 * G);
    assert!(starts(&[running, me.clone()], &me, 6 * G));
}

#[test]
fn a_job_that_fits_starts_ahead_of_an_earlier_one_that_does_not() {
    let running = job(1, State::Running, 4 * G);
    let big = job(2, State::Waiting, 4 * G);
    let small = job(3, State::Waiting, G);
    let all = [running, big.clone(), small.clone()];
    assert!(starts(&all, &small, 6 * G));
    assert!(!starts(&all, &big, 6 * G));
}

#[test]
fn among_waiters_that_cannot_both_fit_the_earlier_arrival_starts() {
    let first = job(1, State::Waiting, 4 * G);
    let second = job(2, State::Waiting, 4 * G);
    let all = [first.clone(), second.clone()];
    assert!(starts(&all, &first, 6 * G));
    assert!(!starts(&all, &second, 6 * G));
}

#[test]
fn a_job_larger_than_the_machine_starts_when_nothing_is_running() {
    let me = job(1, State::Waiting, 64 * G);
    assert!(starts(std::slice::from_ref(&me), &me, 6 * G));
}

#[test]
fn a_job_larger_than_the_machine_waits_while_another_runs() {
    let running = job(1, State::Running, G);
    let me = job(2, State::Waiting, 64 * G);
    assert!(!starts(&[running, me.clone()], &me, 6 * G));
}

#[test]
fn a_stale_waiter_does_not_hold_the_queue() {
    let mut stopped = job(1, State::Waiting, 4 * G);
    stopped.refreshed_ms = NOW - STALE.as_millis() as u64 - 1;
    let running = job(2, State::Running, G);
    let me = job(3, State::Waiting, 4 * G);
    // Fresh, the earlier waiter would take the room ahead of `me`.
    let mut fresh = stopped.clone();
    fresh.refreshed_ms = NOW;
    assert!(!starts(&[fresh, running.clone(), me.clone()], &me, 6 * G));
    assert!(starts(&[stopped, running, me.clone()], &me, 6 * G));
}
