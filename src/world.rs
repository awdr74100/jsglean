//! All the scripts of a page, and how they name each other's values.

use std::sync::{Arc, atomic::AtomicBool};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use url::Url;

use crate::ir::*;

macro_rules! keys {
    ($($name:ident = $text:literal),* $(,)?) => {
        /// Names the reader looks for, interned once.
        #[derive(Clone, Copy)]
        pub struct Keys { $(pub $name: Atom),* }
        impl Keys {
            fn new(names: &Names) -> Self {
                Self { $($name: names.get_or_intern_static($text)),* }
            }
        }
    };
}

keys! {
    a = "a", d = "d", n = "n", o = "o", s = "s", i = "i", t = "t", default = "default",
    exports = "exports", prototype = "prototype", window = "window",
    apply = "apply", call = "call", bind = "bind", push = "push", get = "get", value = "value",
    base_url = "baseURL", base_url2 = "baseUrl", prefix_url = "prefixUrl", prefix = "prefix",
    url = "url", uri = "uri", path = "path", method = "method", kind = "type", data = "data",
    body = "body", params = "params", query = "query", json = "json", search = "searchParams",
    create = "create", extend = "extend", defaults = "defaults", clone = "clone",
    interceptors = "interceptors", request = "request", use_ = "use", fetch = "fetch",
    concat = "concat", replace = "replace", replace_all = "replaceAll", join = "join", map = "map",
    filter = "filter", trim = "trim", to_string = "toString", origin = "origin", host = "host",
    hostname = "hostname", protocol = "protocol", href = "href", define = "defineProperty",
    base_query = "baseQuery", endpoints = "endpoints", links = "links", mutation = "mutation",
    open = "open", stringify = "stringify", assign = "assign", empty = "", dot = ".", es_module = "__esModule",
}

/// A module of a bundler's table.
#[derive(Debug, Default)]
pub struct Module {
    pub func: Option<At>,
    pub exports: FxHashMap<Atom, SmallVec<[At; 1]>>,
    /// `module.exports = value`.
    pub whole: Option<At>,
}

/// What a bundler hands a module's function.
#[derive(Clone, Copy, Debug)]
pub enum Role {
    Require,
    Exports(u32),
    Module(u32),
}

/// The scripts, linked.
pub struct World {
    /// Set to end the search: what is not finished by then is left out.
    pub stop: Arc<AtomicBool>,
    pub scripts: Vec<Script>,
    pub names: Names,
    pub k: Keys,
    files: FxHashMap<Box<str>, u32>,
    pub modules: Vec<Module>,
    /// Modules by the id a bundler gave them.
    pub by_key: FxHashMap<Atom, SmallVec<[u32; 1]>>,
    pub roles: FxHashMap<At, Role>,
    /// Functions that are a bundler's require.
    pub requires: FxHashSet<At>,
    /// Names scripts that are no modules share; `None` where two bind one.
    globals: FxHashMap<Atom, Option<At>>,
    /// Functions that only pass their arguments on, and to what.
    pub forwards: FxHashMap<At, At>,
    /// Functions written into `list.map(…)` and its like, and the list.
    pub iterated: FxHashMap<At, At>,
    /// Names of members the scripts give a value.
    pub assigned: FxHashSet<Atom>,
    /// Members every component has: `Vue.prototype.$http = client`. `None`
    /// where two are given one name.
    pub shared: FxHashMap<Atom, Option<At>>,
    /// Names given a value without being declared; `None` where given two.
    pub undeclared: FxHashMap<Atom, Option<At>>,
    /// Getters nothing reads.
    unread: FxHashSet<At>,
}

