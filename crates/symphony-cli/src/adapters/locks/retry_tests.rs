//! A scripted wake controls elapsed time independently of the UTC clock.
#![allow(clippy::expect_used, reason = "fixed UTC test fixtures must parse")]

use std::cell::Cell;
use std::io;
use std::rc::Rc;
use std::time::Duration;

use symphony_core::ports::ClockPort;

use super::{LockError, LockWait, retry_claim};
use crate::adapters::ClockAdapter;

struct ManualWait {
    elapsed: Rc<Cell<Duration>>,
    wakes: std::vec::IntoIter<Duration>,
    waits: Vec<Duration>,
    wall: ClockAdapter,
}

impl ManualWait {
    fn new(wake_at: Option<Duration>) -> Self {
        Self {
            elapsed: Rc::default(),
            wakes: Vec::from_iter(wake_at).into_iter(),
            waits: Vec::new(),
            wall: ClockAdapter::from_override("60").expect("fixed UTC"),
        }
    }
}

impl LockWait for ManualWait {
    fn now(&self) -> Duration {
        self.elapsed.get()
    }

    fn wait(&mut self, duration: Duration) -> io::Result<()> {
        assert!(self.waits.len() < 3, "unexpected retry loop");
        self.waits.push(duration);
        self.wall = ClockAdapter::from_override("0").expect("rewind UTC");
        self.elapsed
            .set(self.wakes.next().ok_or(io::ErrorKind::Interrupted)?);
        Ok(())
    }
}

fn refusal() -> LockError {
    LockError::Refused {
        keys: vec![String::from("a")],
        status: Some(1),
        stderr: String::from("busy"),
    }
}

const LIMIT: Duration = Duration::from_millis(12);

#[test]
fn rewind_and_early_wake_allow_one_retry_before_deadline() {
    let mut clock = ManualWait::new(Some(LIMIT.saturating_sub(Duration::from_nanos(1))));
    let mut calls = 0;
    let result = retry_claim(&mut clock, LIMIT, || {
        calls += 1;
        if calls == 1 { Err(refusal()) } else { Ok(()) }
    });
    assert!(result.is_ok());
    assert_eq!(calls, 2);
    assert_eq!(clock.waits, [LIMIT]);
    assert_eq!(clock.wall.now_iso_utc(), "1970-01-01T00:00:00Z");
    assert_eq!(ClockPort::commit_date(&clock.wall), "0 +0000");
}

#[test]
fn deadline_is_exclusive_even_when_wall_time_rewinds() {
    for wake in [LIMIT, LIMIT + Duration::from_nanos(1)] {
        let mut clock = ManualWait::new(Some(wake));
        let mut calls = 0;
        let result = retry_claim(&mut clock, LIMIT, || {
            calls += 1;
            Err::<(), _>(refusal())
        });
        assert!(matches!(result, Err(LockError::Refused { stderr, .. }) if stderr == "busy"));
        assert_eq!(calls, 1);
        assert_eq!(clock.waits, [LIMIT]);
    }
}

#[test]
fn cancellation_stops_before_next_claim() {
    let mut clock = ManualWait::new(None);
    let mut calls = 0;
    let result = retry_claim(&mut clock, Duration::from_secs(30), || {
        calls += 1;
        Err::<(), _>(refusal())
    });
    assert!(
        matches!(result, Err(LockError::Io { source, .. }) if source.kind() == io::ErrorKind::Interrupted)
    );
    assert_eq!(calls, 1);
    assert_eq!(clock.waits, [Duration::from_millis(50)]);
}

#[test]
fn zero_wait_keeps_one_immediate_attempt() {
    let mut clock = ManualWait::new(None);
    let mut calls = 0;
    let result = retry_claim(&mut clock, Duration::ZERO, || {
        calls += 1;
        Err::<(), _>(refusal())
    });
    assert!(matches!(result, Err(LockError::Refused { .. })));
    assert_eq!(calls, 1);
    assert_eq!(clock.waits, Vec::<Duration>::new());
}

#[test]
fn successive_refusals_charge_command_time_to_the_same_budget() {
    let mut clock = ManualWait::new(None);
    clock.wakes = vec![Duration::from_millis(60), Duration::from_millis(100)].into_iter();
    let elapsed = Rc::clone(&clock.elapsed);
    let mut calls = 0;
    let result = retry_claim(&mut clock, Duration::from_millis(100), || {
        calls += 1;
        elapsed.set(elapsed.get() + Duration::from_millis(10));
        Err::<(), _>(refusal())
    });
    assert!(matches!(result, Err(LockError::Refused { .. })));
    assert_eq!(calls, 2);
    // Each claim consumed 10 ms, so after the first 50 ms sleep 30 ms remain.
    assert_eq!(
        clock.waits,
        [Duration::from_millis(50), Duration::from_millis(30)]
    );
}
