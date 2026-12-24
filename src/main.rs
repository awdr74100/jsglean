//! The command.
use std::{fmt::Write as _, io::Write as _, path::{Path, PathBuf}, process::ExitCode};

use jsglean::{Source, resolve};
use serde::Serialize;
use url::Url;

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Reading recurses as deep as scripts nest.
const STACK: usize = 64 << 20;

#[derive(Serialize)]
struct Line<'a> {
    url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<&'a str>,
    kind: &'a str,
    source: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    page: &'a str,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    query: &'a [String],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    body: &'a [String],
}

fn walk(p: &Path, root: bool, out: &mut Vec<PathBuf>) {
    if p.is_dir() {
        let skip = p.file_name().is_some_and(|n| [".git", ".hg", ".svn", "node_modules"].iter().any(|s| n == *s));
        if skip && !root {
            return;
        }
        let mut all: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
        all.sort();
        all.iter().for_each(|p| walk(p, false, out));
    } else if root || p.extension().is_some_and(|e| ["js", "mjs", "cjs"].iter().any(|x| e.eq_ignore_ascii_case(x))) {
        out.push(p.to_owned());
    }
}

fn main() -> ExitCode {
    let (mut files, mut base, mut jsonl, mut built) = (Vec::new(), None, false, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.trim_start_matches('-') {
            "f" => files.extend(args.next()),
            "base" => base = args.next().and_then(|b| Url::parse(&b).ok()),
            "jsonl" => jsonl = true,
            "built" => built = true,
            _ => {}
        }
    }
    let mut paths = Vec::new();
    files.iter().for_each(|f| walk(Path::new(f), true, &mut paths));
    let sources: Vec<Source> = paths
        .iter()
        .filter_map(|p| {
            let text = String::from_utf8_lossy(&std::fs::read(p).ok()?).into_owned();
            Some(Source { url: Url::from_file_path(std::fs::canonicalize(p).ok()?).ok()?.into(), text })
        })
        .collect();
    let _ = rayon::ThreadPoolBuilder::new().stack_size(STACK).build_global();
    let r = rayon::scope(|_| resolve(&sources));
    let absolute = |p: &str| match &base {
        Some(b) => b.join(p).map_or_else(|_| p.to_owned(), |u| u.as_str().replace("%7B", "{").replace("%7D", "}")),
        None => p.to_owned(),
    };
    let mut out = String::new();
    let mut put = |url: String, method: Option<&str>, kind: &str, source: &str, query: &[String], body: &[String]| {
        if jsonl {
            let l = Line { url: &url, method, kind, source, page: "", query, body };
            let _ = writeln!(out, "{}", serde_json::to_string(&l).unwrap_or_default());
        } else {
            let _ = writeln!(out, "{}{}{url}", method.unwrap_or_default(), if method.is_some() { " " } else { "" });
        }
    };
    for r in &r.routes {
        let (url, kind) =
            if r.partial { (format!("{{base}}{}", r.path), "partial") } else { (absolute(&r.path), "built") };
        put(url, r.method.map(|m| m.as_str()), kind, &sources[r.script].url, &r.query, &r.body);
    }
    if !built {
        for (p, i, _) in &r.literals {
            put(absolute(p), None, "literal", &sources[*i].url, &[], &[]);
        }
    }
    let _ = std::io::stdout().write_all(out.as_bytes());
    ExitCode::SUCCESS
}
