//! APIs described rather than called: endpoint definitions joined to a base
//! query, procedures of a typed client, GraphQL clients, and forms.
//!
//! All are told by their shape, which minifiers keep: property names, method
//! names and strings.

use rustc_hash::FxHashMap;
use smallvec::{SmallVec, smallvec};

use crate::eval::FEW;
use crate::eval::{Args, Base, Eval, Part, Text, Val, Vals};
use crate::find::{Found, Method, fields};
use crate::ir::*;
use crate::world::World;
use crate::{literal, shape};

/// How far a chain of calls or members is followed.
const CHAIN: usize = 24;

/// Every route described in the scripts.
pub fn find(w: &World, e: &Eval, sites: &[(At, Id)]) -> Vec<Found> {
    let a = Apis::new(w, e);
    let mut out = Vec::new();
    // clients of typed procedures: the addresses their links are given
    let mut links: FxHashMap<At, Vec<Text>> = FxHashMap::default();
    for &(at, _) in sites {
        e.restart(FEW);
        a.endpoints(at, &mut out);
        a.graph(at, &mut out);
        a.element(at, &mut out);
        let urls = a.linked(at);
        if !urls.is_empty() {
            links.insert(at, urls);
        }
    }
    if !links.is_empty() {
        for &(at, _) in sites {
            e.restart(FEW);
            a.procedure(at, &links, &mut out);
        }
    }
    a.described(&mut out);
    a.markup(&mut out);
    out
}

/// The names these shapes are told by; `None` for one no script writes.
struct Apis<'w, 'e> {
    w: &'w World,
    e: &'e Eval<'w>,
    base_query: Option<Atom>,
    endpoints: Option<Atom>,
    query: Option<Atom>,
    links: Option<Atom>,
    uri: Option<Atom>,
    cache: Option<Atom>,
    link: Option<Atom>,
    exchanges: Option<Atom>,
    action: Option<Atom>,
}

impl<'w, 'e> Apis<'w, 'e> {
    fn new(w: &'w World, e: &'e Eval<'w>) -> Self {
        let name = |s| w.names.get(s);
        Self {
            w,
            e,
            base_query: name("baseQuery"),
            endpoints: name("endpoints"),
            query: name("query"),
            links: name("links"),
            uri: name("uri"),
            cache: name("cache"),
            link: name("link"),
            exchanges: name("exchanges"),
            action: name("action"),
        }
    }

    fn call(&self, at: At) -> Option<(At, &'w [Id])> {
        let s = self.w.script(at);
        match s.node(at.id) {
            Node::Call(c, l) | Node::New(c, l) => Some((
                At {
                    file: at.file,
                    id: c,
                },
                s.list(l),
            )),
            _ => None,
        }
    }

    /// The value an object literal gives a name, as it is written.
    fn prop(&self, at: At, name: Option<Atom>) -> Option<At> {
        let name = name?;
        let s = self.w.script(at);
        let Node::Object(l) = s.node(at.id) else {
            return None;
        };
        let p = s
            .entries(l)
            .iter()
            .rev()
            .find(|p| p.key == name && matches!(p.kind, PropKind::Value))?;
        Some(At {
            file: at.file,
            id: p.value,
        })
    }

    /// The object literal a call is given first.
    fn options(&self, at: At) -> Option<At> {
        let (_, args) = self.call(at)?;
        let first = self.e.trace(At {
            file: at.file,
            id: *args.first()?,
        });
        matches!(self.w.node(first), Node::Object(_)).then_some(first)
    }

    /// What a function returns, read with nothing known of its arguments.
    fn returned(&self, f: At) -> Vals {
        let Node::Fn(id) = self.w.node(f) else {
            return Vals::new();
        };
        let func = At { file: f.file, id };
        let args = (0..4).map(|_| smallvec![Val::Unknown]).collect();
        let env = self.e.frame(func, Args::Given(args), None, None);
        let returns = &self.w.func(func).returns;
        returns
            .iter()
            .flat_map(|&r| {
                self.e.eval(
                    At {
                        file: f.file,
                        id: r,
                    },
                    &env,
                )
            })
            .collect()
    }

    fn found(
        &self,
        out: &mut Vec<Found>,
        at: At,
        base: &Base,
        path: &Text,
        method: Method,
    ) -> bool {
        let Some(url) = shape::join(self.w, base, path) else {
            return false;
        };
        let Some(shape) = shape::route(self.w, &url) else {
            return false;
        };
        out.push(Found {
            shape,
            method: Some(method),
            at,
            body: Vec::new(),
            from: url,
        });
        true
    }

    // Endpoints joined to a base query.

