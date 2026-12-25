//! Reading in a process of its own.
//!
//! What a site serves can overflow a parser's stack, which ends the process,
//! keep it busy for hours, or fill the memory. So scripts are read in a child:
//! when it fails, the script to blame is left unparsed and another child reads
//! the rest.

use std::{
    collections::BTreeSet,
    io::{self, BufRead as _, BufReader, BufWriter, Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{Reading, Source, Task, read, scan};

/// The argument that makes the command a worker.
pub const ARGUMENT: &str = "--worker";

/// Reading recurses as deep as scripts nest.
const STACK: usize = 64 << 20;
/// Children tried for one page.
const TRIES: usize = 8;
/// How long the parsing of one script may take.
const PARSE: Duration = Duration::from_secs(8);

/// The exit status of a child that takes too much memory.
const FULL: i32 = 3;

/// What a child is given: this as a line of JSON, then every text.
#[derive(Serialize, Deserialize)]
struct Job {
    /// Each script's address and length.
    scripts: Vec<(String, usize)>,
    imports: Vec<(String, String)>,
    plain: Vec<usize>,
    first: Vec<usize>,
    /// In bytes; 0 is no bound.
    memory: usize,
}

/// What a child says, a line of JSON each.
#[derive(Serialize, Deserialize)]
enum Word {
    Start(usize),
    End(usize),
    /// It takes more memory than it may.
    Full,
    Done(Reading),
}

/// How long and how large reading may get.
#[derive(Clone, Debug, Default)]
pub struct Limits {
    /// Bytes of memory the child may take.
    pub memory: usize,
    /// When it is asked to end with what it has.
    pub soft: Option<Instant>,
    /// When it is ended.
    pub hard: Option<Instant>,
}

/// Reads the scripts of a page in a child process, and says what went wrong.
pub fn resolve(
    sources: &[Source],
    imports: &[(String, String)],
    limits: &Limits,
) -> (Reading, Vec<String>) {
    let mut lacks = Vec::new();
    let mut plain: BTreeSet<usize> = BTreeSet::new();
    let mut first: Vec<usize> = Vec::new();
    let name = |i: usize| &sources[i].url;
    for _ in 0..TRIES {
        if limits.soft.is_some_and(|t| Instant::now() >= t) {
            break;
        }
        let job = Job {
            scripts: sources
                .iter()
                .map(|s| (s.url.clone(), s.text.len()))
                .collect(),
            imports: imports.to_vec(),
            plain: plain.iter().copied().collect(),
            first: first.clone(),
            memory: limits.memory,
        };
        match child(&job, sources, limits) {
            Ok((r, whole)) => {
                if !whole {
                    lacks.push(
                        "the time limit (-max-time) was reached before every call was followed"
                            .into(),
                    );
                }
                return (r, lacks);
            }
            Err(Failure::Start(e)) => {
                lacks.push(format!("the reader could not be started: {e}"));
                return (scan(sources), lacks);
            }
            Err(Failure::Late) => break,
            Err(Failure::Slow(at)) => {
                for i in at {
                    lacks.push(format!(
                        "{}: took too long to parse; read only for the paths it writes out",
                        name(i)
                    ));
                    plain.insert(i);
                }
            }
            Err(Failure::Crash(at)) => match at[..] {
                [] => {
                    lacks.push("the reader failed (a bug: please report it); only paths written out were read".into());
                    return (scan(sources), lacks);
                }
                [i] => {
                    lacks.push(format!(
                        "{}: could not be parsed; read only for the paths it writes out",
                        name(i)
                    ));
                    plain.insert(i);
                    first.retain(|&j| j != i);
                }
                // which of them it was, the next child tells
                _ => first = at,
            },
            Err(Failure::Full) => {
                // the largest are left out until half of what was read is left
                let mut left: Vec<usize> =
                    (0..sources.len()).filter(|i| !plain.contains(i)).collect();
                left.sort_by_key(|&i| std::cmp::Reverse(sources[i].text.len()));
                let mut size: usize = left.iter().map(|&i| sources[i].text.len()).sum();
                let half = size / 2;
                let mut n = 0;
                for i in left {
                    if size <= half {
                        break;
                    }
                    size -= sources[i].text.len();
                    plain.insert(i);
                    n += 1;
                }
                lacks.push(format!(
                    "the memory limit (-max-memory) was reached: {} read only for the paths written out",
                    crate::fetch::count(n, "large script")
                ));
            }
        }
    }
    if limits.soft.is_some_and(|t| Instant::now() >= t) {
        lacks.push(
            "the time limit (-max-time) was reached: only paths written out were read".into(),
        );
    } else {
        lacks.push("reading failed too often: only paths written out were read".into());
    }
    (scan(sources), lacks)
}

enum Failure {
    Start(io::Error),
    /// While parsing these scripts, or later if there are none.
    Crash(Vec<usize>),
    Slow(Vec<usize>),
    Full,
    Late,
}

/// Ends a child whatever happens here.
struct Ended(Child);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Has a child do a job; says whether it could finish.
fn child(job: &Job, sources: &[Source], limits: &Limits) -> Result<(Reading, bool), Failure> {
    let exe = std::env::current_exe().map_err(Failure::Start)?;
    let mut child = Ended(
        Command::new(exe)
            .arg(ARGUMENT)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(Failure::Start)?,
    );
    let (Some(mut stdin), Some(stdout)) = (child.0.stdin.take(), child.0.stdout.take()) else {
        unreachable!("both are piped")
    };
    thread::scope(|scope| {
        let (send, words) = mpsc::channel();
        scope.spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(word) = serde_json::from_str::<Word>(&line) else {
                    break;
                };
                if send.send(word).is_err() {
                    break;
                }
            }
        });
        // a child that failed takes no more; its silence tells the rest
        let fed = scope.spawn(move || -> io::Result<_> {
            let mut to = BufWriter::with_capacity(1 << 16, &mut stdin);
            serde_json::to_writer(&mut to, job)?;
            to.write_all(b"\n")?;
            for s in sources {
                to.write_all(s.text.as_bytes())?;
            }
            to.flush()?;
            drop(to);
            Ok(stdin)
        });
        let mut feeding = Some(fed);
        let mut stdin = None;
        let mut asked = false;
        let mut open: Vec<(usize, Instant)> = Vec::new();
        let result = loop {
            let now = Instant::now();
            if feeding
                .as_ref()
                .is_some_and(thread::ScopedJoinHandle::is_finished)
            {
                stdin = feeding
                    .take()
                    .and_then(|f| f.join().ok())
                    .and_then(Result::ok);
            }
            if limits.hard.is_some_and(|t| now >= t) {
                break Err(Failure::Late);
            }
            if !asked
                && limits.soft.is_some_and(|t| now >= t)
                && let Some(to) = &mut stdin
            {
                asked = true;
                let _ = to.write_all(b"s").and_then(|()| to.flush());
            }
            let slow: Vec<usize> = open
                .iter()
                .filter(|(_, t)| now - *t > PARSE)
                .map(|(i, _)| *i)
                .collect();
            if !slow.is_empty() {
                break Err(Failure::Slow(slow));
            }
            match words.recv_timeout(Duration::from_millis(20)) {
                Ok(Word::Start(i)) => open.push((i, Instant::now())),
                Ok(Word::End(i)) => open.retain(|(j, _)| *j != i),
                Ok(Word::Full) => break Err(Failure::Full),
                Ok(Word::Done(r)) => break Ok((r, !asked)),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let mut at: Vec<usize> = open.iter().map(|(i, _)| *i).collect();
                    at.sort_unstable();
                    if child.0.wait().is_ok_and(|s| s.code() == Some(FULL)) {
                        break Err(Failure::Full); // told in the middle of a word
                    }
                    break Err(Failure::Crash(at));
                }
            }
        };
        // the threads here end when its pipes close
        let _ = child.0.kill();
        result
    })
}

