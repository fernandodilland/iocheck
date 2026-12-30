//! Writes all of it, with some flushes, and shuts it down.

use crate::inner::{BOTH, Inner, Remote, connection};
use crate::plan::{Plan, Random, bytes, plans};
use crate::read::{Difference, compare};
use crate::report::{Kind, Problem, Report};
use crate::task::{Idle, Signal, Step, call};
use std::io::{Error, IoSlice, Result as IoResult};
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::AsyncWrite;

const WRITE: &str = "poll_write";
const VECTORED: &str = "poll_write_vectored";
const FLUSH: &str = "poll_flush";
const SHUTDOWN: &str = "poll_shutdown";

/// What was written, from what arrived.
pub(crate) type Decode<'a> = &'a mut dyn FnMut(&[u8]) -> Vec<u8>;

/// Without `decode`, what is written has to arrive as it is.
pub(crate) fn check<W: AsyncWrite>(
    report: &mut Report,
    input: &[u8],
    make: &mut impl FnMut(Inner) -> W,
    mut decode: Option<Decode<'_>>,
) {
    for plan in plans(input.len()) {
        if report.stops() {
            return;
        }
        let (inner, remote) = connection(&plan, &[]);
        let mut writer = Box::pin(make(inner));
        let mut run = Writing::new(&plan, remote);
        run.decode = decode.as_deref_mut().map(|decode| decode as _);
        if let Err(problem) = run.write(writer.as_mut(), input) {
            let taken = run.taken.len();
            let plan = plan.describe("the connection takes", "the caller gives");
            report.push(&problem, &plan, taken);
        }
    }
}

/// What arrives if it writes all of it, without pauses.
pub(crate) fn collect<W: AsyncWrite>(input: &[u8], make: &mut impl FnMut(Inner) -> W) -> Vec<u8> {
    let plan = Plan::smooth(input.len());
    let (inner, remote) = connection(&plan, &[]);
    let mut writer = Box::pin(make(inner));
    // Its problems were found before.
    let mut decode = |_: &[u8]| input.to_vec();
    let mut run = Writing::new(&plan, remote);
    run.decode = Some(&mut decode);
    let _ = run.write(writer.as_mut(), input);
    run.remote.with_written(<[u8]>::to_vec)
}

pub(crate) struct Writing<'a> {
    plan: &'a Plan,
    remote: Remote,
    /// What it says that it took.
    pub(crate) taken: Vec<u8>,
    /// How many bytes arrived and are right.
    arrived: usize,
    /// If a call to write returned `Pending`.
    has_waited: bool,
    random: Random,
    idle: Idle,
    decode: Option<Decode<'a>>,
}

impl<'a> Writing<'a> {
    pub(crate) fn new(plan: &'a Plan, remote: Remote) -> Self {
        let random = Random(!plan.seed);
        Self {
            plan,
            remote,
            taken: Vec::new(),
            arrived: 0,
            has_waited: false,
            random,
            idle: Idle::default(),
            decode: None,
        }
    }

    fn write<W: AsyncWrite>(
        &mut self,
        mut writer: Pin<&mut W>,
        input: &[u8],
    ) -> Result<(), Problem> {
        let mut rest = input;
        while !rest.is_empty() {
            if self.plan.is_rough && self.random.one_in(6) && !self.end(writer.as_mut(), FLUSH)? {
                return Ok(());
            }
            match self.step(writer.as_mut(), rest)? {
                Step::Ready(Ok(count)) => rest = &rest[count..],
                Step::Ready(Err(error)) => return self.failed(WRITE, &error),
                Step::Pending(signal) => {
                    self.awake(&signal)?;
                    // The one that was writing can stop, and later there are other bytes to write.
                    if self.plan.is_rough && self.random.one_in(2) {
                        rest = &rest[1..];
                    }
                }
            }
        }
        if self.random.one_in(2) && !self.end(writer.as_mut(), FLUSH)? {
            return Ok(());
        }
        self.end(writer, SHUTDOWN).map(|_| ())
    }

    /// Waits, but sometimes the task is woken by something else, and it calls it again.
    fn awake(&mut self, signal: &Arc<Signal>) -> Result<(), Problem> {
        if self.plan.is_rough && self.random.one_in(4) {
            return Ok(());
        }
        signal.wait(&self.remote, BOTH)
    }

