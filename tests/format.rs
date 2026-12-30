//! A writer and a reader of messages, right and with each mistake.

use iocheck::{Inner, Kind, Report, pipe, reader_with, writer_with};
use std::io::{Error, Result};
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, BufReader, BufWriter, ReadBuf};

const RIGHT: u8 = 0;

const KEY: u8 = 0x55;

/// Each message is its length, in one byte, and the bytes with another value. The last one is empty.
struct Encoder<const MISTAKE: u8> {
    inner: Inner,
    waiting: Vec<u8>,
    prepared: Vec<u8>,
    is_ended: bool,
}

/// It does not finish what is waiting.
const FLUSHES_ONCE: u8 = 1;
/// It writes without waiting for what was before.
const SKIPS_THE_LINE: u8 = 2;
/// It writes an empty message, which is the end.
const WRITES_EMPTY: u8 = 3;
/// It makes the message, and it loses it if it has to wait.
const FORGETS: u8 = 4;

/// It keeps the bytes, and then it can return `Pending`.
const TAKES_FIRST: u8 = 5;
/// It makes the message, waits, and then it writes it, although the caller has other bytes now.
const PREPARES: u8 = 6;

impl<const MISTAKE: u8> Encoder<MISTAKE> {
    fn new(inner: Inner) -> Self {
        Self {
            inner,
            waiting: Vec::new(),
            prepared: Vec::new(),
            is_ended: false,
        }
    }

    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        while !self.waiting.is_empty() {
            let count = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.waiting))?;
            self.waiting.drain(..count);
            if MISTAKE == FLUSHES_ONCE {
                break;
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl<const MISTAKE: u8> AsyncWrite for Encoder<MISTAKE> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        if data.is_empty() && MISTAKE != WRITES_EMPTY {
            return Poll::Ready(Ok(0));
        }
        let count = data.len().min(255);
        let mut message = vec![u8::try_from(count).unwrap()];
        message.extend(data[..count].iter().map(|byte| byte ^ KEY));
        if MISTAKE == SKIPS_THE_LINE {
            if let Poll::Ready(written) = Pin::new(&mut self.inner).poll_write(cx, &message)? {
                message.drain(..written);
            }
            self.waiting.extend(message);
            return Poll::Ready(Ok(count));
        }
        if MISTAKE == FORGETS {
            let written = ready!(Pin::new(&mut self.inner).poll_write(cx, &message))?;
            return Poll::Ready(Ok(written.saturating_sub(1).max(1)));
        }
        if MISTAKE == TAKES_FIRST {
            self.waiting.append(&mut message);
        }
        if MISTAKE == PREPARES && self.prepared.len() <= data.len() {
            if self.prepared.is_empty() {
                self.prepared = data.to_vec();
            }
            message = self.prepared.iter().map(|byte| byte ^ KEY).collect();
            message.truncate(255);
            message.insert(0, u8::try_from(message.len()).unwrap());
        }
        while !self.waiting.is_empty() {
            ready!(self.drain(cx))?;
        }
        self.prepared.clear();
        let count = if MISTAKE == PREPARES {
            message.len() - 1
        } else {
            count
        };
        self.waiting = message;
        Poll::Ready(Ok(count))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        ready!(self.drain(cx))?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        if !self.is_ended {
            self.waiting.push(0);
            self.is_ended = true;
        }
        ready!(self.drain(cx))?;
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

struct Decoder<const MISTAKE: u8> {
    inner: BufReader<Inner>,
    message: Vec<u8>,
    is_ended: bool,
}

/// It returns `Pending` if there is only a part of a message. Nobody will wake the task.
const WAITS_FOR_NOTHING: u8 = 1;
/// It does not look if the connection has ended.
const IGNORES_THE_END: u8 = 2;
/// A message has to be complete in the buffer.
const WANTS_ALL: u8 = 3;
/// What does not fit in the buffer of the caller is lost.
const CUTS: u8 = 4;

/// If the connection ends before a message does, it fills it.
const FILLS: u8 = 5;

impl<const MISTAKE: u8> Decoder<MISTAKE> {
    fn new(inner: Inner) -> Self {
        Self {
            inner: BufReader::new(inner),
            message: Vec::new(),
            is_ended: false,
        }
    }
}

impl<const MISTAKE: u8> AsyncRead for Decoder<MISTAKE> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let Self {
            inner,
            message,
            is_ended,
        } = &mut *self;
        let mut inner = Pin::new(inner);
        while !*is_ended
            && message
                .first()
                .is_none_or(|&length| message.len() <= usize::from(length))
        {
            let bytes = ready!(inner.as_mut().poll_fill_buf(cx))?;
            if bytes.is_empty() && MISTAKE == FILLS && !message.is_empty() {
                message.resize(usize::from(message[0]) + 1, 0);
                break;
            }
            if bytes.is_empty() && MISTAKE != IGNORES_THE_END {
                return Poll::Ready(Err(Error::other("the end of the messages is missing")));
            }
            let length = message
                .first()
                .or(bytes.first())
                .map_or(1, |&length| usize::from(length) + 1);
            let count = bytes.len().min(length - message.len());
            if MISTAKE == WANTS_ALL && count < length {
                return Poll::Ready(Err(Error::other("it is not complete")));
            }
            message.extend_from_slice(&bytes[..count]);
            inner.as_mut().consume(count);
            *is_ended = message == &[0];
            if MISTAKE == WAITS_FOR_NOTHING && message.len() < length {
                return Poll::Pending;
            }
        }
        if *is_ended {
            return Poll::Ready(Ok(()));
        }
        let count = buffer.remaining().min(message.len() - 1);
        message[1..=count]
            .iter()
            .for_each(|byte| buffer.put_slice(&[byte ^ KEY]));
        message.drain(1..=count);
        message[0] -= u8::try_from(count).unwrap();
        if message[0] == 0 || MISTAKE == CUTS {
            message.clear();
        }
        Poll::Ready(Ok(()))
    }
}

