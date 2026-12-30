//! A task that calls what is checked, and knows if it can wake up.

use crate::inner::{Remote, Side, Stuck};
use crate::report::{Kind, Problem};
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering, fence};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{Thread, current, park_timeout, sleep};
use std::time::{Duration, Instant};
use tokio::task::unconstrained;

/// How long it waits for a waker that someone has, such as a timer or another task.
const WAIT: Duration = Duration::from_secs(5);

/// The waker of one call.
#[derive(Debug)]
pub(crate) struct Signal {
    name: &'static str,
    is_woken: AtomicBool,
    thread: Thread,
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.is_woken.store(true, Ordering::SeqCst);
        self.thread.unpark();
    }
}

/// What a call did.
#[derive(Debug)]
pub(crate) enum Step<T> {
    Ready(T),
    Pending(Arc<Signal>),
}

/// Calls a method with a new waker, which is the one that has to be woken: a future can move to another
/// task between two calls.
pub(crate) fn call<T>(
    name: &'static str,
    call: impl FnMut(&mut Context<'_>) -> Poll<T>,
) -> Result<Step<T>, Problem> {
    let signal = Arc::new(Signal {
        name,
        is_woken: AtomicBool::new(false),
        thread: current(),
    });
    let waker = Waker::from(Arc::clone(&signal));
    let mut context = Context::from_waker(&waker);
    // In a task, tokio returns `Pending` after some calls, so that the others can run. Here it would do
    // it forever, because the task does not end.
    let call = unconstrained(poll_fn(call));
    match catch_unwind(AssertUnwindSafe(|| pin!(call).poll(&mut context))) {
        Ok(Poll::Ready(value)) => Ok(Step::Ready(value)),
        Ok(Poll::Pending) => {
            drop(waker);
            Ok(Step::Pending(signal))
        }
        Err(panic) => {
            if let Some(Stuck(why)) = panic.downcast_ref() {
                let message = format!("{name} does not end: {why}");
                return Err(Problem::new(Kind::Endless, message));
            }
            let text = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("without a message");
            Err(Problem::new(
                Kind::Panic,
                format!("{name} panicked: {text}"),
            ))
        }
    }
}

impl Signal {
    fn is_woken(&self) -> bool {
        self.is_woken.load(Ordering::SeqCst)
    }

    /// If it is not woken and nobody can do it.
    fn is_lost(self: &Arc<Self>) -> bool {
        // The count is first: if another thread leaves it now, it woke it before.
        let is_alone = Arc::strong_count(self) == 1;
        fence(Ordering::Acquire);
        is_alone && !self.is_woken()
    }

    /// Waits until the task is awake, and ends the pauses of these sides, in order. The second one is only
    /// for a task that still sleeps.
    pub(crate) fn wait(self: &Arc<Self>, remote: &Remote, sides: &[Side]) -> Result<(), Problem> {
        let name = self.name;
        if self.is_lost() {
            let message =
                format!("{name} returned Pending, and it did not keep the waker or wake it");
            return Err(Problem::new(Kind::LostWaker, message));
        }
        let start = Instant::now();
        let mut was_paused = false;
        while !self.is_woken() {
            for side in sides {
                if !self.is_woken() {
                    was_paused |= remote.release(*side);
                }
            }
            let left = WAIT.saturating_sub(start.elapsed());
            if self.is_woken() {
                break;
            }
            if left.is_zero() || self.is_lost() {
                let why = if was_paused {
                    "the connection was ready later, but the waker of that call was not woken"
                        .to_owned()
                } else {
                    format!("nobody woke the task in {} seconds", WAIT.as_secs())
                };
                return Err(Problem::new(
                    Kind::NoWake,
                    format!("{name} returned Pending, and {why}"),
                ));
            }
            // The waker and a new pause of the connection end this.
            park_timeout(left);
        }
        Ok(())
    }
}

/// After these calls in a row that do nothing, it waits. A pause is one of them, and there are fewer than
/// two for each time that the connection gives or takes bytes.
const MOST_IDLE: usize = 4_000;

/// How long it waits before it says that it does not end.
const SLOW: Duration = Duration::from_secs(1);

/// Counts the calls that do nothing.
#[derive(Debug, Default)]
pub(crate) struct Idle {
    calls: usize,
    /// How many bytes the connection had moved.
    moved: usize,
    slow_since: Option<Instant>,
}

impl Idle {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// A call did nothing. If the connection moved bytes after the last one, it is not the same as before.
    pub(crate) fn count(&mut self, name: &str, remote: &Remote) -> Result<(), Problem> {
        let moved = remote.moved();
        if moved != self.moved {
            self.reset();
            self.moved = moved;
        }
        self.calls += 1;
        if self.calls <= MOST_IDLE {
            return Ok(());
        }
        if self.slow_since.get_or_insert_with(Instant::now).elapsed() > SLOW {
            let message = format!(
                "{name} was called more than {MOST_IDLE} times in a row, and it did nothing"
            );
            return Err(Problem::new(Kind::Endless, message));
        }
        // If another thread stops while it wakes the task, a channel of tokio wakes it again in each call
        // until the thread continues.
        sleep(Duration::from_millis(1));
        Ok(())
    }
}
