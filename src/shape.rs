//! From the pieces of an address to a route.

use crate::{
    eval::{Base, Part, Text},
    world::World,
};

/// An address, as a route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// A path on the page's origin, a relative path or an absolute URL. After
    /// a base that is not known, the path that follows it.
    pub path: String,
    /// Something not known comes before `path`.
    pub partial: bool,
    /// The names its query gives.
    pub query: Vec<String>,
}

const X: char = '\u{1}';

/// Puts a client's base in front of an address.
pub fn join(w: &World, base: &Base, t: &Text) -> Option<Text> {
    let absolute = match t.first() {
        Some(Part::Lit(a)) => {
            let s = w.str(*a);
            s.starts_with("//")
                || s.split_once("://")
                    .is_some_and(|(p, _)| p.len() < 8 && !p.contains('/'))
        }
        Some(Part::Origin | Part::Protocol) => true,
        _ => false,
    };
    if absolute {
        return Some(t.clone());
    }
    Some(match base {
        Base::None => t.clone(),
        Base::Unknown => {
            let mut out: Text = smallvec::smallvec![Part::Unknown];
            if !matches!(t.first(), Some(Part::Lit(a)) if w.str(*a).starts_with('/')) {
                out.push(Part::Lit(w.names.get_or_intern_static("/")));
            }
            out.extend(t.iter().copied());
            out
        }
        Base::Known(b) => {
            let slash = w.names.get_or_intern_static("/");
            let mut out = b.clone();
            let ends = matches!(b.last(), Some(Part::Lit(a)) if w.str(*a).ends_with('/'));
            match t.first() {
                None => return Some(out),
                Some(Part::Lit(a)) if w.str(*a).is_empty() && t.len() == 1 => return Some(out),
                Some(Part::Lit(a)) if w.str(*a).starts_with('/') => {
                    if ends {
                        out.push(Part::Lit(
                            w.names.get_or_intern(w.str(*a).trim_start_matches('/')),
                        ));
                        out.extend(t[1..].iter().copied());
                        return Some(out);
                    }
                }
                Some(Part::Lit(a)) if w.str(*a).starts_with(['?', '#']) => {}
                _ if !ends => out.push(Part::Lit(slash)),
                _ => {}
            }
            out.extend(t.iter().copied());
            out
        }
    })
}

/// The route an address is, if it is one.
pub fn route(w: &World, t: &Text) -> Option<Shape> {
    let mut s = String::new();
    // the page's own address, and what is added to it
    let t = match t.iter().rposition(|p| matches!(p, Part::Page)) {
        Some(i)
            if t[..i].iter().all(|p| {
                matches!(p, Part::Origin | Part::Protocol | Part::Host)
                    || matches!(p, Part::Lit(a) if w.str(*a) == "//")
            }) =>
        {
            let rest = &t[i + 1..];
            match rest.first() {
                Some(Part::Lit(a)) if w.str(*a) == "/" => &rest[1..],
                _ => rest,
            }
        }
        Some(_) => return None,
        None => &t[..],
    };
    for (i, p) in t.iter().enumerate() {
        match p {
            Part::Lit(a) => s.push_str(w.str(*a)),
            Part::Unknown | Part::Hole => s.push(X),
            Part::Origin if i == 0 => {}
            Part::Protocol if i == 0 => s.push_str("https:"),
            Part::Host if s.ends_with("//") => {
                // the page's own host, whatever the scheme
                s.clear();
            }
            Part::Origin | Part::Host | Part::Protocol | Part::Page => return None,
        }
        if s.len() > 2000 {
            return None;
        }
    }
    path(&s)
}

