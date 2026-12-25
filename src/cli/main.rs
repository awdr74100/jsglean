//! The command.

mod args;
mod output;

use std::{
    collections::HashSet,
    fs,
    io::{self, BufRead, IsTerminal as _, Read as _, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use args::{Args, Ask, USAGE};
use jsglean::{
    Source,
    fetch::{
        self, Options, count,
        net::{Client, shown},
    },
    worker::{self, Limits},
};
use output::{Printer, Record, printable, records};
use url::Url;

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Bytes read of one script or page.
const SCRIPT: usize = 16 << 20;
/// Bytes of scripts linked together. More are read in parts.
const TOGETHER: usize = 64 << 20;

const FAILED: u8 = 1;
const WRONG: u8 = 2;
/// What a shell gives for a command its reader left.
const CLOSED: u8 = 141;

/// The signal that ended the run, or 0.
fn signals() -> Arc<AtomicUsize> {
    let got = Arc::new(AtomicUsize::new(0));
    let again = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        // the first ends the run with what was found, a second at once
        let _ = signal_hook::flag::register_conditional_shutdown(sig, 128 + sig, again.clone());
        let _ = signal_hook::flag::register(sig, again.clone());
        let _ = signal_hook::flag::register_usize(sig, got.clone(), sig.unsigned_abs() as usize);
    }
    got
}

fn main() -> ExitCode {
    let given: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if given.first().is_some_and(|a| a == worker::ARGUMENT) {
        // a terminal's interrupt reaches the worker too; its parent ends it
        let _signals = signals();
        return ExitCode::from(worker::run());
    }
    let ask = args::parse(given).and_then(|a| match a {
        Ask::Run(a)
            if a.pages.is_empty()
                && a.files.is_empty()
                && a.list.is_none()
                && io::stdin().is_terminal() =>
        {
            Err("no input: give -u, -l or -f, or pipe pages in".into())
        }
        a => Ok(a),
    });
    let args = match ask {
        Ok(Ask::Run(a)) => *a,
        Ok(Ask::Help) => return say(USAGE),
        Ok(Ask::Version) => return say(concat!("jsglean ", env!("CARGO_PKG_VERSION"), "\n")),
        Err(e) => {
            eprintln!("jsglean: {}\nRun 'jsglean -h' for usage.", printable(&e));
            return ExitCode::from(WRONG);
        }
    };
    let got = signals();
    let code = match run(args, &got) {
        Ok(whole) => u8::from(!whole) * FAILED,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => CLOSED,
        Err(e) => {
            eprintln!("jsglean: {}", printable(&e.to_string()));
            FAILED
        }
    };
    // threads still waiting for a site or for input are not waited for
    let sig = got.load(Ordering::Relaxed);
    std::process::exit(match i32::try_from(sig) {
        Ok(sig) if sig > 0 => 128 + sig,
        _ => i32::from(code),
    })
}

fn say(text: &str) -> ExitCode {
    let _ = io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}

/// What came of a page, or of a part of the scripts on disk.
#[derive(Default)]
struct Outcome {
    records: Vec<Record>,
    /// What was not read, and why.
    lacks: Vec<String>,
    /// What the user may want to know besides.
    notes: Vec<String>,
}

/// What every page is read with.
struct Run {
    args: Args,
    start: Instant,
    /// One page's scripts are read at a time: each takes every core, and
    /// memory once.
    reading: Mutex<()>,
}

impl Run {
    /// A share of the time given has passed at this moment.
    fn at(&self, share: f64) -> Option<Instant> {
        self.args
            .max_time
            .and_then(|d| self.start.checked_add(d.mul_f64(share)))
    }

    fn read(
        &self,
        sources: &[Source],
        imports: &[(String, String)],
        base: Option<&Url>,
        page: &str,
    ) -> Outcome {
        let _one = self
            .reading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let limits = Limits {
            memory: self.args.max_memory,
            soft: self.at(0.85),
            hard: self.at(0.97),
        };
        let (reading, lacks) = worker::resolve(sources, imports, &limits);
        let records = records(
            reading,
            sources,
            base,
            page,
            self.args.built,
            self.args.context,
        );
        Outcome {
            records,
            lacks,
            notes: Vec::new(),
        }
    }

    fn page(&self, client: &Client, options: &Options, at: &str) -> Outcome {
        let page = match fetch::page(client, options, at) {
            Ok(p) => p,
            Err(e) => {
                return Outcome {
                    lacks: vec![e],
                    ..Outcome::default()
                };
            }
        };
        let mut out = self.read(
            &page.scripts,
            &page.imports,
            Some(&base_of(&page.base)),
            &shown(&page.url),
        );
        for l in &mut out.lacks {
            if !l.contains("://") {
                *l = format!("{}: {l}", shown(&page.url));
            }
        }
        out.lacks.splice(0..0, page.lacks);
        out.notes = page.notes;
        out
    }
}

fn base_of(u: &Url) -> Url {
    Url::parse(&shown(u)).unwrap_or_else(|_| u.clone())
}

/// Reads all there is; says whether that was everything.
fn run(args: Args, got: &AtomicUsize) -> io::Result<bool> {
    let named = |e: io::Error| match &args.out {
        Some(o) if e.kind() != io::ErrorKind::BrokenPipe => {
            io::Error::other(format!("-o {}: {e}", o.display()))
        }
        _ => e,
    };
    let mut out = Printer::new(args.out.as_deref()).map_err(named)?;
    (out.jsonl, out.limit, out.summary) = (args.jsonl, args.limit, args.summary);
    let silent = args.silent;
    let to = args.out.clone();
    let warn = |s: &str| {
        if !silent {
            let _ = writeln!(io::stderr(), "jsglean: {}", printable(s));
        }
    };
    let run = Arc::new(Run {
        args,
        start: Instant::now(),
        reading: Mutex::new(()),
    });
    let outcomes = if run.args.files.is_empty() {
        pages(&run)?
    } else {
        files(&run)
    };
    let mut lacks = Vec::new();
    'all: while let Some(next) = wait(&outcomes, got) {
        let Some(o) = wait(&next, got) else {
            if got.load(Ordering::Relaxed) == 0 {
                lacks.push("a page could not be read (a bug: please report it)".to_owned());
                warn(&lacks[lacks.len() - 1]);
                continue;
            }
            break 'all;
        };
        o.lacks.iter().chain(&o.notes).for_each(|s| warn(s));
        lacks.extend(o.lacks);
        for r in &o.records {
            out.print(r)?;
        }
        out.flush()?; // each page's routes as soon as they are known
    }
    if got.load(Ordering::Relaxed) > 0 {
        lacks.push("interrupted".into());
    }
    let left = out.finish(&lacks).map_err(|e| match &to {
        Some(o) => io::Error::other(format!("-o {}: {e}", o.display())),
        None => e,
    })?;
    if let Some(left) = left {
        warn(&left);
    }
    Ok(lacks.is_empty())
}

