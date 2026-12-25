//! What a page's HTML says about its scripts, read as a browser would find
//! them: in one pass, with no tree.

use url::Url;

/// Forms and import maps read from one page, at most.
const FORMS: usize = 256;
const MAPS: usize = 16;

#[derive(Debug, Default)]
pub struct Document {
    /// `<base href>`.
    pub base: Option<Url>,
    /// Scripts by their address, as written.
    pub scripts: Vec<String>,
    pub inline: Vec<String>,
    pub maps: Vec<String>,
    /// Each form's action and method, as written.
    pub forms: Vec<(String, String)>,
}

struct Attributes(Vec<(String, String)>);

impl Attributes {
    fn get(&self, name: &str) -> &str {
        self.0
            .iter()
            .find(|(k, _)| k == name)
            .map_or("", |(_, v)| v.trim())
    }
}

impl Document {
    pub fn read(html: &str, at: &Url) -> Self {
        let mut d = Self::default();
        let b = html.as_bytes();
        let mut i = 0;
        while let Some(n) = memchr::memchr(b'<', &b[i..]) {
            i += n + 1;
            if b[i..].starts_with(b"!--") {
                i = memchr::memmem::find(&b[i..], b"-->").map_or(b.len(), |n| i + n + 3);
                continue;
            }
            if !b.get(i).is_some_and(u8::is_ascii_alphabetic) {
                continue;
            }
            let start = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'/' {
                i += 1;
            }
            let name = html[start..i].to_ascii_lowercase();
            let wanted = matches!(name.as_str(), "script" | "link" | "form" | "base");
            let attributes;
            (attributes, i) = read_attributes(html, i, wanted);
            // elements whose text is no markup
            let mut text = "";
            if matches!(
                name.as_str(),
                "script" | "style" | "textarea" | "title" | "template-text"
            ) {
                let end = close(b, i, name.as_bytes());
                text = &html[i..end];
                i = end;
            }
            d.element(&name, &attributes, text, at);
        }
        d
    }

    fn element(&mut self, name: &str, a: &Attributes, text: &str, at: &Url) {
        match name {
            "script" => {
                let kind = a.get("type").to_ascii_lowercase();
                let src = a.get("src");
                if matches!(kind.as_str(), "importmap" | "importmap-shim") {
                    if src.is_empty() && self.maps.len() < MAPS {
                        self.maps.push(text.to_owned());
                    }
                } else if !is_code(&kind) {
                } else if !src.is_empty() {
                    self.scripts.push(src.to_owned());
                } else if !text.trim().is_empty() {
                    self.inline.push(text.to_owned());
                }
            }
            "link" => {
                let rel = a.get("rel").to_ascii_lowercase();
                let has = |r| rel.split_ascii_whitespace().any(|x| x == r);
                let script = has("modulepreload")
                    || (has("preload") || has("prefetch"))
                        && a.get("as").eq_ignore_ascii_case("script");
                if script && !a.get("href").is_empty() {
                    self.scripts.push(a.get("href").to_owned());
                }
            }
            "form" if self.forms.len() < FORMS => {
                self.forms
                    .push((a.get("action").to_owned(), a.get("method").to_owned()));
            }
            "base" if self.base.is_none() && !a.get("href").is_empty() => {
                self.base = at.join(a.get("href")).ok();
            }
            _ => {}
        }
    }

    /// The page's forms as markup in a script, which the reader reads as it
    /// reads forms a script writes.
    pub fn forms_script(&self, base: &Url, page: &Url) -> Option<String> {
        use std::fmt::Write as _;
        let mut out = String::new();
        for (action, method) in &self.forms {
            // with no action a form is sent to the page, whatever the base
            let from = if action.is_empty() { page } else { base };
            let Ok(mut u) = from.join(action) else {
                continue;
            };
            if !matches!(u.scheme(), "http" | "https") {
                continue;
            }
            let method = match method.to_ascii_lowercase().as_str() {
                "dialog" => continue,
                "post" => "post",
                _ => "get",
            };
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.set_fragment(None);
            let u = u
                .as_str()
                .replace('`', "%60")
                .replace('\\', "%5C")
                .replace('$', "%24")
                .replace('"', "%22");
            let _ = write!(out, "<form method=\"{method}\" action=\"{u}\"></form>");
        }
        (!out.is_empty()).then(|| format!("document.body.innerHTML=`{out}`;"))
    }
}

/// Whether a browser runs a script of this type.
fn is_code(kind: &str) -> bool {
    matches!(kind, "" | "module" | "module-shim")
        || kind.contains("javascript")
        || kind.contains("ecmascript")
}

