//! Collects the scripts a page gives a browser: those its HTML names, those
//! written in it, and those they load in turn, the chunks a bundler's runtime
//! names by id included.

pub mod html;
pub mod net;
pub mod site;

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use url::Url;

use crate::{Source, loads::Loads};
use html::Document;
use net::{Client, Error, Got, shown};
use site::{Rules, Scope, private_host, site};

/// Redirects one request follows.
const REDIRECTS: usize = 5;
/// Scripts of one page fetched at once; the rate still holds.
const AT_ONCE: usize = 8;
/// Bundler runtimes followed for one page.
const RUNTIMES: usize = 16;
/// Scripts written in a page that are kept apart; the rest are joined. They
/// share one scope, so joined they read as the browser runs them.
const INLINE: usize = 64;

/// How to fetch, and how much.
#[derive(Clone, Debug)]
pub struct Options {
    pub scope: Scope,
    /// Requests for a page, its scripts and redirects included.
    pub max_requests: usize,
    /// Bytes read of one page or script.
    pub max_script: usize,
    /// Bytes read for a page and all its scripts.
    pub max_bytes: usize,
    /// For one request.
    pub timeout: Duration,
    /// Between two requests to one host.
    pub apart: Duration,
    /// When everything has to be done.
    pub deadline: Option<Instant>,
    /// Sent to the page's site only.
    pub headers: Vec<(String, String)>,
    /// The host asked for, where it is not the address's.
    pub host: Option<String>,
    pub proxy: Option<String>,
    pub insecure: bool,
    pub user_agent: String,
}

/// A page and its scripts.
#[derive(Debug)]
pub struct Page {
    pub url: Url,
    /// What relative routes are relative to.
    pub base: Url,
    pub scripts: Vec<Source>,
    /// What the page's import maps call its scripts.
    pub imports: Vec<(String, String)>,
    /// What was not read, and why.
    pub lacks: Vec<String>,
    /// What was left alone as asked.
    pub notes: Vec<String>,
}

/// Reads an address a user gives: a URL, or a host, read over HTTPS.
pub fn page_url(s: &str) -> Result<Url, String> {
    let s = s.trim();
    let whole = if s.contains("://") {
        s.to_owned()
    } else {
        format!("https://{s}")
    };
    match Url::parse(&whole) {
        Ok(u) if site::is_web(&u) => Ok(u),
        _ => Err(format!("not an http(s) URL: {:?}", redact(s))),
    }
}

/// Takes a user name and password out of an address that may not parse.
fn redact(s: &str) -> String {
    let Some((scheme, rest)) = s.split_once("://") else {
        return s.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].rfind('@').map_or(0, |i| i + 1);
    format!("{scheme}://{}", &rest[host..])
}

/// Fetches a page and its scripts.
pub fn page(client: &Client, options: &Options, at: &str) -> Result<Page, String> {
    let given = page_url(at)?;
    let mut rules = Rules {
        private: private_host(&given),
        page: given.clone(),
        given: given.clone(),
        scope: options.scope,
    };
    let (asked, got) = client.get(
        &rules,
        &given,
        options.max_script,
        options.max_requests,
        true,
    );
    let got = got.map_err(|e| format!("{}: {e}", shown(&given)))?;
    rules.page = got.at.clone();
    rules.private = got.private;
    let doc = Document::read(&got.text, &got.at);
    let base = doc.base.clone().unwrap_or_else(|| got.at.clone());
    let mut g = Gather {
        client,
        options,
        out: Page {
            url: got.at.clone(),
            base: base.clone(),
            scripts: Vec::new(),
            imports: Vec::new(),
            lacks: Vec::new(),
            notes: Vec::new(),
        },
        requests: options.max_requests.saturating_sub(asked),
        room: options.max_bytes.saturating_sub(got.text.len()),
        rules,
        queue: Queue {
            most: 2 * options.max_requests.max(1),
            ..Queue::default()
        },
        ids: Vec::new(),
        known: HashSet::new(),
        have: HashSet::new(),
        runtimes: Vec::new(),
        found: Vec::new(),
        outside: 0,
        elsewhere: false,
    };
    if got.truncated {
        g.lack(format!(
            "{}: read only the first {} bytes",
            shown(&given),
            options.max_script
        ));
    }
    for m in &doc.maps {
        g.import_map(m, &base);
    }
    for s in &doc.scripts {
        g.push(&base, s, true);
    }
    let mut inline = doc.inline.clone();
    if inline.len() > INLINE {
        let rest = inline.split_off(INLINE - 1).join("\n;\n");
        inline.push(rest);
    }
    let page = shown(&got.at);
    for (i, text) in inline.into_iter().enumerate() {
        g.read(&text, &base);
        g.out.scripts.push(Source {
            url: format!("{page}#inline-{i}"),
            text,
        });
    }
    if let Some(text) = doc.forms_script(&base, &got.at) {
        g.out.scripts.push(Source {
            url: format!("{page}#forms"),
            text,
        });
    }
    // whatever an import map names is what the page may load
    let named: Vec<String> = g.out.imports.iter().map(|(_, to)| to.clone()).collect();
    for to in named {
        g.push(&base, &to, true);
    }
    g.run();
    Ok(g.out)
}

