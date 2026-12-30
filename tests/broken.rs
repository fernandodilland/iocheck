//! A reader or a writer with each mistake.

use iocheck::{Inner, Kind, Report};
use std::io::{Error, IoSlice, Result};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker, ready};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

fn kinds(report: &Report) -> Vec<Kind> {
    report.errors().iter().map(iocheck::Problem::kind).collect()
}

struct Io<F> {
    inner: Inner,
    buffer: Vec<u8>,
    is_done: bool,
    with: F,
}

type Read = fn(&mut Io<ReadWith>, &mut Context<'_>, &mut ReadBuf<'_>) -> Poll<Result<()>>;
struct ReadWith(Read);

impl AsyncRead for Io<ReadWith> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        (self.with.0)(&mut self, cx, buffer)
    }
}

fn inner<F>(io: &mut Io<F>) -> Pin<&mut Inner> {
    Pin::new(&mut io.inner)
}

fn read(read: Read) -> Vec<Kind> {
    let report = iocheck::reader(|inner| Io {
        inner,
        buffer: Vec::new(),
        is_done: false,
        with: ReadWith(read),
    });
    println!("{report}");
    kinds(&report)
}

#[test]
fn a_reader_that_loses_the_waker() {
    let found =
        read(|io, _, buffer| inner(io).poll_read(&mut Context::from_waker(Waker::noop()), buffer));
    assert_eq!(found, [Kind::LostWaker]);
}

#[test]
fn a_reader_that_hides_an_error() {
    let found = read(|io, cx, buffer| {
        let _ = ready!(inner(io).poll_read(cx, buffer));
        Poll::Ready(Ok(()))
    });
    assert_eq!(found, [Kind::HidesError]);
}

/// It takes more bytes than the ones that fit.
#[test]
fn a_reader_that_loses_what_does_not_fit() {
    let found = read(|io, cx, buffer| {
        let mut bytes = [0; 64];
        let mut own = ReadBuf::new(&mut bytes);
        ready!(inner(io).poll_read(cx, &mut own))?;
        let size = own.filled().len().min(buffer.remaining());
        buffer.put_slice(&own.filled()[..size]);
        Poll::Ready(Ok(()))
    });
    assert_eq!(found, [Kind::DifferentData]);
}

/// It fills the buffer in a loop, and in the middle there is a pause.
#[test]
fn a_reader_that_returns_pending_with_data() {
    let found = read(|io, cx, buffer| {
        loop {
            let before = buffer.filled().len();
            ready!(inner(io).poll_read(cx, buffer))?;
            if buffer.filled().len() == before {
                return Poll::Ready(Ok(()));
            }
        }
    });
    assert_eq!(found, [Kind::PendingWithData]);
}

/// It changes all of the buffer, and not only what is new.
#[test]
fn a_reader_that_changes_what_was_before() {
    let found = read(|io, cx, buffer| {
        ready!(inner(io).poll_read(cx, buffer))?;
        buffer.filled_mut().iter_mut().for_each(|byte| *byte ^= 1);
        Poll::Ready(Ok(()))
    });
    assert_eq!(found, [Kind::TouchedBuffer]);
}

#[test]
fn a_reader_that_continues_after_the_end() {
    let found = read(|io, cx, buffer| {
        let before = buffer.filled().len();
        if !io.is_done {
            ready!(inner(io).poll_read(cx, buffer))?;
            io.is_done = buffer.filled().len() == before && buffer.remaining() > 0;
        } else if buffer.remaining() > 0 {
            buffer.put_slice(b"x");
        }
        Poll::Ready(Ok(()))
    });
    assert_eq!(found, [Kind::AfterEnd]);
}

#[test]
fn a_reader_that_panics() {
    let found = read(|io, cx, buffer| {
        assert!(buffer.remaining() > 0, "full");
        inner(io).poll_read(cx, buffer)
    });
    assert_eq!(found, [Kind::Panic]);
}

