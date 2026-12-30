//! Reads until the end, and looks at each call.

use crate::inner::{BOTH, Inner, Remote, connection};
use crate::plan::{Plan, Random, bytes, plans};
use crate::report::{Kind, Problem, Report};
use crate::task::{Idle, Step, call};
use std::io::{Error, Result as IoResult};
use std::pin::Pin;
use tokio::io::{AsyncRead, ReadBuf};

/// What the buffer has before each call.
const BEFORE: &[u8] = b"before";

const READ: &str = "poll_read";

pub(crate) fn check<R: AsyncRead>(
    report: &mut Report,
    input: &[u8],
    expected: &[u8],
    make: &mut impl FnMut(Inner) -> R,
) {
    for plan in plans(input.len()) {
        if report.stops() {
            return;
        }
        let (inner, remote) = connection(&plan, input);
        let mut reader = Box::pin(make(inner));
        let mut run = Reading::new(&plan, remote);
        if let Err(problem) = run.read(reader.as_mut(), expected) {
            let plan = plan.describe("the connection gives", "the caller asks for");
            report.push(&problem, &plan, run.data.len());
        }
    }
}

/// The connection ends before the input does. The reader can say that it is an error, or that it is the
/// end, but it has to return. With `expected`, what it gave has to be the start of it.
pub(crate) fn check_cut<R: AsyncRead>(
    report: &mut Report,
    input: &[u8],
    expected: Option<&[u8]>,
    most: usize,
    make: &mut impl FnMut(Inner) -> R,
) {
    let length = input.len();
    let mut cuts = vec![1, 2, 3, 4, 5, length / 2, length.saturating_sub(1)];
    cuts.retain(|&cut| 0 < cut && cut < length);
    for cut in cuts {
        if report.stops() {
            return;
        }
        let plan = Plan::smooth(cut);
        let (inner, remote) = connection(&plan, &input[..cut]);
        let mut reader = Box::pin(make(inner));
        let mut run = Reading::new(&plan, remote);
        let result = loop {
            match run.next(reader.as_mut()) {
                Ok(Next::End | Next::Failed(_)) => {
                    break expected.map_or(Ok(()), |expected| run.compare(expected, false));
                }
                Ok(Next::Some | Next::Nothing) if run.data.len() <= most => {}
                Ok(_) => {
                    let message = format!("{READ} does not end: it gave more than {most} bytes");
                    break Err(Problem::new(Kind::Endless, message));
                }
                Err(problem) => break Err(problem),
            }
        };
        if let Err(problem) = result {
            let plan = format!("with an input of {} that ends after {cut}", bytes(length));
            report.push(&problem, &plan, run.data.len());
        }
    }
}

/// All that it gives until the end or an error, without looking for problems. It stops after more than `most`
/// bytes, because it can give them without end.
pub(crate) fn collect<R: AsyncRead>(
    input: &[u8],
    most: usize,
    make: &mut impl FnMut(Inner) -> R,
) -> Vec<u8> {
    let plan = Plan::smooth(input.len());
    let (inner, remote) = connection(&plan, input);
    let mut reader = Box::pin(make(inner));
    let mut run = Reading::new(&plan, remote);
    while run.data.len() <= most {
        let Ok(Next::Some | Next::Nothing) = run.next(reader.as_mut()) else {
            break;
        };
    }
    run.data
}

pub(crate) struct Reading<'a> {
    plan: &'a Plan,
    remote: Remote,
    pub(crate) data: Vec<u8>,
    /// How many of them were compared, and are right.
    right: usize,
    random: Random,
    idle: Idle,
}

/// What a call did.
pub(crate) enum Next {
    Some,
    /// There was no place, or it was a pause.
    Nothing,
    End,
    Failed(Error),
}

impl<'a> Reading<'a> {
    pub(crate) fn new(plan: &'a Plan, remote: Remote) -> Self {
        let random = Random(!plan.seed);
        Self {
            plan,
            remote,
            data: Vec::new(),
            right: 0,
            random,
            idle: Idle::default(),
        }
    }

    fn read<R: AsyncRead>(
        &mut self,
        mut reader: Pin<&mut R>,
        expected: &[u8],
    ) -> Result<(), Problem> {
        loop {
            match self.next(reader.as_mut())? {
                Next::End => break,
                Next::Failed(error) => {
                    self.failed(&error)?;
                    return self.compare(expected, false);
                }
                Next::Some => self.compare(expected, false)?,
                Next::Nothing => {}
            }
        }
        self.end(reader, expected)
    }

