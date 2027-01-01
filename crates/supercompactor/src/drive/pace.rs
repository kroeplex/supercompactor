//! How fast `drive` goes: when it ends, how many model calls it makes at once, and how long it
//! waits after a failure.

use std::collections::VecDeque;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::time::Duration;

use crate::clock;

/// The longest that anything sleeps before it looks at the time again, as the computer may have
/// been asleep meanwhile.
const STEP: Duration = Duration::from_secs(1);

/// What `mutex` holds. What another thread left of it when it panicked is still right.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How far `drive` is with ending.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Stage {
    #[default]
    Running,

    /// No more calls are made, and those that are running can go on until this time.
    Ending(Duration),

    /// Nothing is waited for any more.
    Over,
}

/// Whether `drive` was asked to end, for all of its threads.
#[derive(Debug)]
pub struct Shutdown {
    /// How long a call may still take once it's asked.
    patience: Duration,

    stage: Mutex<Stage>,
    asked: Condvar,
}

impl Shutdown {
    pub fn new(patience: Duration) -> Self {
        Self {
            patience,
            stage: Mutex::default(),
            asked: Condvar::new(),
        }
    }

    /// Asks it to end. The second time, it waits for no call any more.
    pub fn ask(&self) {
        let mut stage = lock(&self.stage);

        *stage = match *stage {
            Stage::Running => Stage::Ending(clock::now() + self.patience),
            Stage::Ending(_) | Stage::Over => Stage::Over,
        };

        self.asked.notify_all();
    }

    pub fn is_asked(&self) -> bool {
        *lock(&self.stage) != Stage::Running
    }

    /// Whether the calls that are still running have to end.
    pub fn is_over(&self) -> bool {
        match *lock(&self.stage) {
            Stage::Running => false,
            Stage::Ending(deadline) => clock::now() >= deadline,
            Stage::Over => true,
        }
    }

    /// Sleeps for this long, or until it's asked to end.
    pub fn sleep(&self, time: Duration) {
        let deadline = clock::now() + time;
        let mut stage = lock(&self.stage);

        while *stage == Stage::Running
            && let Some(left) = deadline.checked_sub(clock::now())
            && !left.is_zero()
        {
            stage = self
                .asked
                .wait_timeout(stage, left.min(STEP))
                .map_or_else(|error| error.into_inner().0, |(stage, _)| stage);
        }
    }
}

/// How long to wait after each failure in a row.
#[derive(Clone, Debug)]
pub struct Backoff {
    first: Duration,
    longest: Duration,
    failures: u32,
}

impl Backoff {
    pub fn new(first: Duration, longest: Duration) -> Self {
        Self {
            first,
            longest,
            failures: 0,
        }
    }

    /// The next wait, which is twice as long as the one before, up to the longest.
    pub fn take_delay(&mut self) -> Duration {
        let factor = 2_u32.saturating_pow(self.failures);
        self.failures = self.failures.saturating_add(1);

        self.first.saturating_mul(factor).min(self.longest)
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

/// What's known of the account that all calls use.
#[derive(Debug)]
struct Account {
    backoff: Backoff,

    /// When calls can be made again, after it failed.
    again: Duration,
}

/// Who's waiting to make a call.
#[derive(Debug)]
struct Line {
    /// How many more calls can be made at once.
    free: usize,

    /// The tickets of those that wait, the first one in front.
    waiting: VecDeque<u64>,
    next_ticket: u64,
}

/// The model calls of all subjects: only so many at once, and none for a while after one that
/// failed for the account's sake.
#[derive(Debug)]
pub struct Calls {
    line: Mutex<Line>,
    moved: Condvar,
    account: Mutex<Account>,
}

/// The right to make a model call, until it's dropped.
#[derive(Debug)]
pub struct Turn<'a>(&'a Calls);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.0.line).free += 1;
        self.0.moved.notify_all();
    }
}

impl Calls {
    /// Calls of which `most` can be made at once. `backoff` is how long all of them wait after
    /// the account failed.
    pub fn new(most: usize, backoff: Backoff) -> Self {
        Self {
            line: Mutex::new(Line {
                free: most,
                waiting: VecDeque::new(),
                next_ticket: 0,
            }),
            moved: Condvar::new(),
            account: Mutex::new(Account {
                backoff,
                again: Duration::ZERO,
            }),
        }
    }

    /// Waits in line for a place among the calls.
    fn stand_in_line(&self, is_over: &impl Fn() -> bool) -> Option<Turn<'_>> {
        let mut line = lock(&self.line);
        let ticket = line.next_ticket;
        line.next_ticket += 1;
        line.waiting.push_back(ticket);

        let is_next = |line: &Line| line.free > 0 && line.waiting.front() == Some(&ticket);

        while !is_over() && !is_next(&line) {
            line = self
                .moved
                .wait_timeout(line, STEP)
                .map_or_else(|error| error.into_inner().0, |(line, _)| line);
        }

        // It may not be over any more.
        let has_turn = is_next(&line);
        line.waiting.retain(|waiting| *waiting != ticket);

        let turn = has_turn.then(|| {
            line.free -= 1;

            Turn(self)
        });

        // Whoever is next may not have to wait.
        self.moved.notify_all();

