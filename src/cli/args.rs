//! The command line.

use std::{path::PathBuf, time::Duration};

use jsglean::fetch::{net::shown, site::Scope};
use url::Url;

pub const USAGE: &str = include_str!("usage.txt");

#[derive(Debug)]
#[expect(clippy::struct_excessive_bools, reason = "one for each flag")]
pub struct Args {
    pub pages: Vec<String>,
    pub list: Option<String>,
    pub files: Vec<String>,
    pub base: Option<Url>,
    pub out: Option<PathBuf>,
    pub jsonl: bool,
    pub built: bool,
    pub context: bool,
    pub summary: bool,
    pub silent: bool,
    pub limit: Option<usize>,
    pub max_time: Option<Duration>,
    pub max_memory: usize,
    pub max_requests: usize,
    pub workers: usize,
    pub rate: f64,
    pub timeout: Duration,
    pub scope: Scope,
    pub headers: Vec<(String, String)>,
    pub host: Option<String>,
    pub proxy: Option<String>,
    pub insecure: bool,
    pub user_agent: String,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            list: None,
            files: Vec::new(),
            base: None,
            out: None,
            jsonl: false,
            built: false,
            context: false,
            summary: false,
            silent: false,
            limit: None,
            max_time: None,
            max_memory: 2 << 30,
            max_requests: 500,
            workers: 10,
            rate: 10.0,
            timeout: Duration::from_secs(10),
            scope: Scope::Site,
            headers: Vec::new(),
            host: None,
            proxy: None,
            insecure: false,
            user_agent: concat!("jsglean/", env!("CARGO_PKG_VERSION")).to_owned(),
        }
    }
}

/// What the command line asks for.
#[derive(Debug)]
pub enum Ask {
    Run(Box<Args>),
    Help,
    Version,
}

