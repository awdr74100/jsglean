//! What may be asked for a page: its scope, its site, and the addresses a
//! public page must not reach.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// Which of a page's scripts are fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The page's scheme, host and port.
    Origin,
    /// The page's registrable domain and its subdomains.
    Site,
    /// Any host; private ones only for a private page.
    All,
}

impl std::str::FromStr for Scope {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "origin" => Ok(Self::Origin),
            "site" => Ok(Self::Site),
            "all" => Ok(Self::All),
            _ => Err(format!("want origin, site or all, got {s:?}")),
        }
    }
}

/// A host's registrable domain: `app.example.com` and `cdn.example.com` are
/// one site, `a.github.io` and `b.github.io` two. An address, or a name with
/// no public suffix, is a site of its own.
#[must_use]
pub fn site(u: &Url) -> String {
    let host = u
        .host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Some(Host::Domain(_)) = u.host()
        && let Some(d) = psl::domain_str(&host)
    {
        return d.to_owned();
    }
    host
}

/// Whether two addresses are of one host and port.
#[must_use]
pub fn same_host(a: &Url, b: &Url) -> bool {
    let host = |u: &Url| {
        u.host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase()
    };
    host(a) == host(b) && a.port_or_known_default() == b.port_or_known_default()
}

/// Whether an address is one the internet does not reach: loopback, private
/// networks, link-local (cloud metadata among them), shared and reserved
/// ranges.
#[must_use]
pub fn is_private(a: IpAddr) -> bool {
    match a {
        IpAddr::V4(a) => private4(a),
        IpAddr::V6(a) => private6(a),
    }
}

fn private4(a: Ipv4Addr) -> bool {
    let [x, y, z, _] = a.octets();
    a.is_loopback()
        || a.is_private()
        || a.is_link_local()
        || x == 0
        || x == 100 && (64..128).contains(&y) // shared by a provider's customers
        || (x, y, z) == (192, 0, 0)
        || x == 198 && (y == 18 || y == 19) // benchmarking
        || x >= 224 // multicast, reserved, broadcast
}

fn private6(a: Ipv6Addr) -> bool {
    if let Some(v4) = a.to_ipv4_mapped() {
        return private4(v4);
    }
    let s = a.segments();
    let last = Ipv4Addr::from((u32::from(s[6]) << 16) | u32::from(s[7]));
    // 64:ff9b::/96 and ::/96 carry an IPv4 address in their last 32 bits
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return private4(last);
    }
    // 2002::/16 carries one after its prefix
    if s[0] == 0x2002 {
        return private4(Ipv4Addr::from((u32::from(s[1]) << 16) | u32::from(s[2])));
    }
    s[..6] == [0; 6] // unspecified, loopback, and IPv4-compatible
        || s[0] & 0xfe00 == 0xfc00 // unique local
        || s[0] & 0xffc0 == 0xfe80 // link-local
        || s[0] & 0xffc0 == 0xfec0 // site-local
        || s[0] & 0xff00 == 0xff00 // multicast
}

/// Whether a host is private by how it is written. [`Url`] has already read
/// every form of an IPv4 address (`127.1`, `0x7f.1`, `2130706433`).
#[must_use]
pub fn private_host(u: &Url) -> bool {
    match u.host() {
        Some(Host::Ipv4(a)) => private4(a),
        Some(Host::Ipv6(a)) => private6(a),
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            !d.contains('.')
                || [".localhost", ".local", ".internal", ".localdomain"]
                    .iter()
                    .any(|end| d.ends_with(end))
        }
        None => true,
    }
}

/// What requests for a page are held to.
#[derive(Clone, Debug)]
pub struct Rules {
    /// The address the user gave.
    pub given: Url,
    /// The address it led to.
    pub page: Url,
    pub scope: Scope,
    /// The page is on a private address, so its scripts may be.
    pub private: bool,
}

impl Rules {
    /// Whether an address may be fetched for the page.
    #[must_use]
    pub fn in_scope(&self, u: &Url) -> bool {
        is_web(u)
            && match self.scope {
                Scope::Origin => u.scheme() == self.page.scheme() && same_host(u, &self.page),
                Scope::Site => site(u) == site(&self.given),
                Scope::All => true,
            }
    }

    /// Whether the page itself may lead to an address.
    #[must_use]
    pub fn may_lead(&self, u: &Url) -> bool {
        is_web(u) && (self.scope == Scope::All || site(u) == site(&self.given))
    }

    /// Whether an address may be sent the user's headers: it is of the site
    /// the user named, and no less safe on the way.
    #[must_use]
    pub fn trusted(&self, u: &Url) -> bool {
        site(u) == site(&self.given) && (self.given.scheme() != "https" || u.scheme() == "https")
    }
}

#[must_use]
pub fn is_web(u: &Url) -> bool {
    matches!(u.scheme(), "http" | "https") && u.host().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn private_addresses_are_told_in_every_form() {
        for s in [
            "127.0.0.1",
            "127.1",
            "0x7f.1",
            "2130706433",
            "0177.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "[::1]",
            "[::]",
            "[::ffff:127.0.0.1]",
            "[64:ff9b::7f00:1]",
            "[2002:7f00:1::]",
            "[fe80::1]",
            "[fc00::1]",
            "[fec0::1]",
            "[::127.0.0.1]",
            "localhost",
            "LOCALHOST.",
            "a.localhost",
            "printer.local",
            "metadata.google.internal",
            "intranet",
        ] {
            assert!(private_host(&url(&format!("http://{s}/"))), "{s}");
        }
        for s in [
            "1.1.1.1",
            "172.32.0.1",
            "100.128.0.1",
            "[2606:4700::1111]",
            "[64:ff9b::101:101]",
            "example.com",
        ] {
            assert!(!private_host(&url(&format!("http://{s}/"))), "{s}");
        }
    }

    #[test]
    fn a_site_is_a_registrable_domain() {
        assert_eq!(site(&url("https://a.b.example.co.uk")), "example.co.uk");
        assert_ne!(
            site(&url("https://a.github.io")),
            site(&url("https://b.github.io"))
        );
        assert_eq!(site(&url("http://10.0.0.1:80")), "10.0.0.1");
    }

    #[test]
    fn headers_stay_on_the_site_and_on_https() {
        let r = Rules {
            given: url("https://app.example.com/"),
            page: url("https://app.example.com/"),
            scope: Scope::All,
            private: false,
        };
        assert!(r.trusted(&url("https://cdn.example.com/a.js")));
        assert!(!r.trusted(&url("http://app.example.com/a.js")));
        assert!(!r.trusted(&url("https://example.org/a.js")));
    }

    #[test]
    fn scopes_hold() {
        let mut r = Rules {
            given: url("https://app.example.com/"),
            page: url("https://app.example.com/"),
            scope: Scope::Origin,
            private: false,
        };
        let cdn = url("https://cdn.example.com/a.js");
        assert!(!r.in_scope(&cdn) && r.in_scope(&url("https://app.example.com:443/a.js")));
        r.scope = Scope::Site;
        assert!(r.in_scope(&cdn) && !r.in_scope(&url("https://example.org/a.js")));
        r.scope = Scope::All;
        assert!(
            r.in_scope(&url("https://example.org/a.js")) && !r.in_scope(&url("file:///etc/passwd"))
        );
    }
}