#[test]
fn a_reader_that_fails() {
    let found = read(|_, _, _| Poll::Ready(Err(Error::other("no"))));
    assert_eq!(found, [Kind::Error]);
}

/// It wakes the task, but it never does something else.
#[test]
fn a_reader_that_does_not_end() {
    let found = read(|_, cx, _| {
        cx.waker().wake_by_ref();
        Poll::Pending
    });
    assert_eq!(found, [Kind::Endless]);
}

/// It asks for the first four bytes of a message, also when the connection has ended.
#[test]
fn a_reader_that_does_not_return() {
    let found = read(|io, cx, buffer| {
        while io.buffer.len() < 4 {
            let mut bytes = [0; 4];
            let mut own = ReadBuf::new(&mut bytes);
            ready!(inner(io).poll_read(cx, &mut own))?;
            io.buffer.extend_from_slice(own.filled());
        }
        inner(io).poll_read(cx, buffer)
    });
    assert_eq!(found[0], Kind::Endless);
}

/// It stops at the first byte that is wrong.
#[test]
fn a_reader_that_gives_bytes_forever() {
    let found = read(|io, _, buffer| {
        io.buffer.push(0);
        assert!(io.buffer.len() < 100, "it should have stopped");
        buffer.put_slice(&[0][..buffer.remaining().min(1)]);
        Poll::Ready(Ok(()))
    });
    assert_eq!(found, [Kind::DifferentData]);
}

/// It keeps the waker, but when the connection is ready it does not wake it.
#[test]
fn a_reader_that_does_not_wake_the_task() {
    struct Forgets(Mutex<Option<Waker>>);
    impl Wake for Forgets {
        fn wake(self: Arc<Self>) {
            *self.0.lock().unwrap() = None;
        }
    }
    let start = Instant::now();
    let found = read(|io, cx, buffer| {
        let waker = Arc::new(Forgets(Mutex::new(Some(cx.waker().clone())))).into();
        inner(io).poll_read(&mut Context::from_waker(&waker), buffer)
    });
    assert_eq!(found, [Kind::NoWake]);
    // It does not wait, because nobody has the waker.
    assert!(start.elapsed() < Duration::from_secs(4));
}