/// Reads a command line. Flags take one dash or two, and a value as the next
/// argument or after `=`.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Ask, String> {
    let mut a = Args::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let Some(flag) = arg
            .strip_prefix("--")
            .or_else(|| arg.strip_prefix('-'))
            .filter(|f| !f.is_empty())
        else {
            return Err(format!(
                "unexpected argument {arg:?}: give a page with -u, a script with -f"
            ));
        };
        let (flag, given) = match flag.split_once('=') {
            Some((f, v)) => (f.to_owned(), Some(v.to_owned())),
            None => (flag.to_owned(), None),
        };
        let switch = match flag.as_str() {
            "jsonl" => Some(&mut a.jsonl),
            "built" => Some(&mut a.built),
            "context" => Some(&mut a.context),
            "summary" => Some(&mut a.summary),
            "silent" => Some(&mut a.silent),
            "insecure" => Some(&mut a.insecure),
            "h" | "help" => return Ok(Ask::Help),
            "version" | "V" => return Ok(Ask::Version),
            _ => None,
        };
        if let Some(switch) = switch {
            *switch = match given.as_deref() {
                None | Some("true") => true,
                Some("false") => false,
                Some(_) => return Err(format!("-{flag}: want true or false")),
            };
            continue;
        }
        let mut value = || {
            given
                .clone()
                .or_else(|| args.next())
                .ok_or(format!("-{flag}: needs a value"))
        };
        let wrong = |want: &str| format!("-{flag}: want {want}");
        match flag.as_str() {
            "u" => a.pages.push(value()?),
            "l" => a.list = Some(value()?),
            "f" => a.files.push(value()?),
            "o" => a.out = Some(value()?.into()),
            "base" => {
                let mut u = Url::parse(&value()?)
                    .ok()
                    .filter(jsglean::fetch::site::is_web)
                    .ok_or_else(|| wrong("an http(s) URL"))?;
                let _ = u.set_username("");
                let _ = u.set_password(None);
                a.base = Some(u);
            }
            "limit" => a.limit = Some(value()?.parse().map_err(|_| wrong("a number"))?),
            "max-time" => {
                let d = duration(&value()?).ok_or_else(|| wrong("a duration, such as 60s"))?;
                a.max_time = Some(d).filter(|d| !d.is_zero());
            }
            "max-memory" => {
                a.max_memory =
                    size(&value()?).ok_or_else(|| wrong("a size, such as 512M or 2G"))?;
            }
            "max-requests" => {
                a.max_requests = number(&value()?, 100_000).ok_or_else(|| wrong("1 to 100000"))?;
            }
            "c" => {
                a.workers =
                    number(&value()?, 1000).ok_or_else(|| wrong("a number from 1 to 1000"))?;
            }
            "rate" => {
                let r = value()?
                    .parse()
                    .ok()
                    .filter(|r| (0.01..=10_000.0).contains(r));
                a.rate = r.ok_or_else(|| wrong("a number from 0.01 to 10000"))?;
            }
            "timeout" => {
                let d = duration(&value()?).filter(|d| !d.is_zero());
                a.timeout = d.ok_or_else(|| wrong("a duration above 0, such as 10s"))?;
            }
            "scope" => a.scope = value()?.parse().map_err(|e| format!("-scope: {e}"))?,
            "H" => {
                let h = value()?;
                header(&mut a, &h)?;
            }
            "proxy" => {
                let p = value()?;
                let ok = Url::parse(&p).ok().filter(|u| {
                    matches!(u.scheme(), "http" | "https" | "socks5" | "socks5h") && u.has_host()
                });
                if ok.is_none() {
                    let told = Url::parse(&p).map_or("(not shown)".into(), |u| shown(&u));
                    return Err(wrong(&format!(
                        "http://, https://, socks5:// or socks5h://host:port, got {told}"
                    )));
                }
                a.proxy = Some(p);
            }
            "user-agent" => {
                let v = value()?;
                if !valid_value(&v) {
                    return Err(wrong("a valid header value"));
                }
                a.user_agent = v;
            }
            _ => return Err(format!("unknown flag -{flag}")),
        }
    }
    check(&a)?;
    Ok(Ask::Run(Box::new(a)))
}

fn check(a: &Args) -> Result<(), String> {
    if !a.files.is_empty() && (!a.pages.is_empty() || a.list.is_some()) {
        return Err("-f reads scripts on disk; it does not go with -u or -l".into());
    }
    if a.base.is_some() && a.files.is_empty() {
        return Err("-base goes with -f: a page fetched is its own base".into());
    }
    if let Some(out) = &a.out
        && let Ok(o) = std::fs::canonicalize(out)
        && a.list
            .iter()
            .chain(&a.files)
            .any(|i| std::fs::canonicalize(i).is_ok_and(|i| i == o))
    {
        return Err(format!("-o {} is read as input too", out.display()));
    }
    Ok(())
}

fn valid_value(v: &str) -> bool {
    v.bytes().all(|b| b == b'\t' || b >= 0x20 && b != 0x7f)
}

fn header(a: &mut Args, h: &str) -> Result<(), String> {
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    let parts = h.split_once(':').map(|(n, v)| (n.trim(), v.trim()));
    let Some((name, value)) =
        parts.filter(|(n, v)| !n.is_empty() && n.bytes().all(token) && valid_value(v))
    else {
        // the argument is not repeated: it may hold a credential
        return Err("-H: want 'Name: value' with a valid name and value".into());
    };
    match name.to_ascii_lowercase().as_str() {
        "host" => a.host = Some(value.to_owned()),
        "accept-encoding" => {
            return Err(
                "-H: Accept-Encoding is set by jsglean, which decodes what it asks for".into(),
            );
        }
        _ => a.headers.push((name.to_owned(), value.to_owned())),
    }
    Ok(())
}

fn number(s: &str, most: usize) -> Option<usize> {
    s.parse().ok().filter(|n| (1..=most).contains(n))
}

