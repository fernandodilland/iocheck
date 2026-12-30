//! A task reads and another one writes.

use crate::inner::{BOTH, Inner, Remote, Side, connection};
use crate::plan::{Random, plans};
use crate::read::{Next, Reading};
use crate::report::{Problem, Report};
use crate::task::{Signal, Step};
use crate::write::Writing;
use std::pin::{Pin, pin};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

pub(crate) fn check<S: AsyncRead + AsyncWrite>(
    report: &mut Report,
    input: &[u8],
    make: &mut impl FnMut(Inner) -> S,
) {
    for plan in plans(input.len()) {
        if report.stops() {
            return;
        }
        if !plan.is_rough || plan.fail.is_some() {
            continue;
        }
        let (inner, remote) = connection(&plan, input);
        let mut stream = pin!(make(inner));
        let mut run = Both {
            reading: Reading::new(&plan, remote.clone()),
            writing: Writing::new(&plan, remote.clone()),
            remote,
            random: Random(plan.seed),
        };
        if let Err(problem) = run.run(stream.as_mut(), input) {
            let message = format!("while a task reads and another one writes, {problem}");
            let plan = plan.describe("the connection gives or takes", "the callers use");
            let problem = Problem::new(problem.kind, message);
            report.push(&problem, &plan, run.reading.data.len());
        }
    }
}

struct Both<'a> {
    reading: Reading<'a>,
    writing: Writing<'a>,
    remote: Remote,
    random: Random,
}

/// What a task does.
enum Task {
    Awake,
    Waits(Arc<Signal>),
    Done,
}

impl Both<'_> {
    fn run<S: AsyncRead + AsyncWrite>(
        &mut self,
        mut stream: Pin<&mut S>,
        input: &[u8],
    ) -> Result<(), Problem> {
        let mut rest = input;
        let mut tasks = [Task::Awake, Task::Awake];
        loop {
            let side = BOTH[self.random.below(2)];
            match (&tasks[side as usize], side) {
                (Task::Awake, Side::Read) => {
                    tasks[side as usize] = match self.reading.step(stream.as_mut())? {
                        Step::Pending(signal) => Task::Waits(signal),
                        Step::Ready(Next::End) => Task::Done,
                        Step::Ready(Next::Failed(error)) => {
                            self.reading.failed(&error)?;
                            Task::Done
                        }
                        Step::Ready(Next::Some | Next::Nothing) => Task::Awake,
                    };
                    self.reading
                        .compare(input, matches!(tasks[side as usize], Task::Done))?;
                }
                (Task::Awake, Side::Write) if rest.is_empty() => tasks[side as usize] = Task::Done,
                (Task::Awake, Side::Write) => match self.writing.step(stream.as_mut(), rest)? {
                    Step::Pending(signal) => tasks[side as usize] = Task::Waits(signal),
                    Step::Ready(Ok(count)) => rest = &rest[count..],
                    Step::Ready(Err(error)) => return self.writing.failed("poll_write", &error),
                },
                (Task::Waits(signal), _) => {
                    // To read it can have to write what was waiting, or the other way.
                    let other = BOTH[1 - side as usize];
                    signal.wait(&self.remote, &[side, other])?;
                    tasks[side as usize] = Task::Awake;
                }
                (Task::Done, _) => {
                    if matches!(tasks, [Task::Done, Task::Done]) {
                        return Ok(());
                    }
                }
            }
        }
    }
}