struct WriteWith {
    write: Write,
    flush: End,
    shutdown: End,
}
type Write = fn(&mut Io<WriteWith>, &mut Context<'_>, &[u8]) -> Poll<Result<usize>>;
type End = fn(&mut Io<WriteWith>, &mut Context<'_>) -> Poll<Result<()>>;

impl AsyncWrite for Io<WriteWith> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        (self.with.write)(&mut self, cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        (self.with.flush)(&mut self, cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        (self.with.shutdown)(&mut self, cx)
    }
}

const WRITE: Write = |io, cx, data| inner(io).poll_write(cx, data);
const FLUSH: End = |io, cx| inner(io).poll_flush(cx);
const SHUTDOWN: End = |io, cx| inner(io).poll_shutdown(cx);

fn write(write: Write, flush: End, shutdown: End) -> Vec<Kind> {
    let report = iocheck::writer(|inner| Io {
        inner,
        buffer: Vec::new(),
        is_done: false,
        with: WriteWith {
            write,
            flush,
            shutdown,
        },
    });
    println!("{report}");
    kinds(&report)
}

#[test]
fn a_right_writer() {
    assert_eq!(write(WRITE, FLUSH, SHUTDOWN), []);
}

/// The usual mistake: it takes the bytes, and it returns `Pending`. The caller gives them again.
const TAKES_AND_WAITS: Write = |io, cx, data| {
    io.buffer.extend_from_slice(data);
    ready!(drain(io, cx))?;
    Poll::Ready(Ok(data.len()))
};

/// Writes what is in the buffer.
fn drain(io: &mut Io<WriteWith>, cx: &mut Context<'_>) -> Poll<Result<()>> {
    while !io.buffer.is_empty() {
        let count = ready!(Pin::new(&mut io.inner).poll_write(cx, &io.buffer))?;
        io.buffer.drain(..count);
    }
    Poll::Ready(Ok(()))
}

const DRAIN_FLUSH: End = |io, cx| {
    ready!(drain(io, cx))?;
    inner(io).poll_flush(cx)
};
const DRAIN_SHUTDOWN: End = |io, cx| {
    ready!(drain(io, cx))?;
    inner(io).poll_shutdown(cx)
};

#[test]
fn a_writer_that_takes_the_bytes_and_returns_pending() {
    let found = write(TAKES_AND_WAITS, DRAIN_FLUSH, DRAIN_SHUTDOWN);
    assert_eq!(found, [Kind::DifferentData, Kind::PendingWithData]);
}

/// The right one: first what there was, and then it takes the new ones.
const BUFFERED: Write = |io, cx, data| {
    ready!(drain(io, cx))?;
    io.buffer.extend_from_slice(data);
    Poll::Ready(Ok(data.len()))
};

#[test]
fn a_writer_with_a_buffer() {
    assert_eq!(write(BUFFERED, DRAIN_FLUSH, DRAIN_SHUTDOWN), []);
    assert_eq!(write(BUFFERED, FLUSH, DRAIN_SHUTDOWN), [Kind::NotFlushed]);
    assert_eq!(write(BUFFERED, DRAIN_FLUSH, SHUTDOWN), [Kind::NotFlushed]);
    assert_eq!(write(BUFFERED, drain, DRAIN_SHUTDOWN), [Kind::NotFlushed]);
    assert_eq!(
        write(BUFFERED, DRAIN_FLUSH, DRAIN_FLUSH),
        [Kind::NotShutDown]
    );
}

/// The other mistake: it says that it took all of them, and the inner one took a part.
#[test]
fn a_writer_that_does_not_look_at_the_count() {
    let found = write(
        |io, cx, data| inner(io).poll_write(cx, data).map_ok(|_| data.len()),
        FLUSH,
        SHUTDOWN,
    );
    assert_eq!(found, [Kind::NotFlushed, Kind::DifferentData]);
}

/// It keeps what it could not write, and the caller comes later with other bytes.
#[test]
fn a_writer_that_remembers_the_bytes_of_before() {
    let found = write(
        |io, cx, data| {
            if io.buffer.is_empty() {
                io.buffer = data.to_vec();
            }
            let size = io.buffer.len();
            ready!(drain(io, cx))?;
            Poll::Ready(Ok(size))
        },
        FLUSH,
        SHUTDOWN,
    );
    let all = [Kind::PendingWithData, Kind::DifferentData, Kind::TooMany];
    assert_eq!(found, all);
}

#[test]
fn a_writer_that_hides_an_error() {
    let hide: End = |io, cx| inner(io).poll_flush(cx).map(|_| Ok(()));
    assert_eq!(write(WRITE, hide, SHUTDOWN), [Kind::HidesError]);
    let hide: End = |io, cx| inner(io).poll_shutdown(cx).map(|_| Ok(()));
    assert_eq!(write(WRITE, FLUSH, hide), [Kind::HidesError]);
}

#[test]
fn a_writer_that_takes_nothing() {
    assert_eq!(
        write(|_, _, _| Poll::Ready(Ok(0)), FLUSH, SHUTDOWN),
        [Kind::Zero]
    );
}

#[test]
fn a_writer_that_says_too_much() {
    let found = write(
        |io, cx, data| inner(io).poll_write(cx, data).map_ok(|count| count + 1),
        FLUSH,
        SHUTDOWN,
    );
    println!("{found:?}");
    assert!(found.contains(&Kind::TooMany));
}

/// They wake the task, but they never do something else.
#[test]
fn a_writer_that_does_not_end() {
    let wait: End = |io, cx| {
        io.buffer.push(0);
        assert!(io.buffer.len() < 20_000, "it should have stopped");
        cx.waker().wake_by_ref();
        Poll::Pending
    };
    let write_wait: Write = |io, cx, _| (io.with.flush)(io, cx).map_ok(|()| 0);
    assert_eq!(write(WRITE, wait, SHUTDOWN), [Kind::Endless]);
    assert_eq!(write(WRITE, FLUSH, wait), [Kind::Endless]);
    assert_eq!(write(write_wait, wait, SHUTDOWN), [Kind::Endless]);
}

/// It only looks at the first part, and it says that it took all of them.
#[test]
fn a_writer_with_a_wrong_vectored_write() {
    struct Vectored(Inner);
    impl AsyncWrite for Vectored {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<Result<usize>> {
            Pin::new(&mut self.0).poll_write(cx, data)
        }
        fn poll_write_vectored(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            parts: &[IoSlice<'_>],
        ) -> Poll<Result<usize>> {
            let all = parts.iter().map(|part| part.len()).sum::<usize>();
            Pin::new(&mut self.0)
                .poll_write(cx, &parts[0])
                .map_ok(|count| count.min(1) * all)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }
    let report = iocheck::writer(Vectored);
    assert!(kinds(&report).contains(&Kind::DifferentData), "{report}");
    assert!(
        report.to_string().contains("poll_write_vectored"),
        "{report}"
    );
}

#[test]
fn a_writer_that_loses_the_waker() {
    let lose: End = |io, _| inner(io).poll_flush(&mut Context::from_waker(Waker::noop()));
    assert_eq!(write(WRITE, lose, SHUTDOWN), [Kind::LostWaker]);
    let lose: End = |io, _| inner(io).poll_shutdown(&mut Context::from_waker(Waker::noop()));
    assert_eq!(write(WRITE, FLUSH, lose), [Kind::LostWaker]);
}

/// A reader and a writer that share the place for the waker: the last one that waits takes the place of
/// the other.
struct Shared<const TWO: bool> {
    inner: Inner,
    places: [Arc<Place>; 2],
}

#[derive(Default)]
struct Place(Mutex<Option<Waker>>);

impl Wake for Place {
    fn wake(self: Arc<Self>) {
        if let Some(waker) = self.0.lock().unwrap().take() {
            waker.wake();
        }
    }
}

impl<const TWO: bool> Shared<TWO> {
    fn new(inner: Inner) -> Self {
        Self {
            inner,
            places: Default::default(),
        }
    }

    fn waker(&self, place: usize, cx: &Context<'_>) -> Waker {
        let place = &self.places[if TWO { place } else { 0 }];
        *place.0.lock().unwrap() = Some(cx.waker().clone());
        Waker::from(Arc::clone(place))
    }
}

impl<const TWO: bool> AsyncRead for Shared<TWO> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let waker = self.waker(0, cx);
        Pin::new(&mut self.inner).poll_read(&mut Context::from_waker(&waker), buffer)
    }
}

impl<const TWO: bool> AsyncWrite for Shared<TWO> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        let waker = self.waker(1, cx);
        Pin::new(&mut self.inner).poll_write(&mut Context::from_waker(&waker), data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let waker = self.waker(1, cx);
        Pin::new(&mut self.inner).poll_flush(&mut Context::from_waker(&waker))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let waker = self.waker(1, cx);
        Pin::new(&mut self.inner).poll_shutdown(&mut Context::from_waker(&waker))
    }
}

/// Alone each one is right.
#[test]
fn a_stream_with_one_place_for_two_wakers() {
    iocheck::reader(Shared::<false>::new).assert();
    iocheck::writer(Shared::<false>::new).assert();
    let report = iocheck::stream(Shared::<false>::new);
    println!("{report}");
    assert_eq!(kinds(&report), [Kind::LostWaker]);
    iocheck::stream(Shared::<true>::new).assert();
}

/// If the one that writes waits, the one that reads says that it is the end.
struct Confused(Inner, bool);

impl AsyncRead for Confused {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        if self.1 {
            Poll::Ready(Ok(()))
        } else {
            Pin::new(&mut self.0).poll_read(cx, buffer)
        }
    }
}

