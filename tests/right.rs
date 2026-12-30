//! The ones that are right.

use iocheck::{Inner, Kind, reader, reader_with, stream, writer, writer_with};
use proptest::prelude::*;
use std::collections::VecDeque;
use std::io::{Error, Result};
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, BufReader, BufStream, BufWriter, ReadBuf};
use tokio::sync::mpsc::{Receiver, channel};

#[test]
fn the_ones_of_tokio() {
    stream(|inner| inner).assert();
    stream(BufStream::new).assert();
    stream(|inner| BufStream::with_capacity(3, 3, inner)).assert();
    stream(|inner| {
        let (reader, writer) = tokio::io::split(inner);
        tokio::io::join(BufReader::new(reader), BufWriter::new(writer))
    })
    .assert();
    let input = [7; 300];
    reader_with(input, [7; 200], |inner| inner.take(200)).assert();
    let expected = [&input[..], b"end"].concat();
    reader_with(input, expected, |inner| inner.chain(&b"end"[..])).assert();
}

/// They do not wrap the connection.
#[test]
fn sources() {
    reader_with("", "text", |_| &b"text"[..]).assert();
    reader_with("", "", |_| tokio::io::empty()).assert();
    let found = reader_with("", "other", |_| &b"text"[..]);
    assert_eq!(found.errors()[0].kind(), Kind::DifferentData);
    assert!(!found.is_ok());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn buffers_of_any_size(first in 1..100_usize, second in 1..10_000_usize) {
        reader(|inner| {
            BufReader::with_capacity(first, BufReader::with_capacity(second, inner))
        }).assert();
        writer(|inner| {
            BufWriter::with_capacity(first, BufWriter::with_capacity(second, inner))
        }).assert();
    }
}

/// Another task reads the connection, in a thread of the runtime.
struct FromTask {
    receiver: Receiver<Result<Vec<u8>>>,
    data: Vec<u8>,
}

impl FromTask {
    fn new(mut inner: Inner) -> Self {
        let (sender, receiver) = channel(2);
        tokio::spawn(async move {
            loop {
                let mut data = vec![0; 100];
                let result = inner.read(&mut data).await;
                let is_end = !matches!(result, Ok(1..));
                let result = result.map(|count| data[..count].to_vec());
                if sender.send(result).await.is_err() || is_end {
                    return;
                }
            }
        });
        Self {
            receiver,
            data: Vec::new(),
        }
    }
}

impl AsyncRead for FromTask {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        if self.data.is_empty() {
            match ready!(self.receiver.poll_recv(cx)) {
                Some(result) => self.data = result?,
                None => return Poll::Ready(Ok(())),
            }
        }
        let count = self.data.len().min(buffer.remaining());
        buffer.put_slice(&self.data[..count]);
        self.data.drain(..count);
        Poll::Ready(Ok(()))
    }
}

#[test]
fn a_reader_with_another_task() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .unwrap();
    // Inside of a task, a channel returns `Pending` after some messages.
    runtime.block_on(async { reader(FromTask::new).assert() });
    let _guard = runtime.enter();
    reader(FromTask::new).assert();
}

/// The text ends in a dot. It reads what comes after it, and it does not matter.
struct UntilDot(Inner, bool);

impl AsyncRead for UntilDot {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        while !self.1 && buffer.remaining() > 0 {
            let mut byte = [0];
            let mut own = ReadBuf::new(&mut byte);
            ready!(Pin::new(&mut self.0).poll_read(cx, &mut own))?;
            match own.filled() {
                b"." => self.1 = true,
                [] => return Poll::Ready(Err(Error::other("the dot is missing"))),
                byte => {
                    buffer.put_slice(byte);
                    return Poll::Ready(Ok(()));
                }
            }
        }
        if self.1 {
            let _ = Pin::new(&mut self.0).poll_read(cx, &mut ReadBuf::new(&mut [0]));
        }
        Poll::Ready(Ok(()))
    }
}

#[test]
fn a_reader_that_knows_the_end() {
    reader_with("text.", "text", |inner| UntilDot(inner, false)).assert();
}

/// It gives nothing until it has all.
struct Gathers {
    inner: Inner,
    data: Vec<u8>,
    is_complete: bool,
    given: usize,
}

