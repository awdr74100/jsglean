//! What is printed.

use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

use jsglean::{Reading, Source};
use serde::Serialize;
use url::Url;

/// A line of output.
#[derive(Serialize, Debug, Clone, Default)]
pub struct Record {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<&'static str>,
    pub kind: &'static str,
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub page: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub query: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<String>,
    #[serde(flatten)]
    pub place: Option<Place>,
}

/// Where a route is called.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub line: usize,
    /// In characters, from 1.
    pub column: usize,
    pub code: String,
}

/// The routes of a page as they are printed.
pub fn records(
    r: Reading,
    sources: &[Source],
    base: Option<&Url>,
    page: &str,
    built: bool,
    context: bool,
) -> Vec<Record> {
    let mut lines: Vec<Option<Vec<usize>>> = vec![None; sources.len()];
    let mut place = |script: usize, pos: u32| {
        context.then(|| {
            let text = &sources[script].text;
            let starts = lines[script].get_or_insert_with(|| {
                std::iter::once(0)
                    .chain(memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i + 1))
                    .collect()
            });
            find_place(text, starts, pos as usize)
        })
    };
    let mut out = Vec::with_capacity(r.routes.len() + r.literals.len());
    for r in r.routes {
        let (url, kind) = if r.partial {
            (format!("{{base}}{}", r.path), "partial")
        } else {
            (absolute(base, &r.path), "built")
        };
        out.push(Record {
            url,
            method: r.method.map(jsglean::find::Method::as_str),
            kind,
            source: sources[r.script].url.clone(),
            page: page.to_owned(),
            query: r.query,
            body: r.body,
            place: place(r.script, r.pos),
        });
    }
    if !built {
        for (path, script, pos) in r.literals {
            out.push(Record {
                url: absolute(base, &path),
                kind: "literal",
                source: sources[script].url.clone(),
                page: page.to_owned(),
                place: place(script, pos),
                ..Record::default()
            });
        }
    }
    out
}

/// A path against the page's base; as it is, where there is none.
fn absolute(base: Option<&Url>, path: &str) -> String {
    match base.and_then(|b| b.join(path).ok()) {
        Some(u) => u.as_str().replace("%7Bx%7D", "{x}"),
        None => path.to_owned(),
    }
}

fn find_place(text: &str, starts: &[usize], pos: usize) -> Place {
    let pos = text.floor_char_boundary(pos);
    let line = starts.partition_point(|&s| s <= pos);
    let start = starts[line - 1];
    let end = starts.get(line).map_or(text.len(), |e| e - 1);
    // a bundle is one long line: only the code around the call says something
    let from = text.floor_char_boundary(pos.saturating_sub(20).max(start));
    let to = text.floor_char_boundary((pos + 120).min(end));
    Place {
        line,
        column: text[start..pos].chars().count() + 1,
        code: text[from..to.max(from)].trim().to_owned(),
    }
}

/// Where output goes: standard output, a file made whole by a rename at the
/// end, or a device written directly.
enum Target {
    Direct,
    File { temp: PathBuf, to: PathBuf },
}

/// Prints each route once across all pages: a URL once per method, and
/// without one only if it was not printed with one.
pub struct Printer {
    out: BufWriter<Box<dyn Write + Send>>,
    target: Target,
    pub jsonl: bool,
    pub limit: Option<usize>,
    pub summary: bool,
    seen: HashSet<String>,
    printed: usize,
    omitted: usize,
    kinds: BTreeMap<&'static str, usize>,
    methods: BTreeMap<&'static str, usize>,
    prefixes: BTreeMap<String, usize>,
}

impl Printer {
    pub fn new(to: Option<&Path>) -> io::Result<Self> {
        let (out, target): (Box<dyn Write + Send>, _) = match to {
            None => (Box::new(io::stdout()), Target::Direct),
            Some(to) => open(to)?,
        };
        Ok(Self {
            out: BufWriter::new(out),
            target,
            jsonl: false,
            limit: None,
            summary: false,
            seen: HashSet::new(),
            printed: 0,
            omitted: 0,
            kinds: BTreeMap::new(),
            methods: BTreeMap::new(),
            prefixes: BTreeMap::new(),
        })
    }

