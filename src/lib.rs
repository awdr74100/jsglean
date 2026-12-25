//! Finds the API routes a web client's JavaScript calls, by reading it.

mod apis;
pub mod eval;
pub mod fetch;
pub mod find;
pub mod ir;
pub mod literal;
pub mod loads;
pub mod lower;
pub mod shape;
pub mod worker;
pub mod world;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

/// A script, as it was served.
#[derive(Clone, Debug)]
pub struct Source {
    /// Its address, by which others import it.
    pub url: String,
    pub text: String,
}

/// A route the scripts call.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Route {
    /// A path on the page's origin, a relative path or a whole URL, with
    /// `{x}` for each part that varies.
    pub path: String,
    /// The path follows a base known only at run time.
    pub partial: bool,
    pub method: Option<find::Method>,
    /// The script the request is written in, by its place in the input.
    pub script: usize,
    /// Where in that script, in bytes.
    pub pos: u32,
    pub query: Vec<String>,
    pub body: Vec<String>,
}

/// What was read.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Reading {
    pub routes: Vec<Route>,
    /// Paths the scripts write that no request was seen to send: the path, the
    /// script and where in it.
    pub literals: Vec<(String, usize, u32)>,
    /// Scripts that could not be parsed, by their place in the input.
    pub broken: Vec<usize>,
}

/// What to read, and how.
pub struct Task<'a> {
    pub sources: &'a [Source],
    /// What an import map calls scripts: a name and an address.
    pub imports: &'a [(String, String)],
    /// Scripts not to parse, by their place: only the paths they write out
    /// are read.
    pub plain: &'a [usize],
    /// Scripts to parse before the others and one at a time.
    pub first: &'a [usize],
    /// Set to end early, with what is found by then.
    pub stop: Arc<AtomicBool>,
    /// Told when a script's parsing starts and when it ends.
    pub note: &'a (dyn Fn(usize, bool) + Sync),
}

/// Finds the routes in a page's scripts.
#[must_use]
pub fn resolve(sources: &[Source]) -> Reading {
    read(&Task {
        sources,
        imports: &[],
        plain: &[],
        first: &[],
        stop: Arc::default(),
        note: &|_, _| {},
    })
}

/// Finds the paths scripts write out, without parsing them.
#[must_use]
pub fn scan(sources: &[Source]) -> Reading {
    let mut r = Reading {
        broken: (0..sources.len()).collect(),
        ..Reading::default()
    };
    let mut seen = FxHashSet::default();
    for (i, s) in sources.iter().enumerate() {
        let found = literal::scan(&s.text)
            .into_iter()
            .filter(|(p, _)| seen.insert(p.clone()));
        r.literals.extend(found.map(|(p, pos)| (p, i, pos)));
    }
    r
}

/// Finds the routes in a page's scripts, as a task says.
#[must_use]
pub fn read(task: &Task) -> Reading {
    let sources = task.sources;
    let names = ir::Names::with_hasher(ahash::RandomState::with_seeds(1, 2, 3, 4));
    let one = |i: usize| {
        if task.plain.contains(&i) || task.stop.load(Ordering::Relaxed) {
            return None;
        }
        (task.note)(i, true);
        let s = lower::lower(&sources[i].url, &sources[i].text, &names);
        (task.note)(i, false);
        s
    };
    let mut early: FxHashMap<usize, Option<ir::Script>> =
        task.first.iter().map(|&i| (i, one(i))).collect();
    let read: Vec<Option<ir::Script>> = (0..sources.len())
        .into_par_iter()
        .map(|i| if early.contains_key(&i) { None } else { one(i) })
        .collect();
    let mut broken = Vec::new();
    let mut place = Vec::new();
    let mut scripts = Vec::with_capacity(read.len());
    for (i, s) in read.into_iter().enumerate() {
        match early.remove(&i).flatten().or(s) {
            Some(s) => {
                scripts.push(s);
                place.push(i);
            }
            None => broken.push(i),
        }
    }
    let mut world = world::World::new(scripts, names, task.imports);
    world.stop = task.stop.clone();
    let (found, strings) = find::find(&world);
    let place_of = |at: ir::At| {
        (
            place[at.file as usize],
            world.script(at).pos[at.id as usize],
        )
    };
    let paths = found.iter().map(|f| f.shape.path.as_str()).collect();
    let mut literals: Vec<_> = literal::find(&world, &strings, &paths)
        .into_iter()
        .map(|(p, at)| {
            let (script, pos) = place_of(at);
            (p, script, pos)
        })
        .collect();
    for &i in &broken {
        for (p, pos) in literal::scan(&sources[i].text) {
            if !paths.contains(p.as_str()) && !literals.iter().any(|(q, ..)| *q == p) {
                literals.push((p, i, pos));
            }
        }
    }
    let routes = found
        .into_iter()
        .map(|f| {
            let (script, pos) = place_of(f.at);
            Route {
                path: f.shape.path,
                partial: f.shape.partial,
                method: f.method,
                script,
                pos,
                query: f.shape.query,
                body: f.body,
            }
        })
        .collect();
    Reading {
        routes,
        literals,
        broken,
    }
}