/// Where `</name` stands, or the end.
fn close(b: &[u8], from: usize, name: &[u8]) -> usize {
    let mut i = from;
    while let Some(n) = memchr::memmem::find(&b[i..], b"</") {
        i += n;
        if b.get(i + 2..i + 2 + name.len())
            .is_some_and(|t| t.eq_ignore_ascii_case(name))
        {
            return i;
        }
        i += 2;
    }
    b.len()
}

/// A tag's attributes, and where the tag ends.
fn read_attributes(html: &str, mut i: usize, keep: bool) -> (Attributes, usize) {
    let b = html.as_bytes();
    let mut out = Vec::new();
    loop {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() || b[i] == b'>' {
            return (Attributes(out), (i + 1).min(b.len()));
        }
        let start = i;
        i += 1; // a name may start with `=`
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let name = start..i;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = i..i;
        if b.get(i) == Some(&b'=') {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if let Some(&q @ (b'"' | b'\'')) = b.get(i) {
                let end = memchr::memchr(q, &b[i + 1..]).map_or(b.len(), |n| i + 1 + n);
                value = i + 1..end;
                i = (end + 1).min(b.len());
            } else {
                let start = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                value = start..i;
            }
        }
        // the first of two attributes of one name counts
        if keep && out.len() < 64 {
            // a byte that is part of a character is never one looked for
            let text = |r: std::ops::Range<usize>| html.get(r).unwrap_or_default();
            out.push((text(name).to_ascii_lowercase(), entities(text(value))));
        }
    }
}

/// Decodes the character references an address is written with.
fn entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let known = rest[1..]
            .split_once(';')
            .filter(|(n, _)| n.len() <= 8)
            .and_then(|(name, after)| {
                let c = match name {
                    "amp" => '&',
                    "quot" => '"',
                    "apos" => '\'',
                    "lt" => '<',
                    "gt" => '>',
                    _ => {
                        let n = name.strip_prefix('#')?;
                        let n = match n.strip_prefix(['x', 'X']) {
                            Some(h) => u32::from_str_radix(h, 16).ok()?,
                            None => n.parse().ok()?,
                        };
                        char::from_u32(n)?
                    }
                };
                Some((c, after))
            });
        if let Some((c, after)) = known {
            out.push(c);
            rest = after;
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(html: &str) -> Document {
        Document::read(html, &Url::parse("https://a.test/x/y").unwrap())
    }

    #[test]
    fn scripts_are_found_as_a_browser_finds_them() {
        let d = read(
            r#"<!-- <script src="no.js"></script> --><SCRIPT SRC=a.js></SCRIPT><script type=module src='b.js?x=1&amp;y=2'></script>
            <script type="text/template"><script src="no2.js"></script>
            <script>if(a<b)c("</div>")</script><script type="application/json">{}</script>
            <link rel="modulepreload" href="/c.js"><link rel=preload as=script href=d.js><link rel=stylesheet href=e.css>
            <textarea><script src="no3.js"></textarea><script type=importmap>{"imports":{}}</script>"#,
        );
        assert_eq!(d.scripts, ["a.js", "b.js?x=1&y=2", "/c.js", "d.js"]);
        assert_eq!(d.inline, [r#"if(a<b)c("</div>")"#]);
        assert_eq!(d.maps, [r#"{"imports":{}}"#]);
    }

    #[test]
    fn the_first_base_counts() {
        assert_eq!(
            read("<base href='/z/'><base href='/w/'>")
                .base
                .unwrap()
                .as_str(),
            "https://a.test/z/"
        );
    }

    #[test]
    fn forms_become_a_script() {
        let d = read(
            "<form action='/s' method=POST><form><form method=dialog><form action='javascript:x()'><form action='/`${a}'>",
        );
        let page = Url::parse("https://u:p@a.test/x/y").unwrap();
        assert_eq!(
            d.forms_script(&page, &page).unwrap(),
            "document.body.innerHTML=`<form method=\"post\" action=\"https://a.test/s\"></form>\
             <form method=\"get\" action=\"https://a.test/x/y\"></form>\
             <form method=\"get\" action=\"https://a.test/%60%24%7Ba%7D\"></form>`;"
        );
    }

    #[test]
    fn broken_markup_ends() {
        for s in [
            "<script",
            "<script src=\"",
            "<a =",
            "<",
            "<script>",
            "<!--",
            "<form é='ü",
        ] {
            let _ = read(s);
        }
        let _ = read(&"<script ".repeat(100_000));
    }
}
