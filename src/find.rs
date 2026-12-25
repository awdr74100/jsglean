//! Finds the requests scripts send.

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::{SmallVec, smallvec};

use crate::{
    apis,
    eval::*,
    ir::*,
    literal,
    shape::{self, Shape},
    world::World,
};

/// How many calls deep a wrapper is followed.
const WRAPS: usize = 8;
/// Steps one request is read in, through all its calls.
const WAYS: usize = 20_000_000;
/// The same once what is known makes a route already.
const ENOUGH: usize = 400_000;
/// The same while none of them has led to a route: `map.get(key)` looks like
/// a request until every call has been read.
const VAIN: usize = 60_000;
/// How many hands a function is followed through.
const HANDED: usize = 2;
/// Calls one evaluator reads. Fixed, so that what it remembers, and with it
/// the result, does not depend on the machine.
const CHUNK: usize = 512;

/// A request's method.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl Method {
    /// The method a string names.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            _ if s.eq_ignore_ascii_case("get") => Self::Get,
            _ if s.eq_ignore_ascii_case("post") => Self::Post,
            _ if s.eq_ignore_ascii_case("put") => Self::Put,
            _ if s.eq_ignore_ascii_case("patch") => Self::Patch,
            _ if s.eq_ignore_ascii_case("delete") => Self::Delete,
            _ if s.eq_ignore_ascii_case("head") => Self::Head,
            _ if s.eq_ignore_ascii_case("options") => Self::Options,
            _ => return None,
        })
    }

    /// The verb a client's method is named for.
    fn verb(s: &str) -> Option<Self> {
        match s {
            "del" => Some(Self::Delete),
            "getJSON" => Some(Self::Get),
            // `$axios.$get`: the body of the answer, not the answer
            _ if s.len() > 3 && s.starts_with('$') => {
                Self::parse(&s[1..]).filter(|_| s[1..].bytes().all(|b| b.is_ascii_lowercase()))
            }
            _ if s.bytes().all(|b| b.is_ascii_lowercase())
                || s.bytes().all(|b| b.is_ascii_uppercase()) =>
            {
                Self::parse(s)
            }
            _ => None,
        }
    }

    /// As it is sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
        }
    }

    /// Whether a client takes a body before its options for it.
    fn has_body(self) -> bool {
        matches!(self, Self::Post | Self::Put | Self::Patch)
    }
}

/// A route the scripts call.
#[derive(Clone, Debug)]
pub struct Found {
    pub shape: Shape,
    pub method: Option<Method>,
    /// Where the request is written: the outermost call that gives its path.
    pub at: At,
    pub body: Vec<String>,
    /// The strings its address is made of.
    pub from: Text,
}

/// A request, before its address is read.
struct Request {
    url: Text,
    methods: SmallVec<[Option<Method>; 1]>,
    body: Vec<String>,
    query: Vec<String>,
    /// Told to be a request only by its look.
    guess: bool,
    /// Nothing of its path is known but its client's base.
    bare: bool,
}

/// A call of a function being read.
#[derive(Clone, Copy)]
struct Bind {
    func: At,
    call: At,
    is_new: bool,
}

/// Where each function is called.
type Callers = FxHashMap<At, Vec<(At, bool)>>;

struct Finder<'w> {
    w: &'w World,
    callers: Callers,
    /// Parameters given a client's method to call: `safe(client.post, url)`.
    verbs: FxHashSet<(At, Id)>,
    /// Functions a request is sent from, however far down.
    sending: FxHashSet<At>,
    rewrites: Vec<Text>,
    /// Calls whose result is told a verb at once.
    chained: FxHashMap<At, Method>,
    /// What the scripts use as only a client is used: `x.interceptors`.
    evidence: FxHashSet<Identity>,
}

/// Finds every route in a page's scripts, and the strings they are made of.
pub fn find(w: &World) -> (Vec<Found>, FxHashSet<Atom>) {
    let sites: Vec<(At, Id)> = w
        .scripts
        .iter()
        .enumerate()
        .flat_map(|(f, s)| {
            s.sites.iter().map(move |x| {
                (
                    At {
                        file: index(f),
                        id: x.node,
                    },
                    x.func,
                )
            })
        })
        .filter(|&(at, f)| !w.idle(at.file, f))
        .collect();
    let overrides = overrides(w, &sites);
    let changes = changes(w);
    let below = below(w);
    let eval = || {
        let mut e = Eval::new(w);
        e.overrides = Some(&overrides);
        e.changed = Some(&changes.classes);
        e.rewritten = Some(&changes.objects);
        e.below = Some(&below);
        e
    };

    // who calls whom
    let calls: Vec<(At, At, bool)> = sites
        .par_chunks(CHUNK)
        .map(|sites| {
            let e = &eval();
            let mut out = Vec::new();
            for &(at, _) in sites {
                e.restart(FEW);
                callees(e, at, &mut out);
            }
            out
        })
        .flatten_iter()
        .collect();
    let mut callers = Callers::default();
    let add = |callers: &mut Callers, calls: Vec<(At, At, bool)>| {
        for (f, call, is_new) in calls {
            callers.entry(f).or_default().push((call, is_new));
        }
        for c in callers.values_mut() {
            c.sort_unstable();
            c.dedup();
        }
    };
    add(&mut callers, calls);
    // a function called through what another is given: `this.client.send()`,
    // `callback()`. Told by the calls found so far, a few times over.
    for _ in 0..HANDED {
        let known = &callers;
        let more: Vec<(At, At, bool)> = sites
            .par_chunks(CHUNK)
            .map(|sites| {
                let e = &eval();
                let mut out = Vec::new();
                for &(at, _) in sites {
                    handed(e, known, at, &mut out);
                }
                out
            })
            .flatten_iter()
            .filter(|(f, call, new)| !known.get(f).is_some_and(|c| c.contains(&(*call, *new))))
            .collect();
        if more.is_empty() {
            break;
        }
        add(&mut callers, more);
    }
    if w.stopped() {
        // without every caller known, a route could be told wrong
        return (Vec::new(), FxHashSet::default());
    }
    let owner: FxHashMap<At, Id> = sites.iter().copied().collect();
    let verbs = verbs(w, &callers);
    let finder = Finder {
        w,
        sending: sending(w, &sites, &callers, &owner, &verbs),
        verbs,
        callers,
        rewrites: rewrites(&eval(), w, &sites),
        evidence: evidence(w),
        chained: chained(w, &sites),
    };

    let mut found: Vec<(Vec<Found>, SmallVec<[At; 2]>, bool)> = sites
        .par_chunks(CHUNK / 32)
        .map(|sites| {
            let e = &eval();
            let mut out = Vec::new();
            for &(at, _) in sites {
                if w.stopped() {
                    break;
                }
                let mut one = Vec::new();
                let mut used = SmallVec::new();
                let mut ways = 0;
                e.restart(if finder.likely(at) { STEPS } else { FEW });
                finder.expand(
                    e,
                    at,
                    false,
                    &mut Vec::new(),
                    WAYS,
                    &mut ways,
                    &mut one,
                    &mut used,
                );
                if w.stopped() {
                    break; // what a search cut short found may be wrong
                }
                if !one.is_empty() {
                    out.push((one, used, false));
                    continue;
                }
                // a call into a library the page bundles: it sends, but how is
                // not read, and the call itself says enough
                e.restart(FEW);
                ways = 0;
                used.clear();
                finder.expand(
                    e,
                    at,
                    true,
                    &mut Vec::new(),
                    WAYS,
                    &mut ways,
                    &mut one,
                    &mut used,
                );
                if !one.is_empty() && !w.stopped() {
                    used.insert(0, at);
                    out.push((one, used, true));
                }
            }
            out
        })
        .flatten_iter()
        .collect();
    let used: FxHashSet<At> = found
        .iter()
        .filter(|(_, _, opaque)| !opaque)
        .flat_map(|(_, u, _)| u.iter().copied())
        .collect();
    // with sites left unread, who sends for whom is not known
    let whole = !w.stopped();
    found.retain(|(_, u, opaque)| !opaque || whole && !used.contains(&u[0]));
    let mut all: Vec<Found> = found.into_iter().flat_map(|(f, _, _)| f).collect();
    all.extend(apis::find(w, &eval(), &sites));
    all.sort_by_key(|f| f.at);
    // addresses put together that nothing was seen to send
    let sums: Vec<Found> = w
        .scripts
        .par_iter()
        .enumerate()
        .filter(|_| !w.stopped())
        .map(|(file, s)| {
            let e = eval();
            let mut inner = FxHashSet::default();
            for n in &s.nodes {
                match *n {
                    Node::Concat(l) => inner.extend(s.list(l).iter().copied()),
                    Node::Call(c, _) => {
                        if let Node::Member(o, _) = s.node(c) {
                            inner.insert(o);
                        }
                    }
                    _ => {}
                }
            }
            // an address the page goes to is not one it asks
            inner.extend(
                s.member_writes
                    .iter()
                    .filter(|m| m.key == Some(w.k.href))
                    .map(|m| m.write.value),
            );
            (0..index(s.nodes.len()))
                .filter(|id| !inner.contains(id))
                .filter_map(|id| {
                    finder.sum(
                        &e,
                        At {
                            file: index(file),
                            id,
                        },
                    )
                })
                .collect::<Vec<_>>()
        })
        .flatten_iter()
        .collect();
    let sent: Vec<&str> = all.iter().map(|f| f.shape.path.as_str()).collect();
    let mut under = FxHashSet::default();
    for p in &sent {
        for (i, _) in p.match_indices('/') {
            under.insert(p[..i].to_owned());
            under.insert(p[..=i].to_owned());
        }
        under.insert((*p).to_owned());
        under.insert(format!("{p}/"));
    }
    let mut ends = FxHashSet::default();
    for p in &sent {
        for (i, _) in p.match_indices('/') {
            ends.insert(&p[i..]);
        }
    }
    let sums: Vec<Found> = sums
        .into_iter()
        .filter(|f| !under.contains(&f.shape.path) && !ends.contains(f.shape.path.as_str()))
        .collect();
    all.extend(sums);
    let strings = all.iter().flat_map(|f| literal::strings(&f.from)).collect();
    (settle(all), strings)
}