impl AsyncWrite for Confused {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        let result = Pin::new(&mut self.0).poll_write(cx, data);
        self.1 = result.is_pending();
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[test]
fn a_stream_that_confuses_its_two_sides() {
    let make = |inner| Confused(inner, false);
    iocheck::reader(make).assert();
    iocheck::writer(make).assert();
    assert_eq!(kinds(&iocheck::stream(make)), [Kind::DifferentData]);
}

/// To read, it writes before what was waiting. The connection wakes the last one that wrote, or the two.
struct Drains<const TWO: bool> {
    inner: Inner,
    waiting: Vec<u8>,
    wakers: Arc<Wakers>,
}

#[derive(Default)]
struct Wakers(Mutex<[Option<Waker>; 2]>);

impl Wake for Wakers {
    fn wake(self: Arc<Self>) {
        let wakers = std::mem::take(&mut *self.0.lock().unwrap());
        wakers.into_iter().flatten().for_each(Waker::wake);
    }
}

impl<const TWO: bool> Drains<TWO> {
    fn new(inner: Inner) -> Self {
        Self {
            inner,
            waiting: Vec::new(),
            wakers: Arc::default(),
        }
    }

    fn drain(&mut self, cx: &Context<'_>, side: usize) -> Poll<Result<()>> {
        let waker = if TWO {
            self.wakers.0.lock().unwrap()[side] = Some(cx.waker().clone());
            Waker::from(Arc::clone(&self.wakers))
        } else {
            cx.waker().clone()
        };
        let cx = &mut Context::from_waker(&waker);
        while !self.waiting.is_empty() {
            let count = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.waiting))?;
            self.waiting.drain(..count);
        }
        Poll::Ready(Ok(()))
    }
}

