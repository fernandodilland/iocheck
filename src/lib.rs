//! Checks in a test that your `AsyncRead` or `AsyncWrite` keeps the rules of tokio.
//!
//! A wrapper around a connection, such as one that encrypts, compresses, counts or limits, can compile and
//! work with a fast connection, and then hang, repeat bytes or lose the last ones with a slow one, because
//! it breaks a rule that is only written in the documentation. This calls it as tokio does, with a
//! connection that pauses, takes the bytes in pieces and fails, and it says which rule it is.
//!
//! ```
//! use std::io::Result;
//! use std::pin::Pin;
//! use std::task::{Context, Poll, ready};
//! use iocheck::{Inner, Kind};
//! use tokio::io::{AsyncRead, ReadBuf};
//!
//! /// Counts the bytes.
//! struct Counted(Inner, usize);
//!
//! impl AsyncRead for Counted {
//!     fn poll_read(
//!         mut self: Pin<&mut Self>,
//!         cx: &mut Context<'_>,
//!         buffer: &mut ReadBuf<'_>,
//!     ) -> Poll<Result<()>> {
//!         let before = buffer.filled().len();
//!         ready!(Pin::new(&mut self.0).poll_read(cx, buffer))?;
//!         self.1 += buffer.filled().len() - before;
//!         Poll::Ready(Ok(()))
//!     }
//! }
//!
//! iocheck::reader(|inner| Counted(inner, 0)).assert();
//! ```
//!
//! # Which one to use
//!
//! | What you have | Function |
//! |---|---|
//! | A reader or a writer that gives the same bytes | [`reader`], [`writer`] |
//! | The two in the same type | [`stream`] |
//! | A writer that changes the bytes, and the reader that gives them back | [`pipe`] |
//! | Only the writer | [`writer_with`] |
//! | Only the reader, or one that does not wrap a connection | [`reader_with`] |
//!
//! # The rules
//!
//! They come from the documentation of [`AsyncRead`] and [`AsyncWrite`]. Each one is a [`Kind`].
//!
//! # Runtimes
//!
//! It does not need one. If yours does, because it has a timer or a task, call this inside of
//! [`Runtime::enter`](tokio::runtime::Runtime::enter), with a runtime of more than one thread: it does not
//! return to the runtime until it ends.

mod both;
mod inner;
mod plan;
mod read;
mod report;
mod task;
mod write;

pub use inner::Inner;
pub use report::{Kind, Problem, Report};

use tokio::io::{AsyncRead, AsyncWrite};

/// The last one is larger than the usual buffers, which have 8 KiB.
const LENGTHS: [usize; 4] = [0, 1, 100, 20_000];

/// Random bytes, so that no part is the same as another one.
fn inputs() -> impl Iterator<Item = Vec<u8>> {
    LENGTHS.into_iter().map(|length| {
        let mut random = plan::Random(1);
        (0..length)
            .map(|_| u8::try_from(random.below(256)).unwrap_or(0))
            .collect()
    })
}

/// A reader that gives more than these bytes does not end.
fn most_of(expected: &[u8]) -> usize {
    (1 << 20) + 100 * expected.len()
}

/// Checks a reader that gives the same bytes as the connection that it wraps.
///
/// If it gives other bytes, use [`pipe`] or [`reader_with`]. One that compresses can also be put inside of
/// the one that decompresses, and together they give the same bytes.
///
/// ```
/// use tokio::io::BufReader;
///
/// iocheck::reader(BufReader::new).assert();
/// ```
pub fn reader<R: AsyncRead>(mut make: impl FnMut(Inner) -> R) -> Report {
    let mut report = Report::default();
    for input in inputs() {
        read::check(&mut report, &input, &input, &mut make);
    }
    report
}

/// Checks a writer that writes the same bytes in the connection that it wraps.
///
/// ```
/// use tokio::io::BufWriter;
///
/// iocheck::writer(BufWriter::new).assert();
/// ```
pub fn writer<W: AsyncWrite>(mut make: impl FnMut(Inner) -> W) -> Report {
    let mut report = Report::default();
    for input in inputs() {
        write::check(&mut report, &input, &mut make, None);
    }
    report
}