impl Gathers {
    fn new(inner: Inner) -> Self {
        Self {
            inner,
            data: Vec::new(),
            is_complete: false,
            given: 0,
        }
    }
}

impl AsyncRead for Gathers {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        let this = &mut *self;
        while !this.is_complete {
            let mut memory = [0; 4096];
            let mut own = ReadBuf::new(&mut memory);
            ready!(Pin::new(&mut this.inner).poll_read(cx, &mut own))?;
            this.data.extend_from_slice(own.filled());
            this.is_complete = own.filled().is_empty();
        }
        let left = &this.data[this.given..];
        let size = left.len().min(buffer.remaining());
        buffer.put_slice(&left[..size]);
        this.given += size;
        Poll::Ready(Ok(()))
    }
}

/// The connection gives bytes many more times than the calls that can do nothing.
#[test]
fn a_reader_that_gathers_a_large_input() {
    let input = vec![7; 6_000_000];
    reader_with(&input, &input, Gathers::new).assert();
}

/// It writes nothing until it has to, and then one byte each time.
struct Hoards {
    inner: Inner,
    waiting: VecDeque<u8>,
}

impl Hoards {
    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        while let Some(&byte) = self.waiting.front() {
            ready!(Pin::new(&mut self.inner).poll_write(cx, &[byte]))?;
            self.waiting.pop_front();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Hoards {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        self.waiting.extend(data);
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

/// There are more pauses in a flush than calls that can do nothing.
#[test]
fn a_writer_that_writes_byte_by_byte() {
    let make = |inner| Hoards {
        inner,
        waiting: VecDeque::new(),
    };
    writer(make).assert();
}

/// 40 bytes for each one are a lot, but it ends.
#[test]
fn a_format_with_long_messages() {
    struct Long(BufWriter<Inner>);

    impl AsyncWrite for Long {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<Result<usize>> {
            // The buffer has place for all of it, and it is written at once.
            ready!(Pin::new(&mut self.0).poll_flush(cx))?;
            let data = &data[..data.len().min(100)];
            let long: Vec<_> = data.iter().flat_map(|byte| [*byte; 40]).collect();
            let result = Pin::new(&mut self.0).poll_write(cx, &long);
            result.map_ok(|count| count / 40)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }

    let make = |inner| Long(BufWriter::with_capacity(4_001, inner));
    writer_with(make, |written| {
        written.iter().step_by(40).copied().collect()
    })
    .assert();
}

/// Each write is a block of `N` bytes: how many are not filling, the bytes, and zeros. `LATER`, it
/// only sends them when it is flushed.
struct Blocks<const N: usize, const LATER: bool> {
    inner: Inner,
    waiting: VecDeque<u8>,
}

impl<const N: usize, const LATER: bool> Blocks<N, LATER> {
    fn new(inner: Inner) -> Self {
        let waiting = VecDeque::new();
        Self { inner, waiting }
    }

    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        while !self.waiting.is_empty() {
            let count =
                ready!(Pin::new(&mut self.inner).poll_write(cx, self.waiting.as_slices().0))?;
            self.waiting.drain(..count);
        }
        Poll::Ready(Ok(()))
    }

    fn open(blocks: &[u8]) -> Vec<u8> {
        let length = |block: &[u8; N]| usize::from(u16::from_be_bytes([block[0], block[1]]));
        let blocks = blocks.as_chunks().0.iter();
        blocks
            .flat_map(|block| &block[2..2 + length(block)])
            .copied()
            .collect()
    }
}

impl<const N: usize, const LATER: bool> AsyncWrite for Blocks<N, LATER> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        if !LATER {
            ready!(self.drain(cx))?;
        }
        let data = &data[..data.len().min(N - 2)];
        if !data.is_empty() {
            let end = self.waiting.len() + N;
            self.waiting
                .extend(u16::try_from(data.len()).unwrap().to_be_bytes());
            self.waiting.extend(data);
            self.waiting.resize(end, 0);
        }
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
fn a_writer_that_fills_blocks() {
    writer_with(Blocks::<4_096, false>::new, Blocks::<4_096, false>::open).assert();
    writer_with(Blocks::<4_096, true>::new, Blocks::<4_096, true>::open).assert();
    writer_with(Blocks::<16_384, true>::new, Blocks::<16_384, true>::open).assert();
}