/// A script to fetch: one address, or several it may be at.
#[derive(Debug)]
struct Job {
    order: usize,
    at: Vec<Url>,
    /// The page itself names it: its failure is told.
    named: bool,
    /// A name whose directory is guessed.
    guess: Option<String>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    seen: HashSet<String>,
    tried: HashSet<String>,
    /// Directories a guessed name was found under.
    good: HashSet<String>,
    most: usize,
    dropped: usize,
    next: usize,
}

struct Gather<'a> {
    client: &'a Client,
    options: &'a Options,
    rules: Rules,
    out: Page,
    requests: usize,
    room: usize,
    queue: Queue,
    /// Chunks asked for by id, and the runtimes that name them.
    ids: Vec<String>,
    known: HashSet<String>,
    runtimes: Vec<Loads>,
    have: HashSet<String>,
    /// By whether the page names it, its order there, and its address.
    found: Vec<((bool, usize, String), Source)>,
    /// Scripts the page names that are out of scope, and whether some are
    /// of another site.
    outside: usize,
    elsewhere: bool,
}

/// What came of a job.
struct Done {
    n: usize,
    job: Job,
    /// Where it was found, and what was there.
    got: Option<(Url, Got)>,
    failed: Option<(Url, Error)>,
    asked: usize,
    allowed: usize,
    room: usize,
}

