//! What is found.

use crate::plan::bytes;
use std::fmt;

/// A rule that is not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// It returned `Pending` and nobody has the waker of that call. The task never wakes up.
    LostWaker,
    /// It returned `Pending`, and what it waits for was ready, but the waker of the last call was not
    /// woken. The task never wakes up.
    NoWake,
    /// The bytes that arrive are not the ones that were sent: some are lost, repeated or changed.
    DifferentData,
    /// It returned `Pending`, but it had put bytes in the buffer, and the caller does not look at them. Or
    /// it had written some of the bytes that it was given, and the caller will give them again.
    PendingWithData,
    /// It changed the bytes that the buffer had before the call.
    TouchedBuffer,
    /// It gave bytes after it said that it was the end.
    AfterEnd,
    /// It says that it took more bytes than the ones that it was given.
    TooMany,
    /// It took no bytes, which for `write_all` is an error, and it could take them.
    Zero,
    /// `poll_flush` or `poll_shutdown` ended, but some bytes did not arrive, or the connection was not
    /// flushed.
    NotFlushed,
    /// `poll_shutdown` ended, but the connection was not shut down.
    NotShutDown,
    /// The connection failed, and it did not say it.
    HidesError,
    /// It failed, and the connection did not.
    Error,
    /// It panicked.
    Panic,
    /// It does not end: it calls the connection, or gives or sends bytes, again and again.
    Endless,
}

/// Something that was found, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub(crate) kind: Kind,
    pub(crate) message: String,
}

impl Problem {
    pub(crate) fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// The rule.
    #[must_use]
    pub fn kind(&self) -> Kind {
        self.kind
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// What was found, once for each [`Kind`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use = "call assert(), or look at the errors"]
pub struct Report {
    errors: Vec<Problem>,
}

impl Report {
    /// Only the first one of each kind.
    pub(crate) fn push(&mut self, problem: &Problem, plan: &str, done: usize) {
        if !self.errors.iter().any(|other| other.kind == problem.kind) {
            let message = format!("{problem} (after {}, {plan})", bytes(done));
            self.errors.push(Problem::new(problem.kind, message));
        }
    }

    /// If it has to stop: a panic writes in the output, and the others take some seconds.
    pub(crate) fn stops(&self) -> bool {
        let stops = |kind| matches!(kind, Kind::Panic | Kind::NoWake | Kind::Endless);
        self.errors.iter().any(|problem| stops(problem.kind))
    }

    /// The rules that are not kept.
    #[must_use]
    pub fn errors(&self) -> &[Problem] {
        &self.errors
    }

    /// If nothing was found.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Panics if something was found, with all of it.
    ///
    /// # Panics
    ///
    /// If [`is_ok`](Self::is_ok) is `false`.
    #[track_caller]
    pub fn assert(&self) {
        assert!(self.is_ok(), "{self}");
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_ok() {
            return f.write_str("it keeps the rules");
        }
        f.write_str("it does not keep the rules:")?;
        for problem in &self.errors {
            write!(f, "\n- {:?}: {problem}", problem.kind)?;
        }
        Ok(())
    }
}
