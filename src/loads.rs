//! The scripts a script loads, and the chunks a bundler's runtime names.
//!
//! A runtime names the files of the chunks it loads on demand by an
//! expression of their id: `"static/js/" + id + "." + {214: "8f3a"}[id] +
//! ".js"`. Every chunk's name is there and nowhere else.
//!
//! This runs beside the fetching, on whatever a site sends, so it reads
//! tokens and not a tree: in one pass, with no recursion.

use std::borrow::Cow;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::ir::index;

/// Names and ids read from one script, at most.
const MANY: usize = 10_000;
/// Tokens read from one script, at most.
const TOKENS: usize = 6_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Name,
    Number,
    /// A string's text, without its quotes.
    Text,
    /// One byte of punctuation, or `=>`, `||` and the like by their first.
    Mark(u8),
    Arrow,
    Or,
    Regex,
    None,
}

#[derive(Clone, Copy)]
struct Token {
    start: u32,
    end: u32,
    kind: Kind,
    /// The bracket this one closes or is closed by.
    pair: u32,
}

const NO: u32 = u32::MAX;
const NOTHING: Token = Token {
    start: 0,
    end: 0,
    kind: Kind::None,
    pair: NO,
};

struct Tokens<'s> {
    text: &'s str,
    all: Vec<Token>,
}

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// Whether a `/` after this name starts a regular expression.
fn before_regex(name: &str) -> bool {
    matches!(
        name,
        "return"
            | "typeof"
            | "case"
            | "in"
            | "of"
            | "do"
            | "else"
            | "delete"
            | "void"
            | "throw"
            | "new"
            | "instanceof"
            | "await"
            | "yield"
    )
}

impl<'s> Tokens<'s> {
    fn read(text: &'s str) -> Self {
        let b = text.as_bytes();
        let mut t = Self {
            text,
            all: Vec::with_capacity(b.len().min(TOKENS * 4) / 4),
        };
        let mut open: Vec<u32> = Vec::new();
        // templates being read, by the brackets open at their `${`
        let mut templates: Vec<usize> = Vec::new();
        let mut i = 0;
        while i < b.len() && t.all.len() < TOKENS {
            let c = b[i];
            match c {
                b' ' | b'\t' | b'\n' | b'\r' => i += 1,
                b'/' if b.get(i + 1) == Some(&b'/') => {
                    i = memchr::memchr(b'\n', &b[i..]).map_or(b.len(), |n| i + n);
                }
                b'/' if b.get(i + 1) == Some(&b'*') => {
                    i = memchr::memmem::find(&b[i + 2..], b"*/").map_or(b.len(), |n| i + n + 4);
                }
                b'/' if t.regex_next() => {
                    let end = regex(b, i);
                    t.push(i, end, Kind::Regex);
                    i = end;
                }
                b'"' | b'\'' => {
                    let end = quoted(b, i + 1, c);
                    t.push(i + 1, end, Kind::Text);
                    i = end + 1;
                }
                b'`' => {
                    let (end, hole) = template(b, i + 1);
                    t.push(i + 1, end, Kind::Text);
                    if hole {
                        t.push(end, end, Kind::Mark(b'+'));
                        templates.push(open.len());
                    }
                    i = end + if hole { 2 } else { 1 };
                }
                b'}' if templates.last() == Some(&open.len()) => {
                    // the rest of a template: `a${x}b` is "a" + x + "b"
                    t.push(i, i, Kind::Mark(b'+'));
                    let (end, hole) = template(b, i + 1);
                    t.push(i + 1, end, Kind::Text);
                    if hole {
                        t.push(end, end, Kind::Mark(b'+'));
                    } else {
                        templates.pop();
                    }
                    i = end + if hole { 2 } else { 1 };
                }
                b'(' | b'[' | b'{' => {
                    open.push(index(t.all.len()));
                    t.push(i, i + 1, Kind::Mark(c));
                    i += 1;
                }
                b')' | b']' | b'}' => {
                    let at = index(t.all.len());
                    t.push(i, i + 1, Kind::Mark(c));
                    if let Some(o) = open.pop() {
                        t.all[o as usize].pair = at;
                        t.all[at as usize].pair = o;
                    }
                    i += 1;
                }
                b'=' if b.get(i + 1) == Some(&b'>') => {
                    t.push(i, i + 2, Kind::Arrow);
                    i += 2;
                }
                b'|' if b.get(i + 1) == Some(&b'|') => {
                    t.push(i, i + 2, Kind::Or);
                    i += 2;
                }
                b'0'..=b'9' => {
                    let start = i;
                    while i < b.len() && (word(b[i]) || b[i] == b'.') {
                        i += 1;
                    }
                    t.push(start, i, Kind::Number);
                }
                _ if word(c) => {
                    let start = i;
                    while i < b.len() && word(b[i]) {
                        i += 1;
                    }
                    t.push(start, i, Kind::Name);
                }
                _ => {
                    // ++, +=, == and === are none of the marks looked for
                    let same = b[i..]
                        .iter()
                        .take(3)
                        .take_while(|&&x| x == c || x == b'=')
                        .count();
                    if same > 1
                        && matches!(c, b'+' | b'=' | b'-' | b'!' | b'<' | b'>' | b'*' | b'&')
                    {
                        t.push(i, i + same, Kind::None);
                        i += same;
                    } else {
                        t.push(i, i + 1, Kind::Mark(c));
                        i += 1;
                    }
                }
            }
        }
        t
    }