impl<const TWO: bool> AsyncRead for Drains<TWO> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        ready!(self.drain(cx, 0))?;
        Pin::new(&mut self.inner).poll_read(cx, buffer)
    }
}

impl<const TWO: bool> AsyncWrite for Drains<TWO> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        ready!(self.drain(cx, 1))?;
        self.waiting.extend_from_slice(data);
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        ready!(self.drain(cx, 1))?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        ready!(self.drain(cx, 1))?;
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[test]
fn a_stream_that_writes_to_read() {
    iocheck::stream(Drains::<true>::new).assert();
    let report = iocheck::stream(Drains::<false>::new);
    assert_eq!(kinds(&report), [Kind::LostWaker]);
}

/// It sends the bytes again from the first one after each pause, or without pauses and without end.
struct Repeats<const PAUSES: bool> {
    inner: Inner,
    waiting: Vec<u8>,
}

impl<const PAUSES: bool> Repeats<PAUSES> {
    fn new(inner: Inner) -> Self {
        Self {
            inner,
            waiting: Vec::new(),
        }
    }

    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let mut at = 0;
        while at < self.waiting.len() {
            let count = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.waiting[at..]))?;
            at += if PAUSES { count } else { 0 };
        }
        self.waiting.clear();
        Poll::Ready(Ok(()))
    }
}

impl<const PAUSES: bool> AsyncWrite for Repeats<PAUSES> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        self.waiting.extend_from_slice(data);
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        ready!(self.drain(cx))?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        ready!(self.drain(cx))?;
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[test]
fn a_writer_that_repeats_the_bytes() {
    let report = iocheck::writer(Repeats::<true>::new);
    assert_eq!(kinds(&report), [Kind::DifferentData, Kind::Endless]);
    let report = iocheck::writer_with(Repeats::<true>::new, <[u8]>::to_vec);
    assert_eq!(kinds(&report), [Kind::DifferentData, Kind::Endless]);
    let report = iocheck::writer(Repeats::<false>::new);
    assert_eq!(kinds(&report), [Kind::Endless]);
    let text = "poll_flush does not end: the connection received more than 1114212 bytes";
    assert!(report.errors()[0].to_string().starts_with(text), "{report}");
}