/// All that there is.
fn decode(mut written: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    while let Some((&length, rest)) = written.split_first() {
        let (message, rest) = rest.split_at(usize::from(length).min(rest.len()));
        data.extend(message.iter().map(|byte| byte ^ KEY));
        written = rest;
    }
    data
}

fn kinds(report: &Report) -> Vec<Kind> {
    println!("{report}");
    report.errors().iter().map(iocheck::Problem::kind).collect()
}

#[test]
fn right() {
    pipe(Encoder::<RIGHT>::new, Decoder::<RIGHT>::new).assert();
    writer_with(Encoder::<RIGHT>::new, decode).assert();
    let text = [3, b'a' ^ KEY, b'b' ^ KEY, b'c' ^ KEY, 1, b'd' ^ KEY, 0];
    reader_with(text, "abcd", Decoder::<RIGHT>::new).assert();
    pipe(BufWriter::new, BufReader::new).assert();
}

#[test]
fn another_format() {
    let report = pipe(|inner| inner, Decoder::<RIGHT>::new);
    assert_eq!(kinds(&report), [Kind::Error]);
    let report = pipe(Encoder::<RIGHT>::new, |inner| inner);
    assert_eq!(kinds(&report), [Kind::DifferentData]);
    assert!(report.to_string().contains("poll_shutdown ended"));
    let report = writer_with(Encoder::<RIGHT>::new, <[u8]>::to_vec);
    assert_eq!(kinds(&report), [Kind::DifferentData]);
    let report = reader_with([0], "text", Decoder::<RIGHT>::new);
    assert_eq!(kinds(&report), [Kind::DifferentData]);
}

fn writer<const MISTAKE: u8>() -> Vec<Kind> {
    kinds(&pipe(Encoder::<MISTAKE>::new, Decoder::<RIGHT>::new))
}

#[test]
fn mistakes_of_a_writer() {
    assert_eq!(writer::<FLUSHES_ONCE>(), [Kind::NotFlushed]);
    assert_eq!(writer::<SKIPS_THE_LINE>(), [Kind::DifferentData]);
    assert_eq!(writer::<WRITES_EMPTY>(), [Kind::NotFlushed]);
    assert_eq!(writer::<FORGETS>(), [Kind::NotFlushed, Kind::DifferentData]);
    assert_eq!(writer::<PREPARES>(), [Kind::DifferentData]);
    let report = writer_with(Encoder::<TAKES_FIRST>::new, decode);
    assert_eq!(kinds(&report)[0], Kind::DifferentData);
    assert!(
        report
            .to_string()
            .contains("it cannot keep the bytes of that call")
    );
}

fn reader<const MISTAKE: u8>() -> Vec<Kind> {
    kinds(&pipe(Encoder::<RIGHT>::new, Decoder::<MISTAKE>::new))
}

#[test]
fn mistakes_of_a_reader() {
    assert_eq!(reader::<WAITS_FOR_NOTHING>(), [Kind::LostWaker]);
    assert_eq!(reader::<IGNORES_THE_END>(), [Kind::Endless]);
    assert_eq!(reader::<WANTS_ALL>(), [Kind::Error]);
    assert_eq!(reader::<CUTS>(), [Kind::DifferentData]);
    assert_eq!(reader::<FILLS>(), [Kind::DifferentData]);
    let report = reader_with([1, 7, 0], [7 ^ KEY], Decoder::<IGNORES_THE_END>::new);
    assert_eq!(kinds(&report), [Kind::Endless]);
}