    fn push(&mut self, start: usize, end: usize, kind: Kind) {
        let end = end.min(self.text.len());
        self.all.push(Token {
            start: index(start.min(end)),
            end: index(end),
            kind,
            pair: NO,
        });
    }

    fn regex_next(&self) -> bool {
        match self.all.last() {
            None => true,
            Some(t) => match t.kind {
                Kind::Mark(c) => !matches!(c, b')' | b']' | b'}'),
                Kind::Name => before_regex(&self.text[t.start as usize..t.end as usize]),
                Kind::Arrow | Kind::Or | Kind::None => true,
                _ => false,
            },
        }
    }

    fn at(&self, i: usize) -> Token {
        self.all.get(i).copied().unwrap_or(NOTHING)
    }

    /// The token so many places before.
    fn back(&self, i: usize, n: usize) -> Token {
        i.checked_sub(n).map_or(NOTHING, |i| self.at(i))
    }

    fn raw(&self, t: Token) -> &'s str {
        &self.text[t.start as usize..t.end as usize]
    }

    fn is(&self, t: Token, name: &str) -> bool {
        t.kind == Kind::Name && self.raw(t) == name
    }

    fn text(&self, t: Token) -> Cow<'s, str> {
        unescape(self.raw(t))
    }
}

fn quoted(b: &[u8], mut i: usize, quote: u8) -> usize {
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            c if c == quote || c == b'\n' => return i,
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Where a template's text ends, and whether at a `${`.
fn template(b: &[u8], mut i: usize) -> (usize, bool) {
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'`' => return (i, false),
            b'$' if b.get(i + 1) == Some(&b'{') => return (i, true),
            _ => {}
        }
        i += 1;
    }
    (b.len(), false)
}

fn regex(b: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut class = false;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => return i + 1,
            // no regular expression after all: a division
            b'\n' => return start + 1,
            _ => {}
        }
        i += 1;
    }
    start + 1
}

/// A string's value: `\/`, `\u002F` and `\x2F` are slashes.
fn unescape(s: &str) -> Cow<'_, str> {
    if !s.contains('\\') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let digits = match chars.next() {
            Some('u') => 4,
            Some('x') => 2,
            Some('n') => {
                out.push('\n');
                continue;
            }
            Some(c) => {
                out.push(c);
                continue;
            }
            None => break,
        };
        let hex = chars.as_str().get(..digits).unwrap_or_default();
        if let Some(c) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
            out.push(c);
            chars = chars.as_str()[digits..].chars();
        }
    }
    Cow::Owned(out)
}

