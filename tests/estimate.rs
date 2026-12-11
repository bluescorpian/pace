//! What history says about a job (decisions 11, 13 and 24): its expected
//! memory, its runtime limit, and which recorded runs count as the same job.

use std::time::Duration;

use pace::estimate::{
    LimitFrom, MemFrom, expected_duration, expected_mem, runtime_limit, typical_cores,
};
use pace::history::Run;
use pace::identity::{Identity, Tier, program_key};
use pace::settings::Settings;

const G: u64 = 1 << 30;

fn id(command: &[&str], name: Option<&str>, cwd: &str, repo: &str, rel: &str) -> Identity {
    let command: Vec<String> = command.iter().map(|s| s.to_string()).collect();
    let program = match name {
        Some(n) => format!("name:{n}"),
        None => program_key(&command),
    };
    Identity {
        command,
        name: name.map(String::from),
        cwd: cwd.into(),
        repo: Some(repo.into()),
        rel: Some(rel.into()),
        program: Some(program),
    }
}

fn build() -> Identity {
    id(&["cargo", "build"], None, "/r/main", "/r/.git", ".")
}

fn run(id: &Identity, secs: u64, exit: i32, peak: u64) -> Run {
    Run {
        ended_ms: 1,
        id: id.clone(),
        duration_ms: secs * 1000,
        priority: None,
        wait_ms: Some(0),
        peak_mem: Some(peak),
        mean_cores: None,
        peak_cores: None,
        told_cores: None,
        exit_code: Some(exit),
        signal: None,
        timed_out: None,
        expected_mem: None,
    }
}

#[test]
fn expected_memory_is_the_90th_percentile_of_recent_peaks() {
    let runs: Vec<Run> = (1..=10).map(|g| run(&build(), 60, 0, g * G)).collect();
    let est = expected_mem(&runs, &build(), None, &Settings::default());
    assert_eq!(est.bytes, 9 * G);
    assert!(matches!(
        est.from,
        MemFrom::History {
            tier: Tier::Dir,
            ..
        }
    ));
}

#[test]
fn a_run_that_fails_within_30s_feeds_no_estimate_but_a_later_failure_does() {
    let s = Settings::default();
    let runs = vec![run(&build(), 60, 0, 2 * G), run(&build(), 5, 1, 20 * G)];
    assert_eq!(expected_mem(&runs, &build(), None, &s).bytes, 2 * G);

    let runs = vec![run(&build(), 60, 0, 2 * G), run(&build(), 45, 1, 20 * G)];
    assert_eq!(expected_mem(&runs, &build(), None, &s).bytes, 20 * G);
}

#[test]
fn never_seen_gets_the_default_and_mem_overrides_history() {
    let s = Settings::default();
    let est = expected_mem(&[], &build(), None, &s);
    assert_eq!((est.bytes, est.from), (s.default_mem.0, MemFrom::Default));

    let runs = vec![run(&build(), 60, 0, 9 * G)];
    let est = expected_mem(&runs, &build(), Some(G), &s);
    assert_eq!((est.bytes, est.from), (G, MemFrom::Flag));
}

