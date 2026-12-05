//! The start decision (spec slice 1's test seam): who starts, given a
//! snapshot of records and a capacity reading; and the order waiting jobs
//! start in (decisions 19 to 23, spec slice 3's done-check).

use std::time::Duration;

use pace::capacity::Capacity;
use pace::cpu::{CpuRule, Reading, booking};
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
        typical_cores: None,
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
    decide(
        records,
        me,
        cap(available),
        Reading::default(),
        NOW,
        &settings(),
    ) == Decision::Start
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

// CPU (decisions 16 and 22 with cores). Memory is ample throughout, so only
// cores can hold a start.

fn cpu_settings(rule: CpuRule) -> Settings {
    Settings {
        cpu_rule: rule,
        cpu_line_pct: 80.0,
        cpu_settle_secs: 10,
        ..settings()
    }
}

fn starts_on(records: &[Record], me: &Record, cpu: Reading, rule: CpuRule) -> bool {
    decide(records, me, cap(16 * G), cpu, NOW, &cpu_settings(rule)) == Decision::Start
}

fn cores(seq: u64, state: State, typical: Option<f64>) -> Record {
    let mut r = job(seq, state, G);
    r.typical_cores = typical;
    if state == State::Running {
        r.started_ms = Some(NOW - 5 * MIN);
    }
    r
}

const TWELVE: Reading = Reading {
    cores: 12,
    busy: None,
};

#[test]
fn under_reserve_a_job_books_its_typical_cores_rounded_up_and_waits_unless_they_fit() {
    // 5.2 books 6 of 12, leaving 6: 5.5 books 6 and fits, 6.1 books 7.
    let running = cores(1, State::Running, Some(5.2));
    let fits = cores(2, State::Waiting, Some(5.5));
    assert!(starts_on(
        &[running.clone(), fits.clone()],
        &fits,
        TWELVE,
        CpuRule::Reserve
    ));
    let over = cores(2, State::Waiting, Some(6.1));
    assert!(!starts_on(
        &[running, over.clone()],
        &over,
        TWELVE,
        CpuRule::Reserve
    ));
    // A booking never exceeds the core count.
    assert_eq!(booking(Some(30.0), 12), 12);
    // Nor falls below one core while the core count is known.
    assert_eq!(booking(Some(0.0), 12), 1);
    assert_eq!(booking(Some(0.0), 0), 0);
}

#[test]
fn under_reserve_a_never_seen_job_books_the_whole_machine_but_starts_alone() {
    let unknown = cores(1, State::Running, None);
    let me = cores(2, State::Waiting, Some(1.0));
    assert!(!starts_on(
        &[unknown, me.clone()],
        &me,
        TWELVE,
        CpuRule::Reserve
    ));
    let alone = cores(1, State::Waiting, None);
    assert!(starts_on(
        std::slice::from_ref(&alone),
        &alone,
        TWELVE,
        CpuRule::Reserve
    ));
    // Beside a small job it waits.
    let small = cores(2, State::Running, Some(1.0));
    assert!(!starts_on(
        &[small, alone.clone()],
        &alone,
        TWELVE,
        CpuRule::Reserve
    ));
}

#[test]
fn with_the_cpu_rule_off_cores_play_no_part() {
    let unknown = cores(1, State::Running, None);
    let me = cores(2, State::Waiting, None);
    assert!(starts_on(&[unknown, me.clone()], &me, TWELVE, CpuRule::Off));
}

#[test]
fn under_live_a_job_starts_while_measured_use_is_under_the_line() {
    // 10 cores, line at 8; an old job's use is in the reading.
    let running = cores(1, State::Running, Some(4.0));
    let me = cores(2, State::Waiting, Some(9.0));
    let all = [running, me.clone()];
    let busy = |b| Reading {
        cores: 10,
        busy: Some(b),
    };
    assert!(starts_on(&all, &me, busy(7.9), CpuRule::Live));
    assert!(!starts_on(&all, &me, busy(8.0), CpuRule::Live));
}

#[test]
fn under_live_a_just_started_job_counts_at_its_typical_size() {
    let reading = Reading {
        cores: 10,
        busy: Some(5.0),
    };
    let me = cores(2, State::Waiting, Some(1.0));
    let mut fresh = cores(1, State::Running, Some(4.0));
    fresh.started_ms = Some(NOW - 2000);
    // 5 measured + 4 not yet showing = 9, over the line of 8.
    assert!(!starts_on(
        &[fresh.clone(), me.clone()],
        &me,
        reading,
        CpuRule::Live
    ));
    // Once settled its use is in the 5 measured.
    fresh.started_ms = Some(NOW - MIN);
    assert!(starts_on(&[fresh, me.clone()], &me, reading, CpuRule::Live));
}

/// Decision 22 on cores: 12 cores, a job booking 6 that ends in 10 minutes,
/// and a starved job booking 10 that does not fit now.
fn behind_a_starved_cpu_job(me: &Record, also: Option<Record>) -> bool {
    let mut running = cores(1, State::Running, Some(6.0));
    running.expected_duration_ms = Some(15 * MIN);
    let mut big = cores(2, State::Waiting, Some(10.0));
    big.arrived_ms = NOW - 31 * MIN;
    big.priority = Priority::Bulk;
    let mut all = vec![running, big, me.clone()];
    all.extend(also);
    starts_on(&all, me, TWELVE, CpuRule::Reserve)
}

fn later_cpu(seq: u64, typical: f64, duration_ms: Option<u64>) -> Record {
    let mut r = cores(seq, State::Waiting, Some(typical));
    r.priority = Priority::Urgent;
    r.expected_duration_ms = duration_ms;
    r
}

#[test]
fn past_a_starved_job_only_a_job_whose_cores_fit_beside_it_once_the_running_ones_end_starts() {
    // 2 + 10 fits in the 12 that will be free; 3 + 10 does not.
    assert!(behind_a_starved_cpu_job(&later_cpu(3, 2.0, None), None));
    assert!(!behind_a_starved_cpu_job(&later_cpu(3, 3.0, None), None));
    // Ending before the starved job could start also passes.
    assert!(behind_a_starved_cpu_job(
        &later_cpu(3, 3.0, Some(5 * MIN)),
        None
    ));
    assert!(!behind_a_starved_cpu_job(
        &later_cpu(3, 3.0, Some(20 * MIN)),
        None
    ));
}

#[test]
fn jobs_let_past_a_starved_job_do_not_take_its_cores_either() {
    let mut first = later_cpu(3, 2.0, None);
    first.state = State::Running;
    first.started_ms = Some(NOW);
    // 2 + 2 + 10 is over 12, though 2 alone fits now beside the running 6.
    assert!(!behind_a_starved_cpu_job(
        &later_cpu(4, 2.0, None),
        Some(first)
    ));
}
