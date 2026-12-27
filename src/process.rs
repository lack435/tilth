//! How tilth runs another program: its input is written and its output read
//! while it runs, and it is stopped at a deadline.

use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often a program with a deadline is asked whether it has exited.
const POLL: Duration = Duration::from_millis(5);

/// Run `command` on `input`, or on no input, and return how it exited and what
/// it printed. `None` when it had not exited by `deadline` and was stopped.
pub(crate) fn run(
    mut command: Command,
    input: Option<String>,
    deadline: Option<Instant>,
) -> io::Result<Option<Output>> {
    let stdin = if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let Some((pipe, input)) = child.stdin.take().zip(input)
        && let Err(e) = feed(pipe, input)
    {
        stop(&mut child);
        return Err(e);
    }
    match deadline {
        None => child.wait_with_output().map(Some),
        Some(deadline) => wait_until(child, deadline),
    }
}

/// Wait for `child` until `deadline`, and return what it printed. `None`
/// when it was still running and has been stopped.
///
/// Its output is read while it runs. A pipe holds only 64 KiB, and a program
/// waits on a full pipe, so one that printed more would otherwise never exit
/// before the deadline (#356).
fn wait_until(mut child: Child, deadline: Instant) -> io::Result<Option<Output>> {
    let readers = child
        .stdout
        .take()
        .map(drain)
        .transpose()
        .and_then(|stdout| {
            let stderr = child.stderr.take().map(drain).transpose()?;
            Ok((stdout, stderr))
        });
    let (stdout, stderr) = match readers {
        Ok(readers) => readers,
        Err(e) => {
            stop(&mut child);
            return Err(e);
        }
    };
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(Output {
                status,
                stdout: drained(stdout)?,
                stderr: drained(stderr)?,
            }));
        }
        if Instant::now() >= deadline {
            // The readers are not joined: each ends when its pipe closes,
            // and a process it started may hold a pipe open past the
            // deadline.
            stop(&mut child);
            return Ok(None);
        }
        thread::sleep(POLL);
    }
}

/// Kill `child` and reap it. Kill fails only if it exited in the meantime,
/// and the wait then just reaps it, so neither result changes the outcome.
fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Starts a thread that writes `input` to `pipe` and closes it. A program may
/// print before it has read it all, and wait for a reader, so nothing waits for
/// the thread. It may also end first, and how it exits then says why.
fn feed(mut pipe: ChildStdin, input: String) -> io::Result<()> {
    let write = move || drop(pipe.write_all(input.as_bytes()));
    thread::Builder::new().spawn(write).map(drop)
}

/// A thread that reads `pipe` to its end.
fn drain(mut pipe: impl Read + Send + 'static) -> io::Result<JoinHandle<io::Result<Vec<u8>>>> {
    thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).map(|_| bytes)
    })
}

/// What a [`drain`] thread read, once its pipe has closed.
fn drained(reader: Option<JoinHandle<io::Result<Vec<u8>>>>) -> io::Result<Vec<u8>> {
    reader.map_or_else(
        || Ok(Vec::new()),
        |reader| {
            reader
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        },
    )
}

/// Text as a program printed it.
#[expect(
    clippy::disallowed_methods,
    reason = "by design: git and p4 print text, which every caller parses as it was printed"
)]
pub(crate) fn text(printed: &[u8]) -> String {
    String::from_utf8_lossy(printed).into_owned()
}
