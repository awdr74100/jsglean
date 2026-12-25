//! One request, and where it may go.

use std::{
    collections::HashMap,
    io::Read as _,
    net::{SocketAddr, ToSocketAddrs as _},
    sync::{Arc, Condvar, Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use ureq::{
    Agent, Proxy,
    config::Config,
    http::Uri,
    tls::TlsConfig,
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::{
            Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
        },
    },
};
use url::Url;

use super::{
    Options, REDIRECTS,
    site::{Rules, is_private, private_host, same_host},
};

/// What went wrong with a request.
#[derive(Debug, Clone)]
pub enum Error {
    /// A public page's request to a private address.
    Private,
    OutOfScope(String),
    /// No request is left to the page.
    Spent,
    /// The time for the whole run is over.
    Late,
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Private => f.write_str("a public page's request to a private address"),
            Self::OutOfScope(to) => write!(f, "redirect to {to}: out of scope"),
            Self::Spent => f.write_str("request limit for the page reached"),
            Self::Late => f.write_str("the time limit was reached"),
            Self::Other(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

/// A host's name and port.
type Host = (String, u16);

/// Every host's addresses, looked up once. What an address was judged by is
/// what is connected to: a name that answers differently the second time
/// changes nothing.
#[derive(Debug, Default)]
struct Pins {
    known: Mutex<HashMap<Host, Arc<[SocketAddr]>>>,
}

impl Pins {
    fn find(&self, host: &str, port: u16, within: Duration) -> std::io::Result<Arc<[SocketAddr]>> {
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        if let Some(a) = self
            .known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return Ok(a.clone());
        }
        // the system's resolver has no time limit of its own
        let (send, wait) = mpsc::sync_channel(1);
        let name = key.clone();
        thread::spawn(move || {
            let _ = send.send(name.to_socket_addrs().map(Iterator::collect::<Vec<_>>));
        });
        let found = wait.recv_timeout(within).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "looking up the host took too long",
            )
        })??;
        // two that asked at once agree on the first answer
        Ok(self
            .known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key)
            .or_insert_with(|| found.into())
            .clone())
    }
}

/// Resolves by the pins; a guarded one gives no private address.
#[derive(Debug)]
struct Pinned {
    pins: Arc<Pins>,
    guarded: bool,
    proxy: Option<(String, u16)>,
}

impl Resolver for Pinned {
    fn resolve(
        &self,
        uri: &Uri,
        _: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let port = uri.port_u16().unwrap_or(match uri.scheme_str() {
            Some("https") => 443,
            Some(s) if s.starts_with("socks") => 1080,
            _ => 80,
        });
        let within = if timeout.after.is_not_happening() {
            Duration::from_secs(60)
        } else {
            *timeout.after
        };
        let found = self.pins.find(host, port, within)?;
        // the user named the proxy: it may be on this machine
        let proxy = self
            .proxy
            .as_ref()
            .is_some_and(|(h, p)| h.eq_ignore_ascii_case(host) && *p == port);
        let mut out = self.empty();
        let allowed = found
            .iter()
            .filter(|a| proxy || !self.guarded || !is_private(a.ip()));
        allowed.take(16).for_each(|a| out.push(*a));
        if out.is_empty() {
            return Err(if found.is_empty() {
                ureq::Error::HostNotFound
            } else {
                ureq::Error::Other(Box::new(Error::Private))
            });
        }
        Ok(out)
    }
}

/// Connects to an HTTP proxy, whatever host is asked for.
#[derive(Debug)]
struct ToProxy {
    pins: Arc<Pins>,
    host: String,
    port: u16,
}

impl Resolver for ToProxy {
    fn resolve(
        &self,
        _: &Uri,
        _: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let within = if timeout.after.is_not_happening() {
            Duration::from_secs(60)
        } else {
            *timeout.after
        };
        let mut out = self.empty();
        self.pins
            .find(&self.host, self.port, within)?
            .iter()
            .take(16)
            .for_each(|a| out.push(*a));
        if out.is_empty() {
            Err(ureq::Error::HostNotFound)
        } else {
            Ok(out)
        }
    }
}

/// Asks a proxy for a whole address, `GET http://host/path`: many allow a
/// tunnel to HTTPS only.
#[derive(Debug)]
struct Whole;

#[derive(Debug)]
struct WholeTransport<T> {
    inner: T,
    /// `http://host:port`
    origin: String,
}

impl<T: Transport> Connector<T> for Whole {
    type Out = WholeTransport<T>;

    fn connect(
        &self,
        to: &ConnectionDetails,
        on: Option<T>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let host = to
            .uri
            .authority()
            .map_or_else(String::new, ToString::to_string);
        Ok(on.map(|inner| WholeTransport {
            inner,
            origin: format!("http://{host}"),
        }))
    }
}