    /// `createApi({baseQuery, endpoints: b => ({name: b.query({query})})})`,
    /// and `api.injectEndpoints({endpoints})`.
    fn endpoints(&self, at: At, out: &mut Vec<Found>) {
        let Some(options) = self.options(at) else {
            return;
        };
        let Some(endpoints) = self.prop(options, self.endpoints) else {
            return;
        };
        let Some(base) = self.definition(at) else {
            return;
        };
        let made = self.e.trace(endpoints);
        let Node::Fn(f) = self.w.node(made) else {
            return;
        };
        let s = self.w.script(made);
        for &r in &s.funcs[f as usize].returns {
            let Node::Object(l) = s.node(r) else { continue };
            for p in s.entries(l) {
                // b.query({query: arg => address or request})
                let site = At {
                    file: made.file,
                    id: p.value,
                };
                let Some(options) = self.options(site) else {
                    continue;
                };
                let Some(query) = self.prop(options, self.query) else {
                    continue;
                };
                for v in self.returned(self.e.trace(query)) {
                    self.request(site, &base, &v, out);
                }
            }
        }
    }

    fn request(&self, at: At, base: &Base, v: &Val, out: &mut Vec<Found>) {
        let k = &self.w.k;
        match v {
            Val::Str(t) => {
                self.found(out, at, base, t, Method::Get);
            }
            Val::Object(o) => {
                let method = match &self.e.lookup(o, k.method)[..] {
                    [Val::Undef] => Method::Get,
                    [Val::Str(t)] => match t[..] {
                        [Part::Lit(a)] => Method::parse(self.w.str(a)).unwrap_or(Method::Get),
                        _ => return,
                    },
                    _ => return,
                };
                for t in self.e.texts(&self.e.lookup(o, k.url)) {
                    if self.found(out, at, base, &t, method)
                        && let Some(f) = out.last_mut()
                    {
                        f.body = fields(self.w, self.e, &self.e.lookup(o, k.body));
                    }
                }
            }
            _ => {}
        }
    }

    /// The base of the definition endpoints are given to, through whatever is
    /// called on it in between.
    fn definition(&self, at: At) -> Option<Base> {
        let mut at = at;
        for _ in 0..CHAIN {
            if let Some(o) = self.options(at)
                && let Some(q) = self.prop(o, self.base_query)
            {
                return Some(self.base_of(q, 0));
            }
            let (callee, _) = self.call(at)?;
            let Node::Member(o, _) = self.w.node(callee) else {
                return None;
            };
            at = self.e.trace(At {
                file: at.file,
                id: o,
            });
        }
        None
    }

    /// The base a base query is made with, also when another function wraps
    /// it.
    fn base_of(&self, query: At, deep: u32) -> Base {
        let k = &self.w.k;
        let at = self.e.trace(query);
        if let Some(o) = self.options(at) {
            for name in [k.base_url2, k.base_url] {
                if let Some(v) = self.prop(o, Some(name)) {
                    return match &self.e.eval(v, &None)[..] {
                        [Val::Str(t)] => Base::Known(t.clone()),
                        _ => Base::Unknown,
                    };
                }
            }
            return Base::Unknown;
        }
        if deep < 4
            && let Node::Fn(f) = self.w.node(at)
        {
            // async (args, api, extra) => { await inner(args, api, extra) }
            let s = self.w.script(at);
            for site in s.sites.iter().filter(|x| x.func == f) {
                let Node::Call(c, _) = s.node(site.node) else {
                    continue;
                };
                if !matches!(s.node(c), Node::Ref(_)) {
                    continue;
                }
                let base = self.base_of(
                    At {
                        file: at.file,
                        id: c,
                    },
                    deep + 1,
                );
                if base != Base::Unknown {
                    return base;
                }
            }
        }
        Base::Unknown
    }

    // Typed procedures: client.user.byId.query(input).

    /// The addresses in the `links` a client is made with.
    fn linked(&self, at: At) -> Vec<Text> {
        let mut out = Vec::new();
        let Some(options) = self.options(at) else {
            return out;
        };
        if let Some(l) = self.prop(options, self.links) {
            self.addresses(l, &mut out, 0);
        }
        out
    }

    fn addresses(&self, at: At, out: &mut Vec<Text>, deep: u32) {
        if deep > 6 {
            return;
        }
        let at = self.e.trace(at);
        let s = self.w.script(at);
        let here = |id| At { file: at.file, id };
        match s.node(at.id) {
            Node::Array(l) => s
                .list(l)
                .iter()
                .for_each(|&i| self.addresses(here(i), out, deep + 1)),
            Node::Call(_, l) => s
                .list(l)
                .iter()
                .for_each(|&i| self.addresses(here(i), out, deep + 1)),
            Node::Object(l) => {
                if let Some(u) = self.prop(at, Some(self.w.k.url)) {
                    for v in self.e.eval(u, &None) {
                        if let Val::Str(t) = v
                            && !out.contains(&t)
                        {
                            out.push(t);
                        }
                    }
                    return;
                }
                for p in s
                    .entries(l)
                    .iter()
                    .filter(|p| matches!(p.kind, PropKind::Value))
                {
                    self.addresses(here(p.value), out, deep + 1);
                }
            }
            _ => {}
        }
    }