/// It keeps the bytes of a call that returned `Pending`, and the next one is with the same bytes: what
/// waits grows in each call.
struct Keeps(Inner, Vec<u8>);

impl Keeps {
    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        while !self.1.is_empty() {
            let count = ready!(Pin::new(&mut self.0).poll_write(cx, &self.1))?;
            self.1.drain(..count);
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Keeps {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        self.1.extend_from_slice(data);
        ready!(self.drain(cx))?;
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        ready!(self.drain(cx))?;
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        ready!(self.drain(cx))?;
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[test]
fn a_writer_that_keeps_the_bytes_of_each_call() {
    let report = iocheck::writer_with(|inner| Keeps(inner, Vec::new()), <[u8]>::to_vec);
    assert_eq!(kinds(&report), [Kind::DifferentData, Kind::Endless]);
}

/// Messages of one byte with the length, and the bytes. If the connection ends in the middle of one, it
/// gives what it has, and again, because it does not remove it.
struct Messages {
    inner: Inner,
    arrived: Vec<u8>,
    ready: Vec<u8>,
    is_over: bool,
}

impl AsyncRead for Messages {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let this = &mut *self;
        if buffer.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        while this.ready.is_empty() && !this.is_over {
            let length = this.arrived.first().map(|&length| usize::from(length));
            if let Some(length) = length.filter(|&length| length < this.arrived.len()) {
                this.ready = this.arrived[1..=length].to_vec();
                this.arrived.drain(..=length);
                continue;
            }
            let mut memory = [0; 100];
            let mut more = ReadBuf::new(&mut memory);
            ready!(Pin::new(&mut this.inner).poll_read(cx, &mut more))?;
            this.arrived.extend_from_slice(more.filled());
            this.is_over = more.filled().is_empty();
        }
        let from = if this.ready.is_empty() {
            &this.arrived
        } else {
            &this.ready
        };
        let count = from.len().min(buffer.remaining());
        buffer.put_slice(&from[..count]);
        this.ready.drain(..count.min(this.ready.len()));
        Poll::Ready(Ok(()))
    }
}

/// At the end, it gives the last piece again.
struct Again(Inner, Vec<u8>, bool);

impl AsyncRead for Again {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let this = &mut *self;
        if !this.2 {
            let before = buffer.filled().len();
            ready!(Pin::new(&mut this.0).poll_read(cx, buffer))?;
            let new = &buffer.filled()[before..];
            this.2 = new.is_empty() && buffer.remaining() > 0;
            if !this.2 {
                this.1 = new.to_vec();
                return Poll::Ready(Ok(()));
            }
        }
        let count = this.1.len().min(buffer.remaining());
        buffer.put_slice(&this.1[..count]);
        Poll::Ready(Ok(()))
    }
}

#[test]
fn readers_that_give_bytes_without_end() {
    let messages = |inner| Messages {
        inner,
        arrived: Vec::new(),
        ready: Vec::new(),
        is_over: false,
    };
    let input = [3, 1, 2, 3, 5, 1, 2, 3, 4, 5];
    let report = iocheck::reader_with(input, [1, 2, 3, 1, 2, 3, 4, 5], messages);
    assert_eq!(kinds(&report), [Kind::Endless]);
    let text = "poll_read does not end: it gave more than 1049376 bytes";
    assert!(report.errors()[0].to_string().starts_with(text), "{report}");

    let again = |inner| Again(inner, Vec::new(), false);
    let report = iocheck::reader(again);
    assert_eq!(kinds(&report), [Kind::DifferentData]);
    let report = iocheck::reader_with([1, 2, 3], [1, 2, 3], again);
    assert_eq!(kinds(&report), [Kind::DifferentData, Kind::Endless]);
    let report = iocheck::pipe(tokio::io::BufWriter::new, again);
    assert_eq!(kinds(&report), [Kind::DifferentData]);
}