        turn
    }

    /// Waits for the turn to make a call, and for the account to have recovered. Those that
    /// asked first come first. Gives `None` once `is_over` says so.
    pub fn wait_for_turn(&self, is_over: impl Fn() -> bool) -> Option<Turn<'_>> {
        let turn = self.stand_in_line(&is_over)?;

        while !is_over()
            && let Some(left) = lock(&self.account).again.checked_sub(clock::now())
            && !left.is_zero()
        {
            std::thread::sleep(left.min(STEP));
        }

        (!is_over()).then_some(turn)
    }

    /// Takes in that the account failed, so that no call is made for a while. During such a
    /// while, it's still the same trouble, so it gets no longer.
    pub fn pause(&self) {
        let mut account = lock(&self.account);

        if account.again <= clock::now() {
            account.again = clock::now() + account.backoff.take_delay();
        }
    }

    /// Takes in that a call went through.
    pub fn resume(&self) {
        lock(&self.account).backoff.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    const SHORT: Duration = Duration::from_millis(50);
    const LONG: Duration = Duration::from_secs(60);

    fn calls(most: usize, first: Duration) -> Calls {
        Calls::new(most, Backoff::new(first, LONG))
    }

    #[test]
    fn backoff_doubles_up_to_the_longest() {
        let mut backoff = Backoff::new(Duration::from_secs(30), Duration::from_secs(100));
        let waits: Vec<u64> = (0..40).map(|_| backoff.take_delay().as_secs()).collect();

        assert_eq!(waits[..4], [30, 60, 100, 100]);
        assert_eq!(waits[39], 100);

        backoff.reset();

        assert_eq!(backoff.take_delay().as_secs(), 30);
    }

    #[test]
    fn shutdown_lets_calls_go_on_for_a_while_unless_its_asked_twice() {
        let shutdown = Shutdown::new(SHORT);

        assert!(!shutdown.is_asked() && !shutdown.is_over());

        shutdown.ask();

        assert!(shutdown.is_asked() && !shutdown.is_over());

        std::thread::sleep(SHORT);

        assert!(shutdown.is_over());

        let twice = Shutdown::new(LONG);
        twice.ask();
        twice.ask();

        assert!(twice.is_over());
    }

    #[test]
    fn sleep_ends_once_its_asked() {
        let shutdown = Shutdown::new(LONG);
        let before = clock::now();
        shutdown.sleep(SHORT);

        assert!(clock::now() - before >= SHORT);

        std::thread::scope(|scope| {
            let sleeper = scope.spawn(|| shutdown.sleep(LONG));
            std::thread::sleep(SHORT);
            shutdown.ask();
            sleeper.join().unwrap();
        });

        assert!(clock::now() - before < LONG);
    }

    #[test]
    fn wait_for_turn_lets_only_so_many_call_in_the_order_they_came() {
        let calls = calls(2, SHORT);
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let order = Mutex::new(Vec::new());

        std::thread::scope(|scope| {
            for number in 0..6 {
                let (calls, running, most, order) = (&calls, &running, &most, &order);

                scope.spawn(move || {
                    let _turn = calls.wait_for_turn(|| false).unwrap();
                    lock(order).push(number);
                    most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(SHORT);
                    running.fetch_sub(1, Ordering::SeqCst);
                });
                std::thread::sleep(SHORT / 10);
            }
        });

        assert_eq!(most.into_inner(), 2);
        assert_eq!(*lock(&order), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn wait_for_turn_waits_for_the_account() {
        let calls = calls(1, SHORT);
        let waited = || {
            let before = clock::now();
            drop(calls.wait_for_turn(|| false).unwrap());

            clock::now() - before
        };

        assert!(waited() < SHORT);

        // The second one is during the first pause, and so changes nothing.
        calls.pause();
        calls.pause();

        let first = waited();
        assert!(first >= SHORT * 9 / 10 && first < SHORT * 2, "{first:?}");

        calls.pause();
        assert!(waited() >= SHORT * 2 * 9 / 10);

        calls.resume();
        calls.pause();
        assert!(waited() < SHORT * 2);
    }

    #[test]
    fn wait_for_turn_gives_none_that_isnt_free_if_its_over_only_for_a_moment() {
        let calls = calls(1, SHORT);
        let _turn = calls.wait_for_turn(|| false).unwrap();
        let asked = AtomicUsize::new(0);

        assert!(
            calls
                .wait_for_turn(|| asked.fetch_add(1, Ordering::Relaxed) == 0)
                .is_none()
        );
    }

    #[test]
    fn wait_for_turn_gives_up_once_its_asked_to_end() {
        let (calls, shutdown) = (calls(1, LONG), Shutdown::new(LONG));
        let turn = calls.wait_for_turn(|| false).unwrap();

        std::thread::scope(|scope| {
            let in_line = scope.spawn(|| calls.wait_for_turn(|| shutdown.is_asked()).is_none());
            std::thread::sleep(SHORT);
            shutdown.ask();

            assert!(in_line.join().unwrap());
        });

        drop(turn);

        assert_eq!(lock(&calls.line).free, 1);
        assert!(lock(&calls.line).waiting.is_empty());
    }
}