/// Waits for something, but not past an interrupt.
fn wait<T>(from: &mpsc::Receiver<T>, got: &AtomicUsize) -> Option<T> {
    loop {
        match from.recv_timeout(Duration::from_millis(50)) {
            Ok(v) => return Some(v),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) if got.load(Ordering::Relaxed) > 0 => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Outcomes in the order of the input, each when it is there.
type Outcomes = mpsc::Receiver<mpsc::Receiver<Outcome>>;

/// Reads pages, some at once.
fn pages(run: &Arc<Run>) -> io::Result<Outcomes> {
    let a = &run.args;
    let options = Options {
        scope: a.scope,
        max_requests: a.max_requests,
        max_script: SCRIPT,
        max_bytes: TOGETHER,
        timeout: a.timeout,
        apart: Duration::from_secs_f64(1.0 / a.rate),
        deadline: run.at(0.7),
        headers: a.headers.clone(),
        host: a.host.clone(),
        proxy: a.proxy.clone(),
        insecure: a.insecure,
        user_agent: a.user_agent.clone(),
    };
    let client =
        Client::new(options.clone()).map_err(|e| io::Error::other(format!("-proxy: {e}")))?;
    let client = Arc::new(client);
    // what waits here and the one being printed are the pages at once
    let (send, outcomes) = mpsc::sync_channel(a.workers.saturating_sub(2));
    let run = run.clone();
    thread::spawn(move || {
        let mut seen = HashSet::new();
        // false ends the input: nobody reads any more
        let mut read = |at: &str| {
            let at = at.trim();
            if at.is_empty() || at.starts_with('#') || !seen.insert(at.to_owned()) {
                return true;
            }
            let (done, outcome) = mpsc::sync_channel(1);
            if send.send(outcome).is_err() {
                return false;
            }
            let (run, client, options, at) =
                (run.clone(), client.clone(), options.clone(), at.to_owned());
            thread::spawn(move || {
                let _ = done.send(run.page(&client, &options, &at));
            });
            true
        };
        if !run.args.pages.iter().all(|p| read(p)) {
            return;
        }
        let list = run.args.list.as_deref();
        let (name, from): (&str, io::Result<Box<dyn BufRead>>) = match list {
            None if !run.args.pages.is_empty() => return,
            None | Some("-") => ("standard input", Ok(Box::new(io::stdin().lock()))),
            Some(f) => (
                f,
                fs::File::open(f).map(|f| Box::new(io::BufReader::new(f)) as _),
            ),
        };
        let failed = match from.and_then(narrow) {
            Err(e) => Some(e),
            Ok(from) => {
                let mut failed = None;
                for (i, line) in from.lines().enumerate() {
                    match line {
                        Ok(l)
                            if read(if i == 0 {
                                l.trim_start_matches('\u{feff}')
                            } else {
                                &l
                            }) => {}
                        Ok(_) => return,
                        Err(e) => {
                            failed = Some(e);
                            break;
                        }
                    }
                }
                failed
            }
        };
        if let Some(e) = failed {
            let (done, outcome) = mpsc::sync_channel(1);
            let _ = done.send(Outcome {
                lacks: vec![format!("{name}: {e}")],
                ..Outcome::default()
            });
            let _ = send.send(outcome);
        }
    });
    Ok(outcomes)
}

/// Reads the scripts on disk, in parts if they are many.
fn files(run: &Arc<Run>) -> Outcomes {
    let (send, outcomes) = mpsc::sync_channel(0);
    let run = run.clone();
    thread::spawn(move || {
        let give = |o: Outcome| {
            let (done, outcome) = mpsc::sync_channel(1);
            let _ = done.send(o);
            send.send(outcome).is_ok()
        };
        let mut o = Outcome::default();
        let mut paths = Vec::new();
        for f in &run.args.files {
            if f == "-" {
                paths.push(PathBuf::from("-"));
                continue;
            }
            let before = paths.len();
            let root = PathBuf::from(f);
            walk(&root, true, &mut paths, &mut o.lacks);
            if paths.len() == before && root.is_dir() {
                o.lacks.push(format!(
                    "{f}: no .js, .mjs or .cjs files: -f reads a build's output, not its source"
                ));
            }
        }
        let mut seen = HashSet::new();
        let mut part: Vec<Source> = Vec::new();
        let (mut size, mut parts) = (0, 0);
        for p in paths {
            let s = match read_file(&p, &mut o.lacks) {
                Ok(s) => s,
                Err(e) => {
                    o.lacks.push(format!("{}: {e}", p.display()));
                    continue;
                }
            };
            if !seen.insert(s.url.clone()) {
                continue;
            }
            if size + s.text.len() > TOGETHER {
                parts += 1;
                let mut now = run.read(&part, &[], run.args.base.as_ref(), "");
                now.lacks.splice(0..0, std::mem::take(&mut o.lacks));
                if !give(now) {
                    return;
                }
                part.clear();
                size = 0;
            }
            size += s.text.len();
            part.push(s);
        }
        let mut last = run.read(&part, &[], run.args.base.as_ref(), "");
        last.lacks.splice(0..0, o.lacks);
        if parts > 0 {
            last.notes.push(format!(
                "more than {} MB of scripts: read in {}, and calls between them were not followed",
                TOGETHER >> 20,
                count(parts + 1, "part")
            ));
        }
        give(last);
    });
    outcomes
}

/// Finds the scripts under a path, in a fixed order. Version control and
/// installed packages are left out; a link inside is not followed.
fn walk(p: &Path, root: bool, out: &mut Vec<PathBuf>, lacks: &mut Vec<String>) {
    let mut todo = vec![(p.to_owned(), root)];
    while let Some((p, root)) = todo.pop() {
        let meta = if root {
            fs::metadata(&p)
        } else {
            fs::symlink_metadata(&p)
        };
        let is_dir = match &meta {
            Ok(m) => m.is_dir(),
            Err(e) => {
                lacks.push(format!("{}: {e}", p.display()));
                continue;
            }
        };
        if !is_dir {
            let script = p.extension().is_some_and(|e| {
                ["js", "mjs", "cjs"]
                    .iter()
                    .any(|x| e.eq_ignore_ascii_case(x))
            });
            // a script may be a link to one, but not to a directory
            if root || script && p.is_file() {
                out.push(p);
            }
            continue;
        }
        if !root
            && p.file_name().is_some_and(|n| {
                [".git", ".hg", ".svn", "node_modules"]
                    .iter()
                    .any(|s| n == *s)
            })
        {
            continue;
        }
        match fs::read_dir(&p) {
            Ok(all) => {
                let mut all: Vec<PathBuf> = all.flatten().map(|e| e.path()).collect();
                all.sort();
                todo.extend(all.into_iter().rev().map(|p| (p, false)));
            }
            Err(e) => lacks.push(format!("{}: {e}", p.display())),
        }
    }
}

fn read_file(p: &Path, lacks: &mut Vec<String>) -> io::Result<Source> {
    let stdin = p.as_os_str() == "-";
    let mut b = Vec::new();
    let most = SCRIPT as u64 + 1;
    let url = if stdin {
        io::stdin().lock().take(most).read_to_end(&mut b)?;
        "stdin:/script.js".to_owned()
    } else {
        fs::File::open(p)?.take(most).read_to_end(&mut b)?;
        let whole = std::path::absolute(p)?;
        Url::from_file_path(&whole).map_or_else(|()| whole.display().to_string(), Into::into)
    };
    if b.len() > SCRIPT {
        b.truncate(SCRIPT);
        lacks.push(format!(
            "{}: read only the first {SCRIPT} bytes",
            if stdin {
                "standard input".into()
            } else {
                p.display().to_string()
            }
        ));
    }
    Ok(Source { url, text: text(b) })
}

/// A file's text. UTF-16 is told by its mark: Windows PowerShell's `>` writes it.
fn text(b: Vec<u8>) -> String {
    let wide = |unit: fn([u8; 2]) -> u16| {
        let units = b[2..].as_chunks::<2>().0.iter().map(|c| unit([c[0], c[1]]));
        char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    };
    if b.starts_with(&[0xFF, 0xFE]) {
        wide(u16::from_le_bytes)
    } else if b.starts_with(&[0xFE, 0xFF]) {
        wide(u16::from_be_bytes)
    } else {
        String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }
}

/// A list as UTF-8. Only a UTF-16 one is read whole first: any other is taken
/// line by line, as whatever writes it goes.
fn narrow(mut from: Box<dyn BufRead>) -> io::Result<Box<dyn BufRead>> {
    let start = from.fill_buf()?;
    if !start.starts_with(&[0xFF, 0xFE]) && !start.starts_with(&[0xFE, 0xFF]) {
        return Ok(from);
    }
    let mut b = Vec::new();
    from.take(SCRIPT as u64).read_to_end(&mut b)?;
    Ok(Box::new(io::Cursor::new(text(b))))
}
