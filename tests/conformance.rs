//! Every case of the reference suite, and what is read of it.
//!
//! `routes` and `partial` are what is expected. Where that is not what
//! jsroutes v0.2.0 gave, `reference` holds what it was; the last cases were
//! written for this program and have none. After a change that is
//! meant to change them: `JSGLEAN_BLESS=1 cargo test --test conformance`, and
//! read the difference.

use std::fmt::Write as _;

use jsglean::{Source, resolve};
use serde::{Deserialize, Serialize};

const CASES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/cases.jsonl");

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
struct Routes {
    routes: Vec<String>,
    partial: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Case {
    name: String,
    /// `name: text`, each.
    scripts: Vec<String>,
    #[serde(flatten)]
    want: Routes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reference: Option<Routes>,
}

fn read(scripts: &[String]) -> Routes {
    let sources: Vec<Source> = scripts
        .iter()
        .map(|s| {
            let (name, text) = s.split_once(": ").expect("a name and a text");
            Source {
                url: format!("https://app.test/{name}"),
                text: text.to_owned(),
            }
        })
        .collect();
    let r = resolve(&sources);
    let of = |partial: bool| {
        let line = |r: &jsglean::Route| {
            format!("{} {}", r.method.map_or("", |m| m.as_str()), r.path)
                .trim()
                .to_owned()
        };
        let mut v: Vec<String> = r
            .routes
            .iter()
            .filter(|r| r.partial == partial)
            .map(line)
            .collect();
        v.sort();
        v
    };
    Routes {
        routes: of(false),
        partial: of(true),
    }
}

#[test]
fn cases_read_as_they_did() {
    let bless = std::env::var_os("JSGLEAN_BLESS").is_some();
    let (mut wrong, mut out) = (String::new(), String::new());
    for line in std::fs::read_to_string(CASES).unwrap().lines() {
        let mut c: Case = serde_json::from_str(line).unwrap();
        let got = read(&c.scripts);
        if got != c.want {
            let _ = writeln!(wrong, "{}\n  {}", c.name, c.scripts.join("\n  "));
            let _ = writeln!(
                wrong,
                "  want {:?} {:?}\n  got  {:?} {:?}",
                c.want.routes, c.want.partial, got.routes, got.partial
            );
        }
        let reference = c.reference.take().unwrap_or(c.want);
        c.reference = (reference != got).then_some(reference);
        c.want = got;
        let _ = writeln!(out, "{}", serde_json::to_string(&c).unwrap());
    }
    if bless {
        std::fs::write(CASES, out).unwrap();
    } else {
        assert!(wrong.is_empty(), "{wrong}");
    }
}