/// One operand of the expression a runtime names a chunk by.
#[derive(Debug, Clone)]
enum Piece {
    Text(String),
    /// The id, by the name it has there.
    Id(String),
    /// The public path, by the object it is a member of.
    Public(String),
    Map {
        entries: Vec<(String, String)>,
        index: String,
        /// `map[id] || id`
        or_id: bool,
    },
}

/// The scripts a page loads after a script.
#[derive(Debug, Default)]
pub struct Loads {
    /// Script files the script names.
    pub files: Vec<String>,
    /// Chunks it asks the runtime for by id: `r.e(214)`.
    pub ids: Vec<String>,
    /// Module specifiers it imports, as they are written.
    pub imports: Vec<String>,
    namers: Vec<Vec<Piece>>,
    public: FxHashMap<String, String>,
}

impl Loads {
    #[must_use]
    pub fn read(source: &str) -> Self {
        let t = Tokens::read(source);
        let mut l = Self::default();
        let (mut files, mut ids, mut imports) = (
            FxHashSet::default(),
            FxHashSet::default(),
            FxHashSet::default(),
        );
        let plus = Kind::Mark(b'+');
        for (i, &x) in t.all.iter().enumerate() {
            match x.kind {
                Kind::Text => {
                    let (prev, next) = (t.back(i, 1), t.at(i + 1));
                    if x.end > x.start && imports_here(&t, i) {
                        let spec = t.text(x).into_owned();
                        if imports.len() < MANY && imports.insert(spec.clone()) {
                            l.imports.push(spec);
                        }
                    }
                    if !t.raw(x).contains("js") {
                        continue;
                    }
                    let v = t.text(x);
                    if prev.kind != plus && next.kind != plus && next.kind != Kind::Mark(b':') {
                        for name in script_names(&v) {
                            if files.len() < MANY && files.insert(name.to_owned()) {
                                l.files.push(name.to_owned());
                            }
                        }
                    } else if prev.kind == plus
                        && next.kind != plus
                        && is_script(&v)
                        && l.namers.len() < 64
                        && let Some((chain, start)) = chain(&t, i)
                        && names_chunks(&t, &chain, start)
                    {
                        l.namers.push(chain);
                    }
                }
                Kind::Name if t.raw(x) == "e" => {
                    let arg = t.at(i + 2);
                    if t.back(i, 1).kind == Kind::Mark(b'.')
                        && t.back(i, 2).kind == Kind::Name
                        && t.at(i + 1).kind == Kind::Mark(b'(')
                        && t.at(i + 3).kind == Kind::Mark(b')')
                        && matches!(arg.kind, Kind::Number | Kind::Text)
                    {
                        let id = t.text(arg).into_owned();
                        if ids.len() < MANY && ids.insert(id.clone()) {
                            l.ids.push(id);
                        }
                    }
                }
                Kind::Name
                    if t.raw(x) == "p"
                        && t.back(i, 1).kind == Kind::Mark(b'.')
                        && t.back(i, 2).kind == Kind::Name
                        && t.at(i + 1).kind == Kind::Mark(b'=')
                        && t.at(i + 2).kind == Kind::Text
                        && t.at(i + 3).kind != plus =>
                {
                    l.public.insert(
                        t.raw(t.back(i, 2)).to_owned(),
                        t.text(t.at(i + 2)).into_owned(),
                    );
                }
                _ => {}
            }
        }
        l
    }

    /// Whether the script names chunk files by id.
    #[must_use]
    pub fn is_runtime(&self) -> bool {
        !self.namers.is_empty()
    }

    /// The files of the chunks the runtime's own maps list.
    #[must_use]
    pub fn listed(&self) -> Vec<String> {
        self.names(&[], true)
    }

    /// The files of the chunks other scripts ask for by id.
    #[must_use]
    pub fn chunks(&self, ids: &[String]) -> Vec<String> {
        self.names(ids, false)
    }