/// The route an address written out is, `X` for each value not known.
pub fn path(s: &str) -> Option<Shape> {
    let s = s.trim();
    // ./x of the page's own directory
    let s = s
        .strip_prefix('.')
        .filter(|r| r.starts_with('/'))
        .unwrap_or(s);
    let (s, _) = s.split_once('#').unwrap_or((s, ""));
    // `path + (path.includes("?") ? "&" : "?") + query`
    let (path, query) = s.split_once(['?', '&']).unwrap_or((s, ""));
    let mut names: Vec<String> = query
        .split('&')
        .filter_map(|p| p.split_once('=').map(|(n, _)| n))
        .filter(|n| name(n))
        .map(str::to_owned)
        .collect();
    names.sort();
    names.dedup();

    let (host, mut path) = match path.find("://") {
        Some(i) if i < 8 && !path[..i].contains('/') => {
            let rest = &path[i + 3..];
            let end = rest.find('/')?;
            let host = &rest[..end];
            if host.is_empty()
                || !host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
            {
                return None;
            }
            (Some(&path[..i + 3 + end]), &rest[end..])
        }
        _ if path.starts_with("//") => {
            let end = path[2..].find('/')? + 2;
            if path[..end].contains(X) {
                return None;
            }
            (Some(&path[..end]), &path[end..])
        }
        _ => (None, path),
    };
    let mut partial = false;
    if host.is_none()
        && let Some(rest) = path.strip_prefix(X)
    {
        partial = true;
        path = rest;
        // proto + "//" + host + path
        while let Some(r) = path
            .strip_prefix(X)
            .or_else(|| path.strip_prefix("//").and_then(|r| r.strip_prefix(X)))
        {
            path = r;
        }
        // a value that ends in a slash, and what follows it
        if !path.starts_with('/') {
            let first = path.split('/').next().unwrap_or_default();
            if !path.contains('/') || !word(first) {
                return None;
            }
        }
    }
    if path.contains("://") || path.contains("//") {
        return None;
    }
    // ./x and x are the same
    let path = path
        .strip_prefix('.')
        .filter(|p| p.starts_with('/'))
        .unwrap_or(path);
    // ../x, from the page
    let known = path.trim_start_matches("../");
    let up = &path[..path.len() - known.len()];
    let path = placeholders(known)?;
    if !is_route(&path) && (up.is_empty() || !is_route(&format!("/{path}"))) {
        return None;
    }
    let mut out = String::with_capacity(path.len() + 24);
    if let Some(h) = host {
        out.push_str(h);
    }
    if partial && !path.starts_with('/') {
        out.push('/');
    }
    out.push_str(up);
    out.push_str(&path);
    Some(Shape {
        path: out,
        partial,
        query: names,
    })
}

fn word(s: &str) -> bool {
    s.len() > 1
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Whether text can be a parameter's name.
pub fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '$' | '[' | ']'))
}

/// Writes each segment that varies as `{x}`. `None` where a segment is partly
/// known: what the unknown part holds could be more of the path.
fn placeholders(path: &str) -> Option<String> {
    let mut out = String::with_capacity(path.len());
    for (i, seg) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        let named = seg
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .is_some_and(name)
            || seg.strip_prefix(':').is_some_and(name)
            || seg
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .is_some_and(|s| name(s.trim_start_matches('{').trim_end_matches('}')));
        if named {
            out.push_str("{x}");
        } else if seg.contains(X) {
            let first = seg.find(X)?;
            let known: String = seg.chars().filter(|&c| c != X).collect();
            if known.is_empty()
                || known
                    .chars()
                    .all(|c| matches!(c, ':' | '.' | ',' | '-' | '_' | '~' | '@' | ';'))
            {
                out.push_str("{x}");
            } else if first == 0
                && known.starts_with('.')
                && known[1..].chars().all(|c| c.is_ascii_alphanumeric())
            {
                // {x}.json is a route; {x}.png is {x}
                out.push_str("{x}");
                if !is_static(&known) {
                    out.push_str(&known);
                }
            } else if first == 0 && known.starts_with(':') && word(&known[1..]) {
                // {x}:verb
                out.push_str("{x}");
                out.push_str(&known);
            } else if known == "v" && first == 1 {
                // v{version}
                out.push_str("v{x}");
            } else {
                return None;
            }
        } else if let Some((var, rest)) = seg.strip_prefix("{{").and_then(|s| s.split_once("}}"))
            && name(var)
            && rest.starts_with('.')
        {
            // {{name}}.json
            out.push_str("{x}");
            out.push_str(rest);
        } else {
            out.push_str(seg);
        }
    }
    Some(out)
}

/// Whether a path names a file a page loads.
pub fn is_static(path: &str) -> bool {
    const ENDS: [&str; 28] = [
        "png", "jpg", "jpeg", "gif", "svg", "ico", "webp", "avif", "bmp", "css", "map", "woff",
        "woff2", "ttf", "otf", "eot", "mp4", "webm", "mp3", "wav", "pdf", "js", "mjs", "vue",
        "wasm", "glb", "hdr", "html",
    ];
    path.rsplit_once('.')
        .is_some_and(|(_, e)| ENDS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn is_route(path: &str) -> bool {
    let bare = path.replace("{x}", "");
    path.contains('/')
        && !path.contains("//")
        && !path.split('/').any(|s| s == "." && path.len() < 3 || s == "..")
        && !is_static(path)
        && path.chars().all(|c| c.is_ascii_alphanumeric() || "/{}_-.~%$@!*+,;=:&()".contains(c))
        // a word somewhere: two letters in a row
        && bare.as_bytes().windows(2).any(|w| w[0].is_ascii_alphabetic() && w[1].is_ascii_alphabetic())
}