    fn next<R: AsyncRead>(&mut self, reader: Pin<&mut R>) -> Result<Next, Problem> {
        match self.step(reader)? {
            Step::Ready(next) => Ok(next),
            Step::Pending(signal) => {
                // Sometimes the task is woken by something else, and it calls it again.
                if !self.plan.is_rough || !self.random.one_in(4) {
                    signal.wait(&self.remote, BOTH)?;
                }
                Ok(Next::Nothing)
            }
        }
    }

    /// It says that it is the end.
    pub(crate) fn end<R: AsyncRead>(
        &mut self,
        mut reader: Pin<&mut R>,
        expected: &[u8],
    ) -> Result<(), Problem> {
        // If the format says where it ends, what comes after it does not matter. It does if there are as
        // many bytes in the two sides.
        let is_complete = self.data == expected && expected.len() != self.plan.length;
        if self.remote.has_failed() && !is_complete {
            let message = format!("the connection failed, and {READ} said that it was the end");
            return Err(Problem::new(Kind::HidesError, message));
        }
        self.compare(expected, true)?;
        for _ in 0..2 {
            if let Next::Some = self.next(reader.as_mut())? {
                self.data.truncate(expected.len());
                return Err(Problem::new(
                    Kind::AfterEnd,
                    format!("{READ} gave bytes after the end"),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn failed(&self, error: &Error) -> Result<(), Problem> {
        if self.remote.has_failed() {
            return Ok(());
        }
        let message = format!("{READ} failed, and the connection did not: {error}");
        Err(Problem::new(Kind::Error, message))
    }

    /// The caller can have a buffer of any size, and also a full one.
    fn size(&mut self) -> usize {
        let most = self.plan.buffer.min(16_384);
        match self.plan.is_rough {
            true if self.random.one_in(8) => 0,
            true => 1 + self.random.below(most),
            false => most,
        }
    }

    /// One call.
    pub(crate) fn step<R: AsyncRead>(
        &mut self,
        mut reader: Pin<&mut R>,
    ) -> Result<Step<Next>, Problem> {
        let size = self.size();
        let mut memory = vec![0; BEFORE.len() + size];
        let mut buffer = ReadBuf::new(&mut memory);
        buffer.put_slice(BEFORE);
        let step: Step<IoResult<()>> = call(READ, |cx| reader.as_mut().poll_read(cx, &mut buffer))?;
        let Some(new) = buffer.filled().strip_prefix(BEFORE) else {
            let message = format!("{READ} changed the bytes that were in the buffer before it");
            return Err(Problem::new(Kind::TouchedBuffer, message));
        };
        if new.is_empty() {
            self.idle.count(READ, &self.remote)?;
        } else {
            self.idle.reset();
        }
        Ok(match step {
            Step::Ready(Err(error)) => Step::Ready(Next::Failed(error)),
            Step::Ready(Ok(())) if !new.is_empty() => {
                self.data.extend_from_slice(new);
                Step::Ready(Next::Some)
            }
            Step::Ready(Ok(())) if size == 0 => Step::Ready(Next::Nothing),
            Step::Ready(Ok(())) => Step::Ready(Next::End),
            Step::Pending(signal) if new.is_empty() => Step::Pending(signal),
            Step::Pending(_) => {
                let new = bytes(new.len());
                let message = format!("{READ} returned Pending, and it put {new} in the buffer");
                return Err(Problem::new(Kind::PendingWithData, message));
            }
        })
    }

    pub(crate) fn compare(&mut self, expected: &[u8], is_end: bool) -> Result<(), Problem> {
        let new = &self.data[self.right..];
        if expected.get(self.right..self.data.len()) == Some(new) {
            self.right = self.data.len();
            if !is_end || self.right == expected.len() {
                return Ok(());
            }
        }
        let what = match compare(&self.data, expected, is_end) {
            None => return Ok(()),
            Some(Difference::Other(at)) => format!("other bytes from the position {at}"),
            Some(Difference::More(count)) => {
                format!("{}, and there were only {}", bytes(count), expected.len())
            }
            Some(Difference::Fewer(count)) => {
                format!("only {count} of the {}", bytes(expected.len()))
            }
        };
        Err(Problem::new(
            Kind::DifferentData,
            format!("{READ} gave {what}"),
        ))
    }
}

/// How the bytes are different, if they are. If it is not the end, there can be fewer.
pub(crate) fn compare(data: &[u8], expected: &[u8], is_end: bool) -> Option<Difference> {
    let common = data.len().min(expected.len());
    if data[..common] != expected[..common] {
        let same = data
            .iter()
            .zip(expected)
            .take_while(|(a, b)| a == b)
            .count();
        Some(Difference::Other(same))
    } else if data.len() > expected.len() {
        Some(Difference::More(data.len()))
    } else if is_end && data.len() < expected.len() {
        Some(Difference::Fewer(data.len()))
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Difference {
    /// From this position.
    Other(usize),
    More(usize),
    Fewer(usize),
}