    pub fn print(&mut self, r: &Record) -> io::Result<()> {
        let method = r.method.unwrap_or_default();
        let bare = format!(" {}", r.url);
        if method.is_empty() && self.seen.contains(&bare)
            || !self.seen.insert(format!("{method} {}", r.url))
        {
            return Ok(());
        }
        self.seen.insert(bare);
        *self.kinds.entry(r.kind).or_default() += 1;
        if self.summary {
            if r.kind != "literal" {
                *self
                    .methods
                    .entry(r.method.unwrap_or("unknown"))
                    .or_default() += 1;
                *self.prefixes.entry(prefix(&r.url)).or_default() += 1;
            }
            return Ok(());
        }
        if self.limit.is_some_and(|n| self.printed >= n) {
            self.omitted += 1;
            return Ok(());
        }
        self.printed += 1;
        if self.jsonl {
            return self.json(r);
        }
        if !method.is_empty() {
            write!(self.out, "{method} ")?;
        }
        write!(self.out, "{}", printable(&r.url))?;
        if let Some(p) = &r.place {
            write!(
                self.out,
                "\t{}:{}:{}\t{}",
                printable(&r.source),
                p.line,
                p.column,
                printable(&p.code)
            )?;
        }
        writeln!(self.out)
    }

    fn json(&mut self, v: &impl Serialize) -> io::Result<()> {
        serde_json::to_writer(&mut self.out, v)?;
        self.out.write_all(b"\n")
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    /// Says what is missing, prints the summary, and puts the file in place.
    /// Gives a warning about routes not printed.
    pub fn finish(mut self, lacks: &[String]) -> io::Result<Option<String>> {
        if self.summary {
            self.summarize(lacks)?;
        } else if self.jsonl {
            if !lacks.is_empty() {
                self.json(&serde_json::json!({ "kind": "incomplete", "reasons": lacks }))?;
            }
            if self.omitted > 0 {
                self.json(&serde_json::json!({ "kind": "omitted", "count": self.omitted }))?;
            }
        }
        self.out.flush()?;
        drop(std::mem::replace(
            &mut self.out,
            BufWriter::new(Box::new(io::sink())),
        ));
        if let Target::File { temp, to } = std::mem::replace(&mut self.target, Target::Direct) {
            fs::rename(&temp, &to).inspect_err(|_| drop(fs::remove_file(&temp)))?;
        }
        let n = self.omitted;
        Ok((n > 0).then(|| {
            format!(
                "{} not printed (-limit)",
                jsglean::fetch::count(n, "more route")
            )
        }))
    }

    fn summarize(&mut self, lacks: &[String]) -> io::Result<()> {
        let mut top: Vec<(String, usize)> =
            std::mem::take(&mut self.prefixes).into_iter().collect();
        top.sort_by_key(|(p, n)| (std::cmp::Reverse(*n), p.clone()));
        let rest = top.len().saturating_sub(self.limit.unwrap_or(20));
        top.truncate(self.limit.unwrap_or(20));
        let of = |k: &str| self.kinds.get(k).copied().unwrap_or(0);
        let (built, partial, literal) = (of("built"), of("partial"), of("literal"));
        if self.jsonl {
            let top: Vec<_> = top
                .iter()
                .map(|(p, n)| serde_json::json!({ "url": p, "routes": n }))
                .collect();
            let v = serde_json::json!({
                "kind": "summary", "built": built, "partial": partial, "literal": literal,
                "methods": self.methods, "prefixes": top, "more_prefixes": rest, "incomplete": lacks,
            });
            return self.json(&v);
        }
        writeln!(
            self.out,
            "{built} built, {partial} partial, {literal} literal"
        )?;
        let methods: Vec<String> = self
            .methods
            .iter()
            .map(|(m, n)| format!("{m} {n}"))
            .collect();
        if !methods.is_empty() {
            writeln!(self.out, "{}", methods.join(", "))?;
        }
        for (p, n) in &top {
            writeln!(self.out, "{n:>5}  {}", printable(p))?;
        }
        if rest > 0 {
            writeln!(
                self.out,
                "       and {}",
                jsglean::fetch::count(rest, "more prefix").replace("prefixs", "prefixes")
            )?;
        }
        for l in lacks {
            writeln!(self.out, "incomplete: {}", printable(l))?;
        }
        Ok(())
    }
}

impl Drop for Printer {
    fn drop(&mut self) {
        // not finished: no half-written file is left
        if let Target::File { temp, .. } = &self.target {
            let _ = fs::remove_file(temp);
        }
    }
}

fn open(to: &Path) -> io::Result<(Box<dyn Write + Send>, Target)> {
    // through links, to the file that writing would write
    let real = match fs::canonicalize(to) {
        Ok(p) => p,
        // new, or a link to what is not there yet
        Err(_) if fs::symlink_metadata(to).is_err() => to.to_owned(),
        Err(_) => return Ok((Box::new(fs::File::create(to)?), Target::Direct)),
    };
    let meta = fs::metadata(&real);
    if meta.as_ref().is_ok_and(fs::Metadata::is_dir) {
        return Err(io::Error::other("is a directory"));
    }
    let descriptor =
        real.starts_with("/dev") || real.starts_with("/proc") || to.starts_with("/dev");
    if descriptor || meta.as_ref().is_ok_and(|m| !m.is_file()) {
        let f = fs::OpenOptions::new()
            .append(descriptor)
            .write(true)
            .open(to)?;
        return Ok((Box::new(f), Target::Direct));
    }
    let dir = real
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = dir.join(format!(".jsglean-{}.tmp", std::process::id()));
    let f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    if let Ok(m) = meta {
        fs::set_permissions(&temp, m.permissions())
            .inspect_err(|_| drop(fs::remove_file(&temp)))?;
    }
    Ok((Box::new(f), Target::File { temp, to: real }))
}

/// An address up to its second path segment, or its third behind `/api/v1`.
fn prefix(url: &str) -> String {
    let start = url.find("://").map_or(0, |i| i + 3);
    let path = url[start..].find('/').map_or(url.len(), |i| start + i);
    let end = url.find('?').unwrap_or(url.len()).max(path);
    let mut kept = path;
    let mut left = 2;
    for part in url[path..end].split('/').skip(1) {
        let fixed = matches!(part, "api" | "rest") || part.len() <= 3 && part.starts_with('v');
        if left == 0 || part == "{x}" {
            break;
        }
        kept += 1 + part.len();
        left -= usize::from(!fixed);
    }
    url[..kept].to_owned()
}

/// Escapes what could forge a line of output or move a terminal's cursor.
pub fn printable(s: &str) -> std::borrow::Cow<'_, str> {
    let bad = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{2028}' | '\u{2029}' | '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{fffd}'
            )
            || ('\u{202a}'..='\u{202e}').contains(&c)
            || ('\u{2066}'..='\u{2069}').contains(&c)
    };
    if !s.contains(bad) {
        return s.into();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if bad(c) {
            let mut b = [0; 4];
            c.encode_utf8(&mut b).bytes().for_each(|b| {
                let _ = write!(out, "%{b:02X}");
            });
        } else {
            out.push(c);
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(printable("/a\n\u{1b}[2J\u{202e}é"), "/a%0A%1B[2J%E2%80%AEé");
    }

    #[test]
    fn prefixes_reach_past_the_version() {
        assert_eq!(
            prefix("https://a.test/api/v1/users/{x}/posts"),
            "https://a.test/api/v1/users"
        );
        assert_eq!(prefix("/users/me/posts?x=1"), "/users/me");
        assert_eq!(prefix("{base}/a"), "{base}/a");
        assert_eq!(prefix("https://a.test"), "https://a.test");
    }

    #[test]
    fn places_count_lines_and_characters() {
        let text = "a\nüb fetch('/x')\nc";
        let starts = [0, 2, text.len() - 1];
        let p = find_place(text, &starts, 6);
        assert_eq!(
            (p.line, p.column, p.code.as_str()),
            (2, 4, "üb fetch('/x')")
        );
    }
}