    fn names(&self, ids: &[String], listed: bool) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = FxHashSet::default();
        for chain in &self.namers {
            let mut all: Vec<&str> = ids.iter().map(String::as_str).collect();
            if listed {
                for p in chain {
                    if let Piece::Map { entries, .. } = p {
                        all.extend(entries.iter().map(|(k, _)| k.as_str()));
                    }
                }
            }
            let maps: Vec<FxHashMap<&str, &str>> = chain
                .iter()
                .map(|p| match p {
                    Piece::Map { entries, .. } => entries
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect(),
                    _ => FxHashMap::default(),
                })
                .collect();
            for id in all {
                if let Some(name) = self.name(chain, &maps, id)
                    && out.len() < MANY
                    && seen.insert(name.clone())
                {
                    out.push(name);
                }
            }
        }
        out
    }

    /// A chunk's file, as the runtime puts its name together.
    fn name(&self, chain: &[Piece], maps: &[FxHashMap<&str, &str>], id: &str) -> Option<String> {
        let mut out = String::new();
        let mut index: Option<&str> = None;
        for (i, p) in chain.iter().enumerate() {
            let named = match p {
                Piece::Text(t) => {
                    out.push_str(t);
                    continue;
                }
                Piece::Public(of) => {
                    if i != 0 {
                        return None;
                    }
                    out.push_str(self.public.get(of).map_or("", |s| s));
                    continue;
                }
                Piece::Id(name) => {
                    out.push_str(id);
                    name
                }
                Piece::Map { index, or_id, .. } => {
                    match maps[i].get(id) {
                        Some(v) => out.push_str(v),
                        None if *or_id => out.push_str(id),
                        None => return None,
                    }
                    index
                }
            };
            if index.is_some_and(|n| n != named) {
                return None;
            }
            index = Some(named);
        }
        (!out.is_empty() && !out.contains("//")).then_some(out)
    }
}

/// Whether the string at `i` is what an import names.
fn imports_here(t: &Tokens, i: usize) -> bool {
    let prev = t.back(i, 1);
    let dot = Kind::Mark(b'.');
    if t.is(prev, "from") || t.is(prev, "import") {
        return t.back(i, 2).kind != dot;
    }
    prev.kind == Kind::Mark(b'(')
        && t.is(t.back(i, 2), "import")
        && t.back(i, 3).kind != dot
        && matches!(t.at(i + 1).kind, Kind::Mark(b')' | b','))
}

#[expect(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "an address is case-sensitive"
)]
fn is_script(s: &str) -> bool {
    let s = s.split('?').next().unwrap_or_default();
    s.ends_with(".js") || s.ends_with(".mjs")
}

/// Whether a string is a path or a URL of a script a site would serve.
fn served(s: &str) -> bool {
    if !is_script(s) || s.len() > 600 || s.contains("node_modules/") {
        return false;
    }
    let (path, query) = s.split_once('?').unwrap_or((s, ""));
    let rest = path
        .strip_prefix("https://")
        .or_else(|| path.strip_prefix("http://"))
        .unwrap_or(path);
    let file = path.rsplit('/').next().unwrap_or_default();
    !file.starts_with('.')
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.~@%+[]/:".contains(&b))
        && (rest.len() != path.len() || !path.contains(':'))
        && !rest.contains("//")
        && !query
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b == b'"' || b == b'\'')
}

/// The scripts a string is, or names as JSON inside it.
fn script_names(s: &str) -> Vec<&str> {
    if is_script(s) && !s.contains(['"', '\'']) {
        return if served(s) { vec![s] } else { Vec::new() };
    }
    if !s.contains(".js") && !s.contains(".mjs") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut parts = s.split(['"', '\'']);
    // what is quoted stands between two quotes
    parts.next();
    for p in parts {
        if p.len() > 3 && served(p) && out.len() < MANY {
            out.push(p);
        }
    }
    out
}

