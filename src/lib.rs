//! Finds the API routes a web client's JavaScript calls, by reading it.

mod apis;
pub mod eval;
pub mod find;
pub mod ir;
pub mod literal;
pub mod lower;
pub mod shape;
pub mod world;

use rayon::prelude::*;

/// A script, as it was served.
#[derive(Clone, Debug)]
pub struct Source {
    /// Its address, by which others import it.
    pub url: String,
    pub text: String,
}

/// A route the scripts call.
#[derive(Clone, Debug, PartialEq, Eq)]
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
#[derive(Debug, Default)]
pub struct Reading {
    pub routes: Vec<Route>,
    /// Paths the scripts write that no request was seen to send: the path, the
    /// script and where in it.
    pub literals: Vec<(String, usize, u32)>,
    /// Scripts that could not be parsed, by their place in the input.
    pub broken: Vec<usize>,
}

/// Finds the routes in a page's scripts.
pub fn resolve(sources: &[Source]) -> Reading {
    let names = ir::Names::with_hasher(ahash::RandomState::with_seeds(1, 2, 3, 4));
    let read: Vec<Option<ir::Script>> =
        sources.par_iter().map(|s| lower::lower(&s.url, &s.text, &names)).collect();
    let mut broken = Vec::new();
    let mut place = Vec::new();
    let mut scripts = Vec::with_capacity(read.len());
    for (i, s) in read.into_iter().enumerate() {
        match s {
            Some(s) => {
                scripts.push(s);
                place.push(i);
            }
            None => broken.push(i),
        }
    }
    let t = std::time::Instant::now();
    let world = world::World::new(scripts, names);
    if std::env::var_os("JSGLEAN_TIMES").is_some() { eprintln!("link {:?}", t.elapsed()); }
    let (found, strings) = find::find(&world);
    let place_of = |at: ir::At| (place[at.file as usize], world.script(at).pos[at.id as usize]);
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
    Reading { routes, literals, broken }
}
