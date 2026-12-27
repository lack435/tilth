//! How tilth runs another program: its input is written and its output read
//! while it runs, and it is stopped at a deadline.

use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often a program with a deadline is asked whether it has exited.
const POLL: Duration = Duration::from_millis(5);

/// How much of a [`Running`] program's output is read at a time, and how much
/// of what it says on stderr is kept.
const CHUNK: usize = 64 * 1024;

/// How many chunks wait to be read before the program has to.
const CHUNKS: usize = 4;

/// Run `command` on `input`, or on no input, and return how it exited and what
/// it printed. `None` when it had not exited by `deadline` and was stopped.
pub(crate) fn run(
    mut command: Command,
    input: Option<String>,
    deadline: Option<Instant>,
) -> io::Result<Option<Output>> {
    let child = spawn(&mut command, input)?;
    match deadline {
        None => child.wait_with_output().map(Some),
        Some(deadline) => wait_until(child, deadline),
    }
}

/// Start `command` and what writes `input` to it.
fn spawn(command: &mut Command, input: Option<String>) -> io::Result<Child> {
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
    Ok(child)
}

/// A program whose output is read as it comes, so that its reader decides how
/// much to keep. A read past the deadline fails with
/// [`io::ErrorKind::TimedOut`]. Dropped, the program is stopped.
pub(crate) struct Running {
    child: Child,
    chunks: Receiver<io::Result<Vec<u8>>>,
    /// The chunk being read, and how much of it was.
    chunk: Vec<u8>,
    at: usize,
    stderr: Option<JoinHandle<io::Result<Vec<u8>>>>,
    deadline: Instant,
}

/// Start `command` on `input`, or on no input.
pub(crate) fn start(
    mut command: Command,
    input: Option<String>,
    deadline: Instant,
) -> io::Result<Running> {
    let mut child = spawn(&mut command, input)?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (send, chunks) = sync_channel(CHUNKS);
    let mut running = Running {
        child,
        chunks,
        chunk: Vec::new(),
        at: 0,
        stderr: None,
        deadline,
    };
    if let Some(mut pipe) = stdout {
        // It ends with the pipe, or when nobody reads the chunks any more.
        thread::Builder::new().spawn(move || {
            loop {
                let mut chunk = Vec::new();
                let read = pipe.by_ref().take(CHUNK as u64).read_to_end(&mut chunk);
                let is_last = chunk.is_empty() || read.is_err();
                if send.send(read.map(|_| chunk)).is_err() || is_last {
                    return;
                }
            }
        })?;
    }
    if let Some(mut pipe) = stderr {
        running.stderr = Some(thread::Builder::new().spawn(move || {
            let mut said = Vec::new();
            pipe.by_ref().take(CHUNK as u64).read_to_end(&mut said)?;
            io::copy(&mut pipe, &mut io::sink()).map(|_| said)
        })?);
    }
    Ok(running)
}

impl Running {
    /// How the program exited, and what it said on stderr, once its output is
    /// read.
    pub(crate) fn finish(mut self) -> io::Result<(ExitStatus, Vec<u8>)> {
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok((status, drained(self.stderr.take())?));
            }
            if Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(POLL);
        }
    }
}

impl Read for Running {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.at == self.chunk.len() {
            let left = self.deadline.saturating_duration_since(Instant::now());
            self.chunk = match self.chunks.recv_timeout(left) {
                Ok(chunk) => chunk?,
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => Vec::new(),
            };
            self.at = 0;
        }
        let read = (&self.chunk[self.at..]).read(into)?;
        self.at += read;
        Ok(read)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        stop(&mut self.child);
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
pub(crate) fn stop(child: &mut Child) {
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