/// The sum that ends at the string at `end`, back to its start; `None` if an
/// operand is none a runtime writes.
fn chain(t: &Tokens, end: usize) -> Option<(Vec<Piece>, usize)> {
    let mut out = Vec::new();
    let mut at = end;
    loop {
        let (p, start) = piece(t, at)?;
        out.push(p);
        if t.back(start, 1).kind != Kind::Mark(b'+') {
            out.reverse();
            return Some((out, start));
        }
        if out.len() >= 32 || start < 2 {
            return None;
        }
        at = start - 2;
    }
}

/// The operand that ends at `i`, and its start.
fn piece(t: &Tokens, i: usize) -> Option<(Piece, usize)> {
    let x = t.at(i);
    match x.kind {
        Kind::Text => Some((Piece::Text(t.text(x).into_owned()), i)),
        Kind::Name if t.back(i, 1).kind == Kind::Mark(b'.') => {
            let of = t.back(i, 2);
            (t.raw(x) == "p" && of.kind == Kind::Name)
                .then(|| (Piece::Public(t.raw(of).to_owned()), i - 2))
        }
        Kind::Name if !before_regex(t.raw(x)) => Some((Piece::Id(t.raw(x).to_owned()), i)),
        Kind::Mark(b']') => lookup(t, i),
        Kind::Mark(b')') => {
            // (map[id] || id)
            let open = x.pair;
            if open == NO || i - (open as usize) < 4 {
                return None;
            }
            let id = t.at(i - 1);
            if id.kind != Kind::Name || t.at(i - 2).kind != Kind::Or {
                return None;
            }
            let (p, start) = lookup(t, i - 3)?;
            let Piece::Map { entries, index, .. } = p else {
                return None;
            };
            let or_id = t.raw(id) == index;
            (start == open as usize + 1).then_some((
                Piece::Map {
                    entries,
                    index,
                    or_id,
                },
                open as usize,
            ))
        }
        _ => None,
    }
}

/// `{id: name, …}[id]`, with the map in parentheses or not.
fn lookup(t: &Tokens, i: usize) -> Option<(Piece, usize)> {
    let x = t.at(i);
    let open = x.pair as usize;
    if x.kind != Kind::Mark(b']') || x.pair == NO || open + 2 != i || t.at(i - 1).kind != Kind::Name
    {
        return None;
    }
    let mut shut = open.checked_sub(1)?;
    let wrapped = t.at(shut).kind == Kind::Mark(b')');
    if wrapped {
        shut = shut.checked_sub(1)?;
    }
    let brace = t.at(shut);
    if brace.kind != Kind::Mark(b'}') || brace.pair == NO {
        return None;
    }
    let low = brace.pair as usize;
    let mut entries = Vec::new();
    let mut j = low + 1;
    while j < shut {
        let (k, colon, v, comma) = (t.at(j), t.at(j + 1), t.at(j + 2), t.at(j + 3));
        if !matches!(k.kind, Kind::Number | Kind::Text | Kind::Name)
            || colon.kind != Kind::Mark(b':')
            || v.kind != Kind::Text
            || entries.len() >= MANY
            || comma.kind != Kind::Mark(b',') && j + 3 != shut
        {
            return None;
        }
        entries.push((t.text(k).into_owned(), t.text(v).into_owned()));
        j += 4;
    }
    if entries.is_empty() {
        return None;
    }
    let start = if wrapped {
        low.checked_sub(1)
            .filter(|&s| t.at(s).kind == Kind::Mark(b'('))?
    } else {
        low
    };
    Some((
        Piece::Map {
            entries,
            index: t.raw(t.at(i - 1)).to_owned(),
            or_id: false,
        },
        start,
    ))
}

