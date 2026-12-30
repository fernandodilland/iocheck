//! A writer that masks the bytes, with the usual mistake, and the same one after it is corrected.
//!
//! ```sh
//! cargo run --example masked
//! ```

use std::io::Result;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::AsyncWrite;

const MASK: u8 = 0x5a;

struct Masked<W> {
    inner: W,
    /// What the inner one has not taken yet.
    waiting: Vec<u8>,
    is_correct: bool,
}

impl<W: AsyncWrite + Unpin> Masked<W> {
    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        while !self.waiting.is_empty() {
            let count = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.waiting))?;
            self.waiting.drain(..count);
        }
        Poll::Ready(Ok(()))
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for Masked<W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<usize>> {
        let masked = data.iter().map(|byte| byte ^ MASK);
        if self.is_correct {
            ready!(self.drain(cx))?;
            self.waiting.extend(masked);
        } else {
            // The mistake: it keeps the bytes and then it can return `Pending`, which means that it did
            // not take them. The caller gives them again.
            self.waiting.extend(masked);
            ready!(self.drain(cx))?;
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

fn main() {
    let unmask = |written: &[u8]| written.iter().map(|byte| byte ^ MASK).collect();
    for is_correct in [false, true] {
        let make = |inner| Masked {
            inner,
            waiting: Vec::new(),
            is_correct,
        };
        println!("{}\n", iocheck::writer_with(make, unmask));
    }
}
