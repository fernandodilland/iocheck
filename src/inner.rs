//! The connection for the tests.

use crate::plan::{Fail, Plan, Random};
use std::fmt;
use std::io::{Error, Result};
use std::panic::resume_unwind;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker, ready};
use std::thread::{Thread, current};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Who waits: the task that reads or the one that writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Read,
    Write,
}

/// How many calls in a row can give or take nothing. After them, it stops the one that calls.
const MOST_IDLE: usize = 100_000;

/// How many bytes it takes: these ones, and more for each byte of the input and for each call that took
/// some. A format can make them much longer, but one that sends the same again and again does not end.
const MOST_WRITTEN: usize = 1 << 20;
const MOST_FOR_A_BYTE: usize = 100;
const MOST_FOR_A_CALL: usize = 1 << 16;

/// What it stops it with, which is not a panic with a message. It says why.
pub(crate) struct Stuck(pub(crate) String);

/// If a side has to wait.
#[derive(Debug)]
enum Pause {
    /// The next call decides if there is one.
    Free,
    Waiting(Option<Waker>),
    /// It ended, and the next call does something.
    Ended,
}

#[derive(Debug)]
struct State {
    plan: Plan,
    random: Random,
    /// What is left to read.
    unread: Vec<u8>,
    read: usize,
    written: Vec<u8>,
    /// How many calls to the writer took bytes.
    calls: usize,
    /// If there are bytes that were written after the last flush.
    is_unflushed: bool,
    /// If the end was given, and if it was shut down.
    is_over: [bool; 2],
    has_failed: bool,
    /// How many calls in a row gave or took nothing.
    idle: usize,
    pauses: [Pause; 2],
    /// The one that ends the pauses.
    thread: Thread,
}

/// The connection that yours has to wrap. It gives and takes the bytes in pieces and with pauses, and
/// sometimes it fails.
///
/// After an error it always returns it, and after the end or the shutdown it does not wait.
pub struct Inner {
    state: Arc<Mutex<State>>,
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inner").finish_non_exhaustive()
    }
}

pub(crate) const BOTH: &[Side; 2] = &[Side::Read, Side::Write];

/// The other end of an [`Inner`].
#[derive(Debug, Clone)]
pub(crate) struct Remote {
    state: Arc<Mutex<State>>,
}