/// `send(url).post(body)`: the verb a call's result is told.
fn chained(w: &World, sites: &[(At, Id)]) -> FxHashMap<At, Method> {
    sites
        .iter()
        .filter_map(|&(at, _)| {
            let s = w.script(at);
            let Node::Call(callee, _) = s.node(at.id) else {
                return None;
            };
            let Node::Member(o, name) = s.node(callee) else {
                return None;
            };
            let Node::Call(inner, _) = s.node(o) else {
                return None;
            };
            // a client's own methods return what is no request any more
            if matches!(s.node(inner), Node::Member(..)) {
                return None;
            }
            Some((
                At {
                    file: at.file,
                    id: o,
                },
                Method::verb(w.str(name))?,
            ))
        })
        .collect()
}

/// One route for each method and path; none for a path whose method another
/// tells, or for the end of a route whose base is known.
fn settle(all: Vec<Found>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut seen: FxHashMap<(String, bool, Option<Method>), usize> = FxHashMap::default();
    for f in all {
        let key = (f.shape.path.clone(), f.shape.partial, f.method);
        if let Some(&i) = seen.get(&key) {
            merge(&mut out[i].body, &f.body);
            merge(&mut out[i].shape.query, &f.shape.query);
        } else {
            seen.insert(key, out.len());
            out.push(f);
        }
    }
    let told: FxHashSet<(String, bool)> = out
        .iter()
        .filter(|f| f.method.is_some())
        .map(|f| (f.shape.path.clone(), f.shape.partial))
        .collect();
    let mut ends: FxHashSet<(Option<Method>, String)> = FxHashSet::default();
    for f in out.iter().filter(|f| !f.shape.partial) {
        for (i, _) in f.shape.path.match_indices('/') {
            ends.insert((f.method, f.shape.path[i..].to_owned()));
        }
    }
    out.retain(|f| {
        let (path, partial) = (&f.shape.path, f.shape.partial);
        // told with a method already, by itself or by what it stands for
        let again = f.method.is_none()
            && (told.contains(&(path.clone(), partial))
                || path.contains("{x}")
                    && told.iter().any(|(p, q)| *q == partial && covers(path, p)));
        let whole = partial && ends.contains(&(f.method, path.clone()));
        !again && !whole
    });
    out
}

/// A callee that may be a client's method, handed on as an argument.
enum Handed {
    /// It is not.
    Other,
    /// It is, of a client only a call of its function tells.
    Unbound,
    /// The method of this object, read in this environment.
    Method(At, Env, Method),
}

/// Whether a path with `{x}` stands for another.
fn covers(general: &str, path: &str) -> bool {
    let (mut a, mut b) = (general.split('/'), path.split('/'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if x == y || x == "{x}" && !y.is_empty() => {}
            _ => return false,
        }
    }
}

