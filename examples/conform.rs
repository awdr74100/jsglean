//! Runs the conformance cases: `conform FILE [name-filter] [-v]`.
use std::{collections::BTreeMap, panic};

use jsglean::{Source, resolve};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    name: String,
    scripts: Vec<String>,
    routes: Option<Vec<String>>,
    partial: Option<Vec<String>>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filter = args.get(1).filter(|a| *a != "-v").cloned().unwrap_or_default();
    let verbose = args.iter().any(|a| a == "-v");
    panic::set_hook(Box::new(|_| {}));
    let mut by: BTreeMap<String, [usize; 5]> = BTreeMap::new();
    for line in std::fs::read_to_string(&args[0]).unwrap().lines() {
        let c: Case = serde_json::from_str(line).unwrap();
        if !c.name.contains(&filter) {
            continue;
        }
        let sources: Vec<Source> = c
            .scripts
            .iter()
            .map(|s| {
                let (n, t) = s.split_once(": ").unwrap();
                Source { url: format!("https://app.test/{n}"), text: t.to_owned() }
            })
            .collect();
        let row = by.entry(c.name.split('/').next().unwrap().to_owned()).or_default();
        row[0] += 1;
        let Ok(r) = panic::catch_unwind(|| resolve(&sources)) else {
            row[4] += 1;
            println!("PANIC {}", c.name);
            continue;
        };
        let write = |partial: bool| {
            let mut v: Vec<String> = r
                .routes
                .iter()
                .filter(|r| r.partial == partial)
                .map(|r| format!("{} {}", r.method.map_or("", |m| m.as_str()), r.path).trim().to_owned())
                .collect();
            v.sort();
            v
        };
        let (got, part) = (write(false), write(true));
        let mut want = c.routes.unwrap_or_default();
        let mut want_part = c.partial.unwrap_or_default();
        for w in want.iter_mut().chain(want_part.iter_mut()) {
            *w = w.trim().to_owned();
        }
        want.sort();
        want_part.sort();
        let missing = want.iter().any(|w| !got.contains(w)) || want_part.iter().any(|w| !part.contains(w));
        let extra = got.iter().any(|w| !want.contains(w)) || part.iter().any(|w| !want_part.contains(w));
        if !missing && !extra {
            row[1] += 1;
            continue;
        }
        row[2] += usize::from(missing);
        row[3] += usize::from(extra);
        if verbose {
            println!("{} {}", if extra { "EXTRA  " } else { "MISSING" }, c.name);
            c.scripts.iter().for_each(|s| println!("    {}", s.chars().take(500).collect::<String>()));
            println!("    want {want:?} {want_part:?}\n    got  {got:?} {part:?}");
        }
    }
    println!("{:44} {:>5} {:>5} {:>7} {:>5} {:>5}", "", "cases", "same", "missing", "extra", "panic");
    let mut t = [0; 5];
    for (n, r) in &by {
        println!("{n:44} {:5} {:5} {:7} {:5} {:5}", r[0], r[1], r[2], r[3], r[4]);
        (0..5).for_each(|i| t[i] += r[i]);
    }
    println!("{:44} {:5} {:5} {:7} {:5} {:5}", "all", t[0], t[1], t[2], t[3], t[4]);
}