impl Gather<'_> {
    fn lack(&mut self, why: String) {
        self.out.lacks.push(why);
    }

    fn import_map(&mut self, text: &str, base: &Url) {
        let Ok(map) = serde_json::from_str::<serde_json::Value>(text) else {
            return;
        };
        let Some(imports) = map.get("imports").and_then(|i| i.as_object()) else {
            return;
        };
        for (name, to) in imports.iter().take(10_000) {
            if let Some(to) = to.as_str().and_then(|t| base.join(t).ok())
                && !name.ends_with('/')
            {
                self.out.imports.push((name.clone(), to.into()));
            }
        }
    }

    /// Queues what a script loads. Every runtime meets every id once.
    fn read(&mut self, text: &str, from: &Url) {
        let l = Loads::read(text);
        let mapped: HashSet<&String> = l
            .imports
            .iter()
            .filter(|s| self.out.imports.iter().any(|(n, _)| n == *s))
            .collect();
        for name in l
            .files
            .iter()
            .chain(l.imports.iter().filter(|s| s.starts_with(['.', '/'])))
        {
            if !mapped.contains(name) {
                self.push(from, name, false);
            }
        }
        // more ids than there are requests lead nowhere
        let most = (4 * self.options.max_requests.max(1)).min(10_000);
        let mut fresh = Vec::new();
        for id in &l.ids {
            if self.ids.len() < most && self.known.insert(id.clone()) {
                self.ids.push(id.clone());
                fresh.push(id.clone());
            }
        }
        let mut names: Vec<String> = self
            .runtimes
            .iter()
            .flat_map(|r| r.chunks(&fresh))
            .collect();
        if l.is_runtime() && self.runtimes.len() < RUNTIMES {
            names.extend(l.listed());
            names.extend(l.chunks(&self.ids));
            self.runtimes.push(l);
        }
        for n in names {
            self.push(from, &n, false);
        }
    }

    fn push(&mut self, from: &Url, name: &str, named: bool) {
        let mut at = candidates(from, name.trim());
        if named {
            at.truncate(1);
        }
        let guess = (at.len() > 1).then(|| name.trim().to_owned());
        if named
            && let Some(u) = at.first()
            && !self.rules.in_scope(u)
        {
            self.outside += 1;
            self.elsewhere |= site(u) != site(&self.rules.given);
        }
        at.retain(|u| self.rules.in_scope(u));
        let q = &mut self.queue;
        let Some(first) = at.first() else { return };
        if q.seen.contains(first.as_str()) {
            return;
        }
        if q.jobs.len() >= q.most {
            q.dropped += 1;
            return;
        }
        q.seen.insert(first.as_str().to_owned());
        q.jobs.push_back(Job {
            order: q.next,
            at,
            named,
            guess,
        });
        q.next += 1;
    }

    fn late(&self) -> bool {
        self.options.deadline.is_some_and(|d| Instant::now() >= d)
    }

    /// Fetches the queue and what it leads to. Answers are taken in the
    /// order they were asked for, and more is asked only then: how fast a
    /// site answers changes nothing.
    fn run(&mut self) {
        let (send, answers) = mpsc::channel::<Done>();
        let client = self.client;
        thread::scope(|scope| {
            let mut early: BTreeMap<usize, Done> = BTreeMap::new();
            let (mut asked, mut taken, mut guessing) = (0, 0, 0);
            let mut held: Vec<Job> = Vec::new();
            loop {
                while asked - taken < AT_ONCE && self.requests > 0 && self.room > 0 && !self.late()
                {
                    let Some(mut job) = self.queue.jobs.pop_front() else {
                        break;
                    };
                    if job.guess.is_some() && self.queue.good.is_empty() && guessing > 0 {
                        // one guess at a time until one is right: then the
                        // rest go straight there
                        held.push(job);
                        continue;
                    }
                    let mut at = self.queue.untried(&job);
                    if at.is_empty() {
                        continue;
                    }
                    let allowed = (at.len() + REDIRECTS).min(self.requests);
                    if at.len() > allowed {
                        let rest = at.split_off(allowed);
                        for u in &rest {
                            self.queue.tried.remove(u.as_str());
                        }
                        let (order, named, guess) = (job.order, job.named, job.guess.clone());
                        self.queue.jobs.push_front(Job {
                            order,
                            at: rest,
                            named,
                            guess,
                        });
                    }
                    job.at = at;
                    let room = self.options.max_script.min(self.room);
                    self.requests -= allowed;
                    self.room -= room;
                    guessing += usize::from(job.guess.is_some());
                    let (send, rules, n) = (send.clone(), self.rules.clone(), asked);
                    asked += 1;
                    scope.spawn(move || {
                        let mut d = Done {
                            n,
                            job,
                            got: None,
                            failed: None,
                            asked: 0,
                            allowed,
                            room,
                        };
                        for u in &d.job.at {
                            let (n, got) = client.get(&rules, u, room, allowed - d.asked, false);
                            d.asked += n;
                            match got {
                                Ok(got) => {
                                    d.got = Some((u.clone(), got));
                                    break;
                                }
                                Err(e) => {
                                    d.failed.get_or_insert((u.clone(), e));
                                }
                            }
                        }
                        // nobody waits any more only if the page was given up
                        let _ = send.send(d);
                    });
                }
                if asked == taken {
                    break;
                }
                let done = loop {
                    if let Some(d) = early.remove(&taken) {
                        break d;
                    }
                    let Ok(d) = answers.recv() else {
                        unreachable!("a sender is kept here")
                    };
                    early.insert(d.n, d);
                };
                taken += 1;
                self.requests += done.allowed - done.asked;
                self.room += done.room - done.got.as_ref().map_or(0, |(_, g)| g.text.len());
                guessing -= usize::from(done.job.guess.is_some());
                for j in held.drain(..).rev() {
                    self.queue.jobs.push_front(j);
                }
                self.settle(done);
            }
        });
        self.rest();
        self.found.sort_by(|a, b| a.0.cmp(&b.0));
        self.out
            .scripts
            .extend(self.found.drain(..).map(|(_, s)| s));
    }

    fn settle(&mut self, d: Done) {
        let Some((at, got)) = d.got else {
            if let Some((u, e)) = d.failed
                && d.job.named
            {
                self.lack(format!("{}: {e}", shown(&u)));
            }
            return;
        };
        if let Some(name) = &d.job.guess {
            self.queue.good.insert(directory(&at, name));
        }
        let url = shown(&got.at);
        if !self.have.insert(url.clone()) {
            return; // two names of one script
        }
        if got.truncated {
            self.lack(format!(
                "{}: read only the first {} bytes",
                shown(&at),
                got.text.len()
            ));
        }
        self.read(&got.text, &got.at);
        let order = if d.job.named {
            (false, d.job.order, String::new())
        } else {
            (true, 0, url.clone())
        };
        self.found.push((
            order,
            Source {
                url,
                text: String::from(&*got.text),
            },
        ));
    }

    /// Says what the limits left out.
    fn rest(&mut self) {
        let page = shown(&self.out.url);
        if self.outside > 0 {
            let wider = if self.elsewhere { "all" } else { "site" };
            let what = count(self.outside, "script");
            self.out.notes.push(format!(
                "{page}: {what} outside -scope not fetched; -scope {wider} reads more"
            ));
        }
        let left = self.queue.jobs.len();
        if left > 0 {
            let why = if self.late() {
                "the time limit (-max-time)".to_owned()
            } else if self.room == 0 {
                format!("the limit of {} bytes for a page", self.options.max_bytes)
            } else {
                format!(
                    "the limit of {} requests for a page (-max-requests)",
                    self.options.max_requests
                )
            };
            self.lack(format!(
                "{page}: {} not fetched: {why} was reached",
                count(left, "script")
            ));
        }
        if self.queue.dropped > 0 {
            let (n, most) = (count(self.queue.dropped, "script name"), self.queue.most);
            self.lack(format!(
                "{page}: {n} not followed: more than {most} were queued"
            ));
        }
    }
}