/// Checks one that is a [`reader`] and a [`writer`], and that a task can read while another one writes.
///
/// It is what happens after [`tokio::io::split`](https://docs.rs/tokio/latest/tokio/io/fn.split.html). The
/// two tasks have other wakers, and none can take the place of the other.
pub fn stream<S: AsyncRead + AsyncWrite>(mut make: impl FnMut(Inner) -> S) -> Report {
    let mut report = Report::default();
    for input in inputs() {
        read::check(&mut report, &input, &input, &mut make);
        write::check(&mut report, &input, &mut make, None);
        both::check(&mut report, &input, &mut make);
    }
    report
}

/// Checks a writer that changes the bytes, and the reader that gives them back.
///
/// The reader gets what the writer writes. It also gets only the start of it, as if the connection ended
/// before: it can say that it is an error or the end, but it has to return.
///
/// ```no_run
/// # use tokio::io::{BufReader as Decrypt, BufWriter as Encrypt};
/// iocheck::pipe(|inner| Encrypt::new(inner), |inner| Decrypt::new(inner)).assert();
/// ```
pub fn pipe<W: AsyncWrite, R: AsyncRead>(
    mut make_writer: impl FnMut(Inner) -> W,
    mut make_reader: impl FnMut(Inner) -> R,
) -> Report {
    let mut report = Report::default();
    for input in inputs() {
        // The reader is first, if the two understand each other when there are no pauses. After it, the
        // mistakes are of the writer.
        let written = write::collect(&input, &mut make_writer);
        if read::collect(&written, input.len(), &mut make_reader) == input {
            read::check(&mut report, &written, &input, &mut make_reader);
            read::check_cut(
                &mut report,
                &written,
                Some(&input),
                most_of(&input),
                &mut make_reader,
            );
        }
        if report.is_ok() {
            let mut decode = |written: &[u8]| read::collect(written, input.len(), &mut make_reader);
            write::check(&mut report, &input, &mut make_writer, Some(&mut decode));
        }
    }
    report
}

/// Checks a reader that gives other bytes, or that does not wrap a connection.
///
/// `input` is what the connection gives, and `expected` is what the reader has to give. Short ones are
/// enough: with 1,000 bytes or fewer, they also arrive one by one.
///
/// ```
/// use tokio::io::AsyncReadExt;
///
/// iocheck::reader_with("some text", "some", |inner| inner.take(4)).assert();
/// // One that does not wrap a connection.
/// iocheck::reader_with("", "text", |_| "text".as_bytes()).assert();
/// ```
pub fn reader_with<R: AsyncRead>(
    input: impl AsRef<[u8]>,
    expected: impl AsRef<[u8]>,
    mut make: impl FnMut(Inner) -> R,
) -> Report {
    let mut report = Report::default();
    let (input, expected) = (input.as_ref(), expected.as_ref());
    read::check(&mut report, input, expected, &mut make);
    read::check_cut(&mut report, input, None, most_of(expected), &mut make);
    report
}

/// Checks a writer that writes other bytes. `decode` gives back what was written.
///
/// It is called when the writer is shut down, and also after each flush, when the end is missing. Then it
/// has to give all that can be read. If the format does not allow it, such as one of blocks, what is found
/// is [`Kind::NotFlushed`]: the other end cannot read it either.
///
/// ```
/// use tokio::io::BufWriter;
///
/// iocheck::writer_with(BufWriter::new, |written| written.to_vec()).assert();
/// ```
pub fn writer_with<W: AsyncWrite>(
    mut make: impl FnMut(Inner) -> W,
    mut decode: impl FnMut(&[u8]) -> Vec<u8>,
) -> Report {
    let mut report = Report::default();
    for input in inputs() {
        write::check(&mut report, &input, &mut make, Some(&mut decode));
    }
    report
}
