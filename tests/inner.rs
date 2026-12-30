//! What the connection of the tests does.

use iocheck::Inner;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::Result;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Event {
    /// If it woke the task before it returned.
    Pending(bool),
    Bytes(usize),
    Done,
    Failed,
}

struct Spy<'a> {
    inner: Inner,
    runs: &'a RefCell<Vec<Vec<Event>>>,
}

impl<'a> Spy<'a> {
    fn new(inner: Inner, runs: &'a RefCell<Vec<Vec<Event>>>) -> Self {
        runs.borrow_mut().push(Vec::new());
        Self { inner, runs }
    }

    fn call<T>(
        &mut self,
        cx: &Context<'_>,
        call: impl FnOnce(Pin<&mut Inner>, &mut Context<'_>) -> Poll<Result<T>>,
        event: impl FnOnce(&T) -> Event,
    ) -> Poll<Result<T>> {
        let flag = Arc::new(Flag(cx.waker().clone(), AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&flag));
        let result = call(Pin::new(&mut self.inner), &mut Context::from_waker(&waker));
        let event = match &result {
            Poll::Pending => Event::Pending(flag.1.load(Ordering::SeqCst)),
            Poll::Ready(Ok(value)) => event(value),
            Poll::Ready(Err(_)) => Event::Failed,
        };
        self.runs.borrow_mut().last_mut().unwrap().push(event);
        result
    }
}

struct Flag(Waker, AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.1.store(true, Ordering::SeqCst);
        self.0.wake_by_ref();
    }
}

impl AsyncRead for Spy<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let before = buffer.filled().len();
        let mut count = 0;
        let read = |inner: Pin<&mut Inner>, cx: &mut Context<'_>| {
            let result = inner.poll_read(cx, buffer);
            count = buffer.filled().len() - before;
            result.map_ok(|()| count)
        };
        self.call(cx, read, |&count| Event::Bytes(count))
            .map_ok(|_| ())
    }
}

impl AsyncWrite for Spy<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        self.call(
            cx,
            |inner, cx| inner.poll_write(cx, data),
            |&count| Event::Bytes(count),
        )
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        self.call(cx, AsyncWrite::poll_flush, |()| Event::Done)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        self.call(cx, AsyncWrite::poll_shutdown, |()| Event::Done)
    }
}

fn bytes(event: &Event) -> usize {
    if let Event::Bytes(count) = event {
        *count
    } else {
        0
    }
}

/// How many bytes there were before the error.
fn before_error(runs: &[Vec<Event>]) -> HashSet<usize> {
    let failed = runs.iter().filter(|run| run.contains(&Event::Failed));
    failed.map(|run| run.iter().map(bytes).sum()).collect()
}

#[test]
fn a_connection_that_is_read() {
    let runs = RefCell::default();
    iocheck::reader_with([7; 100], [7; 100], |inner| Spy::new(inner, &runs)).assert();
    let runs = runs.into_inner();
    let events: HashSet<_> = runs.iter().flatten().copied().collect();
    assert!(events.contains(&Event::Pending(true)) && events.contains(&Event::Pending(false)));
    assert!(
        (0..=7)
            .chain([100])
            .all(|count| events.contains(&Event::Bytes(count)))
    );
    assert!(events.len() > 30, "{events:?}");
    assert_eq!(before_error(&runs), HashSet::from([0, 1, 50, 99, 100]));
    // After the end it does not wait.
    for run in runs
        .iter()
        .filter(|run| run.iter().map(bytes).sum::<usize>() == 100)
    {
        let last = run
            .iter()
            .rev()
            .take_while(|event| **event == Event::Bytes(0))
            .count();
        assert!(last >= 3 || run.contains(&Event::Failed), "{run:?}");
    }
}

#[test]
fn a_connection_that_is_written() {
    let runs = RefCell::default();
    iocheck::writer(|inner| Spy::new(inner, &runs)).assert();
    let runs = runs.into_inner();
    let events: HashSet<_> = runs.iter().flatten().copied().collect();
    assert!(events.contains(&Event::Pending(true)) && events.contains(&Event::Pending(false)));
    assert!(
        (0..=30)
            .chain([100, 20_000])
            .all(|count| events.contains(&Event::Bytes(count)))
    );
    let before = before_error(&runs);
    assert!(
        [0, 1, 50, 99, 100, 10_000, 19_999, 20_000]
            .iter()
            .all(|count| before.contains(count))
    );
}

/// It wraps a connection that has failed.
struct Again(Inner);

impl AsyncWrite for Again {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let result = Pin::new(&mut self.0).poll_flush(cx);
        if let Poll::Ready(Err(_)) = result {
            for _ in 0..10 {
                assert!(matches!(
                    Pin::new(&mut self.0).poll_flush(cx),
                    Poll::Ready(Err(_))
                ));
                assert!(matches!(
                    Pin::new(&mut self.0).poll_shutdown(cx),
                    Poll::Ready(Err(_))
                ));
                assert!(matches!(
                    Pin::new(&mut self.0).poll_write(cx, b"a"),
                    Poll::Ready(Err(_))
                ));
            }
        }
        result
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let result = Pin::new(&mut self.0).poll_shutdown(cx);
        if let Poll::Ready(Ok(())) = result {
            assert!(matches!(
                Pin::new(&mut self.0).poll_shutdown(cx),
                Poll::Ready(Ok(()))
            ));
            assert!(matches!(
                Pin::new(&mut self.0).poll_write(cx, b"a"),
                Poll::Ready(Err(_))
            ));
        }
        result
    }
}

#[test]
fn it_stays_as_it_is_after_an_error_or_the_shutdown() {
    iocheck::writer(Again).assert();
}