/// `90s`, `1m30s`, `500ms`; a bare number is seconds.
fn duration(s: &str) -> Option<Duration> {
    let seconds = |v: f64| {
        Duration::try_from_secs_f64(v)
            .ok()
            .filter(|d| d.as_secs() < 1 << 31)
    };
    if let Ok(v) = s.parse::<f64>() {
        return seconds(v);
    }
    let mut total = 0.0;
    let mut rest = s;
    while !rest.is_empty() {
        let n = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let v: f64 = rest[..n].parse().ok()?;
        rest = &rest[n..];
        let end = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        total += v * match &rest[..end] {
            "ms" => 0.001,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        rest = &rest[end..];
    }
    if s.is_empty() { None } else { seconds(total) }
}

/// `512M`, `2G`, `1.5GiB`; a bare number is bytes.
fn size(s: &str) -> Option<usize> {
    let s = s.trim().to_ascii_lowercase();
    let s = s
        .strip_suffix("ib")
        .or_else(|| s.strip_suffix('b'))
        .unwrap_or(&s);
    let (digits, unit) = match s.as_bytes().last()? {
        b'k' => (&s[..s.len() - 1], 10),
        b'm' => (&s[..s.len() - 1], 20),
        b'g' => (&s[..s.len() - 1], 30),
        _ => (s, 0),
    };
    let v = digits
        .parse::<f64>()
        .ok()
        .filter(|v| (0.0..1e15).contains(v))?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "not negative, and past the largest size it is the largest"
    )]
    Some((v * f64::from(1u32 << unit)) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> Result<Ask, String> {
        parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn durations_and_sizes_are_read() {
        assert_eq!(duration("1m30s"), Some(Duration::from_secs(90)));
        assert_eq!(duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(duration("2"), Some(Duration::from_secs(2)));
        assert_eq!(
            ["", "s", "-1s", "1x", "nan", "1e30"].map(duration),
            [None; 6]
        );
        assert_eq!(
            (size("512M"), size("1.5GiB"), size("0"), size("x")),
            (Some(512 << 20), Some(3 << 29), Some(0), None)
        );
    }

    #[test]
    fn wrong_lines_are_told() {
        for (line, want) in [
            ("page", "unexpected argument"),
            ("-nope", "unknown flag -nope"),
            ("-u", "needs a value"),
            ("-u a -f b", "does not go with"),
            ("-u a -base http://x", "-base goes with -f"),
            ("-rate nan", "-rate"),
            ("-timeout 0s", "above 0"),
            ("-scope world", "origin, site or all"),
            ("-H nocolon", "Name: value"),
            ("-H accept-encoding:br", "Accept-Encoding"),
            ("-proxy ftp://u:secret@h", "got ftp://h"),
        ] {
            let e = run(line).unwrap_err();
            assert!(e.contains(want) && !e.contains("secret"), "{line}: {e}");
        }
    }

    #[test]
    fn flags_take_values_both_ways() {
        let Ok(Ask::Run(a)) = run("--rate=5 -jsonl -built=false -H Host:a.test -H X-A:b") else {
            panic!()
        };
        assert!(
            (a.rate - 5.0).abs() < f64::EPSILON
                && a.jsonl
                && !a.built
                && a.host.as_deref() == Some("a.test")
                && a.headers.len() == 1
        );
    }

    #[test]
    fn the_help_names_every_flag() {
        for f in [
            "u",
            "l",
            "f",
            "base",
            "jsonl",
            "built",
            "context",
            "limit",
            "summary",
            "o",
            "silent",
            "max-time",
            "max-memory",
            "max-requests",
            "c",
            "rate",
            "timeout",
            "scope",
            "H",
            "proxy",
            "insecure",
            "user-agent",
            "version",
            "h",
        ] {
            assert!(USAGE.contains(&format!("\n  -{f} ")), "{f}");
        }
    }
}
