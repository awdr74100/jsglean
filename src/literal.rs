//! Paths written out whole that no request was seen to send.

use rustc_hash::FxHashSet;

use crate::{eval::Part, ir::*, shape, world::World};

/// Reads a string as a route's path, if it can be one. Its placeholders,
/// `{id}`, `:id` and `{{id}}`, become `{x}`.
pub fn path(s: &str) -> Option<String> {
    if !s.starts_with('/') || s.starts_with("//") || s.len() > 200 || s.len() < 3 {
        return None;
    }
    let s = s.split(['?', '#']).next().unwrap_or_default();
    let mut out = String::with_capacity(s.len());
    for seg in s.trim_end_matches('/').split('/').skip(1) {
        out.push('/');
        let hole = seg == "{x}"
            || seg.strip_prefix(':').is_some_and(shape::name)
            || seg
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .is_some_and(|s| shape::name(s.trim_start_matches('{').trim_end_matches('}')));
        if hole {
            out.push_str("{x}");
        } else if !seg.is_empty()
            && !matches!(seg, "." | "..")
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'~' | b'-'))
        {
            out.push_str(seg);
        } else {
            return None;
        }
    }
    if out.is_empty() {
        return None;
    }
    if s.ends_with('/') {
        out.push('/');
    }
    let system = [
        "proc", "etc", "usr", "dev", "sys", "bin", "sbin", "lib", "lib64", "opt", "root",
    ];
    let first = out[1..].split('/').next().unwrap_or_default();
    let word = out
        .replace("{x}", "")
        .as_bytes()
        .windows(2)
        .any(|w| w.iter().all(u8::is_ascii_alphabetic));
    (word && !system.contains(&first) && !shape::is_static(&out)).then_some(out)
}

/// The paths a page's scripts write, less those that went into a route. A
/// path of its own stays: `/books` beside `/books/{x}`.
pub fn find(w: &World, used: &FxHashSet<Atom>, routes: &FxHashSet<&str>) -> Vec<(String, At)> {
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    for (file, s) in w.scripts.iter().enumerate() {
        let mut inner = FxHashSet::default();
        for n in &s.nodes {
            if let Node::Concat(l) = n {
                inner.extend(s.list(*l).iter().copied());
            }
        }
        for (id, n) in s.nodes.iter().enumerate() {
            let id = index(id);
            let text = match n {
                Node::Str(a) if !inner.contains(&id) => {
                    let text = w.str(*a);
                    if used.contains(a)
                        && !routes.iter().any(|r| {
                            r.strip_prefix(text.trim_end_matches('/'))
                                .is_some_and(|r| r.starts_with("/{x}"))
                        })
                    {
                        continue;
                    }
                    text.to_owned()
                }
                Node::Concat(l) => {
                    let parts = s.list(*l);
                    if !matches!(parts.first().map(|&p| s.node(p)), Some(Node::Str(_))) {
                        continue;
                    }
                    let known = |&&p: &&Id| matches!(s.node(p), Node::Str(a) if a != w.k.empty);
                    if parts
                        .iter()
                        .filter(known)
                        .all(|&p| matches!(s.node(p), Node::Str(a) if used.contains(&a)))
                    {
                        continue;
                    }
                    let mut t = String::new();
                    for &p in parts {
                        match s.node(p) {
                            Node::Str(a) => t.push_str(w.str(a)),
                            _ => t.push_str("{x}"),
                        }
                    }
                    t
                }
                _ => continue,
            };
            if let Some(p) = path(&text)
                && !routes.contains(p.as_str())
                && seen.insert(p.clone())
            {
                out.push((
                    p,
                    At {
                        file: index(file),
                        id,
                    },
                ));
            }
        }
    }
    out
}

/// The paths in a script that could not be parsed, found by its quotes, and
/// where each is.
pub fn scan(src: &str) -> Vec<(String, u32)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    for i in memchr::memchr_iter(b'/', b) {
        let Some(&q) = i.checked_sub(1).and_then(|i| b.get(i)) else {
            continue;
        };
        if !matches!(q, b'"' | b'\'' | b'`') {
            continue;
        }
        let end = (i + 202).min(b.len());
        let Some(n) = memchr::memchr(q, &b[i..end]) else {
            continue;
        };
        if let Some(p) = src.get(i..i + n).and_then(path)
            && seen.insert(p.clone())
        {
            out.push((p, index(i)));
        }
    }
    out
}

/// The strings an address is made of.
pub fn strings(t: &[Part]) -> impl Iterator<Item = Atom> + '_ {
    t.iter().filter_map(|p| match p {
        Part::Lit(a) => Some(*a),
        _ => None,
    })
}