#[test]
fn history_is_found_in_another_worktree_then_by_program_past_launchers() {
    let s = Settings::default();
    let other_worktree = id(&["cargo", "build"], None, "/r/feature", "/r/.git", ".");
    let runs = vec![run(&other_worktree, 60, 0, 3 * G)];
    let est = expected_mem(&runs, &build(), None, &s);
    assert_eq!(est.bytes, 3 * G);
    assert!(matches!(
        est.from,
        MemFrom::History {
            tier: Tier::Repo,
            ..
        }
    ));

    // Same subdirectory name, other repository: not the repo tier.
    let elsewhere = id(&["cargo", "build"], None, "/x", "/x", ".");
    assert!(!build().matches(&elsewhere, Tier::Repo));

    let vitest = id(&["vitest", "run"], None, "/a", "/a", ".");
    for launched in [
        &["npx", "vitest", "run"][..],
        &["timeout", "600", "vitest", "run"],
        &["env", "CI=1", "vitest", "run"],
        &["pnpm", "exec", "vitest", "run"],
    ] {
        let other = id(launched, None, "/b", "/b", ".");
        assert!(vitest.matches(&other, Tier::Program), "{launched:?}");
        assert!(!vitest.matches(&other, Tier::Dir), "{launched:?}");
        // In the same directory or repository a launcher does not split the
        // tier-1 and tier-2 key (decision 13).
        let here = id(launched, None, "/a", "/a", ".");
        assert!(vitest.matches(&here, Tier::Dir), "{launched:?}");
        assert!(here.matches(&vitest, Tier::Repo), "{launched:?}");
    }
    let t120 = id(&["timeout", "120", "pnpm", "test"], None, "/a", "/a", ".");
    let t300 = id(&["timeout", "300", "pnpm", "test"], None, "/a", "/a", ".");
    assert!(t120.matches(&t300, Tier::Dir));
    let bare = id(&["pnpm", "test"], None, "/a", "/a", ".");
    assert!(bare.matches(&t120, Tier::Dir));
    let lint_here = id(&["timeout", "120", "pnpm", "lint"], None, "/a", "/a", ".");
    assert!(!bare.matches(&lint_here, Tier::Dir));
    let lint = id(&["vitest", "lint"], None, "/b", "/b", ".");
    assert!(!vitest.matches(&lint, Tier::Program));
}

#[test]
fn a_name_replaces_the_command_line_as_the_key() {
    let a = id(&["make", "-j8"], Some("build"), "/r", "/r", ".");
    let b = id(&["make", "-j4", "all"], Some("build"), "/r", "/r", ".");
    assert!(a.matches(&b, Tier::Dir));
    let unnamed = id(&["make", "-j8"], None, "/r", "/r", ".");
    assert!(!a.matches(&unnamed, Tier::Dir));
    let renamed = id(&["make", "-j8"], Some("other"), "/r", "/r", ".");
    assert!(!a.matches(&renamed, Tier::Dir));
    assert!(!a.matches(&renamed, Tier::Program));
}

#[test]
fn the_limit_is_several_times_the_longest_success_else_a_generous_ceiling() {
    let s = Settings::default();
    let hour = Duration::from_secs(3600);
    let runs = vec![
        run(&build(), 1800, 0, G),
        run(&build(), 3600, 0, G),
        // Failures do not count as successes.
        run(&build(), 9000, 1, G),
    ];
    let limit = runtime_limit(&runs, &build(), None, &s);
    assert_eq!(limit.after, Some(hour.mul_f64(s.limit_factor)));
    assert!(
        s.limit_factor >= 2.0,
        "not several times: {}",
        s.limit_factor
    );
    assert!(matches!(limit.from, LimitFrom::History { .. }));

    let never = runtime_limit(&[], &build(), None, &s);
    assert_eq!(never.from, LimitFrom::Ceiling);
    assert!(
        never.after.unwrap() >= hour,
        "not generous: {:?}",
        never.after
    );

    let flag = runtime_limit(&runs, &build(), Some(Duration::from_secs(5)), &s);
    assert_eq!(flag.after, Some(Duration::from_secs(5)));
}

fn stopped(id: &Identity, secs: u64) -> Run {
    Run {
        exit_code: None,
        signal: Some(15),
        timed_out: Some(true),
        ..run(id, secs, 0, G)
    }
}

#[test]
fn a_run_stopped_at_its_limit_raises_the_next_limit() {
    let s = Settings::default();
    let hour = Duration::from_secs(3600);
    let ceiling = Duration::from_secs(s.limit_ceiling_secs);

    // Never succeeded: stopped at the ceiling, the next limit is higher.
    let runs = vec![stopped(&build(), s.limit_ceiling_secs)];
    let next = runtime_limit(&runs, &build(), None, &s).after.unwrap();
    assert_eq!(next, ceiling.mul_f64(s.limit_factor));

    // A caller's short --timeout that stopped a run lowers nothing.
    let runs = vec![run(&build(), 3600, 0, G), stopped(&build(), 1)];
    let next = runtime_limit(&runs, &build(), None, &s).after.unwrap();
    assert_eq!(next, hour.mul_f64(s.limit_factor));
    let runs = vec![stopped(&build(), 1)];
    let next = runtime_limit(&runs, &build(), None, &s).after.unwrap();
    assert!(next >= ceiling, "{next:?}");
}