    fn procedure(&self, at: At, links: &FxHashMap<At, Vec<Text>>, out: &mut Vec<Found>) {
        let s = self.w.script(at);
        let Node::Call(callee, _) = s.node(at.id) else {
            return;
        };
        let Node::Member(mut o, name) = s.node(callee) else {
            return;
        };
        let (method, hook) = match self.w.str(name) {
            "query" | "subscribe" => (Method::Get, false),
            "mutate" => (Method::Post, false),
            "useQuery" | "useInfiniteQuery" | "useSuspenseQuery" | "useSubscription" => {
                (Method::Get, true)
            }
            "useMutation" => (Method::Post, true),
            _ => return,
        };
        let mut names: SmallVec<[Atom; 4]> = SmallVec::new();
        while let Node::Member(inner, key) = s.node(o)
            && names.len() < CHAIN
        {
            names.push(key);
            o = inner;
        }
        names.reverse();
        let root = self.e.trace(At {
            file: at.file,
            id: o,
        });
        let urls = match links.get(&root) {
            Some(u) => u,
            // hooks are made apart from the client whose links they use
            None if hook
                && names.len() > 1
                && links.len() == 1
                && Some(names[0]) != self.endpoints =>
            {
                match (self.call(root), links.values().next()) {
                    (Some((_, [])), Some(only)) => only,
                    _ => return,
                }
            }
            None => return,
        };
        if names.is_empty() {
            return;
        }
        let mut path = Text::new();
        for (i, n) in names.iter().enumerate() {
            if i > 0 {
                path.push(Part::Lit(self.w.k.dot));
            }
            path.push(Part::Lit(*n));
        }
        for u in urls {
            self.found(out, at, &Base::Known(u.clone()), &path, method);
        }
    }

    // GraphQL: one address, asked with POST.

    fn graph(&self, at: At, out: &mut Vec<Found>) {
        let Some((_, args)) = self.call(at) else {
            return;
        };
        let post = |out: &mut Vec<Found>, v: At| {
            for v in self.e.eval(v, &None) {
                if let Val::Str(t) = v {
                    self.found(out, at, &Base::None, &t, Method::Post);
                }
            }
        };
        // new GraphQLClient("https://…/graphql")
        if let (Node::New(..), Some(&a)) = (self.w.node(at), args.first()) {
            let a = At {
                file: at.file,
                id: a,
            };
            if let [Val::Str(t)] = &self.e.eval(a, &None)[..]
                && let Some(Part::Lit(l)) = t.last()
                && self.w.str(*l).ends_with("/graphql")
            {
                self.found(out, at, &Base::None, t, Method::Post);
                return;
            }
        }
        let Some(o) = self.options(at) else { return };
        // {link: new Link({uri}), cache}
        if self.prop(o, self.cache).is_some()
            && let Some(link) = self.prop(o, self.link)
            && let Some(l) = self.options(self.e.trace(link))
            && let Some(uri) = self.prop(l, self.uri)
        {
            post(out, uri);
        }
        // {uri, cache}, and a link by itself, whose address has to say so
        if let Some(uri) = self.prop(o, self.uri)
            && (self.prop(o, self.cache).is_some()
                || self.e.eval(uri, &None).iter().any(
                    |v| matches!(v, Val::Str(t) if literal::strings(t).any(|a| self.w.str(a).contains("graphql"))),
                ))
        {
            post(out, uri);
        }
        // {url, exchanges}
        if self.prop(o, self.exchanges).is_some()
            && let Some(url) = self.prop(o, Some(self.w.k.url))
        {
            post(out, url);
        }
    }

    // Requests described by generated clients.

    /// `{url, options: {method}}`: what a generated client makes of each
    /// operation, for one function that puts the base in front and sends it.
    fn described(&self, out: &mut Vec<Found>) {
        let k = &self.w.k;
        let Some(options) = self.w.names.get("options") else {
            return;
        };
        for (file, s) in self.w.scripts.iter().enumerate() {
            for (id, n) in s.nodes.iter().enumerate() {
                let Node::Object(l) = *n else { continue };
                let given = |name| {
                    s.entries(l)
                        .iter()
                        .any(|p| p.key == name && matches!(p.kind, PropKind::Value))
                };
                if l.len != 2 || !given(k.url) || !given(options) {
                    continue;
                }
                let at = At {
                    file: index(file),
                    id: index(id),
                };
                let (Some(url), Some(o)) =
                    (self.prop(at, Some(k.url)), self.prop(at, Some(options)))
                else {
                    continue;
                };
                self.e.restart(FEW);
                let method = self.e.eval(o, &None).iter().find_map(|v| match v {
                    Val::Object(o) => self.e.lookup(o, k.method).iter().find_map(|v| match v {
                        Val::Str(t) => match t[..] {
                            [Part::Lit(a)] => Method::parse(self.w.str(a)),
                            _ => None,
                        },
                        _ => None,
                    }),
                    _ => None,
                });
                let Some(method) = method else { continue };
                for v in self.e.eval(url, &None) {
                    if let Val::Str(t) = v {
                        self.found(out, at, &Base::Unknown, &t, method);
                    }
                }
            }
        }
    }