    /// Gives it some of these bytes, in one call. There is at least one.
    pub(crate) fn step<W: AsyncWrite>(
        &mut self,
        mut writer: Pin<&mut W>,
        rest: &[u8],
    ) -> Result<Step<IoResult<usize>>, Problem> {
        let most = rest.len().min(self.plan.buffer);
        let size = match self.plan.is_rough {
            true if self.random.one_in(8) => 0,
            true => 1 + self.random.below(most),
            false => most,
        };
        let data = &rest[..size];
        let is_vectored = self.plan.is_rough && self.random.one_in(3);
        let name = if is_vectored { VECTORED } else { WRITE };
        let step = call(name, |cx| {
            if is_vectored {
                let (first, second) = data.split_at(size / 2);
                writer
                    .as_mut()
                    .poll_write_vectored(cx, &[first, &[], second].map(IoSlice::new))
            } else {
                writer.as_mut().poll_write(cx, data)
            }
        })?;
        match &step {
            Step::Ready(Ok(count)) if *count > size => {
                let message = format!(
                    "{name} says that it took {}, and it was given {size}",
                    bytes(*count)
                );
                return Err(Problem::new(Kind::TooMany, message));
            }
            Step::Ready(Ok(0)) if size > 0 => {
                let message = format!(
                    "{name} took none of the {}, which is an error for write_all",
                    bytes(size)
                );
                return Err(Problem::new(Kind::Zero, message));
            }
            Step::Ready(Ok(count)) => {
                self.taken.extend_from_slice(&data[..*count]);
                self.check_arrived()?;
            }
            Step::Ready(Err(_)) => {}
            Step::Pending(_) => {
                self.has_waited = true;
                self.check_arrived().map_err(|problem| {
                    let message =
                        format!("{name} returned Pending, so it did not take bytes, but {problem}");
                    Problem::new(Kind::PendingWithData, message)
                })?;
            }
        }
        if let Step::Ready(Ok(1..)) = step {
            self.idle.reset();
            self.remote.took();
        } else {
            self.idle.count(WRITE, &self.remote)?;
        }
        Ok(step)
    }

    /// Flushes it or shuts it down. Returns `false` if the connection failed.
    fn end<W: AsyncWrite>(
        &mut self,
        mut writer: Pin<&mut W>,
        name: &'static str,
    ) -> Result<bool, Problem> {
        let is_flush = name == FLUSH;
        let mut idle = Idle::default();
        loop {
            let step: Step<IoResult<()>> = call(name, |cx| {
                if is_flush {
                    writer.as_mut().poll_flush(cx)
                } else {
                    writer.as_mut().poll_shutdown(cx)
                }
            })?;
            match step {
                Step::Pending(signal) => {
                    self.awake(&signal)?;
                    // The one that was waiting can stop, and write more.
                    if is_flush && self.plan.is_rough && self.random.one_in(6) {
                        return Ok(true);
                    }
                    idle.count(name, &self.remote)?;
                }
                Step::Ready(Err(error)) => return self.failed(name, &error).map(|()| false),
                Step::Ready(Ok(())) => break,
            }
        }
        if self.remote.has_failed() {
            let message =
                format!("the connection failed, and {name} said that everything was fine");
            return Err(Problem::new(Kind::HidesError, message));
        }
        self.check_all_arrived().map_err(|problem| {
            Problem::new(problem.kind, format!("{name} ended, and {problem}"))
        })?;
        if is_flush && self.remote.is_unflushed() {
            let message = format!("{name} ended, and it did not flush the connection");
            return Err(Problem::new(Kind::NotFlushed, message));
        }
        if !is_flush && !self.remote.is_shut_down() {
            let message = format!("{name} ended, and it did not shut down the connection");
            return Err(Problem::new(Kind::NotShutDown, message));
        }
        Ok(true)
    }

    /// Only what it said that it took can arrive.
    fn check_arrived(&mut self) -> Result<(), Problem> {
        if self.decode.is_some() {
            return Ok(());
        }
        let (start, taken) = (self.arrived, &self.taken);
        self.arrived = self.remote.with_written(|written| {
            // What was right before is not compared again.
            if taken.get(start..written.len()) != Some(&written[start..]) {
                compare(written, taken, false)
                    .map_or(Ok(()), |difference| self.different(difference))?;
            }
            Ok(written.len())
        })?;
        Ok(())
    }

    fn check_all_arrived(&mut self) -> Result<(), Problem> {
        let difference = match &mut self.decode {
            Some(decode) => {
                let written = self.remote.with_written(<[u8]>::to_vec);
                compare(&decode(&written), &self.taken, true)
            }
            None => self
                .remote
                .with_written(|written| compare(written, &self.taken, true)),
        };
        difference.map_or(Ok(()), |difference| self.different(difference))
    }

    fn different(&self, difference: Difference) -> Result<(), Problem> {
        let taken = self.taken.len();
        let arrived = match self.decode {
            Some(_) => "what arrived gives back",
            None => "the connection received",
        };
        let (kind, what) = match difference {
            Difference::Other(at) => (
                Kind::DifferentData,
                format!("other bytes from the position {at}"),
            ),
            Difference::More(count) => (
                Kind::DifferentData,
                format!("{}, and it had taken only {taken}", bytes(count)),
            ),
            Difference::Fewer(count) => (
                Kind::NotFlushed,
                format!("only {count} of the {} that it took", bytes(taken)),
            ),
        };
        let mut message = format!("{arrived} {what}");
        // Here it is only a guess, because what arrives is not compared in each call.
        if self.decode.is_some() && self.has_waited && !matches!(difference, Difference::Fewer(_)) {
            message +=
                ". Before, a call to write returned Pending: it cannot keep the bytes of that call";
        }
        Err(Problem::new(kind, message))
    }

    pub(crate) fn failed(&self, name: &str, error: &Error) -> Result<(), Problem> {
        if self.remote.has_failed() {
            return Ok(());
        }
        let message = format!("{name} failed, and the connection did not: {error}");
        Err(Problem::new(Kind::Error, message))
    }
}