#[test]
fn after_a_success_stops_raise_the_limit_only_up_to_a_cap() {
    let s = Settings::default();
    let hour = Duration::from_secs(3600);
    let ceiling = Duration::from_secs(s.limit_ceiling_secs);
    let cap = ceiling.max(hour.mul_f64(s.limit_factor));
    let first = hour.mul_f64(s.limit_factor);
    let runs = vec![
        run(&build(), 3600, 0, G),
        stopped(&build(), first.as_secs()),
        stopped(&build(), first.mul_f64(s.limit_factor).as_secs()),
    ];
    let next = runtime_limit(&runs, &build(), None, &s).after.unwrap();
    assert_eq!(next, cap);

    // With no success, stops keep raising it.
    let long = ceiling.mul_f64(s.limit_factor * s.limit_factor);
    let runs = vec![
        stopped(&build(), ceiling.as_secs()),
        stopped(&build(), long.as_secs()),
    ];
    let next = runtime_limit(&runs, &build(), None, &s).after.unwrap();
    assert_eq!(next, long.mul_f64(s.limit_factor));
}

#[test]
fn expected_duration_is_the_median_of_recent_successes_and_none_without_one() {
    let s = Settings::default();
    let b = build();
    let runs = vec![
        run(&b, 10, 0, G),
        run(&b, 900, 1, G),
        run(&b, 30, 0, G),
        run(&b, 20, 0, G),
    ];
    let est = expected_duration(&runs, &b, &s).unwrap();
    assert_eq!(est.duration, Duration::from_secs(20));
    assert!(expected_duration(&[run(&b, 900, 1, G)], &b, &s).is_none());
}

#[test]
fn typical_cores_are_the_mean_of_recent_runs_skipping_fast_failures() {
    let s = Settings::default();
    let with = |secs, exit, cores| Run {
        mean_cores: Some(cores),
        ..run(&build(), secs, exit, G)
    };
    let runs = vec![
        with(60, 0, 1.0),
        with(60, 0, 2.0),
        with(60, 0, 3.6),
        with(5, 1, 12.0),
    ];
    let est = typical_cores(&runs, &build(), &s).unwrap();
    assert!((est.cores - 2.2).abs() < 1e-9, "{est:?}");
    assert_eq!(typical_cores(&[], &build(), &s), None);
}

#[test]
fn a_reserve_booking_probes_one_core_up_only_when_the_newest_run_filled_it() {
    let s = Settings::default();
    // Oldest first, as history is written.
    let told = |cores: f64, told: Option<u32>| Run {
        mean_cores: Some(cores),
        told_cores: told,
        ..run(&build(), 60, 0, G)
    };

    // A parallel job pushed down to 4 by a contended run, then told 4 and
    // filling them: the next booking is 5, not the mean.
    let runs = vec![told(8.0, None), told(3.0, None), told(3.9, Some(4))];
    let est = typical_cores(&runs, &build(), &s).unwrap();
    assert_eq!(est.probe, Some(5), "{est:?}");
    assert_eq!(est.cores, 5.0);
    assert_eq!(est.runs, 3, "a held run still counts in the mean");

    // Only the newest run matters: an older held run never probes.
    let runs = vec![told(3.9, Some(4)), told(3.0, Some(4))];
    let est = typical_cores(&runs, &build(), &s).unwrap();
    assert_eq!(est.probe, None, "{est:?}");
    assert!((est.cores - 3.45).abs() < 1e-9, "{est:?}");

    // Serial phases: mean well under what it was told never probes.
    let runs = vec![told(2.0, Some(4)), told(2.0, Some(4))];
    let est = typical_cores(&runs, &build(), &s).unwrap();
    assert_eq!((est.probe, est.cores), (None, 2.0));

    // N+1 not above the mean: no probe reported.
    let runs = vec![told(12.0, None), told(3.8, Some(4))];
    let est = typical_cores(&runs, &build(), &s).unwrap();
    assert_eq!(est.probe, None, "{est:?}");
    assert!((est.cores - 7.9).abs() < 1e-9, "{est:?}");

    // A record from an older copy (no told_cores) never probes.
    let runs = vec![told(4.0, None)];
    assert_eq!(typical_cores(&runs, &build(), &s).unwrap().probe, None);
}
