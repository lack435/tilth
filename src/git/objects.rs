//! Objects read out of a repository's store by their ids, many through one
//! running git: to start git takes longer than to read a file.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use tilth_core::program::source::{BINARY_WINDOW, is_binary};

use super::{Git, GitError};
use crate::process;

/// The largest file read out of a store, which hands a file over whole.
pub(crate) const MAX_BLOB: u64 = 64_000_000;

/// How many ids to ask for before the first answer is read. Git may stop
/// reading ids until its answers are read, so what is asked at once must fit a
/// pipe that nobody reads.
pub(crate) const MOST_ASKED: usize = 32;

/// A `git cat-file --batch` that waits for ids. Dropped, it is stopped.
pub(crate) struct Objects {
    child: Child,
    ids: ChildStdin,
    answers: BufReader<ChildStdout>,
}

/// What a store has under an id.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Object {
    Held(Vec<u8>),
    /// A binary file, where only text was asked for.
    Binary,
    /// Over [`MAX_BLOB`]: so many bytes.
    TooLarge(u64),
    /// Nothing: a partial clone leaves objects out until they are fetched.
    Missing,
}

/// Which files to hold.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    Text,
    Any,
}

impl Objects {
    /// Those of the repository at `dir`.
    pub(crate) fn of(dir: &Path) -> Result<Self, GitError> {
        let command = "cat-file";
        let start = || {
            let mut child = Git::new(dir, command)
                .args(&["--batch"])
                .offline()
                .to_command()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let pipes = child.stdin.take().zip(child.stdout.take());
            let (ids, answers) = pipes.ok_or(io::ErrorKind::BrokenPipe)?;
            Ok(Self {
                child,
                ids,
                answers: BufReader::new(answers),
            })
        };
        start().map_err(|source| GitError::Io { command, source })
    }

    /// Ask for up to [`MOST_ASKED`] objects, which [`next`](Self::next) then
    /// gives in this order.
    pub(crate) fn ask<'i>(&mut self, ids: impl Iterator<Item = &'i str>) -> io::Result<()> {
        let lines: String = ids.flat_map(|id| [id, "\n"]).collect();
        self.ids.write_all(lines.as_bytes())
    }

    /// The next object asked for. An error leaves nothing more to read.
    pub(crate) fn next(&mut self, hold: Hold) -> io::Result<Object> {
        let mut header = String::new();
        if self.answers.read_line(&mut header)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // `<id> <type> <size>`, or `<id> missing`.
        let Some(size) = size_in(&header) else {
            return Ok(Object::Missing);
        };
        let mut object = (&mut self.answers).take(size);
        let mut bytes = Vec::new();
        let object = if size > MAX_BLOB {
            Object::TooLarge(size)
        } else {
            (&mut object)
                .take(BINARY_WINDOW as u64)
                .read_to_end(&mut bytes)?;
            if hold == Hold::Text && is_binary(&bytes) {
                Object::Binary
            } else {
                bytes.reserve_exact(usize::try_from(object.limit()).unwrap_or(0));
                object.read_to_end(&mut bytes)?;
                if bytes.len() as u64 != size {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                Object::Held(bytes)
            }
        };
        self.pass_rest(size, &object)?;
        Ok(object)
    }

    /// Read past what is left of an object of `size` bytes, and the line break
    /// after it.
    fn pass_rest(&mut self, size: u64, object: &Object) -> io::Result<()> {
        let read = match object {
            Object::Held(_) => size,
            Object::Binary => size.min(BINARY_WINDOW as u64),
            Object::TooLarge(_) | Object::Missing => 0,
        };
        let left = size - read + 1;
        let passed = io::copy(&mut (&mut self.answers).take(left), &mut io::sink())?;
        if passed == left {
            Ok(())
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        process::stop(&mut self.child);
    }
}

/// The size of each of the objects `ids` that the repository at `dir` holds,
/// by its id. None is read.
pub(crate) fn sizes<'i>(
    dir: &Path,
    ids: impl Iterator<Item = &'i str>,
) -> Result<HashMap<String, u64>, GitError> {
    let input: String = ids.flat_map(|id| [id, "\n"]).collect();
    if input.is_empty() {
        return Ok(HashMap::new());
    }
    let git = Git::new(dir, "cat-file").args(&["--batch-check"]).offline();
    let printed = git.input(input).run()?;
    let sizes = printed.lines().filter_map(|line| {
        let (id, _) = line.split_once(' ')?;
        Some((id.to_owned(), size_in(line)?))
    });
    Ok(sizes.collect())
}

/// The size at the end of a line of `git cat-file`; `None` where the line says
/// that the object is missing.
fn size_in(line: &str) -> Option<u64> {
    line.trim_end().rsplit(' ').next()?.parse().ok()
}