    // Forms.

    /// `h("form", {method: "post", action: "/path"})`.
    fn element(&self, at: At, out: &mut Vec<Found>) {
        let Node::Call(_, l) = self.w.node(at) else {
            return;
        };
        let [_, props, ..] = self.w.script(at).list(l) else {
            return;
        };
        let props = At {
            file: at.file,
            id: *props,
        };
        let (Some(action), Some(method)) = (
            self.prop(props, self.action),
            self.prop(props, Some(self.w.k.method)),
        ) else {
            return;
        };
        let [Val::Str(m)] = &self.e.eval(method, &None)[..] else {
            return;
        };
        let [Part::Lit(m)] = m[..] else { return };
        let Some(m) = Method::parse(self.w.str(m)) else {
            return;
        };
        for v in self.e.eval(action, &None) {
            if let Val::Str(t) = v {
                self.found(out, at, &Base::None, &t, m);
            }
        }
    }

    /// Forms in markup a script writes, and in the flat lists of attributes
    /// templates are compiled to.
    fn markup(&self, out: &mut Vec<Found>) {
        for (file, s) in self.w.scripts.iter().enumerate() {
            for (id, n) in s.nodes.iter().enumerate() {
                let at = At {
                    file: index(file),
                    id: index(id),
                };
                match *n {
                    Node::Str(a) if self.w.str(a).contains("<form") => {
                        for (action, method) in forms(self.w.str(a)) {
                            let Some(shape) = shape::path(action) else {
                                continue;
                            };
                            let method = Some(method);
                            out.push(Found {
                                shape,
                                method,
                                at,
                                body: Vec::new(),
                                from: smallvec![Part::Lit(a)],
                            });
                        }
                    }
                    Node::Array(l) if l.len >= 4 => {
                        let text = |i: usize| match s.node(*s.list(l).get(i)?) {
                            Node::Str(a) => Some(a),
                            _ => None,
                        };
                        let named = |name: &str| {
                            (0..(l.len as usize).min(64) - 1)
                                .find(|&i| text(i).is_some_and(|a| self.w.str(a) == name))
                                .and_then(|i| text(i + 1))
                        };
                        if let (Some(m), Some(action)) = (named("method"), named("action"))
                            && let Some(m) = Method::parse(self.w.str(m))
                        {
                            self.found(out, at, &Base::None, &smallvec![Part::Lit(action)], m);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// The `action` and method of each form in markup.
fn forms(html: &str) -> Vec<(&str, Method)> {
    let mut out = Vec::new();
    for tag in html.split("<form").skip(1) {
        let Some(mut rest) = tag
            .starts_with(|c: char| c.is_ascii_whitespace())
            .then_some(tag)
        else {
            continue;
        };
        let (mut action, mut method) = (None, Method::Get);
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
            let end = rest
                .find(|c: char| c.is_ascii_whitespace() || matches!(c, '=' | '>' | '/'))
                .unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            let (name, after) = rest.split_at(end);
            let after = after.trim_start();
            let Some(value) = after.strip_prefix('=') else {
                rest = after;
                continue;
            };
            let value = value.trim_start();
            let (value, after) = match value.chars().next() {
                Some(q @ ('"' | '\'')) => match value[1..].split_once(q) {
                    Some(v) => v,
                    None => break,
                },
                _ => value.split_at(
                    value
                        .find(|c: char| c.is_ascii_whitespace() || c == '>')
                        .unwrap_or(value.len()),
                ),
            };
            if name.eq_ignore_ascii_case("action") {
                action = Some(value);
            } else if name.eq_ignore_ascii_case("method") {
                method = Method::parse(value).unwrap_or(Method::Get);
            }
            rest = after;
        }
        out.extend(action.map(|a| (a, method)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_tell_their_action_and_method() {
        let got = forms(
            "<form class=\"x\" method=post action='/a/b'><input></form><form action=\"/s\"></form>",
        );
        assert_eq!(got, [("/a/b", Method::Post), ("/s", Method::Get)]);
        assert_eq!(forms("<formula action='/x'>"), []);
        assert_eq!(forms("<form action='/x"), []);
        assert_eq!(forms("<form method='post'>"), []);
    }
}