impl<T: Transport> Transport for WholeTransport<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        const VERB: &[u8] = b"GET ";
        let out = self.inner.buffers().output();
        let mut size = amount;
        if out[..amount].starts_with(b"GET /") {
            size += self.origin.len();
            if size > out.len() {
                return Err(ureq::Error::Other(
                    "the request's headers are too large".into(),
                ));
            }
            out.copy_within(VERB.len()..amount, VERB.len() + self.origin.len());
            out[VERB.len()..VERB.len() + self.origin.len()].copy_from_slice(self.origin.as_bytes());
        }
        self.inner.transmit_output(size, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.inner.await_input(timeout)
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }
}

/// Plain HTTP by way of an HTTP proxy.
struct Relay {
    agent: Agent,
    /// For hosts the environment says not to use the proxy for.
    proxy: Proxy,
    signed: Option<String>,
}

/// Keeps requests to one host apart.
#[derive(Debug, Default)]
struct Pace {
    due: Mutex<HashMap<String, Instant>>,
}

impl Pace {
    /// Waits for the host's next turn. `false` if that is after `until`.
    fn wait(&self, u: &Url, apart: Duration, until: Option<Instant>) -> bool {
        if apart.is_zero() {
            return true;
        }
        let host = format!(
            "{}:{}",
            u.host_str().unwrap_or_default(),
            u.port_or_known_default().unwrap_or_default()
        );
        let now = Instant::now();
        let turn = {
            let mut due = self.due.lock().unwrap_or_else(PoisonError::into_inner);
            let at = due.entry(host).or_insert(now);
            let turn = (*at).max(now);
            if until.is_some_and(|d| turn >= d) {
                return false;
            }
            *at = turn + apart;
            turn
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "the wait is the rate limit itself"
        )]
        thread::sleep(turn.saturating_duration_since(now));
        true
    }
}

/// An answer.
#[derive(Clone, Debug)]
pub struct Got {
    pub text: Arc<str>,
    /// Where it was found, after redirects.
    pub at: Url,
    pub truncated: bool,
    /// The connection was to a private address.
    pub private: bool,
}

/// Sends requests. Connections for private pages are pooled apart, so that
/// one never carries a public page's request.
pub struct Client {
    guarded: Agent,
    open: Agent,
    pins: Arc<Pins>,
    pace: Pace,
    proxied: bool,
    relay: Option<Relay>,
    options: Options,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    /// By address, and by whether it was asked with the user's headers and
    /// for a private page.
    kept: HashMap<(String, bool, bool), Got>,
    size: usize,
}

/// Bytes of scripts kept for other pages.
const CACHE: usize = 128 << 20;

impl Client {
    pub fn new(options: Options) -> Result<Self, String> {
        let proxy = match &options.proxy {
            Some(p) => Some(
                Proxy::new(p)
                    .map_err(|_| "want an http, https, socks5 or socks5h URL".to_owned())?,
            ),
            None => Proxy::try_from_env(),
        };
        let pins = Arc::new(Pins::default());
        let config = |proxy| {
            Agent::config_builder()
                .proxy(proxy)
                .http_status_as_error(false)
                .max_redirects(0)
                .max_redirects_will_error(false)
                .max_idle_connections_per_host(4)
                .tls_config(
                    TlsConfig::builder()
                        .disable_verification(options.insecure)
                        .build(),
                )
                .build()
        };
        let relay = proxy
            .as_ref()
            .filter(|p| p.uri().scheme_str() == Some("http"))
            .map(|p| {
                let to = ToProxy {
                    pins: pins.clone(),
                    host: p.host().to_owned(),
                    port: p.port(),
                };
                let signed = p.username().map(|u| {
                    let pair = format!(
                        "{}:{}",
                        percent(u),
                        percent(p.password().unwrap_or_default())
                    );
                    format!("Basic {}", base64(pair.as_bytes()))
                });
                let agent =
                    Agent::with_parts(config(None), DefaultConnector::default().chain(Whole), to);
                Relay {
                    agent,
                    proxy: p.clone(),
                    signed,
                }
            });
        let agent = |guarded| {
            let config = config(proxy.clone());
            let named = proxy.as_ref().map(|p| (p.host().to_owned(), p.port()));
            Agent::with_parts(
                config,
                DefaultConnector::default(),
                Pinned {
                    pins: pins.clone(),
                    guarded,
                    proxy: named,
                },
            )
        };
        Ok(Self {
            guarded: agent(true),
            open: agent(false),
            proxied: proxy.is_some(),
            relay,
            pins: pins.clone(),
            pace: Pace::default(),
            cache: Mutex::default(),
            options,
        })
    }