/// Whether a sum names chunks: it reads a map of them, or it is what the
/// runtime's `r.u = id => …` returns. A string, a name and `.js` can be any
/// script's.
fn names_chunks(t: &Tokens, chain: &[Piece], start: usize) -> bool {
    if chain.iter().any(|p| matches!(p, Piece::Map { .. })) {
        return true;
    }
    if !chain.iter().any(|p| matches!(p, Piece::Id(_))) || start < 4 {
        return false;
    }
    let mut j = start - 1;
    if t.at(j).kind == Kind::Arrow {
        j -= 1;
        if t.at(j).kind == Kind::Mark(b')') {
            match t.at(j).pair {
                NO => return false,
                o => j = o as usize,
            }
        }
    } else if t.is(t.at(j), "return")
        && t.back(j, 1).kind == Kind::Mark(b'{')
        && t.back(j, 2).kind == Kind::Mark(b')')
        && t.back(j, 2).pair != NO
    {
        let open = t.back(j, 2).pair as usize;
        if open == 0 || !t.is(t.at(open - 1), "function") {
            return false;
        }
        j = open - 1;
    } else {
        return false;
    }
    t.back(j, 1).kind == Kind::Mark(b'=')
        && t.is(t.back(j, 2), "u")
        && t.back(j, 3).kind == Kind::Mark(b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtimes_name_their_chunks() {
        let table: &[(&str, &[&str])] = &[
            (
                r#"r.p="/x/";s=r.p+"js/"+e+"."+{214:"8f",587:"c2"}[e]+".js""#,
                &["/x/js/214.8f.js", "/x/js/587.c2.js"],
            ),
            (
                r#"r.u=e=>"js/"+({214:"admin"}[e]||e)+"."+{214:"8f",9:"aa"}[e]+".js""#,
                &["js/admin.8f.js", "js/9.aa.js"],
            ),
            (r#"r.u=e=>`js/${({214:"admin"})[e]||e}.js`"#, &[]),
            (r#"r.u=e=>`js/${e}.${{214:"8f"}[e]}.js`"#, &["js/214.8f.js"]),
            (r#"x="js/"+{214:"8f"}[a]+b+".js""#, &[]),
        ];
        for (src, want) in table {
            assert_eq!(Loads::read(src).listed(), *want, "{src}");
        }
    }

    #[test]
    fn chunks_asked_for_by_id_are_named() {
        let l = Loads::read(r#"r.u=function(e){return"js/"+e+".chunk.js"}"#);
        assert!(l.is_runtime() && l.listed().is_empty());
        assert_eq!(l.chunks(&["7".into()]), ["js/7.chunk.js"]);
        assert!(!Loads::read(r#"f=e=>"js/"+e+".js""#).is_runtime());
        assert_eq!(
            Loads::read(r#"n.e(214).then(n.bind(n,1));n.e("a-b")"#).ids,
            ["214", "a-b"]
        );
    }

    #[test]
    fn files_and_imports_are_read() {
        let l = Loads::read(
            r#"import a from"./a.js";import"b";export*from"c";const x=()=>import("./d.js");x.from"no";
            m=["assets/e.js"];y={"./f.js":1};z="node_modules/g.js";w='{"k":"/h/i.mjs"}';v="a b.js";u="\u002Fj.js";t="https://a.test/k.js?v=1""#,
        );
        assert_eq!(l.imports, ["./a.js", "b", "c", "./d.js"]);
        assert_eq!(
            l.files,
            [
                "./a.js",
                "./d.js",
                "assets/e.js",
                "/h/i.mjs",
                "/j.js",
                "https://a.test/k.js?v=1"
            ]
        );
    }

    #[test]
    fn what_looks_like_code_is_skipped() {
        let l = Loads::read("a=/[/\"]x.js\"/;b=1/2;// \"c.js\"\n/* 'd.js' */e='f.js'");
        assert_eq!(l.files, ["f.js"]);
    }

    #[test]
    fn hostile_input_ends() {
        for s in [
            "`${".repeat(200_000),
            "(".repeat(2_000_000),
            "/".repeat(9),
            "\"\\".into(),
            "a+".repeat(500_000) + "\"b.js\"",
        ] {
            let _ = Loads::read(&s);
        }
    }
}
