//! The guards that can hold a job the reservation would start (decisions 12
//! and 12a).

use pace::capacity::Capacity;
use pace::guard::{Held, Verdict, check};
use pace::record::{MemSource, Priority, ProcId, RULES, Record, State};
use pace::settings::Settings;

const G: u64 = 1 << 30;
const NOW: u64 = 1_000_000_000;

fn job(seq: u64, state: State, source: MemSource, started_ms: Option<u64>) -> Record {
    Record {
        rules: RULES,
        seq,
        state,
        priority: Priority::Normal,
        arrived_ms: NOW,
        refreshed_ms: NOW,
        started_ms,
        command: vec!["cmd".into()],
        cwd: String::new(),
        expected_mem: G,
        mem_source: Some(source),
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

#[test]
fn pressure_holds_a_start_only_while_available_memory_is_under_the_floor() {
    let s = Settings::default();
    let other = job(1, State::Running, MemSource::Flag, Some(NOW - 600_000));
    let me = job(2, State::Waiting, MemSource::Flag, None);
    let records = [other, me.clone()];
    let high = Some(s.pressure_pct + 40.0);
    // Plenty available: pressure alone holds nothing.
    assert_eq!(
        check(&records, &me, cap(12 * G), high, NOW, None, &s),
        Verdict::Pass
    );
    // Under the floor and under pressure: held.
    assert!(matches!(
        check(&records, &me, cap(G / 2), high, NOW, None, &s),
        Verdict::Hold(Held::Pressure { .. })
    ));
    // Under the floor without pressure: not held by this guard.
    assert_eq!(
        check(&records, &me, cap(G / 2), Some(0.0), NOW, None, &s),
        Verdict::Pass
    );
}

#[test]
fn starts_of_never_seen_jobs_are_spaced_apart() {
    let s = Settings::default();
    let cold = job(1, State::Running, MemSource::Default, Some(NOW - 1000));
    let me = job(2, State::Waiting, MemSource::Default, None);
    assert!(matches!(
        check(
            &[cold.clone(), me.clone()],
            &me,
            cap(12 * G),
            None,
            NOW,
            None,
            &s
        ),
        Verdict::Hold(Held::ColdSpacing { .. })
    ));
    let later = NOW + s.cold_spacing_secs * 1000;
    assert_eq!(
        check(
            &[cold.clone(), me.clone()],
            &me,
            cap(12 * G),
            None,
            later,
            None,
            &s
        ),
        Verdict::Pass
    );
    // A job with history is not spaced.
    let known = job(3, State::Waiting, MemSource::History, None);
    assert_eq!(
        check(
            &[cold, known.clone()],
            &known,
            cap(12 * G),
            None,
            NOW,
            None,
            &s
        ),
        Verdict::Pass
    );
}

#[test]
fn a_lone_job_is_held_a_bounded_time_then_starts() {
    let s = Settings::default();
    let me = job(1, State::Waiting, MemSource::Flag, None);
    let high = Some(s.pressure_pct + 40.0);
    let since = NOW;
    assert!(matches!(
        check(
            std::slice::from_ref(&me),
            &me,
            cap(G / 2),
            high,
            NOW + 1000,
            Some(since),
            &s
        ),
        Verdict::Hold(_)
    ));
    let bound = NOW + s.lone_hold_secs * 1000;
    assert!(matches!(
        check(
            std::slice::from_ref(&me),
            &me,
            cap(G / 2),
            high,
            bound,
            Some(since),
            &s
        ),
        Verdict::Overridden(Held::Pressure { .. })
    ));
}