pub(crate) fn connection(plan: &Plan, unread: &[u8]) -> (Inner, Remote) {
    let state = Arc::new(Mutex::new(State {
        plan: plan.clone(),
        random: Random(plan.seed),
        unread: unread.to_vec(),
        read: 0,
        written: Vec::new(),
        calls: 0,
        is_unflushed: false,
        is_over: [false; 2],
        has_failed: false,
        idle: 0,
        pauses: [Pause::Free, Pause::Free],
        thread: current(),
    }));
    let remote = Remote {
        state: Arc::clone(&state),
    };
    (Inner { state }, remote)
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Remote {
    /// Ends the pause of a side. Returns if there was one.
    pub(crate) fn release(&self, side: Side) -> bool {
        let waker = match &mut lock(&self.state).pauses[side as usize] {
            pause @ Pause::Waiting(_) => std::mem::replace(pause, Pause::Ended),
            _ => return false,
        };
        if let Pause::Waiting(Some(waker)) = waker {
            waker.wake();
        }
        true
    }

    pub(crate) fn with_written<T>(&self, look: impl FnOnce(&[u8]) -> T) -> T {
        look(&lock(&self.state).written)
    }

    pub(crate) fn is_unflushed(&self) -> bool {
        lock(&self.state).is_unflushed
    }

    pub(crate) fn is_shut_down(&self) -> bool {
        lock(&self.state).is_over[Side::Write as usize]
    }

    /// How many bytes it gave and took.
    pub(crate) fn moved(&self) -> usize {
        let state = lock(&self.state);
        state.read + state.written.len()
    }

    /// The writer took bytes, so more of them can arrive.
    pub(crate) fn took(&self) {
        lock(&self.state).calls += 1;
    }

    pub(crate) fn has_failed(&self) -> bool {
        lock(&self.state).has_failed
    }
}

impl State {
    /// At the start of each call.
    fn poll_pause(&mut self, side: Side, cx: &Context<'_>) -> Poll<()> {
        self.idle += 1;
        if self.idle > MOST_IDLE {
            self.idle = 0;
            let why = "it calls the connection again and again".to_owned();
            resume_unwind(Box::new(Stuck(why)));
        }
        // After the end or an error there is nothing to wait for.
        if self.has_failed || self.is_over[side as usize] {
            return Poll::Ready(());
        }
        let is_new = matches!(self.pauses[side as usize], Pause::Free)
            && self.plan.is_rough
            && self.random.one_in(2);
        let pause = &mut self.pauses[side as usize];
        match pause {
            Pause::Waiting(waker) => *waker = Some(cx.waker().clone()),
            Pause::Free if is_new => *pause = Pause::Waiting(Some(cx.waker().clone())),
            Pause::Free | Pause::Ended => {
                *pause = Pause::Free;
                return Poll::Ready(());
            }
        }
        // Some connections are ready before the call ends.
        if self.random.one_in(4) {
            *pause = Pause::Ended;
            cx.waker().wake_by_ref();
        }
        // The call can be from another thread.
        self.thread.unpark();
        Poll::Pending
    }

    /// After the first error, it always fails.
    fn check(&mut self, fails: bool) -> Result<()> {
        self.has_failed |= fails;
        if self.has_failed {
            return Err(Error::other("the connection failed on purpose"));
        }
        Ok(())
    }

    /// How many bytes it gives or takes, if there are these ones and these ones were before.
    fn size(&mut self, available: usize, before: usize) -> usize {
        let mut size = available.min(self.plan.piece);
        if let Some(Fail::After(at)) = self.plan.fail {
            size = size.min(at.saturating_sub(before));
        }
        if self.plan.is_rough && size > 0 {
            1 + self.random.below(size)
        } else {
            size
        }
    }

    fn fails_after(&self, bytes: usize) -> bool {
        matches!(self.plan.fail, Some(Fail::After(at)) if bytes >= at)
    }
}

impl AsyncRead for Inner {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let state = &mut *lock(&self.state);
        ready!(state.poll_pause(Side::Read, cx));
        if buffer.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        state.check(state.fails_after(state.read))?;
        let available = (state.unread.len() - state.read).min(buffer.remaining());
        let size = state.size(available, state.read);
        buffer.put_slice(&state.unread[state.read..state.read + size]);
        state.read += size;
        state.is_over[Side::Read as usize] = size == 0;
        state.idle = if size > 0 { 0 } else { state.idle };
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Inner {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<Result<usize>> {
        let state = &mut *lock(&self.state);
        ready!(state.poll_pause(Side::Write, cx));
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if state.is_over[Side::Write as usize] {
            return Poll::Ready(Err(Error::other("the connection was shut down before")));
        }
        state.check(state.fails_after(state.written.len()))?;
        let size = state.size(data.len(), state.written.len());
        let most = MOST_FOR_A_BYTE * state.plan.length + MOST_FOR_A_CALL * state.calls;
        let most = MOST_WRITTEN + most;
        if state.written.len() + size > most {
            let why = format!("the connection received more than {most} bytes");
            resume_unwind(Box::new(Stuck(why)));
        }
        state.written.extend_from_slice(&data[..size]);
        state.is_unflushed = true;
        state.idle = 0;
        Poll::Ready(Ok(size))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let state = &mut *lock(&self.state);
        ready!(state.poll_pause(Side::Write, cx));
        state.check(state.plan.fail == Some(Fail::Flush))?;
        state.is_unflushed = false;
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let state = &mut *lock(&self.state);
        ready!(state.poll_pause(Side::Write, cx));
        state.check(state.plan.fail == Some(Fail::Shutdown))?;
        state.is_unflushed = false;
        state.is_over[Side::Write as usize] = true;
        Poll::Ready(Ok(()))
    }
}