impl World {
    /// Whether the search is to end now.
    #[must_use]
    pub fn stopped(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Links scripts to each other.
    pub fn new(scripts: Vec<Script>, names: Names, imports: &[(String, String)]) -> Self {
        let k = Keys::new(&names);
        let mut w = Self {
            stop: Arc::default(),
            files: files(&scripts, imports),
            scripts,
            names,
            k,
            modules: Vec::new(),
            by_key: FxHashMap::default(),
            roles: FxHashMap::default(),
            requires: FxHashSet::default(),
            globals: FxHashMap::default(),
            forwards: FxHashMap::default(),
            iterated: FxHashMap::default(),
            assigned: FxHashSet::default(),
            unread: FxHashSet::default(),
            shared: FxHashMap::default(),
            undeclared: FxHashMap::default(),
        };
        for (i, s) in w.scripts.iter().enumerate() {
            for &(name, sym) in &s.globals {
                if s.symbols[sym as usize].writes.is_empty() {
                    continue;
                }
                let at = At {
                    file: index(i),
                    id: sym,
                };
                w.globals
                    .entry(name)
                    .and_modify(|e| *e = None)
                    .or_insert(Some(at));
            }
        }
        for s in &w.scripts {
            w.assigned
                .extend(s.member_writes.iter().filter_map(|m| m.key));
            w.assigned.extend(
                s.classes
                    .iter()
                    .flat_map(|c| c.fields.iter().filter_map(|f| f.0)),
            );
        }
        let read: FxHashSet<Atom> = w
            .scripts
            .par_iter()
            .map(|s| {
                s.nodes
                    .iter()
                    .filter_map(|n| {
                        if let Node::Member(_, k) = n {
                            Some(*k)
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .reduce(FxHashSet::default, |a, b| {
                if a.len() < b.len() { &b | &a } else { &a | &b }
            });
        let properties = w.names.get_or_intern_static("globalProperties");
        for (file, s) in w.scripts.iter().enumerate() {
            for m in &s.member_writes {
                let at = At {
                    file: index(file),
                    id: m.write.value,
                };
                if let (Some(key), Node::Global(on)) = (m.key, s.node(m.object))
                    && on == w.k.window
                {
                    w.undeclared
                        .entry(key)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(at));
                }
                if let (Some(key), Node::Member(_, on)) = (m.key, s.node(m.object))
                    && (on == w.k.prototype || on == properties)
                    && !matches!(s.node(m.write.value), Node::Fn(_))
                {
                    w.shared
                        .entry(key)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(at));
                }
            }
            let getters = s
                .classes
                .iter()
                .flat_map(|c| &c.members)
                .filter(|m| m.kind == PropKind::Getter);
            w.unread
                .extend(getters.filter(|m| !read.contains(&m.key)).filter_map(|m| {
                    match s.node(m.value) {
                        Node::Fn(id) => Some(At {
                            file: index(file),
                            id,
                        }),
                        _ => None,
                    }
                }));
        }
        w.tables();
        w.exports();
        w.pass_on();
        w
    }

    /// The text of a name.
    pub fn str(&self, a: Atom) -> &str {
        self.names.resolve(&a)
    }

    /// The node somewhere.
    pub fn node(&self, at: At) -> Node {
        self.scripts[at.file as usize].node(at.id)
    }

    /// The script something is in.
    /// Whether a function runs only for a getter nothing reads.
    pub fn idle(&self, file: u32, mut func: Id) -> bool {
        while func != TOP {
            if self.unread.contains(&At { file, id: func }) {
                return true;
            }
            func = self.scripts[file as usize].funcs[func as usize].parent;
        }
        false
    }

    pub fn script(&self, at: At) -> &Script {
        &self.scripts[at.file as usize]
    }

    /// The function something is.
    pub fn func(&self, at: At) -> &Func {
        &self.script(at).funcs[at.id as usize]
    }

    /// A global name's binding in the one script that gives it.
    pub fn global(&self, name: Atom) -> Option<At> {
        self.globals.get(&name).copied().flatten()
    }

    /// The script an import names.
    #[must_use]
    pub fn file(&self, from: u32, spec: Atom) -> Option<u32> {
        let spec = self.str(spec);
        let base = &self.scripts[from as usize].url;
        if !spec.starts_with(['.', '/']) && !spec.contains("://") {
            return self.files.get(spec).copied();
        }
        let url = Url::parse(base).ok()?.join(spec).ok()?;
        // sources name a module without its extension
        [
            "",
            ".js",
            ".mjs",
            ".ts",
            ".tsx",
            ".jsx",
            "/index.js",
            "/index.mjs",
            "/index.ts",
        ]
        .iter()
        .find_map(|end| self.files.get(format!("{url}{end}").as_str()).copied())
    }

    /// Finds the tables of modules bundlers write: an object or an array of
    /// functions, each given a module, its exports and a require.
    fn tables(&mut self) {
        let k = self.k;
        let found: Vec<Vec<(Atom, At)>> = self
            .scripts
            .par_iter()
            .enumerate()
            .map(|(file, s)| {
                let at = |id| At {
                    file: index(file),
                    id,
                };
                let mut out = Vec::new();
                let modules = s.module_functions(&k);
                if modules.is_empty() {
                    return out;
                }
                for n in &s.nodes {
                    let start = out.len();
                    let mut seen = 0;
                    match *n {
                        Node::Object(l) if l.len > 0 => {
                            for p in s.entries(l) {
                                if let (Node::Fn(f), PropKind::Value) = (s.node(p.value), p.kind)
                                    && s.funcs[f as usize].params <= 3
                                {
                                    out.push((p.key, at(f)));
                                    seen += 1;
                                }
                            }
                            // spread helpers aside, a table holds nothing else
                            if seen != l.len {
                                out.truncate(start);
                            }
                        }
                        Node::Array(l) if l.len > 1 => {
                            // the Turbopack form: id, function, id, function
                            let items = s.list(l);
                            for (i, &e) in items.iter().enumerate() {
                                let Node::Fn(f) = s.node(e) else { continue };
                                if s.funcs[f as usize].params > 3 {
                                    continue;
                                }
                                match i.checked_sub(1).map(|p| s.node(items[p])) {
                                    Some(Node::Num(key)) => out.push((key, at(f))),
                                    _ => out.push((self.names.get_or_intern(i.to_string()), at(f))),
                                }
                            }
                        }
                        _ => {}
                    }
                    // a table is one if a function of it uses what it is given
                    // as a module does
                    if out.len() > start
                        && !out[start..].iter().any(|(_, f)| modules.contains(&f.id))
                    {
                        out.truncate(start);
                    }
                }
                out
            })
            .collect();
        for (key, func) in found.into_iter().flatten() {
            let id = index(self.modules.len());
            self.modules.push(Module {
                func: Some(func),
                ..Module::default()
            });
            self.by_key.entry(key).or_default().push(id);
            let syms = self.func(func).param_syms.clone();
            let sym = |i: usize| {
                syms.get(i).filter(|&&s| s != TOP).map(|&id| At {
                    file: func.file,
                    id,
                })
            };
            if syms.len() == 1 {
                // Turbopack: one context object that is all three
                if let Some(s) = sym(0) {
                    self.roles.insert(s, Role::Module(id));
                }
                continue;
            }
            for (i, role) in [Role::Module(id), Role::Exports(id), Role::Require]
                .into_iter()
                .enumerate()
            {
                if let Some(s) = sym(i) {
                    self.roles.insert(s, role);
                }
            }
        }
        // a function that calls e[n](module, module.exports, itself)
        for (file, s) in self.scripts.iter().enumerate() {
            for site in &s.sites {
                let Node::Call(callee, args) = s.node(site.node) else {
                    continue;
                };
                let args = s.list(args);
                let table = match s.node(callee) {
                    Node::Member(t, c) if c == k.call => t,
                    _ => callee,
                };
                let (Node::Index(_, key), Some(&last)) = (s.node(table), args.last()) else {
                    continue;
                };
                let (Node::Ref(key), Node::Ref(own)) = (s.node(key), s.node(last)) else {
                    continue;
                };
                if site.func == TOP || args.len() < 3 {
                    continue;
                }
                let f = &s.funcs[site.func as usize];
                let is_own = s.symbols[own as usize]
                    .writes
                    .iter()
                    .any(|w| matches!(s.node(w.value), Node::Fn(g) if g == site.func));
                if is_own && f.param_syms.first() == Some(&key) {
                    self.requires.insert(At {
                        file: index(file),
                        id: site.func,
                    });
                }
            }
        }
    }

    /// Reads what each module of a table exports.
    fn exports(&mut self) {
        let k = self.k;
        let mut found: Vec<(u32, Option<Atom>, At)> = Vec::new();
        for (file, s) in self.scripts.iter().enumerate() {
            let at = |id| At {
                file: index(file),
                id,
            };
            let role = |n: Id| match s.node(n) {
                Node::Ref(sym) => self.roles.get(&at(sym)).copied(),
                _ => None,
            };
            for w in &s.member_writes {
                match (role(w.object), w.key) {
                    (Some(Role::Exports(m)), Some(key)) => {
                        found.push((m, Some(key), at(w.write.value)));
                    }
                    (Some(Role::Module(m)), Some(key)) if key == k.exports => {
                        found.push((m, None, at(w.write.value)));
                    }
                    _ => {
                        if let Node::Member(o, e) = s.node(w.object)
                            && e == k.exports
                            && let (Some(Role::Module(m)), Some(key)) = (role(o), w.key)
                        {
                            found.push((m, Some(key), at(w.write.value)));
                        }
                    }
                }
            }
            for site in &s.sites {
                let Node::Call(callee, args) = s.node(site.node) else {
                    continue;
                };
                let Node::Member(o, name) = s.node(callee) else {
                    continue;
                };
                let args = s.list(args);
                let turbo = name == k.s && matches!(role(o), Some(Role::Module(_)));
                let m = if turbo {
                    role(o)
                } else if (name == k.d || name == k.define) && args.len() >= 2 {
                    role(args[0])
                } else {
                    continue;
                };
                let Some(Role::Exports(m) | Role::Module(m)) = m else {
                    continue;
                };
                let list = if turbo { args.first() } else { args.get(1) };
                let Some(&list) = list else { continue };
                match s.node(list) {
                    Node::Object(l) => {
                        for p in s.entries(l) {
                            if let Some(v) = s.getter(p.value) {
                                found.push((m, Some(p.key), at(v)));
                            }
                        }
                    }
                    Node::Array(l) => {
                        // name, 0, value or name, getter
                        let items = s.list(l);
                        let mut i = 0;
                        while let Some(&key) = items.get(i) {
                            let Node::Str(key) = s.node(key) else { break };
                            let (value, next) = match items.get(i + 1).map(|&v| s.node(v)) {
                                Some(Node::Num(_)) => (items.get(i + 2).copied(), i + 3),
                                Some(Node::Fn(_)) => (s.getter(items[i + 1]), i + 2),
                                _ => break,
                            };
                            if let Some(v) = value {
                                found.push((m, Some(key), at(v)));
                            }
                            i = next;
                        }
                    }
                    Node::Str(key) if args.len() >= 3 => {
                        let v = match s.node(args[2]) {
                            Node::Object(l) => {
                                let get =
                                    |n| s.entries(l).iter().find(|p| p.key == n).map(|p| p.value);
                                get(k.get).and_then(|g| s.getter(g)).or(get(k.value))
                            }
                            _ => s.getter(args[2]),
                        };
                        if let Some(v) = v {
                            found.push((m, Some(key), at(v)));
                        }
                    }
                    _ => {}
                }
            }
        }
        for (m, key, v) in found {
            let undefined = matches!(self.node(v), Node::Undef);
            let m = &mut self.modules[m as usize];
            match key {
                Some(key) => {
                    let e = m.exports.entry(key).or_default();
                    if !undefined && !e.contains(&v) {
                        e.push(v);
                    }
                }
                None => m.whole = Some(v),
            }
        }
    }

    /// Finds functions compilers wrap others in: all they do with their
    /// arguments is hand them on.
    fn pass_on(&mut self) {
        let k = self.k;
        for (file, s) in self.scripts.iter().enumerate() {
            for site in &s.sites {
                let Node::Call(callee, args) = s.node(site.node) else {
                    continue;
                };
                let Node::Member(target, name) = s.node(callee) else {
                    continue;
                };
                if let Some(&f) = s.list(args).first()
                    && let Node::Fn(f) = s.node(f)
                    && matches!(
                        self.str(name),
                        "map" | "forEach" | "flatMap" | "filter" | "some" | "every" | "find"
                    )
                {
                    let file = index(file);
                    self.iterated
                        .insert(At { file, id: f }, At { file, id: target });
                    continue;
                }
                let [_, given] = *s.list(args) else { continue };
                if name != k.apply {
                    continue;
                }
                let func = match s.node(given) {
                    Node::Rest(f, 0) => f,
                    Node::Ref(sym) => match s.symbols[sym as usize].writes[..] {
                        [w] => match s.node(w.value) {
                            Node::Rest(f, 0) => f,
                            _ => continue,
                        },
                        _ => continue,
                    },
                    _ => continue,
                };
                if func != TOP {
                    let file = index(file);
                    self.forwards
                        .insert(At { file, id: func }, At { file, id: target });
                }
            }
        }
    }
}

impl Script {
    /// What a getter returns: the value a `() => x` stands for.
    fn getter(&self, id: Id) -> Option<Id> {
        match self.node(id) {
            Node::Fn(f) => match self.funcs[f as usize].returns[..] {
                [r] => Some(r),
                _ => None,
            },
            _ => None,
        }
    }

    /// The functions that treat their parameters as a bundler's modules do.
    fn module_functions(&self, k: &Keys) -> FxHashSet<Id> {
        let is = |f: Id, n: Id, i: usize| {
            f != TOP
                && matches!(self.node(n), Node::Ref(s) if self.funcs[f as usize].param_syms.get(i) == Some(&s))
        };
        let calls = self.sites.iter().filter(|site| {
            let f = site.func;
            let Node::Call(callee, args) = self.node(site.node) else {
                return false;
            };
            let first = self.list(args).first().copied();
            match self.node(callee) {
                // require(id)
                Node::Ref(_) => {
                    is(f, callee, 2)
                        && matches!(
                            first.map(|a| self.node(a)),
                            Some(Node::Num(_) | Node::Str(_))
                        )
                }
                Node::Member(o, name) => {
                    is(f, o, 2) && first.is_some_and(|a| is(f, a, 1))
                        || (name == k.s || name == k.i || name == k.t)
                            && is(f, o, 0)
                            && self.funcs[f as usize].param_syms.len() == 1
                }
                _ => false,
            }
        });
        let writes = self
            .member_writes
            .iter()
            .filter(|w| is(w.write.func, w.object, 1));
        calls
            .map(|s| s.func)
            .chain(writes.map(|w| w.write.func))
            .collect()
    }
}

/// Every script by its address, and by what an import map calls it.
fn files(scripts: &[Script], imports: &[(String, String)]) -> FxHashMap<Box<str>, u32> {
    let mut out: FxHashMap<Box<str>, u32> = scripts
        .iter()
        .enumerate()
        .map(|(i, s)| (s.url.clone(), index(i)))
        .collect();
    for (name, to) in imports {
        if let Some(&i) = out.get(to.as_str()) {
            out.entry(name.as_str().into()).or_insert(i);
        }
    }
    out
}