    fn left(&self) -> Result<Duration, Error> {
        match self.options.deadline {
            None => Ok(self.options.timeout),
            Some(d) => match d.saturating_duration_since(Instant::now()) {
                Duration::ZERO => Err(Error::Late),
                left => Ok(left.min(self.options.timeout)),
            },
        }
    }

    /// Whether an address is private: by its form, or by where its name
    /// leads. Behind a proxy only the form can tell.
    pub fn reaches_private(&self, u: &Url) -> Result<bool, Error> {
        if private_host(u) {
            return Ok(true);
        }
        if self.proxied {
            return Ok(false);
        }
        let host = u.host_str().unwrap_or_default();
        let found = self
            .pins
            .find(host, u.port_or_known_default().unwrap_or(80), self.left()?)
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(found.iter().any(|a| is_private(a.ip())))
    }

    /// Fetches a script for a page, or the page itself, within a number of
    /// requests, redirects included. Gives how many were made.
    pub fn get(
        &self,
        rules: &Rules,
        u: &Url,
        limit: usize,
        allowed: usize,
        page: bool,
    ) -> (usize, Result<Got, Error>) {
        if allowed == 0 {
            return (0, Err(Error::Spent));
        }
        let key = (u.as_str().to_owned(), rules.trusted(u), rules.private);
        if !page
            && let Some(got) = self
                .cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .kept
                .get(&key)
        {
            let mut got = got.clone();
            if got.text.len() > limit {
                got.text = cut(&got.text, limit).into();
                got.truncated = true;
            }
            // counted all the same, so that a page reads the same scripts
            // whichever page came first
            return (1, Ok(got));
        }
        let mut asked = 0;
        let got = self.follow(rules, u, limit, allowed, page, &mut asked);
        if !page
            && let Ok(got) = &got
            // what one page's budget cut short is not what the next would read
            && (!got.truncated || limit >= self.options.max_script)
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if cache.size + got.text.len() <= CACHE && !cache.kept.contains_key(&key) {
                cache.size += got.text.len();
                cache.kept.insert(key, got.clone());
            }
        }
        (asked, got)
    }

    fn follow(
        &self,
        rules: &Rules,
        from: &Url,
        limit: usize,
        allowed: usize,
        page: bool,
        asked: &mut usize,
    ) -> Result<Got, Error> {
        let mut at = from.clone();
        // a page's own address decides where it may lead
        let private = if page {
            self.reaches_private(&at)?
        } else {
            rules.private
        };
        loop {
            if !private && private_host(&at) {
                return Err(Error::Private);
            }
            if *asked >= allowed {
                return Err(Error::Spent);
            }
            if !self
                .pace
                .wait(&at, self.options.apart, self.options.deadline)
            {
                return Err(Error::Late);
            }
            *asked += 1;
            let mut res = self.ask(rules, &at, private)?;
            let status = res.status();
            if status.is_redirection()
                && let Some(to) = res.headers().get("location")
            {
                let to = String::from_utf8_lossy(to.as_bytes()).into_owned();
                let Ok(mut to) = at.join(&to) else {
                    return Err(Error::Other(format!("redirect to {to:?}")));
                };
                if to.fragment().is_none() {
                    to.set_fragment(at.fragment());
                }
                if *asked > REDIRECTS {
                    return Err(Error::Other("too many redirects".into()));
                }
                if if page {
                    !rules.may_lead(&to)
                } else {
                    !rules.in_scope(&to)
                } {
                    return Err(Error::OutOfScope(shown(&to)));
                }
                at = to;
                continue;
            }
            if !status.is_success() {
                return Err(Error::Other(status.to_string()));
            }
            let kind = res
                .headers()
                .get("content-type")
                .map_or_else(Vec::new, |v| v.as_bytes().to_ascii_lowercase());
            let mut body = Vec::new();
            let mut reader = res.body_mut().as_reader().take(limit as u64 + 1);
            reader
                .read_to_end(&mut body)
                .map_err(|e| Error::Other(e.to_string()))?;
            let truncated = body.len() > limit;
            body.truncate(limit);
            if !page && is_html(&kind, &body) {
                // what many servers answer every path they do not know with
                return Err(Error::Other("answered with a page, not a script".into()));
            }
            let text = match String::from_utf8(body) {
                Ok(s) => s.into(),
                Err(e) => String::from_utf8_lossy(e.as_bytes()).into(),
            };
            let private = if page {
                self.reaches_private(&at)?
            } else {
                private
            };
            return Ok(Got {
                text,
                at,
                truncated,
                private,
            });
        }
    }

    fn ask(
        &self,
        rules: &Rules,
        at: &Url,
        private: bool,
    ) -> Result<ureq::http::Response<ureq::Body>, Error> {
        let mut bare = at.clone();
        let _ = bare.set_username("");
        let _ = bare.set_password(None);
        bare.set_fragment(None);
        let uri: Uri = bare
            .as_str()
            .parse()
            .map_err(|_| Error::Other("not an address that can be asked".into()))?;
        let relay = self
            .relay
            .as_ref()
            .filter(|r| at.scheme() == "http" && !r.proxy.is_no_proxy(&uri));
        let agent = match relay {
            Some(r) => &r.agent,
            None if private => &self.open,
            None => &self.guarded,
        };
        let mut req = agent.get(uri);
        if let Some(signed) = relay.and_then(|r| r.signed.as_ref()) {
            req = req.header("proxy-authorization", signed);
        }
        let mut agent_given = false;
        if rules.trusted(at) {
            let mut signed = false;
            for (name, value) in &self.options.headers {
                agent_given |= name.eq_ignore_ascii_case("user-agent");
                signed |= name.eq_ignore_ascii_case("authorization");
                req = req.header(name, value);
            }
            if !signed && !at.username().is_empty() {
                let user = percent(at.username());
                let pass = percent(at.password().unwrap_or_default());
                req = req.header(
                    "authorization",
                    format!("Basic {}", base64(format!("{user}:{pass}").as_bytes())),
                );
            }
        }
        if let Some(host) = &self.options.host
            && same_host(at, &rules.given)
        {
            req = req.header("host", host);
        }
        if !agent_given {
            req = req.header("user-agent", &self.options.user_agent);
        }
        let left = self.left()?;
        req.config()
            .timeout_global(Some(left))
            .build()
            .call()
            .map_err(|e| match e {
                ureq::Error::Other(e) if e.downcast_ref::<Error>().is_some() => Error::Private,
                ureq::Error::Timeout(_) if self.left().is_err() => Error::Late,
                ureq::Error::Timeout(_) => Error::Other(format!("no answer within {left:.0?}")),
                e => Error::Other(e.to_string()),
            })
    }
}