impl Queue {
    /// The addresses of a job not asked for yet, those in directories that
    /// were right before first.
    fn untried(&mut self, job: &Job) -> Vec<Url> {
        let good = |u: &Url| {
            job.guess
                .as_ref()
                .is_some_and(|n| self.good.contains(&directory(u, n)))
        };
        let (mut first, rest): (Vec<Url>, Vec<Url>) = job.at.iter().cloned().partition(good);
        first.extend(rest);
        first.retain(|u| self.tried.insert(u.as_str().to_owned()));
        first
    }
}

/// The directory a name was found under.
fn directory(u: &Url, name: &str) -> String {
    let path = name.split('?').next().unwrap_or_default();
    let dir = u.path().strip_suffix(path).unwrap_or(u.path());
    format!("{}{dir}", u.origin().ascii_serialization())
}

/// Where a script's name may lead. A URL, a path from the root and `./x` say
/// so themselves. Any other name may be relative to the script or to the
/// bundle's public path, so every directory above the script is a guess.
fn candidates(from: &Url, name: &str) -> Vec<Url> {
    let clean = |mut u: Url| {
        u.set_fragment(None);
        u
    };
    if name.is_empty() {
        return Vec::new();
    }
    if name.starts_with(['/', '.']) || Url::parse(name).is_ok() {
        return from.join(name).map(clean).into_iter().collect();
    }
    let mut out = Vec::new();
    let mut dir = from.join(".").ok();
    while let Some(d) = dir.take()
        && out.len() < 8
    {
        // `./` keeps `a:b.js` from being read as a scheme
        out.extend(d.join(&format!("./{name}")).map(clean));
        if d.path() != "/" {
            dir = d.join("..").ok();
        }
    }
    out
}

/// So many things, singular or plural.
#[must_use]
pub fn count(n: usize, thing: &str) -> String {
    if n == 1 {
        format!("1 {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn a_name_leads_to_every_directory_above() {
        let from = url("https://a.test/x/y/main.js?v=1");
        let got: Vec<String> = candidates(&from, "js/1.js")
            .into_iter()
            .map(Into::into)
            .collect();
        assert_eq!(
            got,
            [
                "https://a.test/x/y/js/1.js",
                "https://a.test/x/js/1.js",
                "https://a.test/js/1.js"
            ]
        );
        assert_eq!(
            candidates(&from, "./1.js#a"),
            [url("https://a.test/x/y/1.js")]
        );
        assert_eq!(
            candidates(&from, "//b.test/1.js"),
            [url("https://b.test/1.js")]
        );
    }

    #[test]
    fn passwords_are_not_shown() {
        assert_eq!(
            page_url("ftp://u:p@a.test/x").unwrap_err(),
            r#"not an http(s) URL: "ftp://a.test/x""#
        );
        assert_eq!(page_url("a.test").unwrap().as_str(), "https://a.test/");
    }
}