/// The names an object's members have.
pub(crate) fn fields(w: &World, e: &Eval, v: &[Val]) -> Vec<String> {
    let mut out = Vec::new();
    for v in v {
        match v {
            Val::Object(o) => {
                for entry in &o.entries {
                    match entry {
                        Entry::Member(k, ..) | Entry::Known(k, _) | Entry::Getter(k, ..) => {
                            let n = w.str(*k);
                            if shape::name(n) {
                                out.push(n.to_owned());
                            }
                        }
                        Entry::Spread(v) => out.extend(fields(w, e, v)),
                        Entry::Anything => {}
                    }
                }
            }
            Val::Json(v) => out.extend(fields(w, e, v)),
            // JSON.stringify(text), new URLSearchParams(object)
            Val::Result(at) => {
                let s = w.script(*at);
                let (Node::Call(c, l) | Node::New(c, l)) = s.node(at.id) else {
                    continue;
                };
                let writes = match s.node(c) {
                    Node::Member(_, n) => n == w.k.stringify,
                    Node::Global(n) => w.str(n) == "URLSearchParams",
                    _ => false,
                };
                if writes && let Some(&a) = s.list(l).first() {
                    out.extend(fields(
                        w,
                        e,
                        &e.eval(
                            At {
                                file: at.file,
                                id: a,
                            },
                            &None,
                        ),
                    ));
                }
            }
            _ => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

fn merge(into: &mut Vec<String>, from: &[String]) {
    into.extend(from.iter().cloned());
    into.sort();
    into.dedup();
}

/// The functions a call calls.
fn callees(e: &Eval, at: At, out: &mut Vec<(At, At, bool)>) {
    let s = e.w.script(at);
    let here = |id| At { file: at.file, id };
    match s.node(at.id) {
        Node::Call(callee, _) => {
            if matches!(s.node(callee), Node::Super(_)) {
                return;
            }
            // f.call(this, …) and f.apply(…) call f
            let target = match s.node(callee) {
                Node::Member(o, n) if n == e.w.k.call => o,
                _ => callee,
            };
            for v in e.eval(here(target), &None) {
                if let Val::Func(f, _) = v {
                    out.push((f, at, false));
                }
            }
        }
        Node::New(..) => {
            for v in e.eval(at, &None) {
                let Val::Instance(i) = v else { continue };
                if e.copied(at, i.class).is_some() {
                    continue;
                }
                let mut env = &i.env;
                while let Some(f) = env {
                    if f.this.is_none() && matches!(f.args, Args::Site { .. }) {
                        out.push((f.func, at, true));
                    }
                    env = &f.up;
                }
            }
        }
        _ => {}
    }
}

/// The functions a call calls that its own function was handed, told by who
/// calls that one, and who calls those.
fn handed(e: &Eval, callers: &Callers, at: At, out: &mut Vec<(At, At, bool)>) {
    /// Ways to come to one call that are looked at.
    const LOOKS: usize = 48;
    let Node::Call(callee, _) = e.w.node(at) else {
        return;
    };
    let callee = At {
        file: at.file,
        id: callee,
    };
    let mut next: Vec<Vec<Bind>> = vec![Vec::new()];
    let mut looks = 0;
    while let Some(binds) = next.pop() {
        e.restart(FEW);
        let env = environment(e, &binds);
        for v in e.eval(callee, &env) {
            match v {
                Val::Func(g, _) if !binds.is_empty() && !out.contains(&(g, at, false)) => {
                    out.push((g, at, false));
                }
                Val::Open(f) if binds.len() < 2 && !binds.iter().any(|b| b.func == f) => {
                    for &(call, is_new) in callers.get(&f).into_iter().flatten().take(24) {
                        looks += 1;
                        if looks > LOOKS {
                            return;
                        }
                        let bind = Bind {
                            func: f,
                            call,
                            is_new,
                        };
                        next.push(binds.iter().copied().chain([bind]).collect());
                    }
                }
                _ => {}
            }
        }
    }
}

/// The parameters that are given a method named for a verb.
fn verbs(w: &World, callers: &Callers) -> FxHashSet<(At, Id)> {
    let mut out = FxHashSet::default();
    for (&f, calls) in callers {
        for &(call, _) in calls {
            let s = w.script(call);
            let Node::Call(_, args) = s.node(call.id) else {
                continue;
            };
            for (i, &a) in s.list(args).iter().enumerate() {
                if matches!(s.node(a), Node::Member(_, n) if Method::verb(w.str(n)).is_some()) {
                    out.insert((f, index(i)));
                }
            }
        }
    }
    out
}

/// The functions a request may be sent from: those that use what a browser
/// sends with, and those that call them.
fn sending(
    w: &World,
    sites: &[(At, Id)],
    callers: &Callers,
    owner: &FxHashMap<At, Id>,
    verbs: &FxHashSet<(At, Id)>,
) -> FxHashSet<At> {
    let mut out = FxHashSet::default();
    let mut next: Vec<At> = Vec::new();
    let mut add = |f: At, next: &mut Vec<At>| {
        let mut f = f;
        while f.id != TOP && out.insert(f) {
            next.push(f);
            f.id = w.func(f).parent;
        }
    };
    for &(at, func) in sites {
        let s = w.script(at);
        let (Node::Call(c, _) | Node::New(c, _)) = s.node(at.id) else {
            continue;
        };
        let mut c = s.node(c);
        // const {fetch: f = window.fetch} = options
        if let Node::Ref(sym) = c
            && let [w] = s.symbols[sym as usize].writes[..]
        {
            c = match s.node(w.value) {
                Node::Default(v, _) => s.node(v),
                n => n,
            };
        }
        // (options.fetch || fetch)(…)
        while let Node::Or(_, b) | Node::Nullish(_, b) | Node::And(_, b) | Node::Cond(_, _, b) = c {
            c = s.node(b);
        }
        let name = match c {
            Node::Global(n) | Node::Member(_, n) => w.str(n),
            Node::Param(f, i)
                if verbs.contains(&(
                    At {
                        file: at.file,
                        id: f,
                    },
                    i,
                )) =>
            {
                "fetch"
            }
            _ => continue,
        };
        if matches!(name, "fetch" | "XMLHttpRequest" | "send" | "sendBeacon") {
            add(
                At {
                    file: at.file,
                    id: func,
                },
                &mut next,
            );
        }
    }
    while let Some(f) = next.pop() {
        for (call, _) in callers.get(&f).into_iter().flatten() {
            if let Some(&func) = owner.get(call) {
                add(
                    At {
                        file: call.file,
                        id: func,
                    },
                    &mut next,
                );
            }
        }
    }
    out
}

/// What the scripts change about clients they made: `x.defaults.baseURL = b`,
/// and interceptors.
fn overrides(w: &World, sites: &[(At, Id)]) -> FxHashMap<Identity, Override> {
    let k = &w.k;
    let e = Eval::new(w);
    let mut out: FxHashMap<Identity, Override> = FxHashMap::default();
    for (file, s) in w.scripts.iter().enumerate() {
        let at = |id| At {
            file: index(file),
            id,
        };
        for m in &s.member_writes {
            let Node::Member(o, d) = s.node(m.object) else {
                continue;
            };
            if d != k.defaults {
                continue;
            }
            e.restart(STEPS);
            let base = match (m.key, s.node(m.write.value)) {
                (Some(key), _) if key == k.base_url => Some(at(m.write.value)),
                // Object.assign(client.defaults, {baseURL})
                (None, Node::Spread(v)) => e.eval(at(v), &None).iter().find_map(|v| match v {
                    Val::Object(o) => o.entries.iter().find_map(|e| match e {
                        Entry::Member(key, at, ..) if *key == k.base_url => Some(*at),
                        _ => None,
                    }),
                    _ => None,
                }),
                _ => None,
            };
            let Some(base) = base else { continue };
            for v in e.eval(at(o), &None) {
                if let Some(id) = e.identity(&v) {
                    out.entry(id).or_default().bases.push(base);
                }
            }
        }
    }
    for &(at, _) in sites {
        let s = w.script(at);
        let here = |id| At { file: at.file, id };
        let Node::Call(callee, args) = s.node(at.id) else {
            continue;
        };
        let Node::Member(r, u) = s.node(callee) else {
            continue;
        };
        if u != k.use_ {
            continue;
        }
        let Node::Member(i, r) = s.node(r) else {
            continue;
        };
        let Node::Member(o, i) = s.node(i) else {
            continue;
        };
        if r != k.request || i != k.interceptors {
            continue;
        }
        e.restart(STEPS);
        let Some(&f) = s.list(args).first() else {
            continue;
        };
        let mut base = None;
        let mut prefix: Option<Text> = None;
        let mut lost = false;
        for f in e.eval(here(f), &None) {
            let Val::Func(f, _) = f else { continue };
            let fs = w.script(f);
            if w.func(f).params == 0 {
                continue;
            }
            let mut rewritten = None;
            let request = e.frame(f, Args::Given(vec![smallvec![Val::Request]]), None, None);
            for m in fs.member_writes.iter().filter(|m| m.write.func == f.id) {
                let here = |id| At { file: f.file, id };
                if !e
                    .eval(here(m.object), &request)
                    .iter()
                    .any(|v| matches!(v, Val::Request))
                {
                    continue;
                }
                match (m.key, fs.node(m.write.value)) {
                    (Some(key), _) if key == k.base_url => {
                        base = Some((here(m.write.value), m.write.guard != TOP));
                    }
                    (Some(key), _) if key == k.url => rewritten = Some(here(m.write.value)),
                    (None, Node::Spread(v)) => {
                        for v in e.eval(here(v), &request) {
                            let Val::Object(o) = v else { continue };
                            for entry in &o.entries {
                                if let Entry::Member(key, at, ..) = entry
                                    && *key == k.base_url
                                {
                                    base = Some((*at, m.write.guard != TOP));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Some(url) = rewritten {
                match &e.eval(url, &request)[..] {
                    [Val::Str(t)] => match t.split_last() {
                        Some((Part::Hole, [])) => {}
                        Some((Part::Hole, rest)) if !rest.contains(&Part::Hole) => {
                            prefix = Some(rest.iter().copied().collect());
                        }
                        _ => lost = true,
                    },
                    _ => lost = true,
                }
            }
            for &r in &w.func(f).returns {
                if let Node::Object(l) = fs.node(r) {
                    for p in fs.entries(l) {
                        if p.key == k.base_url && p.kind == PropKind::Value {
                            base = Some((
                                At {
                                    file: f.file,
                                    id: p.value,
                                },
                                false,
                            ));
                        } else if p.key == k.url && p.kind == PropKind::Value {
                            lost = true;
                        }
                    }
                }
            }
        }
        if base.is_none() && prefix.is_none() && !lost {
            continue;
        }
        for v in e.eval(here(o), &None) {
            if let Some(id) = e.identity(&v) {
                let o = out.entry(id).or_default();
                if let Some((b, maybe)) = base {
                    o.bases.push(b);
                    o.unsure |= maybe;
                }
                o.lost |= lost;
                if prefix.is_some() {
                    o.prefix.clone_from(&prefix);
                }
            }
        }
    }
    out
}

/// The classes that extend each class.
fn below(w: &World) -> FxHashMap<At, Vec<At>> {
    let e = Eval::new(w);
    let mut out: FxHashMap<At, Vec<At>> = FxHashMap::default();
    for (file, s) in w.scripts.iter().enumerate() {
        for id in 0..index(s.classes.len()) {
            e.restart(FEW);
            let class = At {
                file: index(file),
                id,
            };
            if let Some((parent, _)) = e.parent(class, &None) {
                out.entry(parent).or_default().push(class);
            }
        }
    }
    out
}

/// Values used the way only an HTTP client is.
fn evidence(w: &World) -> FxHashSet<Identity> {
    let e = Eval::new(w);
    let mut out = FxHashSet::default();
    for (file, s) in w.scripts.iter().enumerate() {
        for n in &s.nodes {
            let client = match *n {
                Node::Member(o, key) => {
                    let Node::Member(o, i) = s.node(o) else {
                        continue;
                    };
                    let known = i == w.k.interceptors
                        && matches!(w.str(key), "request" | "response")
                        || i == w.k.defaults
                            && matches!(
                                w.str(key),
                                "headers" | "baseURL" | "withCredentials" | "timeout"
                            );
                    known.then_some(o)
                }
                // what makes clients with a base is one itself
                Node::Call(c, args) => {
                    let Node::Member(o, name) = s.node(c) else {
                        continue;
                    };
                    let given = s.list(args).first().map(|&a| s.node(a));
                    let based = |l| {
                        s.entries(l)
                            .iter()
                            .any(|p| matches!(w.str(p.key), "baseURL" | "baseUrl" | "prefixUrl"))
                    };
                    (matches!(w.str(name), "create" | "extend")
                        && matches!(given, Some(Node::Object(l)) if based(l)))
                    .then_some(o)
                }
                _ => None,
            };
            if let Some(o) = client {
                e.restart(STEPS);
                for v in e.eval(
                    At {
                        file: index(file),
                        id: o,
                    },
                    &None,
                ) {
                    out.extend(e.identity(&v));
                }
            }
        }
    }
    out
}

/// Members written where their owner is not made: of a class's instances from
/// outside the class, and of objects by another name.
#[derive(Default)]
struct Changes {
    classes: FxHashSet<(At, Atom)>,
    objects: FxHashSet<(At, Option<Atom>)>,
}

fn changes(w: &World) -> Changes {
    let mut out = Changes::default();
    let found: Vec<(Owned, SmallVec<[Option<Atom>; 1]>)> = w
        .scripts
        .par_iter()
        .enumerate()
        .map(|(file, s)| {
            let e = Eval::new(w);
            let at = |id| At { file: index(file), id };
            let mut out = Vec::new();
            for m in &s.member_writes {
                // objects written by the name they are bound to are read so
                let own = match s.node(m.object) {
                    Node::Ref(sym) => &s.symbols[sym as usize].writes[..],
                    _ => &[],
                };
                let made = match s.node(m.object) {
                    Node::Ref(sym) => match s.symbols[sym as usize].writes[..] {
                        // by the name it was made under: read with that name
                        [v] if v.func == m.write.func && matches!(s.node(v.value), Node::Object(_)) => continue,
                        _ => m.object,
                    },
                    Node::Member(..) | Node::This(_) => m.object,
                    _ => continue,
                };
                e.restart(FEW);
                let mut owners = e.eval(at(made), &None);
                owners.retain(|v| {
                    !matches!(v, Val::Object(o) if o.site.file == index(file)
                        && own.iter().any(|w| w.func == m.write.func && holds(s, w.value, o.site.id, 0)))
                });
                if !owners.iter().any(|v| matches!(v, Val::Instance(_) | Val::This(..) | Val::Object(_))) {
                    continue;
                }
                let mut keys: SmallVec<[Option<Atom>; 1]> = SmallVec::new();
                match (m.key, s.node(m.write.value)) {
                    (Some(k), _) => keys.push(Some(k)),
                    (None, Node::Spread(v)) => {
                        for v in e.eval(at(v), &None) {
                            if let Val::Object(o) = v {
                                keys.extend(o.entries.iter().filter_map(|e| match e {
                                    Entry::Member(k, ..) | Entry::Known(k, _) | Entry::Getter(k, ..) => Some(Some(*k)),
                                    _ => None,
                                }));
                            }
                        }
                    }
                    _ => {}
                }
                out.extend(owners.into_iter().map(|v| (v, keys.clone())));
            }
            // `this` in a function handed on from a method: helpers that
            // compilers write call it with the instance
            for c in &s.classes {
                let Some(ctor) = c.ctor.filter(|_| c.members.is_empty()) else { continue };
                let f = &s.funcs[ctor as usize];
                if f.name.is_some() || f.parent == TOP {
                    continue;
                }
                let mut up = f.parent;
                while up != TOP && s.funcs[up as usize].arrow {
                    up = s.funcs[up as usize].parent;
                }
                if up != TOP
                    && let Owner::Class(of) = s.funcs[up as usize].owner
                {
                    let keys = c.fields.iter().map(|(k, _)| *k).collect();
                    out.push((Val::This(at(of), None), keys));
                }
            }
            // evaluators' values do not leave their thread: only sites do
            out.into_iter()
                .filter_map(|(v, keys)| {
                    let v = match v {
                        Val::Instance(i) => Owned::Class(i.class),
                        Val::This(c, _) => Owned::Class(c),
                        Val::Object(o) => Owned::Object(o.site),
                        _ => return None,
                    };
                    Some((v, keys))
                })
                .collect::<Vec<_>>()
        })
        .flatten_iter()
        .collect();
    for (owner, keys) in found {
        for key in keys {
            match owner {
                Owned::Class(c) => out.classes.extend(key.map(|k| (c, k))),
                Owned::Object(o) => {
                    out.objects.insert((o, key));
                }
            }
        }
    }
    out
}

/// Whether a value is what an object literal gives it: `o || {}`.
fn holds(s: &Script, value: Id, object: Id, deep: u32) -> bool {
    value == object
        || deep < 8
            && match s.node(value) {
                Node::Or(a, b)
                | Node::And(a, b)
                | Node::Nullish(a, b)
                | Node::Default(a, b)
                | Node::Cond(_, a, b) => {
                    holds(s, a, object, deep + 1) || holds(s, b, object, deep + 1)
                }
                _ => false,
            }
}

/// What a member was written to.
#[derive(Clone, Copy)]
enum Owned {
    Class(At),
    Object(At),
}

/// Addresses an interceptor makes of every request: Angular's
/// `next(request.clone({url: "/api" + request.url}))`.
fn rewrites(e: &Eval, w: &World, sites: &[(At, Id)]) -> Vec<Text> {
    let mut out = Vec::new();
    for &(at, func) in sites {
        let s = w.script(at);
        let Node::Call(callee, args) = s.node(at.id) else {
            continue;
        };
        let Node::Member(o, name) = s.node(callee) else {
            continue;
        };
        if name != w.k.clone || func == TOP {
            continue;
        }
        let Node::Ref(sym) = s.node(o) else { continue };
        let [arg] = *s.list(args) else { continue };
        let f = &s.funcs[func as usize];
        if f.param_syms.first() != Some(&sym) {
            continue;
        }
        e.restart(STEPS);
        let func = At {
            file: at.file,
            id: func,
        };
        let env = e.frame(
            func,
            Args::Given(vec![smallvec![Val::Request], smallvec![Val::Unknown]]),
            None,
            None,
        );
        for v in e.eval(
            At {
                file: at.file,
                id: arg,
            },
            &env,
        ) {
            let Val::Object(o) = v else { continue };
            if !has(&o, w.k.url) {
                continue;
            }
            for t in e.texts(&e.lookup(&o, w.k.url)) {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
    }
    out
}

impl Finder<'_> {
    /// Whether a call has the look of a request, before anything is read.
    fn likely(&self, at: At) -> bool {
        let s = self.w.script(at);
        let (Node::Call(c, _) | Node::New(c, _)) = s.node(at.id) else {
            return false;
        };
        let mut c = s.node(c);
        // (options.fetch || fetch)(…)
        while let Node::Or(_, b) | Node::Nullish(_, b) | Node::And(_, b) | Node::Cond(_, _, b) = c {
            c = s.node(b);
        }
        let name = match c {
            Node::Member(_, n) | Node::Global(n) => self.w.str(n),
            Node::Ref(sym) => match s.symbols[sym as usize].writes[..] {
                [w] => match s.node(w.value) {
                    Node::Member(_, n) => self.w.str(n),
                    _ => return false,
                },
                _ => return false,
            },
            _ => return false,
        };
        Method::verb(name).is_some()
            || matches!(
                name,
                "fetch"
                    | "$fetch"
                    | "request"
                    | "ajax"
                    | "axios"
                    | "open"
                    | "sendBeacon"
                    | "EventSource"
                    | "WebSocket"
            )
    }

    /// Reads the request a call sends, through each way its function is
    /// called if it takes that to know it.
    #[allow(
        clippy::too_many_arguments,
        reason = "the state of one search, which calls itself"
    )]
    fn expand(
        &self,
        e: &Eval,
        sink: At,
        opaque: bool,
        binds: &mut Vec<Bind>,
        limit: usize,
        ways: &mut usize,
        out: &mut Vec<Found>,
        used: &mut SmallVec<[At; 2]>,
    ) {
        let env = environment(e, binds);
        e.opens.borrow_mut().clear();
        let requests = if opaque {
            self.opaque(e, sink, &env)
        } else {
            self.requests(e, sink, &env)
        };
        *ways += e.taken() + 50;
        if requests.is_empty() {
            return;
        }
        let opens = std::mem::take(&mut *e.opens.borrow_mut());
        let open = opens
            .iter()
            .filter(|f| self.callers.contains_key(f) && !binds.iter().any(|b| b.func == **f))
            // a call says which instance it is made on: what instances are made
            // with is asked only where no call tells
            .min_by_key(|f| self.callers[f].iter().any(|c| c.1))
            .copied();
        if let Some(f) = open
            && binds.len() < WRAPS
        {
            // what is known already is a route, if a less exact one: a search
            // that takes too long ends with it
            let good = requests.iter().any(|r| {
                !r.bare && !r.methods.contains(&None) && shape::route(self.w, &r.url).is_some()
            });
            let limit = if good {
                limit.min(*ways + ENOUGH)
            } else {
                limit
            };
            let mut whole = true;
            for &(call, is_new) in &self.callers[&f] {
                if self.w.stopped()
                    || *ways
                        > if out.is_empty() && !good {
                            limit.min(VAIN)
                        } else {
                            limit
                        }
                {
                    whole = false;
                    break;
                }
                e.restart(STEPS);
                binds.push(Bind {
                    func: f,
                    call,
                    is_new,
                });
                self.expand(e, sink, opaque, binds, limit, ways, out, used);
                binds.pop();
            }
            // nor is it one while what a client was made with is not known
            let made = || {
                opens
                    .iter()
                    .any(|f| self.callers.get(f).is_some_and(|c| c.iter().any(|c| c.1)))
            };
            if whole || !good || !out.is_empty() && made() {
                return;
            }
        }
        let shapes: Vec<Option<Shape>> = requests
            .iter()
            .map(|r| shape::route(self.w, &r.url))
            .collect();
        // `base ? base + path : path`: with a base not known, path alone is
        // no route
        let partial: FxHashSet<String> = shapes
            .iter()
            .flatten()
            .filter(|s| s.partial)
            .map(|s| s.path.clone())
            .collect();
        // `/${base ?? ""}/path` with a base not known: where there is none, the
        // path is told whole
        let whole: FxHashSet<String> = shapes
            .iter()
            .flatten()
            .map(|s| format!("/{{x}}{}", s.path))
            .collect();
        for (r, shape) in requests.into_iter().zip(shapes) {
            let Some(mut shape) = shape else { continue };
            if whole.contains(&shape.path) {
                continue;
            }
            if r.bare || !shape.partial && partial.contains(&shape.path) {
                continue;
            }
            if r.guess && shape.partial || opaque && shape.partial && r.methods.contains(&None) {
                continue;
            }
            merge(&mut shape.query, &r.query);
            for b in binds.iter() {
                if !used.contains(&b.call) {
                    used.push(b.call);
                }
            }
            let at = binds.last().map_or(sink, |b| b.call);
            let mut methods = r.methods;
            if opaque && methods[..] == [None] {
                // request({path, method}) that sends in a way not read
                let told = (0..binds.len()).rev().find_map(|i| {
                    let env = environment(e, &binds[i + 1..]);
                    (0..3).find_map(|n| match &e.given(binds[i].call, n, &env)?[..] {
                        [Val::Object(o)] if has(o, self.w.k.method) => e
                            .lookup(o, self.w.k.method)
                            .iter()
                            .find_map(|v| self.method_of(v)),
                        _ => None,
                    })
                });
                methods = smallvec![told];
            }
            // send(url).post(body)
            if let Some(&m) = self.chained.get(&sink) {
                methods = smallvec![Some(m)];
            }
            for m in methods {
                if shape.partial && m.is_none() {
                    continue;
                }
                out.push(Found {
                    shape: shape.clone(),
                    method: m,
                    at,
                    body: r.body.clone(),
                    from: r.url.clone(),
                });
            }
        }
    }

    /// The base a value puts in front of what it is asked to send. `None` if
    /// it is no client, or one whose addresses cannot be read.
    fn base(&self, e: &Eval, v: &Val, this: bool) -> Option<Base> {
        let k = &self.w.k;
        let over = |id: Identity| {
            let o = e.overrides?.get(&id)?;
            if o.lost {
                return Some(None);
            }
            match o.bases[..] {
                [] => o.prefix.clone().map(|t| Some(Base::Known(t))),
                [_] if o.unsure => Some(Some(Base::Unknown)),
                [b] => Some(Some(match &e.eval(b, &None)[..] {
                    [Val::Str(t)] => Base::Known(t.clone()),
                    _ => Base::Unknown,
                })),
                _ => Some(Some(Base::Unknown)),
            }
        };
        match v {
            Val::Client(c) => {
                if let Some(b) = over(Identity::Site(c.site)) {
                    return b;
                }
                if c.base == Base::None
                    && let Some(from) = c.from
                    && let Some(b) = over(Identity::Extern(from))
                {
                    return b;
                }
                Some(c.base.clone())
            }
            Val::Unreadable
            | Val::Str(_)
            | Val::Array(_)
            | Val::Bool(_)
            | Val::Undef
            | Val::Null => None,
            Val::Func(..) | Val::Class(..) => match e.identity(v).and_then(over) {
                Some(b) => b,
                None if self.evidence.contains(&e.identity(v)?) => Some(Base::None),
                None => None,
            },
            Val::Result(at) => {
                if let Some(b) = over(Identity::Site(*at)) {
                    return b;
                }
                // collections have a `get` and a `delete` of their own
                let s = self.w.script(*at);
                if let Node::New(c, _) = s.node(at.id)
                    && let Node::Global(n) = s.node(c)
                    && matches!(
                        self.w.str(n),
                        "Map"
                            | "WeakMap"
                            | "Set"
                            | "WeakSet"
                            | "Headers"
                            | "URLSearchParams"
                            | "FormData"
                            | "Cache"
                    )
                {
                    return None;
                }
                Some(Base::None)
            }
            Val::Extern(n) => over(Identity::Extern(*n)).unwrap_or(Some(Base::None)),
            Val::Object(o) => match over(Identity::Site(o.site)) {
                Some(b) => b,
                None if has(o, k.get) => None,
                None => Some(Base::None),
            },
            // handed in by a call that says no more
            // or by one the scripts do not show; a class nothing makes is
            // made by its framework, with the framework's client
            Val::Open(f) if self.callers.contains_key(f) || !self.is_constructor(*f) => {
                Some(Base::Unknown)
            }
            _ => match &self.rewrites[..] {
                [t] if this => {
                    let known = matches!(t.last(), Some(Part::Hole));
                    let base: Text = t[..t.len() - 1].iter().copied().collect();
                    if known && !base.is_empty() && !base.contains(&Part::Hole) {
                        return Some(Base::Known(base));
                    }
                    Some(Base::None)
                }
                [_, ..] => Some(Base::Unknown),
                _ => Some(Base::None),
            },
        }
    }

    /// The requests a call sends, read in an environment.
    fn requests(&self, e: &Eval, at: At, env: &Env) -> Vec<Request> {
        let w = self.w;
        let k = &w.k;
        let s = w.script(at);
        let here = |id| At { file: at.file, id };
        let (callee, args, is_new) = match s.node(at.id) {
            Node::Call(c, a) => (c, a, false),
            Node::New(c, a) => (c, a, true),
            _ => return Vec::new(),
        };
        let list = s.list(args);
        let arg = |i: usize| e.given(at, i, env);
        let node = s.node(callee);
        let mut out = Vec::new();

        if is_new {
            if let Node::Global(n) = node
                && matches!(w.str(n), "EventSource" | "WebSocket")
                && let Some(u) = arg(0)
            {
                for url in e.texts(&u) {
                    out.push(Request::new(url, smallvec![Some(Method::Get)]));
                }
            }
            return out;
        }

        if let Node::Member(o, name) = node {
            let text = w.str(name);
            // xhr.open("GET", url)
            if name == k.open && list.len() >= 2 {
                let m = arg(0).unwrap_or_default();
                if !m.iter().any(|v| {
                    self.method_of(v).is_some() || matches!(v, Val::Open(_) | Val::Unknown)
                }) {
                    return out;
                }
                // window.open(url, name)
                if matches!(m[..], [Val::Unknown]) && list.len() < 3 {
                    return out;
                }
                for url in e.texts(&arg(1).unwrap_or_default()) {
                    let methods = m.iter().map(|v| self.method_of(v)).collect();
                    out.push(Request::new(url, methods));
                }
                return out;
            }
            if text == "sendBeacon" {
                for url in e.texts(&arg(0).unwrap_or_default()) {
                    out.push(Request::new(url, smallvec![Some(Method::Post)]));
                }
                return out;
            }
            let verb = Method::verb(text);
            if verb.is_some() || name == k.request || text == "ajax" {
                let this =
                    matches!(s.node(o), Node::Member(t, _) if matches!(s.node(t), Node::This(_)));
                let objects = e.eval(here(o), env);
                let clients = objects
                    .iter()
                    .filter(|v| !matches!(v, Val::Unknown))
                    .count();
                for v in &objects {
                    // one of two clients, and no telling which
                    if objects.len() > 1 && clients > 1 && matches!(v, Val::Client(_)) {
                        continue;
                    }
                    // a method of the scripts' own is read where it sends
                    if !matches!(v, Val::Client(_))
                        && e.member(v, name).iter().any(|m| matches!(m, Val::Func(..)))
                    {
                        continue;
                    }
                    if matches!(v, Val::Extern(n) if w.str(*n) == "Object" || w.str(*n) == "Reflect")
                    {
                        continue;
                    }
                    let Some(base) = self.base(e, v, this) else {
                        continue;
                    };
                    // globals keep the names their libraries give them
                    let library = matches!(v, Val::Extern(n) if matches!(w.str(*n), "axios" | "$" | "jQuery"));
                    let client = library
                        || matches!(v, Val::Client(_))
                        || base != Base::None
                        || e.identity(v).is_some_and(|i| self.evidence.contains(&i));
                    let from = out.len();
                    self.sent(
                        e,
                        &mut out,
                        verb,
                        &base,
                        client,
                        list,
                        at,
                        env,
                        name == k.request,
                    );
                    // `model.get("name")`: what it is made on is not known, and
                    // nothing else says that it sends
                    if !(library || matches!(v, Val::Client(_)) || base != Base::Unknown) {
                        for r in &mut out[from..] {
                            r.bare |= self.is_key(&r.url);
                        }
                    }
                }
                return out;
            }
        }

        let callees = e.eval(here(callee), env);
        match self.handed_verb(e, here(callee), env) {
            Handed::Method(object, env_of, verb) => {
                for v in e.eval(object, &env_of) {
                    if let Some(base) = self.base(e, &v, false) {
                        let client = matches!(v, Val::Client(_)) || base != Base::None;
                        self.sent(e, &mut out, Some(verb), &base, client, list, at, env, false);
                    }
                }
                return out;
            }
            Handed::Unbound => {
                // a call of the function tells whose method it is
                if arg(0).is_some() {
                    out.push(Request {
                        guess: true,
                        bare: true,
                        ..Request::new(smallvec![Part::Unknown], smallvec![None])
                    });
                }
                return out;
            }
            Handed::Other => {}
        }
        for f in &callees {
            match f {
                Val::Extern(n) => {
                    let n = w.str(*n);
                    if matches!(n.rsplit('.').next(), Some("fetch")) || n == "$fetch" {
                        self.fetched(e, &mut out, at, env);
                        continue;
                    }
                    if n == "axios" || n.starts_with("axios#") {
                        let base = self.base(e, f, false).unwrap_or(Base::Unknown);
                        self.sent(e, &mut out, None, &base, true, list, at, env, true);
                        continue;
                    }
                    self.described(e, &mut out, callee, list, at, env);
                }
                Val::Client(_) => {
                    if let Some(base) = self.base(e, f, false) {
                        self.sent(e, &mut out, None, &base, true, list, at, env, true);
                    }
                }
                Val::Open(_) if self.is_fetch_param(at.file, node) => {
                    self.fetched(e, &mut out, at, env);
                }
                Val::Func(..) | Val::Class(..) | Val::Unreadable | Val::Str(_) | Val::Json(_) => {}
                _ => self.described(e, &mut out, callee, list, at, env),
            }
        }
        out
    }

    /// What a callee is, where it may be a parameter given methods of clients.
    fn handed_verb(&self, e: &Eval, callee: At, env: &Env) -> Handed {
        let s = self.w.script(callee);
        let mut n = s.node(callee.id);
        if let Node::Ref(sym) = n
            && let [w] = s.symbols[sym as usize].writes[..]
        {
            n = s.node(w.value);
        }
        let Node::Param(f, i) = n else {
            return Handed::Other;
        };
        let func = At {
            file: callee.file,
            id: f,
        };
        if !self.verbs.contains(&(func, i)) {
            return Handed::Other;
        }
        let Some((at, env)) = e.passed(callee, env) else {
            return Handed::Unbound;
        };
        match self.w.node(at) {
            Node::Member(o, name) => match Method::verb(self.w.str(name)) {
                Some(verb) => Handed::Method(
                    At {
                        file: at.file,
                        id: o,
                    },
                    env,
                    verb,
                ),
                None => Handed::Other,
            },
            Node::Param(..) => Handed::Unbound,
            _ => Handed::Other,
        }
    }

    /// `fetch` taken from what a function is given.
    fn is_fetch_param(&self, file: u32, n: Node) -> bool {
        let s = &self.w.scripts[file as usize];
        match n {
            Node::Ref(sym) => matches!(s.symbols[sym as usize].writes[..], [w]
                if matches!(s.node(w.value), Node::Member(_, m) if m == self.w.k.fetch)),
            Node::Member(_, m) => m == self.w.k.fetch,
            _ => false,
        }
    }

    fn method_of(&self, v: &Val) -> Option<Method> {
        match v {
            Val::Str(t) => match t[..] {
                [Part::Lit(a)] => Method::parse(self.w.str(a)),
                _ => None,
            },
            _ => None,
        }
    }

    /// The methods an options object names; `default` where it names none.
    fn methods(
        &self,
        e: &Eval,
        options: Option<&Vals>,
        default: Option<Method>,
    ) -> SmallVec<[Option<Method>; 1]> {
        let k = &self.w.k;
        let mut out: SmallVec<[Option<Method>; 1]> = SmallVec::new();
        let mut add = |m| {
            if !out.contains(&m) {
                out.push(m);
            }
        };
        let Some(options) = options else {
            return smallvec![default];
        };
        for o in options {
            match o {
                Val::Object(o) => {
                    let mut v = e.lookup(o, k.method);
                    if matches!(v[..], [Val::Undef]) {
                        let t = e.lookup(o, k.kind);
                        if t.iter().any(|v| self.method_of(v).is_some()) {
                            v = t;
                        }
                    }
                    for v in v {
                        match v {
                            Val::Undef | Val::Null => add(default),
                            v => add(self.method_of(&v)),
                        }
                    }
                }
                Val::Undef | Val::Null => add(default),
                _ => add(None),
            }
        }
        if out.len() > 1 {
            // one that is known says more than one that is not
            out.retain(|m| m.is_some());
        }
        out
    }

    /// `fetch(url, options)`.
    fn fetched(&self, e: &Eval, out: &mut Vec<Request>, at: At, env: &Env) {
        let Some(url) = e.given(at, 0, env) else {
            return;
        };
        let options = e.given(at, 1, env);
        let methods = self.methods(e, options.as_ref(), Some(Method::Get));
        let body = options.as_ref().map_or_default(|o| self.body(e, o));
        for u in url {
            let (mut methods, mut body) = (methods.clone(), body.clone());
            let made = match &u {
                Val::Result(r) => Some(*r),
                Val::Client(c) => Some(c.site),
                _ => None,
            };
            let urls = match &u {
                Val::Object(o) => e.texts(&e.lookup(o, self.w.k.url)),
                Val::Result(_) | Val::Client(_) if let Some(r) = &made => match self.w.node(*r) {
                    // fetch(new Request(url, options))
                    Node::New(..) => match e.given(*r, 0, env) {
                        Some(a) => {
                            if let Some(o) = e.given(*r, 1, env) {
                                methods = self.methods(e, Some(&o), Some(Method::Get));
                                body = self.body(e, &o);
                            }
                            e.texts(&a)
                        }
                        None => continue,
                    },
                    _ => e.texts(std::slice::from_ref(&u)),
                },
                _ => e.texts(std::slice::from_ref(&u)),
            };
            for url in urls {
                // a file beside the page is not one of its API's
                if let Some(Part::Lit(a)) = url.first() {
                    let s = self.w.str(*a);
                    let file = |s: &str| s.rsplit('/').next().is_some_and(|f| f.contains('.'));
                    let rooted = s.starts_with(['/', '.']) || s.contains("://");
                    if !rooted && (!s.contains('/') || file(s)) {
                        continue;
                    }
                }
                out.push(Request {
                    body: body.clone(),
                    ..Request::new(url, methods.clone())
                });
            }
        }
    }

    /// Whether what follows an unknown base is one word: any map is asked so.
    fn is_key(&self, t: &Text) -> bool {
        let [Part::Unknown, Part::Lit(slash), rest @ ..] = &t[..] else {
            return false;
        };
        self.w.str(*slash) == "/"
            && !rest.is_empty()
            && rest
                .iter()
                .all(|p| matches!(p, Part::Lit(a) if !self.w.str(*a).contains('/')))
    }

    /// `client.get(url, options)`, `client(url, options)`, `client(options)`.
    #[allow(clippy::too_many_arguments, reason = "each is a part of the call")]
    fn sent(
        &self,
        e: &Eval,
        out: &mut Vec<Request>,
        verb: Option<Method>,
        base: &Base,
        client: bool,
        list: &[Id],
        at: At,
        env: &Env,
        callable: bool,
    ) {
        let k = &self.w.k;
        let arg = |i: usize| e.given(at, i, env);
        let Some(mut first) = arg(0) else {
            // wretch(url).get()
            if let (Some(m), Base::Known(b)) = (verb, base) {
                out.push(Request::new(b.clone(), smallvec![Some(m)]));
            }
            return;
        };
        let mut next = 1;
        let mut told = None;
        if verb.is_none()
            && callable
            && list.len() > 1
            && let Some(m) = first.iter().find_map(|v| self.method_of(v))
        {
            // request("PATCH", url)
            told = Some(m);
            first = arg(1).unwrap_or_default();
            next = 2;
        }
        // a handler after a path: a router, not a client
        if matches!(arg(next).as_deref(), Some([Val::Func(..)])) && !client {
            return;
        }
        for v in &first {
            if let Val::Object(o) = v {
                // described whole: {url, method, baseURL}
                let v = smallvec![Val::Object(o.clone())];
                let methods = match verb {
                    Some(m) => smallvec![Some(m)],
                    None => self.methods(e, Some(&v), Some(Method::Get)),
                };
                let urls = e.lookup(o, k.url);
                if matches!(urls[..], [Val::Undef | Val::Unknown]) {
                    continue;
                }
                let base = self
                    .option_base(e, Some(&v))
                    .unwrap_or_else(|| base.clone());
                let body = self.body(e, &v);
                for t in e.texts(&urls) {
                    let bare = matches!(t[..], [Part::Unknown]);
                    if let Some(url) = shape::join(self.w, &base, &t) {
                        out.push(Request {
                            url,
                            methods: methods.clone(),
                            body: body.clone(),
                            query: self.query(e, &v),
                            guess: !client,
                            bare,
                        });
                    }
                }
                continue;
            }
            let texts = match v {
                Val::Str(_) | Val::Extern(_) => e.texts(std::slice::from_ref(v)),
                Val::Open(_) | Val::Unknown | Val::Result(_) => e.texts(&[Val::Unknown]),
                _ => continue,
            };
            let at_options = if verb.is_some_and(Method::has_body) && told.is_none() {
                next + 1
            } else {
                next
            };
            let options = arg(at_options);
            let methods = match verb.or(told) {
                Some(m) => smallvec![Some(m)],
                None => self.methods(e, options.as_ref(), Some(Method::Get)),
            };
            // clients that take everything in their options: ky, ofetch
            let all = arg(next).filter(|_| at_options > next && options.is_none());
            let base = self
                .option_base(e, options.as_ref().or(all.as_ref()))
                .unwrap_or_else(|| base.clone());
            let mut body = Vec::new();
            if at_options > next {
                body = arg(next).map_or_default(|b| fields(self.w, e, &b));
            }
            if let Some(o) = &options {
                merge(&mut body, &self.body(e, o));
            }
            if at_options > next
                && let Some(o) = arg(next)
            {
                let named = self.body(e, &o);
                if !named.is_empty() {
                    body = named;
                }
            }
            for t in texts {
                let bare = matches!(t[..], [Part::Unknown]);
                if base == Base::None {
                    let rooted = match t.first() {
                        Some(Part::Lit(a)) => {
                            let s = self.w.str(*a);
                            s.starts_with('/') || s.contains("://") || client && s.contains('/')
                        }
                        Some(Part::Origin | Part::Protocol) => true,
                        _ => client,
                    };
                    if !rooted {
                        // still open: a call of this function may tell
                        if !matches!(v, Val::Open(_)) && !t.contains(&Part::Unknown) {
                            continue;
                        }
                    }
                }
                // an interceptor leaves alone what has its base already
                let base = match (&base, t.first()) {
                    (Base::Known(b), Some(Part::Lit(a)))
                        if (!client
                            || self
                                .rewrites
                                .iter()
                                .any(|r| r.split_last().is_some_and(|(_, r)| r == &b[..])))
                            && matches!(b[..], [Part::Lit(b)] if self.w.str(*a).starts_with(self.w.str(b))) =>
                    {
                        &Base::None
                    }
                    _ => &base,
                };
                if let Some(url) = shape::join(self.w, base, &t) {
                    out.push(Request {
                        url,
                        methods: methods.clone(),
                        body: body.clone(),
                        query: options.as_ref().map_or_default(|o| self.query(e, o)),
                        guess: !client,
                        bare,
                    });
                }
            }
        }
    }

    /// A call told to be a request by what it is given: an address and a
    /// method.
    fn described(
        &self,
        e: &Eval,
        out: &mut Vec<Request>,
        callee: Id,
        list: &[Id],
        at: At,
        env: &Env,
    ) {
        let w = self.w;
        let k = &w.k;
        let s = w.script(at);
        // what writes, logs or keeps an object sends nothing
        if let Node::Member(o, _) = s.node(callee)
            && let Node::Global(o) = s.node(o)
            && matches!(
                w.str(o),
                "JSON" | "console" | "Object" | "localStorage" | "sessionStorage"
            )
        {
            return;
        }
        let Some(first) = e.given(at, 0, env) else {
            return;
        };
        let name = match s.node(callee) {
            Node::Member(_, n) | Node::Global(n) => w.str(n),
            Node::Ref(sym) => s.symbols[sym as usize].name.map_or("", |n| w.str(n)),
            _ => "",
        };
        // only what is written as an address or as a description is read
        for v in first {
            match v {
                Val::Object(o) => {
                    let verb = |key| e.lookup(&o, key).iter().find_map(|v| self.method_of(v));
                    let method = verb(k.method).or_else(|| verb(k.kind));
                    let url = [k.url, k.path]
                        .into_iter()
                        .find(|&u| has(&o, u) && (u == k.url || method.is_some()));
                    let Some(url) = url else {
                        // `send({...options})`: a call of the function tells
                        let open = |e: &Entry| matches!(e, Entry::Spread(v) if v.iter().any(|v| matches!(v, Val::Open(_))));
                        if o.entries.iter().any(open) {
                            let bare = Request::new(smallvec![Part::Unknown], smallvec![None]);
                            out.push(Request {
                                guess: true,
                                bare: true,
                                ..bare
                            });
                        }
                        continue;
                    };
                    let lower = name.to_ascii_lowercase();
                    let named = [
                        "request", "ajax", "axios", "fetch", "http", "upload", "download",
                        "socket", "send",
                    ]
                    .iter()
                    .any(|n| lower.contains(n))
                        && !lower.contains("setup");
                    let short = name.len() <= 1 || matches!(name, "default" | "ZP");
                    if method.is_none() && !(named || short && url == k.url) {
                        continue;
                    }
                    let v: Vals = smallvec![Val::Object(o.clone())];
                    let base = self.option_base(e, Some(&v)).unwrap_or(Base::None);
                    for t in e.texts(&e.lookup(&o, url)) {
                        if let Some(url) = shape::join(w, &base, &t) {
                            out.push(Request {
                                url,
                                methods: smallvec![method],
                                body: self.body(e, &v),
                                query: self.query(e, &v),
                                guess: true,
                                bare: false,
                            });
                        }
                    }
                }
                Val::Str(_) | Val::Open(_) if list.len() > 1 => {
                    let options = e.given(at, 1, env).unwrap_or_default();
                    let tells = options.iter().any(|v| match v {
                        Val::Object(o) => has(o, k.method),
                        _ => false,
                    });
                    if !tells {
                        continue;
                    }
                    let methods = self.methods(e, Some(&options), None);
                    // a method of its own that a client made with a base has
                    let client = match s.node(callee) {
                        Node::Member(o, _) => match &e.eval(
                            At {
                                file: at.file,
                                id: o,
                            },
                            env,
                        )[..]
                        {
                            [c @ Val::Client(_)] => self.base(e, c, false),
                            _ => None,
                        },
                        _ => None,
                    };
                    let base = self
                        .option_base(e, Some(&options))
                        .or(client)
                        .unwrap_or(Base::None);
                    for t in e.texts(std::slice::from_ref(&v)) {
                        if let Some(url) = shape::join(w, &base, &t) {
                            out.push(Request {
                                url,
                                methods: methods.clone(),
                                body: self.body(e, &options),
                                query: self.query(e, &options),
                                guess: true,
                                bare: false,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// A call that names a request, of a function of the scripts that sends
    /// one in a way that is not read.
    fn opaque(&self, e: &Eval, at: At, env: &Env) -> Vec<Request> {
        let w = self.w;
        let s = w.script(at);
        let here = |id| At { file: at.file, id };
        let Node::Call(callee, args) = s.node(at.id) else {
            return Vec::new();
        };
        let list = s.list(args);
        if list.is_empty()
            && !matches!(s.node(callee), Node::Member(_, n) if Method::verb(w.str(n)).is_some())
        {
            return Vec::new();
        }
        let mut requests = Vec::new();
        let member = match s.node(callee) {
            Node::Member(o, n) => {
                let verb = Method::verb(w.str(n));
                (verb.is_some() || n == w.k.request || w.str(n) == "ajax").then_some((o, n, verb))
            }
            _ => None,
        };
        if let Some((o, name, verb)) = member {
            let made = e.made(here(o));
            if name == w.k.request
                && let Some(Val::Str(t)) = e.given(at, 0, env).and_then(|v| v.into_iter().next())
                && let Some(Part::Lit(a)) = t.first()
                && document(w.str(*a))
            {
                // new GraphQLClient("/graphql").request(document)
                let site = e.trace(here(o));
                if let Node::New(..) = w.node(site) {
                    for url in e.texts(&e.given(site, 0, &None).unwrap_or_default()) {
                        requests.push(Request::new(url, smallvec![Some(Method::Post)]));
                    }
                }
            }
            for v in e.eval(here(o), env) {
                if matches!(
                    v,
                    Val::Client(_) | Val::Str(_) | Val::Array(_) | Val::Unreadable
                ) {
                    continue;
                }
                if let Some(c) = &made
                    && !e
                        .identity(&v)
                        .is_some_and(|i| e.overrides.is_some_and(|o| o.contains_key(&i)))
                {
                    // wretch(…).url(path).post(body)
                    if let (true, Some(m), Base::Known(b)) = (c.whole, verb, &c.base) {
                        requests.push(Request::new(b.clone(), smallvec![Some(m)]));
                        continue;
                    }
                    let base = self
                        .base(e, &Val::Client(c.clone()), false)
                        .unwrap_or(Base::Unknown);
                    self.sent(
                        e,
                        &mut requests,
                        verb,
                        &base,
                        true,
                        list,
                        at,
                        env,
                        verb.is_none(),
                    );
                    continue;
                }
                let known = e.identity(&v).is_some_and(|i| self.evidence.contains(&i));
                let sends = e.member(&v, name).iter().any(|m| match m {
                    Val::Func(f, _) => self.sending.contains(f),
                    _ => matches!(v, Val::Func(..) | Val::Class(..)),
                });
                if !sends && !known {
                    continue;
                }
                let over = e.identity(&v).and_then(|id| e.overrides?.get(&id));
                let base = match over {
                    Some(o) if o.lost => continue,
                    Some(o) if !o.bases.is_empty() => match &e.eval(o.bases[0], &None)[..] {
                        [Val::Str(t)] if o.bases.len() == 1 && !o.unsure => Base::Known(t.clone()),
                        _ => Base::Unknown,
                    },
                    _ => Base::None,
                };
                let client = known || base != Base::None;
                self.sent(
                    e,
                    &mut requests,
                    verb,
                    &base,
                    client,
                    list,
                    at,
                    env,
                    verb.is_none(),
                );
            }
        } else {
            for f in e.eval(here(callee), env) {
                if matches!(f, Val::Class(..) | Val::Str(_) | Val::Unreadable) {
                    continue;
                }
                let sends = matches!(&f, Val::Func(f, _) if self.sending.contains(f));
                let known = e.identity(&f).is_some_and(|i| self.evidence.contains(&i));
                // a client's method of any name: s.fetchText(path, options)
                let of = match s.node(callee) {
                    Node::Member(o, _) => {
                        e.made(here(o)).filter(|c| matches!(c.base, Base::Known(_)))
                    }
                    _ => None,
                };
                if let Some(c) = of {
                    let base = self
                        .base(e, &Val::Client(c), false)
                        .unwrap_or(Base::Unknown);
                    self.described(e, &mut requests, callee, list, at, env);
                    for r in &mut requests {
                        if let Some(url) = shape::join(w, &base, &r.url) {
                            r.url = url;
                        }
                    }
                } else if let Some(c) = e.made(here(callee)) {
                    let base = self
                        .base(e, &Val::Client(c), false)
                        .unwrap_or(Base::Unknown);
                    self.sent(e, &mut requests, None, &base, true, list, at, env, true);
                } else if known {
                    let base = self.base(e, &f, false).unwrap_or(Base::Unknown);
                    self.sent(e, &mut requests, None, &base, true, list, at, env, true);
                } else if sends || matches!(f, Val::Object(_) | Val::Open(_)) {
                    self.described(e, &mut requests, callee, list, at, env);
                }
            }
        }
        requests
    }

    /// The address a sum of names and strings makes, where no request was
    /// seen to be sent to it.
    fn sum(&self, e: &Eval, at: At) -> Option<Found> {
        let s = self.w.script(at);
        let named = match s.node(at.id) {
            // a base with a name, and what follows it
            Node::Concat(l) => s
                .list(l)
                .iter()
                .find(|&&p| !matches!(s.node(p), Node::Str(a) if a == self.w.k.empty))
                .is_some_and(|&p| matches!(s.node(p), Node::Ref(_) | Node::Member(..))),
            Node::Call(c, _) => matches!(s.node(c), Node::Member(o, n)
                if n == self.w.k.concat && matches!(s.node(o), Node::Str(_))),
            _ => false,
        };
        if !named {
            return None;
        }
        e.restart(FEW);
        let v = e.eval(at, &None);
        let [Val::Str(t)] = &v[..] else { return None };
        let [Part::Lit(first), .., _] = t[..] else {
            return None;
        };
        let first = self.w.str(first);
        if !(first.starts_with('/') || first.starts_with("http") || first.contains('/')) {
            return None;
        }
        // two pieces known, or it is what the code writes anyway
        let mut known = literal::strings(t);
        // a page's section
        if literal::strings(t).any(|a| self.w.str(a).contains('#')) {
            return None;
        }
        known.next()?;
        let word = |a: Atom| {
            self.w
                .str(a)
                .bytes()
                .filter(u8::is_ascii_alphabetic)
                .count()
                > 1
        };
        if !known.any(word) {
            return None;
        }
        let shape = shape::route(self.w, t)?;
        let tail = shape
            .path
            .rsplit("://")
            .next()?
            .split('/')
            .filter(|s| !s.is_empty())
            .count();
        (tail > 1).then(|| Found {
            shape,
            method: None,
            at,
            body: Vec::new(),
            from: t.clone(),
        })
    }

    /// The base a request's own options give.
    fn is_constructor(&self, f: At) -> bool {
        let s = self.w.script(f);
        matches!(s.funcs[f.id as usize].owner, Owner::Class(c) if s.classes[c as usize].ctor == Some(f.id))
    }

    fn option_base(&self, e: &Eval, options: Option<&Vals>) -> Option<Base> {
        let k = &self.w.k;
        for o in options? {
            let Val::Object(o) = o else { continue };
            for name in [k.base_url, k.base_url2, k.prefix_url] {
                if !has(o, name) {
                    continue;
                }
                match &e.lookup(o, name)[..] {
                    [Val::Undef] => {}
                    [Val::Str(t)] => return Some(Base::Known(t.clone())),
                    _ => return Some(Base::Unknown),
                }
            }
        }
        None
    }

    /// The names of a body: an object's members, however it is written out.
    fn body(&self, e: &Eval, options: &[Val]) -> Vec<String> {
        let k = &self.w.k;
        let mut out = Vec::new();
        for o in options {
            let Val::Object(o) = o else { continue };
            for key in [k.body, k.data, k.json] {
                if has(o, key) {
                    merge(&mut out, &fields(self.w, e, &e.lookup(o, key)));
                }
            }
        }
        out
    }

    fn query(&self, e: &Eval, options: &[Val]) -> Vec<String> {
        let k = &self.w.k;
        let mut out = Vec::new();
        for o in options {
            let Val::Object(o) = o else { continue };
            for key in [k.params, k.query, k.search] {
                if has(o, key) {
                    merge(&mut out, &fields(self.w, e, &e.lookup(o, key)));
                }
            }
        }
        out
    }
}

impl Request {
    fn new(url: Text, methods: SmallVec<[Option<Method>; 1]>) -> Self {
        Self {
            url,
            methods,
            body: Vec::new(),
            query: Vec::new(),
            guess: false,
            bare: false,
        }
    }
}

/// The environment of calls, each within the next.
fn environment(e: &Eval, binds: &[Bind]) -> Env {
    let mut env: Env = None;
    e.bound.replace(None);
    for b in binds.iter().rev() {
        let bound = stack(&env, &e.bound.borrow());
        e.bound.replace(bound);
        if b.is_new {
            for v in e.eval(b.call, &env) {
                if let Val::Instance(i) = v {
                    env = stack(&i.env, &env);
                    break;
                }
            }
            continue;
        }
        let s = e.w.script(b.call);
        let here = |id| At {
            file: b.call.file,
            id,
        };
        let Node::Call(callee, _) = s.node(b.call.id) else {
            continue;
        };
        let (target, skip) = match s.node(callee) {
            Node::Member(o, n) if n == e.w.k.call => (o, 1),
            _ => (callee, 0),
        };
        let mut fenv = None;
        for v in e.eval(here(target), &env) {
            if let Val::Func(f, up) = v
                && f == b.func
            {
                fenv = up;
                break;
            }
        }
        let mut this = None;
        if let Node::Member(o, _) = s.node(target) {
            this = e.eval(here(o), &env).iter().find_map(this_for);
        }
        let args = Args::Site {
            call: b.call,
            env: env.clone(),
            skip,
        };
        env = e.frame(b.func, args, this, stack(&fenv, &env));
    }
    let bound = stack(&env, &e.bound.borrow());
    e.bound.replace(bound);
    env
}

/// Whether text is a GraphQL document.
fn document(s: &str) -> bool {
    let s = s.trim_start();
    ["query", "mutation", "subscription", "fragment"]
        .iter()
        .any(|k| {
            s.strip_prefix(k)
                .is_some_and(|r| r.starts_with([' ', '{', '(', '\n']))
        })
        || s.starts_with('{') && s.contains('\n')
}