/// Runs as a worker: reads a job, answers it, and gives the exit status.
#[must_use]
pub fn run() -> u8 {
    match serve() {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn serve() -> io::Result<()> {
    let mut from = BufReader::with_capacity(1 << 16, io::stdin());
    let mut line = String::new();
    from.read_line(&mut line)?;
    let job: Job = serde_json::from_str(&line)?;
    let mut sources = Vec::with_capacity(job.scripts.len());
    for (url, len) in job.scripts {
        let mut text = vec![0; len];
        from.read_exact(&mut text)?;
        let text = String::from_utf8(text).map_err(io::Error::other)?;
        sources.push(Source { url, text });
    }
    let stop = Arc::new(AtomicBool::new(false));
    let told = stop.clone();
    thread::spawn(move || {
        let mut b = [0];
        // the parent asks for an end by a byte, or is gone
        match from.read(&mut b) {
            Ok(1) => told.store(true, Ordering::Relaxed),
            _ => std::process::exit(1),
        }
    });
    let out = Mutex::new(io::stdout());
    let say = |word: &Word| {
        // a word that is no JSON is one the parent never hears: end
        let Ok(mut line) = serde_json::to_vec(word) else {
            std::process::exit(1)
        };
        line.push(b'\n');
        let mut out = out
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if out.write_all(&line).and_then(|()| out.flush()).is_err() {
            std::process::exit(1);
        }
    };
    if job.memory > 0 {
        let most = job.memory;
        thread::spawn(move || {
            loop {
                if memory_stats::memory_stats().is_some_and(|m| m.physical_mem > most) {
                    // written past the lock's holder, which may be the one
                    // that is filling the memory
                    let _ = io::stdout()
                        .write_all(b"\"Full\"\n")
                        .and_then(|()| io::stdout().flush());
                    std::process::exit(FULL);
                }
                #[expect(
                    clippy::disallowed_methods,
                    reason = "no event tells that memory has grown: it is sampled"
                )]
                thread::sleep(Duration::from_millis(10));
            }
        });
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .stack_size(STACK)
        .build()
        .map_err(io::Error::other)?;
    let task = Task {
        sources: &sources,
        imports: &job.imports,
        plain: &job.plain,
        first: &job.first,
        stop,
        note: &|i, start| say(&if start { Word::Start(i) } else { Word::End(i) }),
    };
    let reading = pool.install(|| read(&task));
    say(&Word::Done(reading));
    Ok(())
}
