//! How long an orphaned job whose root cannot be checked goes on being
//! counted (the `unknown_root_grace_secs` setting).

use std::time::Duration;

use pace::store::{RootVerdict, root_verdict};
use pace::sys::Liveness;

const GRACE: Duration = Duration::from_secs(60);
const NOW: u64 = 10_000_000;

#[test]
fn a_live_root_counts_as_running_even_after_inconclusive_checks() {
    assert_eq!(
        root_verdict(Liveness::Alive, None, NOW, GRACE),
        RootVerdict::Running
    );
    assert_eq!(
        root_verdict(Liveness::Alive, Some(NOW - 600_000), NOW, GRACE),
        RootVerdict::Running
    );
}

#[test]
fn a_dead_root_is_gone_at_once() {
    assert_eq!(
        root_verdict(Liveness::Gone, None, NOW, GRACE),
        RootVerdict::Gone
    );
    assert_eq!(
        root_verdict(Liveness::Gone, Some(NOW), NOW, GRACE),
        RootVerdict::Gone
    );
}

#[test]
fn inconclusive_checks_keep_the_job_counted_until_the_grace_has_passed() {
    let first = root_verdict(Liveness::Unknown, None, NOW, GRACE);
    assert_eq!(first, RootVerdict::FirstUnknown);
    assert_eq!(
        root_verdict(Liveness::Unknown, Some(NOW - 30_000), NOW, GRACE),
        RootVerdict::WithinGrace
    );
    assert_eq!(
        root_verdict(Liveness::Unknown, Some(NOW - 61_000), NOW, GRACE),
        RootVerdict::Gone
    );
}