/// An address as messages and script names give it: without a password.
#[must_use]
pub fn shown(u: &Url) -> String {
    let mut u = u.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.into()
}

/// The start of a text, cut at a character.
pub fn cut(s: &str, at: usize) -> &str {
    &s[..s.floor_char_boundary(at)]
}

/// Whether an answer is a page. JavaScript starts with `<` only in `<!--`.
fn is_html(kind: &[u8], body: &[u8]) -> bool {
    if memchr::memmem::find(kind, b"text/html").is_some() {
        return true;
    }
    let body = body
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(body)
        .trim_ascii_start();
    body.starts_with(b"<") && !body.starts_with(b"<!--")
}

fn percent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64(b: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() {
                DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Bounds how many of something run at once.
pub struct Slots {
    free: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    #[must_use]
    pub fn new(n: usize) -> Self {
        Self {
            free: Mutex::new(n),
            freed: Condvar::new(),
        }
    }

    pub fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        struct Back<'a>(&'a Slots);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                *self.0.free.lock().unwrap_or_else(PoisonError::into_inner) += 1;
                self.0.freed.notify_one();
            }
        }
        {
            let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
            while *free == 0 {
                free = self
                    .freed
                    .wait(free)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            *free -= 1;
        }
        let _back = Back(self);
        f()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_padded() {
        assert_eq!(
            ["", "f", "fo", "foo", "foob"].map(|s| base64(s.as_bytes())), // spellchecker:disable-line
            ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]
        );
    }

    #[test]
    fn a_name_that_leads_to_a_private_address_is_not_followed() {
        // by its form `localtest` could be public; what it resolves to is not
        let pins = Arc::new(Pins::default());
        let at: Arc<[SocketAddr]> = Arc::new(["127.0.0.1:80".parse().unwrap()]);
        pins.known
            .lock()
            .unwrap()
            .insert(("a.example.com".into(), 80), at);
        let ask = |guarded| {
            let r = Pinned {
                pins: pins.clone(),
                guarded,
                proxy: None,
            };
            let agent = Agent::with_parts(Config::default(), DefaultConnector::default(), r);
            agent
                .get("http://a.example.com/")
                .config()
                .timeout_global(Some(Duration::from_secs(1)))
                .build()
                .call()
        };
        let refused = |r: Result<_, ureq::Error>| matches!(r, Err(ureq::Error::Other(e)) if matches!(e.downcast_ref(), Some(Error::Private)));
        assert!(refused(ask(true)));
        assert!(!refused(ask(false)));
    }

    #[test]
    fn pages_are_told_from_scripts() {
        assert!(is_html(b"text/html; charset=utf-8", b"var a"));
        assert!(is_html(b"", b"\xEF\xBB\xBF \n<!doctype html>"));
        assert!(!is_html(b"text/javascript", b"<!-- old\nvar a"));
    }
}
