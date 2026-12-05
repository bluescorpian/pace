//! The start decision (spec slice 1's test seam): who starts, given a
//! snapshot of records and a capacity reading; and the order waiting jobs
//! start in (decisions 19 to 23, spec slice 3's done-check).

use std::time::Duration;

use pace::capacity::Capacity;
use pace::decide::{Decision, decide};
use pace::record::{MemSource, Priority, ProcId, RULES, Record, State};
use pace::settings::Settings;

const G: u64 = 1 << 30;
const NOW: u64 = 10_000_000_000;
const STALE: Duration = Duration::from_secs(30);
const MIN: u64 = 60_000;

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
        expected_duration_ms: None,
        history_nearby: None,
        extra: Default::default(),
    }
}

fn cap(available: u64) -> Capacity {
    Capacity {
        total: 16 * G,
        available,
    }
}

/// The spec's starting values: aging every 10 minutes, starvation after 30,
/// a fast lane of jobs under a minute and 1 GiB.
fn settings() -> Settings {
    Settings {
        stale_after_secs: STALE.as_secs(),
        aging_secs: 600,
        starvation_secs: 1800,
        fast_lane_secs: 60,
        fast_lane_mem: pace::size::ByteSize(G),
        ..Settings::default()
    }
}

fn starts(records: &[Record], me: &Record, available: u64) -> bool {
    decide(records, me, cap(available), NOW, &settings()) == Decision::Start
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

// Order (decisions 19 to 23).

/// A waiting 4 GiB job of `class` that arrived `waited_ms` ago, with
/// `duration_ms` as its recorded expected duration.
fn waiter(seq: u64, class: Priority, waited_ms: u64, duration_ms: Option<u64>) -> Record {
    let mut r = job(seq, State::Waiting, 4 * G);
    r.priority = class;
    r.arrived_ms = NOW - waited_ms;
    r.expected_duration_ms = duration_ms;
    r
}

/// The seqs of `queue` in the order they start, with room for one job at a
/// time and each gone before the next is chosen.
fn start_order(queue: &[Record]) -> Vec<u64> {
    let mut left = queue.to_vec();
    let mut order = Vec::new();
    while !left.is_empty() {
        let heads: Vec<u64> = left
            .iter()
            .filter(|r| starts(&left, r, 4 * G + G / 4))
            .map(|r| r.seq)
            .collect();
        assert_eq!(heads.len(), 1, "one job starts at a time, got {heads:?}");
        order.push(heads[0]);
        left.retain(|r| r.seq != heads[0]);
    }
    order
}

#[test]
fn urgent_starts_before_normal_and_normal_before_bulk() {
    let queue = [
        waiter(1, Priority::Bulk, 0, None),
        waiter(2, Priority::Normal, 0, None),
        waiter(3, Priority::Urgent, 0, None),
    ];
    assert_eq!(start_order(&queue), [3, 2, 1]);
}

#[test]
fn within_a_class_the_shortest_known_job_starts_first_and_unknown_ones_follow_in_arrival_order() {
    let queue = [
        waiter(1, Priority::Normal, 0, None),
        waiter(2, Priority::Normal, 0, Some(5 * MIN)),
        waiter(3, Priority::Normal, 0, Some(MIN)),
        waiter(4, Priority::Normal, 0, Some(MIN)),
        waiter(5, Priority::Normal, 0, None),
        waiter(6, Priority::Bulk, 0, Some(1000)),
    ];
    assert_eq!(start_order(&queue), [3, 4, 2, 1, 5, 6]);
}

#[test]
fn a_waiting_job_rises_one_class_per_aging_interval_up_to_urgent() {
    let queue = [
        // Bulk for 25 minutes: two steps, now urgent.
        waiter(1, Priority::Bulk, 25 * MIN, None),
        // Bulk for 11 minutes: one step, now normal.
        waiter(2, Priority::Bulk, 11 * MIN, None),
        waiter(3, Priority::Urgent, 0, None),
        waiter(4, Priority::Normal, 0, None),
    ];
    assert_eq!(start_order(&queue), [1, 3, 2, 4]);
}

#[test]
fn a_job_past_the_starvation_limit_starts_first_whatever_its_class_or_length() {
    let queue = [
        waiter(1, Priority::Urgent, 0, Some(1000)),
        waiter(2, Priority::Bulk, 31 * MIN, Some(60 * MIN)),
        waiter(3, Priority::Urgent, 0, None),
    ];
    assert_eq!(start_order(&queue), [2, 1, 3]);
}

/// Decision 22's scene: 6 GiB free beside a 4 GiB job that ends in 10
/// minutes, so 10 GiB once it ends; an 8 GiB job ahead of `me` that does
/// not fit now, starved or not.
fn behind_a_big_job(starved: bool, me: &Record) -> bool {
    let mut running = job(1, State::Running, 4 * G);
    running.started_ms = Some(NOW - 5 * MIN);
    running.expected_duration_ms = Some(15 * MIN);
    let mut big = waiter(2, Priority::Bulk, if starved { 31 * MIN } else { 0 }, None);
    big.expected_mem = 8 * G;
    starts(&[running, big, me.clone()], me, 10 * G)
}

fn later(mem: u64, duration_ms: Option<u64>) -> Record {
    let mut r = waiter(3, Priority::Urgent, 0, duration_ms);
    r.expected_mem = mem;
    r
}

#[test]
fn a_job_that_fits_starts_ahead_of_one_that_does_not_until_that_one_starves() {
    let me = later(3 * G, None);
    assert!(behind_a_big_job(false, &me));
    assert!(!behind_a_big_job(true, &me));
}

#[test]
fn past_a_starved_job_only_a_job_that_fits_beside_it_once_the_running_ones_end_starts() {
    // 2 + 8 fits in the 10 GiB that will be free; 3 + 8 does not.
    assert!(behind_a_big_job(true, &later(2 * G, None)));
    assert!(!behind_a_big_job(true, &later(3 * G, None)));
}

#[test]
fn past_a_starved_job_a_job_that_ends_before_it_could_start_starts() {
    // The running job ends, and the starved one could start, in 10 minutes.
    assert!(behind_a_big_job(true, &later(3 * G, Some(5 * MIN))));
    assert!(!behind_a_big_job(true, &later(3 * G, Some(20 * MIN))));
}

#[test]
fn past_a_starved_job_the_fast_lane_must_also_pass_one_of_the_tests() {
    let mut fast = later(G, Some(30_000));
    fast.mem_source = Some(MemSource::History);
    fast.history_nearby = Some(true);
    // 1 + 8 fits in 10 GiB: it passes.
    assert!(behind_a_big_job(true, &fast));
    // A starved job of 9.5 GiB leaves no room beside it, and the running job
    // ends sooner than the fast job would.
    let mut running = job(1, State::Running, 4 * G);
    running.started_ms = Some(NOW);
    running.expected_duration_ms = Some(10_000);
    let mut big = waiter(2, Priority::Bulk, 31 * MIN, None);
    big.expected_mem = 9 * G + G / 2;
    let all = [running, big, fast.clone()];
    assert!(!starts(&all, &fast, 10 * G));
}

fn fast(seq: u64) -> Record {
    let mut r = waiter(seq, Priority::Bulk, 0, Some(30_000));
    r.expected_mem = G / 2;
    r.mem_source = Some(MemSource::History);
    r.history_nearby = Some(true);
    r
}

#[test]
fn a_job_history_shows_short_and_small_starts_ahead_of_the_queue() {
    let queue = [
        waiter(1, Priority::Urgent, 0, Some(1000)),
        waiter(2, Priority::Urgent, 0, None),
        fast(3),
    ];
    assert_eq!(start_order(&queue), [3, 1, 2]);
    // A size the caller gave with --mem is not history's word.
    let mut told = fast(3);
    told.mem_source = Some(MemSource::Flag);
    let queue = [waiter(1, Priority::Urgent, 0, Some(1000)), told];
    assert_eq!(start_order(&queue), [1, 3]);
    // Nor are runs of the same program elsewhere.
    let mut elsewhere = fast(3);
    elsewhere.history_nearby = Some(false);
    let queue = [waiter(1, Priority::Urgent, 0, Some(1000)), elsewhere];
    assert_eq!(start_order(&queue), [1, 3]);
}

#[test]
fn the_fast_lane_still_needs_the_memory_to_fit() {
    let mut running = job(1, State::Running, 5 * G);
    running.mem_source = Some(MemSource::History);
    let me = fast(2);
    assert!(!starts(&[running.clone(), me.clone()], &me, 5 * G + G / 4));
    assert!(starts(&[running, me.clone()], &me, 6 * G));
}

#[test]
fn jobs_let_past_a_starved_job_do_not_make_room_for_more() {
    // 10 GiB; 6 GiB running since before the starved 8 GiB job starved.
    let mut running = job(1, State::Running, 6 * G);
    running.started_ms = Some(NOW - 40 * MIN);
    let mut big = waiter(2, Priority::Bulk, 31 * MIN, None);
    big.expected_mem = 8 * G;
    let small = |seq| {
        let mut r = waiter(seq, Priority::Urgent, 0, None);
        r.expected_mem = 2 * G;
        r
    };
    // The first small job fits beside it once the running one ends.
    let first = small(3);
    let all = [running.clone(), big.clone(), first.clone()];
    assert!(starts(&all, &first, 10 * G));
    // While it runs, the next is held: the first stays beside the starved job.
    let mut first = first;
    first.state = State::Running;
    first.started_ms = Some(NOW);
    let next = small(4);
    let all = [running, big, first, next.clone()];
    assert!(!starts(&all, &next, 10 * G));
}
