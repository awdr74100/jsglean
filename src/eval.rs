//! What an expression can be.
//!
//! Values are worked out on demand, from where a request is sent back to
//! where its parts were written. A parameter has no value of its own: read
//! outside any known call it is [`Val::Open`], and the reader then tries each
//! call of its function in turn, by putting a [`Frame`] in the environment.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::{SmallVec, smallvec};

use crate::{
    ir::*,
    world::{Role, World},
};

/// Most values an expression is given.
const MANY: usize = 12;
/// How deep evaluation goes before it gives up.
const DEEP: u32 = 90;
/// Steps a question may take: one asked of every call, and one asked of what
/// looks like a request.
pub const FEW: u32 = 1_500;
pub const STEPS: u32 = 20_000;
/// How many calls deep what a call returns is followed.
const CALLS: u32 = 14;

/// A piece of a string.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Part {
    Lit(Atom),
    /// Something not known.
    Unknown,
    /// The page's own origin, and the parts it may be put together from.
    Origin,
    Host,
    Protocol,
    /// The path of the page.
    Page,
    /// The address an interceptor is given.
    Hole,
}

pub type Text = SmallVec<[Part; 4]>;
pub type Vals = SmallVec<[Val; 1]>;
pub type Env = Option<Rc<Frame>>;

/// A value.
#[derive(Clone, Debug)]
pub enum Val {
    Unknown,
    /// Something that would send a request elsewhere than can be read.
    Unreadable,
    /// A parameter of a function no call of which is being read.
    Open(At),
    Undef,
    Null,
    /// A variable the build left unset.
    Unset,
    Bool(bool),
    Str(Text),
    Object(Rc<Object>),
    Array(Rc<Vec<Vals>>),
    Func(At, Env),
    Class(At, Env),
    Instance(Rc<Instance>),
    /// `this` of a class, whichever instance it is.
    This(At, Env),
    Module(u32),
    /// `require.n(module)`.
    Interop(Rc<Val>),
    File(u32),
    /// Something the scripts do not define: a global, or part of a module that
    /// was not read.
    Extern(Atom),
    /// What `JSON.stringify` makes of a value: a text, told by the members of
    /// what it was, and no description of a request.
    Json(Rc<Vals>),
    /// What a call that cannot be followed returns.
    Result(At),
    Client(Rc<Client>),
    /// The request an interceptor is given.
    Request,
}

/// An object: entries in order, the last one of a name counting.
#[derive(Debug)]
pub struct Object {
    pub site: At,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug)]
pub enum Entry {
    /// A member; `true` if it may not have been set.
    Member(Atom, At, Env, bool),
    Known(Atom, Vals),
    Getter(Atom, At, Env),
    Spread(Vals),
    /// Something that may have set any member.
    Anything,
}

/// What `new C(…)` made.
#[derive(Debug)]
pub struct Instance {
    pub class: At,
    pub site: At,
    /// Holds a frame for each constructor that ran.
    pub env: Env,
}

/// An HTTP client.
#[derive(Clone, Debug)]
pub struct Client {
    pub site: At,
    pub base: Base,
    /// What it was made from: `axios` of `axios.create()`.
    pub from: Option<Atom>,
    /// Its base is an address of its own: `client.url(path)`.
    pub whole: bool,
}

/// What a client puts in front of an address.
#[derive(Clone, Debug, PartialEq)]
pub enum Base {
    None,
    Known(Text),
    Unknown,
}

/// The arguments a function was called with.
#[derive(Clone, Debug)]
pub enum Args {
    /// Those of a call, read where the call is; `skip` for `f.call(this, …)`.
    Site {
        call: At,
        env: Env,
        skip: usize,
    },
    Given(Vec<Vals>),
}

/// A call being read.
#[derive(Clone, Debug)]
pub struct Frame {
    pub func: At,
    pub args: Args,
    pub this: Option<Val>,
    /// The class `this` is seen as, in this frame.
    pub class: Option<At>,
    pub up: Env,
}

/// What the scripts change about a client after it is made.
#[derive(Default, Debug)]
pub struct Override {
    pub bases: Vec<At>,
    /// What an interceptor puts in front of every address.
    pub prefix: Option<Text>,
    /// Its base is set under a condition.
    pub unsure: bool,
    /// Its requests are rewritten in a way that is not read.
    pub lost: bool,
}

/// What identifies a client across the scripts.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Identity {
    Site(At),
    Func(At),
    Class(At),
    Module(u32),
    Extern(Atom),
}

type Opens = SmallVec<[At; 2]>;

/// What was read for one request: by place, frame and position.
type Local = FxHashMap<(At, *const Frame, u32), (Vals, Opens, Env)>;

/// An evaluator. One belongs to one thread.
pub struct Eval<'w> {
    pub w: &'w World,
    pub overrides: Option<&'w FxHashMap<Identity, Override>>,
    /// Members of a class's instances written from outside it.
    pub changed: Option<&'w FxHashSet<(At, Atom)>>,
    /// Members of objects written where the object goes by another name.
    pub rewritten: Option<&'w FxHashSet<(At, Option<Atom>)>>,
    /// The classes that extend each class.
    pub below: Option<&'w FxHashMap<At, Vec<At>>>,
    memo: RefCell<FxHashMap<At, (Vals, Opens)>>,
    /// The same for one request, by environment too. Each entry holds its
    /// environment, so an address stands for one frame only.
    local: RefCell<Local>,
    /// How often evaluation was cut short: what was then found is not kept.
    cuts: Cell<u32>,
    /// Every call bound in the search under way, for what was made before one
    /// of them was.
    pub bound: RefCell<Env>,
    busy: RefCell<FxHashSet<(At, *const Frame, u32)>>,
    /// Names being worked out write by write, and what they hold so far.
    folding: RefCell<Vec<(At, Vals)>>,
    /// Which of those states this is; 0 with none.
    fold: Cell<u32>,
    folds: Cell<u32>,
    /// Functions whose parameters were read with no call to give them.
    pub opens: RefCell<Opens>,
    depth: Cell<u32>,
    steps: Cell<u32>,
    limit: Cell<u32>,
    calls: Cell<u32>,
}

fn one(v: Val) -> Vals {
    smallvec![v]
}

/// Adds a value unless one that reads the same is there.
fn add(out: &mut Vals, v: Val) {
    let same = |a: &Val, b: &Val| match (a, b) {
        (Val::Unknown, Val::Unknown)
        | (Val::Undef, Val::Undef)
        | (Val::Null, Val::Null)
        | (Val::Unset, Val::Unset)
        | (Val::Unreadable, Val::Unreadable) => true,
        (Val::Str(a), Val::Str(b)) => a == b,
        (Val::Bool(a), Val::Bool(b)) => a == b,
        (Val::Open(a), Val::Open(b)) => a == b,
        (Val::Extern(a), Val::Extern(b)) => a == b,
        (Val::Module(a), Val::Module(b)) | (Val::File(a), Val::File(b)) => a == b,
        _ => false,
    };
    if out.len() < MANY && !out.iter().any(|o| same(o, &v)) {
        out.push(v);
    }
}

impl<'w> Eval<'w> {
    /// An evaluator of a page's scripts.
    pub fn new(w: &'w World) -> Self {
        Self {
            w,
            overrides: None,
            changed: None,
            below: None,
            rewritten: None,
            memo: RefCell::default(),
            local: RefCell::default(),
            cuts: Cell::new(0),
            bound: RefCell::new(None),
            busy: RefCell::default(),
            folding: RefCell::default(),
            fold: Cell::new(0),
            folds: Cell::new(0),
            opens: RefCell::default(),
            depth: Cell::new(0),
            steps: Cell::new(0),
            limit: Cell::new(STEPS),
            calls: Cell::new(0),
        }
    }

    /// Allows another request its steps.
    pub fn restart(&self, limit: u32) {
        self.steps.set(0);
        self.limit.set(limit);
        self.local.borrow_mut().clear();
    }

    /// Steps taken since the last restart.
    pub fn taken(&self) -> usize {
        self.steps.get() as usize
    }

    /// Whether the steps allowed are used up.
    pub fn spent(&self) -> bool {
        self.steps.get() > self.limit.get() || self.w.stopped()
    }

    /// The values an expression can have.
    pub fn eval(&self, at: At, env: &Env) -> Vals {
        match self.w.node(at) {
            Node::Str(a) if a == self.w.k.empty => return one(Val::Str(Text::new())),
            Node::Str(a) | Node::Num(a) => return one(Val::Str(smallvec![Part::Lit(a)])),
            Node::Opaque => return one(Val::Unknown),
            _ => {}
        }
        self.steps.set(self.steps.get() + 1);
        if self.depth.get() >= DEEP || self.spent() {
            self.cuts.set(self.cuts.get() + 1);
            return one(Val::Unknown);
        }
        let fold = self.fold.get();
        let key = (at, env.as_ref().map_or(std::ptr::null(), Rc::as_ptr), fold);
        let free = env.is_none() && fold == 0;
        let kept = if free {
            self.memo.borrow().get(&at).cloned()
        } else {
            self.local
                .borrow()
                .get(&key)
                .map(|(v, o, _)| (v.clone(), o.clone()))
        };
        if let Some((v, opens)) = kept {
            opens.into_iter().for_each(|f| self.open(f));
            return v;
        }
        if !self.busy.borrow_mut().insert(key) {
            return one(Val::Unknown); // defined by itself
        }
        let before = std::mem::take(&mut *self.opens.borrow_mut());
        let cuts = self.cuts.get();
        self.depth.set(self.depth.get() + 1);
        let v = self.work(at, env);
        self.depth.set(self.depth.get() - 1);
        self.busy.borrow_mut().remove(&key);
        let opens = std::mem::replace(&mut *self.opens.borrow_mut(), before);
        for &f in &opens {
            self.open(f);
        }
        if self.cuts.get() == cuts {
            if free {
                self.memo.borrow_mut().insert(at, (v.clone(), opens));
            } else {
                self.local
                    .borrow_mut()
                    .insert(key, (v.clone(), opens, env.clone()));
            }
        }
        v
    }

    fn open(&self, f: At) {
        let mut o = self.opens.borrow_mut();
        if !o.contains(&f) {
            o.push(f);
        }
    }

    fn work(&self, at: At, env: &Env) -> Vals {
        let k = &self.w.k;
        let here = |id| At { file: at.file, id };
        let s = self.w.script(at);
        match self.w.node(at) {
            Node::Regex(_) | Node::Opaque | Node::Str(_) | Node::Num(_) => one(Val::Unknown),
            Node::Undef => one(Val::Undef),
            Node::Null => one(Val::Null),
            Node::Bool(b) => one(Val::Bool(b)),
            Node::Concat(l) => {
                let mut texts: SmallVec<[Text; 1]> = smallvec![Text::new()];
                for &p in s.list(l) {
                    let v = self.eval(here(p), env);
                    texts = cross(k.empty, &texts, &self.texts(&v));
                }
                texts.into_iter().map(Val::Str).collect()
            }
            Node::Or(a, b) => self.either(here(a), here(b), env, |v| self.truth(v), false),
            Node::Nullish(a, b) => {
                let is = |v: &Val| match v {
                    Val::Undef | Val::Null | Val::Unset => Some(false),
                    Val::Unknown | Val::Open(_) | Val::Result(_) | Val::Extern(_) => None,
                    _ => Some(true),
                };
                self.either(here(a), here(b), env, is, false)
            }
            Node::And(a, b) => self.either(here(a), here(b), env, |v| self.truth(v), true),
            Node::Cond(t, a, b) => {
                let mut truth = SmallVec::<[Option<bool>; 2]>::new();
                for v in self.eval(here(t), env) {
                    truth.push(self.truth(&v));
                }
                let mut out = Vals::new();
                if truth.iter().any(|t| *t != Some(false)) {
                    self.eval(here(a), env)
                        .into_iter()
                        .for_each(|v| add(&mut out, v));
                }
                if truth.iter().any(|t| *t != Some(true)) {
                    self.eval(here(b), env)
                        .into_iter()
                        .for_each(|v| add(&mut out, v));
                }
                out
            }
            Node::Not(a) => {
                let mut out = Vals::new();
                for v in self.eval(here(a), env) {
                    add(
                        &mut out,
                        self.truth(&v).map_or(Val::Unknown, |t| Val::Bool(!t)),
                    );
                }
                out
            }
            Node::Equal(a, b) => {
                let (a, b) = (self.eval(here(a), env), self.eval(here(b), env));
                let known = |v: &Vals| match &v[..] {
                    [Val::Str(t)] => match t[..] {
                        [Part::Lit(a)] => Some(Some(a)),
                        [] => Some(Some(k.empty)),
                        _ => None,
                    },
                    [Val::Undef | Val::Null] => Some(None),
                    _ => None,
                };
                // x == null, where x is something
                let set = |v: &Vals| !v.is_empty() && v.iter().all(|v| self.truth(v) == Some(true));
                let unset = |v: &Vals| matches!(v[..], [Val::Undef | Val::Null]);
                if set(&a) && unset(&b) || unset(&a) && set(&b) {
                    return one(Val::Bool(false));
                }
                one(match (known(&a), known(&b)) {
                    (Some(a), Some(b)) => Val::Bool(a == b),
                    _ => Val::Unknown,
                })
            }
            Node::Ref(sym) => self.name(at, sym, env),
            Node::Global(name) => match self.w.global(name) {
                Some(g) => self.symbol(g, &None, u32::MAX),
                None => match self.w.undeclared.get(&name) {
                    Some(Some(at)) => self.eval(*at, &None),
                    Some(None) => one(Val::Unknown),
                    None => one(Val::Extern(name)),
                },
            },
            Node::Member(o, key) => {
                // a member given to a name after it was made
                if let Node::Ref(sym) = s.node(o)
                    && let Some(v) = self.written(at, sym, key, env)
                {
                    return v;
                }
                let mut out = Vals::new();
                for v in self.eval(here(o), env) {
                    self.member(&v, key)
                        .into_iter()
                        .for_each(|v| add(&mut out, v));
                }
                // a framework puts more on the `this` of an object's methods
                if out.iter().any(|v| matches!(v, Val::Undef)) && self.is_own(here(o)) {
                    out = out
                        .into_iter()
                        .map(|v| {
                            if matches!(v, Val::Undef) {
                                Val::Unknown
                            } else {
                                v
                            }
                        })
                        .collect();
                }
                if out
                    .iter()
                    .all(|v| matches!(v, Val::Unknown | Val::Undef | Val::Open(_)))
                    && let Some(Some(shared)) = self.w.shared.get(&key)
                {
                    return self.eval(*shared, &None);
                }
                out
            }
            Node::Index(o, i) => {
                let key = self.eval(here(i), env);
                let mut out = Vals::new();
                for o in self.eval(here(o), env) {
                    for key in &key {
                        match (&o, key) {
                            (Val::Array(a), Val::Str(t)) => {
                                let i = match t[..] {
                                    [Part::Lit(n)] => self.w.str(n).parse::<usize>().ok(),
                                    _ => None,
                                };
                                match i.map(|i| a.get(i)) {
                                    Some(Some(v)) => {
                                        v.iter().for_each(|v| add(&mut out, v.clone()));
                                    }
                                    Some(None) => add(&mut out, Val::Undef),
                                    None => add(&mut out, Val::Unknown),
                                }
                            }
                            (o, Val::Str(t)) => match t[..] {
                                [Part::Lit(key)] => {
                                    self.member(o, key)
                                        .into_iter()
                                        .for_each(|v| add(&mut out, v));
                                }
                                _ => add(&mut out, Val::Unknown),
                            },
                            (Val::Open(f), _) | (_, Val::Open(f)) => add(&mut out, Val::Open(*f)),
                            _ => add(&mut out, Val::Unknown),
                        }
                    }
                }
                out
            }
            Node::Call(callee, args) => self.call(at, here(callee), args, env),
            Node::New(callee, args) => self.construct(at, here(callee), args, env),
            Node::Object(l) => {
                let mut entries = Vec::with_capacity(l.len as usize);
                for p in s.entries(l) {
                    entries.push(match p.kind {
                        PropKind::Value => Entry::Member(p.key, here(p.value), env.clone(), false),
                        PropKind::Getter => Entry::Getter(p.key, here(p.value), env.clone()),
                        PropKind::Setter => Entry::Known(p.key, one(Val::Unknown)),
                        PropKind::Spread => Entry::Spread(self.eval(here(p.value), env)),
                        PropKind::Computed(key) => match &self.eval(here(key), env)[..] {
                            [Val::Str(t)] => match t[..] {
                                [Part::Lit(key)] => {
                                    Entry::Member(key, here(p.value), env.clone(), false)
                                }
                                _ => Entry::Anything,
                            },
                            _ => Entry::Anything,
                        },
                    });
                }
                one(Val::Object(Rc::new(Object { site: at, entries })))
            }
            Node::Array(l) => {
                let mut items = Vec::with_capacity(l.len as usize);
                for &e in s.list(l) {
                    if let Node::Spread(v) = s.node(e) {
                        match &self.eval(here(v), env)[..] {
                            [Val::Array(a)] => items.extend(a.iter().cloned()),
                            _ => return one(Val::Unknown),
                        }
                    } else {
                        items.push(self.eval(here(e), env));
                    }
                }
                one(Val::Array(Rc::new(items)))
            }
            Node::Fn(f) => {
                if let Some(&target) = self.w.forwards.get(&here(f)) {
                    let v = self.eval(target, env);
                    if matches!(v[..], [Val::Func(..)]) {
                        return v;
                    }
                }
                one(Val::Func(here(f), env.clone()))
            }
            Node::Class(c) => one(Val::Class(here(c), env.clone())),
            Node::This(f) | Node::Super(f) => {
                if f == TOP {
                    return one(Val::Unknown);
                }
                let owner = s.funcs[f as usize].owner;
                let mut e = env;
                while let Some(fr) = e {
                    let is = fr.func == here(f)
                        || matches!((owner, fr.class), (Owner::Class(c), Some(d)) if d == here(c));
                    if is && let Some(t) = &fr.this {
                        return one(t.clone());
                    }
                    e = &fr.up;
                }
                match owner {
                    Owner::Class(c) => one(Val::This(here(c), env.clone())),
                    Owner::Object(o) => self.eval(here(o), env),
                    Owner::None => one(Val::Unknown),
                }
            }
            Node::Spread(v) => self.eval(here(v), env),
            Node::Param(f, i) => self.param(here(f), i as usize, env),
            Node::Rest(f, i) => {
                let mut e = env;
                while let Some(fr) = e {
                    if fr.func == here(f) {
                        return match self.arguments(&fr.args) {
                            Some(a) => one(Val::Array(Rc::new(
                                a.into_iter().skip(i as usize).collect(),
                            ))),
                            None => one(Val::Unknown),
                        };
                    }
                    e = &fr.up;
                }
                self.open(here(f));
                one(Val::Open(here(f)))
            }
            Node::Default(v, d) => {
                let mut out = Vals::new();
                for v in self.eval(here(v), env) {
                    if matches!(v, Val::Undef) {
                        self.eval(here(d), env)
                            .into_iter()
                            .for_each(|v| add(&mut out, v));
                    } else {
                        add(&mut out, v);
                    }
                }
                out
            }
            Node::Import(spec) => one(self.w.file(at.file, spec).map_or(Val::Unknown, Val::File)),
        }
    }

    fn either(
        &self,
        a: At,
        b: At,
        env: &Env,
        truth: impl Fn(&Val) -> Option<bool>,
        and: bool,
    ) -> Vals {
        let mut out = Vals::new();
        let mut right = false;
        for v in self.eval(a, env) {
            match truth(&v) {
                Some(t) if t == and => right = true,
                Some(_) => add(&mut out, v),
                None => {
                    // what is not known is one of the two; `a && b` read for
                    // its value is b
                    if !and {
                        add(&mut out, v);
                    }
                    right = true;
                }
            }
        }
        if right {
            let b = self.eval(b, env);
            // `config.base || "/api"`: what is not known says nothing, and an
            // empty default says no more
            let blank = |v: &Val| matches!(v, Val::Unknown | Val::Extern(_) | Val::Result(_));
            if !and && !out.is_empty() && matches!(&b[..], [Val::Str(t)] if t.is_empty()) {
                return out;
            }
            if !and && matches!(b[..], [Val::Str(_)]) {
                out.retain(|v| !blank(v));
            }
            b.into_iter().for_each(|v| add(&mut out, v));
        }
        out
    }

    /// Whether a value is true, where that is known.
    fn truth(&self, v: &Val) -> Option<bool> {
        match v {
            Val::Undef | Val::Null | Val::Unset => Some(false),
            Val::Bool(b) => Some(*b),
            Val::Str(t) => {
                if t.iter().any(|p| match p {
                    Part::Lit(a) => !matches!(self.w.str(*a), "" | "0"),
                    Part::Origin | Part::Host | Part::Protocol | Part::Page => true,
                    _ => false,
                }) {
                    Some(true)
                } else if t.iter().any(|p| !matches!(p, Part::Lit(_))) {
                    None
                } else {
                    Some(false)
                }
            }
            // what every browser has
            Val::Extern(n) => matches!(
                self.w.str(*n),
                "window"
                    | "self"
                    | "globalThis"
                    | "document"
                    | "location"
                    | "navigator"
                    | "fetch"
                    | "XMLHttpRequest"
            )
            .then_some(true),
            Val::Unknown | Val::Open(_) | Val::Result(_) | Val::Unreadable => None,
            _ => Some(true),
        }
    }

    // Names.

    fn name(&self, at: At, sym: Id, env: &Env) -> Vals {
        let id = At {
            file: at.file,
            id: sym,
        };
        match self.w.roles.get(&id) {
            Some(Role::Module(m) | Role::Exports(m)) => return one(Val::Module(*m)),
            Some(Role::Require) => return one(Val::Extern(self.w.k.request)),
            None => {}
        }
        self.symbol(id, env, self.w.script(at).pos[at.id as usize])
    }

    fn symbol(&self, id: At, env: &Env, pos: u32) -> Vals {
        let s = self.w.script(id);
        let sym = &s.symbols[id.id as usize];
        if let Some(i) = s.imports.get(&id.id) {
            return self.imported(id.file, *i);
        }
        if sym.opaque {
            return one(Val::Unknown);
        }
        if let Some((_, v)) = self.folding.borrow().iter().rev().find(|(f, _)| *f == id) {
            return v.clone();
        }
        let at = |w: &Write| At {
            file: id.file,
            id: w.value,
        };
        let mut v = match &sym.writes[..] {
            [] => return one(Val::Unknown),
            [w] => self.eval(at(w), env),
            all => {
                if all.iter().any(|w| w.func != sym.func) {
                    return one(Val::Unknown);
                }
                // the writes before this read, each seeing those before it
                let mut writes: SmallVec<[&Write; 4]> =
                    all.iter().filter(|w| w.pos < pos).collect();
                if writes.is_empty() {
                    writes = all.iter().collect();
                }
                writes.sort_by_key(|w| w.pos);
                let mut v = self.eval(at(writes[0]), env);
                let mut past = vec![(writes[0].pos, v.clone())];
                for w in &writes[1..] {
                    let runs = self.runs(id.file, w, env, Some((id, &past)));
                    let next = if runs == Some(false) {
                        Vals::new()
                    } else {
                        self.holding(id, &v, || self.eval(at(w), env))
                    };
                    if runs == Some(true) {
                        v = next;
                    } else {
                        next.into_iter().for_each(|n| add(&mut v, n));
                    }
                    past.push((w.pos, v.clone()));
                }
                v
            }
        };
        if let Some(writes) = s.written.get(&id.id) {
            for v in &mut v {
                if let Val::Object(o) = v {
                    let mut entries = o.entries.clone();
                    let mut changed = false;
                    for &i in writes {
                        let w = &s.member_writes[i as usize];
                        let same = w.write.func == sym.func;
                        if same && w.write.pos >= pos {
                            continue;
                        }
                        let runs = if same {
                            self.runs(id.file, &w.write, env, None)
                        } else {
                            None
                        };
                        if runs == Some(false) {
                            continue;
                        }
                        changed = true;
                        let value = at(&w.write);
                        entries.push(match (w.key, s.node(w.write.value)) {
                            _ if !same => w
                                .key
                                .map_or(Entry::Anything, |k| Entry::Known(k, one(Val::Unknown))),
                            (None, Node::Spread(v)) => Entry::Spread(self.eval(
                                At {
                                    file: id.file,
                                    id: v,
                                },
                                env,
                            )),
                            (None, _) => Entry::Anything,
                            (Some(k), _) => {
                                Entry::Member(k, value, env.clone(), runs != Some(true))
                            }
                        });
                    }
                    if changed && entries.len() < 5000 {
                        *v = Val::Object(Rc::new(Object {
                            site: o.site,
                            entries,
                        }));
                    }
                }
            }
        }
        v
    }

    /// Evaluates with a name holding a value.
    fn holding<T>(&self, id: At, v: &Vals, f: impl FnOnce() -> T) -> T {
        self.folding.borrow_mut().push((id, v.clone()));
        self.folds.set(self.folds.get() + 1);
        let fold = self.fold.replace(self.folds.get());
        let r = f();
        self.fold.set(fold);
        self.folding.borrow_mut().pop();
        r
    }

    /// Whether a write takes place, by the condition it is under.
    /// `past` is what the name written held after each write before this one:
    /// a condition is read as things were when it was tested.
    fn runs(
        &self,
        file: u32,
        w: &Write,
        env: &Env,
        past: Option<(At, &[(u32, Vals)])>,
    ) -> Option<bool> {
        let mut sure = true;
        let mut guard = w.guard;
        while guard != TOP {
            let g = self.w.scripts[file as usize].guards[guard as usize];
            guard = g.outer;
            let holds = if g.test == TOP {
                None
            } else {
                let mut told = SmallVec::<[Option<bool>; 2]>::new();
                let test = At { file, id: g.test };
                let pos = self.w.script(test).pos[g.test as usize];
                let then = past.and_then(|(id, p)| {
                    p.iter()
                        .rev()
                        .find(|(at, _)| *at < pos)
                        .or(p.first())
                        .map(|(_, v)| (id, v))
                });
                let tested = match then {
                    Some((id, v)) => self.holding(id, v, || self.eval(test, env)),
                    None => self.eval(test, env),
                };
                for v in tested {
                    told.push(self.truth(&v).map(|t| t == g.holds));
                }
                match told[..] {
                    [first, ref rest @ ..] if rest.iter().all(|t| *t == first) => first,
                    _ => None,
                }
            };
            match holds {
                Some(false) => return Some(false),
                Some(true) => {}
                None => sure = false,
            }
        }
        sure.then_some(true)
    }

    /// `f.key`, where the scripts gave `f` that member and it is no object.
    fn written(&self, at: At, sym: Id, key: Atom, env: &Env) -> Option<Vals> {
        let s = self.w.script(at);
        let id = At {
            file: at.file,
            id: sym,
        };
        if self.w.roles.contains_key(&id) {
            return None;
        }
        let writes = s.written.get(&sym)?;
        let mut found = writes
            .iter()
            .map(|&i| &s.member_writes[i as usize])
            .filter(|w| w.key == Some(key));
        let w = found.next()?;
        if found.next().is_some() || !self.eval_ref_is_function(id, env) {
            return None;
        }
        Some(self.eval(
            At {
                file: at.file,
                id: w.write.value,
            },
            env,
        ))
    }

    fn eval_ref_is_function(&self, id: At, env: &Env) -> bool {
        matches!(
            self.symbol(id, env, u32::MAX)[..],
            [Val::Func(..) | Val::Class(..) | Val::Result(_)]
        )
    }

    fn imported(&self, file: u32, i: Imported) -> Vals {
        let Some(f) = self.w.file(file, i.from) else {
            // a module not read: its parts have names all the same
            let from = self.w.str(i.from);
            return one(Val::Extern(match i.name {
                Some(n) => self
                    .w
                    .names
                    .get_or_intern(format!("{from}#{}", self.w.str(n))),
                None => self.w.names.get_or_intern(format!("{from}#default")),
            }));
        };
        match i.name {
            None => one(Val::File(f)),
            Some(n) => self.exported(f, n, 0),
        }
    }

    fn exported(&self, file: u32, name: Atom, deep: u32) -> Vals {
        let s = &self.w.scripts[file as usize];
        match s.exports.get(&name) {
            Some(Exported::Value(id)) => {
                // where a module ends, its names have their last values
                if let Node::Ref(sym) = s.node(*id) {
                    return self.symbol(At { file, id: sym }, &None, u32::MAX);
                }
                self.eval(At { file, id: *id }, &None)
            }
            Some(Exported::From(i)) if deep < 20 => match (self.w.file(file, i.from), i.name) {
                (Some(f), Some(n)) => self.exported(f, n, deep + 1),
                _ => self.imported(file, *i),
            },
            Some(_) => one(Val::Unknown),
            None => {
                for &from in &s.stars {
                    if deep < 20
                        && let Some(f) = self.w.file(file, from)
                    {
                        let v = self.exported(f, name, deep + 1);
                        if !matches!(v[..], [Val::Unknown]) {
                            return v;
                        }
                    }
                }
                one(Val::Unknown)
            }
        }
    }

    // Members.

    /// `v.key`.
    pub fn member(&self, v: &Val, key: Atom) -> Vals {
        let k = &self.w.k;
        match v {
            Val::Object(o) => self.lookup(o, key),
            Val::Open(f) => one(Val::Open(*f)),
            Val::Unreadable => one(Val::Unreadable),
            Val::Module(m) => {
                let m = &self.w.modules[*m as usize];
                if let Some(at) = m.exports.get(&key) {
                    let mut out = Vals::new();
                    for a in at {
                        self.last(*a).into_iter().for_each(|v| add(&mut out, v));
                    }
                    return if out.is_empty() {
                        one(Val::Unknown)
                    } else {
                        out
                    };
                }
                if key == k.exports {
                    return one(v.clone());
                }
                match m.whole {
                    Some(at) => {
                        let whole = self.last(at);
                        if key == k.default {
                            // module.exports is what an interop calls default
                            let own: Vals =
                                whole.iter().flat_map(|v| self.member(v, key)).collect();
                            if own.iter().all(|v| matches!(v, Val::Undef | Val::Unknown)) {
                                return whole;
                            }
                            return own;
                        }
                        whole.iter().flat_map(|v| self.member(v, key)).collect()
                    }
                    None => one(Val::Unknown),
                }
            }
            Val::Interop(m) => {
                if key != k.a {
                    return one(Val::Unknown);
                }
                match **m {
                    Val::Module(id) => {
                        let module = &self.w.modules[id as usize];
                        match module.whole {
                            Some(at) if !module.exports.contains_key(&k.default) => self.last(at),
                            _ => self.member(m, k.default),
                        }
                    }
                    _ => self.member(m, k.default),
                }
            }
            Val::File(f) => self.exported(*f, key, 0),
            Val::Instance(i) => self
                .field(i.class, key, &i.env, 0)
                .unwrap_or_else(|| one(Val::Unknown)),
            Val::This(c, env) => self
                .field(*c, key, env, 0)
                .unwrap_or_else(|| self.abstracted(*c, key, env)),
            Val::Class(c, env) => self.static_member(*c, key, env, 0),
            Val::Extern(name) => self.global_member(*name, key),
            Val::Request => {
                if key == k.url {
                    one(Val::Str(smallvec![Part::Hole]))
                } else {
                    one(Val::Unknown)
                }
            }
            Val::Str(t) if key == k.origin => one(Val::Str(self.origin(t))),
            Val::Str(t) if key == k.href => one(Val::Str(t.clone())),
            // strings have no such member: it is an address
            Val::Str(t) => match self.w.str(key) {
                "pathname" => one(Val::Str(self.pathname(t))),
                "search" | "hash" => one(Val::Str(Text::new())),
                _ => one(Val::Unknown),
            },
            _ => one(Val::Unknown),
        }
    }

    /// An exported value: names have their last values.
    fn last(&self, at: At) -> Vals {
        let v = self.ended(at);
        // module.exports = require(other), whose exports are a value
        if let [Val::Module(m)] = v[..]
            && let Some(whole) = self.w.modules[m as usize].whole
            && whole != at
            && self.depth.get() < DEEP
        {
            self.depth.set(self.depth.get() + 1);
            let v = self.last(whole);
            self.depth.set(self.depth.get() - 1);
            return v;
        }
        v
    }

    fn ended(&self, at: At) -> Vals {
        match self.w.node(at) {
            Node::Ref(sym) => {
                let id = At {
                    file: at.file,
                    id: sym,
                };
                if self.w.roles.contains_key(&id) {
                    return self.eval(at, &None);
                }
                self.symbol(id, &None, u32::MAX)
            }
            _ => self.eval(at, &None),
        }
    }

    fn global_member(&self, name: Atom, key: Atom) -> Vals {
        let k = &self.w.k;
        let (n, m) = (self.w.str(name), self.w.str(key));
        match (n, m) {
            ("window" | "self" | "globalThis" | "global" | "top" | "parent", _) => {
                return match self.w.global(key) {
                    Some(g) => self.symbol(g, &None, u32::MAX),
                    None => one(Val::Extern(key)),
                };
            }
            ("document", "location") => return one(Val::Extern(key)),
            ("location", "origin") => return one(Val::Str(smallvec![Part::Origin])),
            ("location", "host" | "hostname") => return one(Val::Str(smallvec![Part::Host])),
            ("location", "pathname") => return one(Val::Str(smallvec![Part::Page])),
            ("location", "protocol") => return one(Val::Str(smallvec![Part::Protocol])),
            ("process.env" | "import.meta.env", _) => return one(Val::Unset),
            // what is neither code nor a client
            (
                "location" | "document" | "navigator" | "localStorage" | "sessionStorage" | "Math"
                | "JSON",
                _,
            ) if key != k.fetch && m != "sendBeacon" && m != "stringify" => {
                return one(Val::Unknown);
            }
            _ => {}
        }
        // an interop's `a` and a module's default are one thing
        let m = if n.ends_with("#default") && matches!(m, "default" | "a") {
            return one(Val::Extern(name));
        } else {
            m
        };
        if n.len() > 120 {
            return one(Val::Unknown);
        }
        one(Val::Extern(self.w.names.get_or_intern(format!("{n}.{m}"))))
    }

    /// `o.key`: the last entry that sets it.
    pub fn lookup(&self, o: &Object, key: Atom) -> Vals {
        if self
            .rewritten
            .is_some_and(|r| r.contains(&(o.site, Some(key))) || r.contains(&(o.site, None)))
        {
            return one(Val::Unknown);
        }
        let mut out = Vals::new();
        for e in o.entries.iter().rev() {
            match e {
                Entry::Member(k, at, env, maybe) if *k == key => {
                    self.eval(*at, env)
                        .into_iter()
                        .for_each(|v| add(&mut out, v));
                    if !maybe {
                        return out;
                    }
                }
                Entry::Known(k, v) if *k == key => {
                    v.iter().for_each(|v| add(&mut out, v.clone()));
                    return out;
                }
                Entry::Getter(k, at, env) if *k == key => {
                    for f in self.eval(*at, env) {
                        if let Val::Func(f, env) = f {
                            self.returned(f, &env)
                                .into_iter()
                                .for_each(|v| add(&mut out, v));
                        }
                    }
                    return out;
                }
                Entry::Spread(vals) => {
                    for v in vals {
                        let got = match v {
                            Val::Object(o) => self.lookup(o, key),
                            Val::Undef | Val::Null | Val::Bool(_) => continue,
                            // it may have the member or not
                            Val::Open(f) => {
                                add(&mut out, Val::Open(*f));
                                continue;
                            }
                            _ => {
                                add(&mut out, Val::Unknown);
                                continue;
                            }
                        };
                        if let [Val::Undef] = got[..] {
                            continue;
                        }
                        let all = vals.len() == 1 && !got.iter().any(|v| matches!(v, Val::Undef));
                        got.into_iter()
                            .filter(|v| !matches!(v, Val::Undef))
                            .for_each(|v| add(&mut out, v));
                        if all {
                            return out;
                        }
                    }
                }
                Entry::Anything => {
                    add(&mut out, Val::Unknown);
                    return out;
                }
                _ => {}
            }
        }
        add(&mut out, Val::Undef);
        out
    }

    /// A member of a class's instances. `None` if it has none of that name.
    fn field(&self, class: At, key: Atom, env: &Env, deep: u32) -> Option<Vals> {
        let s = self.w.script(class);
        let c = &s.classes[class.id as usize];
        let here = |id| At {
            file: class.file,
            id,
        };
        if self.changed.is_some_and(|w| w.contains(&(class, key))) {
            return Some(one(Val::Unknown));
        }
        let mut found: Option<Vals> = None;
        for m in c.members.iter().filter(|m| m.key == key && !m.is_static) {
            if m.kind == PropKind::Getter {
                let mut out = Vals::new();
                if let Node::Fn(f) = s.node(m.value) {
                    self.returned(here(f), env)
                        .into_iter()
                        .for_each(|v| add(&mut out, v));
                }
                return Some(out);
            }
            if m.kind == PropKind::Value {
                found = Some(self.eval(here(m.value), env));
            }
        }
        let bound = |w: &Write| {
            // this.m = this.m.bind(this)
            matches!(s.node(w.value), Node::Call(c, _)
                if matches!(s.node(c), Node::Member(m, b)
                    if b == self.w.k.bind && matches!(s.node(m), Node::Member(_, n) if n == key)))
        };
        // a setter nothing sets
        let idle = |w: &Write| {
            c.members.iter().any(|m| {
                m.kind == PropKind::Setter
                    && matches!(s.node(m.value), Node::Fn(f) if f == w.func)
                    && !self.w.assigned.contains(&m.key)
            })
        };
        let writes: SmallVec<[&Write; 2]> = c
            .fields
            .iter()
            .filter(|(n, w)| *n == Some(key) && !bound(w) && !idle(w))
            .map(|(_, w)| w)
            .collect();
        let empty = |w: &Write| matches!(s.node(w.value), Node::Undef | Node::Null);
        let set: SmallVec<[&Write; 2]> = writes.iter().copied().filter(|w| !empty(w)).collect();
        match set[..] {
            [] if !writes.is_empty() && found.is_none() => found = Some(one(Val::Undef)),
            [] => {}
            [w] => {
                let in_ctor = Some(w.func) == c.ctor;
                let v = self.eval(here(w.value), env);
                found = match found {
                    // an initial value something may replace later
                    Some(old)
                        if !in_ctor && !old.iter().all(|v| matches!(v, Val::Undef | Val::Null)) =>
                    {
                        Some(one(Val::Unknown))
                    }
                    Some(mut old) if w.guard != TOP => {
                        v.into_iter().for_each(|v| add(&mut old, v));
                        Some(old)
                    }
                    _ => Some(v),
                };
            }
            _ => {
                if set.iter().all(|w| Some(w.func) == c.ctor) {
                    let mut out = found.unwrap_or_default();
                    for w in set {
                        if w.guard == TOP {
                            out.clear();
                        }
                        self.eval(here(w.value), env)
                            .into_iter()
                            .for_each(|v| add(&mut out, v));
                    }
                    found = Some(out);
                } else {
                    return Some(one(Val::Unknown));
                }
            }
        }
        for w in &c.merges {
            let mut out = Vals::new();
            for v in self.eval(here(w.value), env) {
                match v {
                    Val::Object(o) => {
                        for v in self.lookup(&o, key) {
                            if matches!(v, Val::Undef) {
                                found
                                    .iter()
                                    .flatten()
                                    .for_each(|v| add(&mut out, v.clone()));
                            } else {
                                add(&mut out, v);
                            }
                        }
                    }
                    Val::Undef | Val::Null => {
                        found
                            .iter()
                            .flatten()
                            .for_each(|v| add(&mut out, v.clone()));
                    }
                    Val::Open(f) => add(&mut out, Val::Open(f)),
                    _ => add(&mut out, Val::Unknown),
                }
            }
            if !out.is_empty() {
                found = Some(out);
            }
        }
        if found.is_none()
            && deep < 12
            && let Some((parent, parent_env)) = self.parent(class, env)
        {
            let env = if env.is_some() {
                env.clone()
            } else {
                parent_env
            };
            return self.field(parent, key, &env, deep + 1);
        }
        found
    }

    /// A member a class leaves to those that extend it.
    fn abstracted(&self, class: At, key: Atom, env: &Env) -> Vals {
        let mut out = Vals::new();
        for &c in self
            .below
            .and_then(|b| b.get(&class))
            .into_iter()
            .flatten()
            .take(MANY)
        {
            self.member(&Val::This(c, env.clone()), key)
                .into_iter()
                .for_each(|v| add(&mut out, v));
        }
        if out.is_empty() {
            out.push(Val::Unknown);
        }
        out
    }

    /// The class one extends.
    pub fn parent(&self, class: At, env: &Env) -> Option<(At, Env)> {
        let p = self.w.script(class).classes[class.id as usize].parent?;
        self.eval(
            At {
                file: class.file,
                id: p,
            },
            env,
        )
        .into_iter()
        .find_map(|v| match v {
            Val::Class(c, e) => Some((c, e)),
            Val::Func(f, e) => self.function_class(f).map(|c| (c, e)),
            _ => None,
        })
    }

    /// The class of a function used as one.
    fn function_class(&self, f: At) -> Option<At> {
        match self.w.func(f).owner {
            Owner::Class(c) if self.w.script(f).classes[c as usize].ctor == Some(f.id) => {
                Some(At {
                    file: f.file,
                    id: c,
                })
            }
            _ => None,
        }
    }

    fn static_member(&self, class: At, key: Atom, env: &Env, deep: u32) -> Vals {
        let s = self.w.script(class);
        for m in &s.classes[class.id as usize].members {
            if m.key == key && m.is_static && m.kind == PropKind::Value {
                return self.eval(
                    At {
                        file: class.file,
                        id: m.value,
                    },
                    env,
                );
            }
        }
        match self.parent(class, env) {
            Some((p, e)) if deep < 12 => self.static_member(p, key, &e, deep + 1),
            _ => one(Val::Unknown),
        }
    }

    // Calls.

    fn param(&self, f: At, i: usize, env: &Env) -> Vals {
        let mut e = env;
        while let Some(fr) = e {
            if fr.func == f {
                return self.argument(&fr.args, i);
            }
            e = &fr.up;
        }
        let bound = self.bound.borrow().clone();
        let mut e = &bound;
        while let Some(fr) = e {
            if fr.func == f {
                // true of this search only: not to be remembered
                self.cuts.set(self.cuts.get() + 1);
                return self.argument(&fr.args, i);
            }
            e = &fr.up;
        }
        // what an array's method calls it with
        if i == 0
            && let Some(&list) = self.w.iterated.get(&f)
            && let [Val::Array(a)] = &self.eval(list, env)[..]
            && !a.is_empty()
        {
            let mut out = Vals::new();
            a.iter().flatten().for_each(|v| add(&mut out, v.clone()));
            return out;
        }
        self.open(f);
        one(Val::Open(f))
    }

    /// The i-th argument of a call, a spread one seen through. `None` past
    /// the last.
    pub fn given(&self, call: At, i: usize, env: &Env) -> Option<Vals> {
        let (Node::Call(_, l) | Node::New(_, l)) = self.w.node(call) else {
            return None;
        };
        let list = self.w.script(call).list(l);
        let spread = list
            .iter()
            .any(|&a| matches!(self.w.script(call).node(a), Node::Spread(_)));
        if i >= list.len() && !spread {
            return None;
        }
        let v = self.argument(
            &Args::Site {
                call,
                env: env.clone(),
                skip: 0,
            },
            i,
        );
        (i < list.len() || !matches!(v[..], [Val::Undef | Val::Unknown])).then_some(v)
    }

    /// Follows a parameter through the calls being read to what was written
    /// for it, and what that is read in.
    pub fn passed(&self, at: At, env: &Env) -> Option<(At, Env)> {
        let (mut at, mut env) = (at, env.clone());
        for _ in 0..8 {
            let s = self.w.script(at);
            let here = |id| At { file: at.file, id };
            match s.node(at.id) {
                Node::Ref(sym) => match s.symbols[sym as usize].writes[..] {
                    [w] => at = here(w.value),
                    _ => return None,
                },
                Node::Param(f, i) => {
                    let mut fr = env.clone();
                    while let Some(f2) = &fr
                        && f2.func != here(f)
                    {
                        fr = f2.up.clone();
                    }
                    let Args::Site {
                        call,
                        env: of,
                        skip,
                    } = &fr.as_ref()?.args
                    else {
                        return None;
                    };
                    let (Node::Call(_, l) | Node::New(_, l)) = self.w.node(*call) else {
                        return None;
                    };
                    let arg = *self.w.script(*call).list(l).get(i as usize + skip)?;
                    at = At {
                        file: call.file,
                        id: arg,
                    };
                    env.clone_from(of);
                }
                _ => return Some((at, env)),
            }
        }
        None
    }

    /// Follows names, imports and exports to where a value was written.
    pub fn trace(&self, at: At) -> At {
        let mut at = at;
        for _ in 0..20 {
            let s = self.w.script(at);
            let next = match self.w.node(at) {
                Node::Ref(sym) => {
                    match (s.imports.get(&sym), &s.symbols[sym as usize].writes[..]) {
                        (Some(i), _) => match (self.w.file(at.file, i.from), i.name) {
                            (Some(f), Some(n)) => self.export_site(f, n, 0),
                            _ => None,
                        },
                        (None, [w]) => Some(At {
                            file: at.file,
                            id: w.value,
                        }),
                        _ => None,
                    }
                }
                Node::Global(name) if self.w.global(name).is_none() => {
                    self.w.undeclared.get(&name).copied().flatten()
                }
                Node::Member(o, key) => match self.eval(
                    At {
                        file: at.file,
                        id: o,
                    },
                    &None,
                )[..]
                {
                    [Val::Module(m)] => {
                        let m = &self.w.modules[m as usize];
                        match m.exports.get(&key).map(|e| &e[..]) {
                            Some([a]) => Some(*a),
                            None if key == self.w.k.default => m.whole,
                            _ => None,
                        }
                    }
                    [Val::Interop(ref m)] if key == self.w.k.a => match **m {
                        Val::Module(m) => {
                            let m = &self.w.modules[m as usize];
                            m.exports
                                .get(&self.w.k.default)
                                .and_then(|e| e.first().copied())
                                .or(m.whole)
                        }
                        _ => None,
                    },
                    [Val::File(f)] => self.export_site(f, key, 0),
                    [Val::Object(ref o)] => o.entries.iter().rev().find_map(|e| match e {
                        Entry::Member(k, at, ..) if *k == key => Some(*at),
                        _ => None,
                    }),
                    _ => None,
                },
                _ => None,
            };
            match next {
                Some(n) if n != at => at = n,
                _ => break,
            }
        }
        at
    }

    fn export_site(&self, file: u32, name: Atom, deep: u32) -> Option<At> {
        let s = &self.w.scripts[file as usize];
        match s.exports.get(&name) {
            Some(Exported::Value(id)) => Some(At { file, id: *id }),
            Some(Exported::From(i)) if deep < 20 => {
                self.export_site(self.w.file(file, i.from)?, i.name?, deep + 1)
            }
            _ => None,
        }
    }

    /// The client a call makes by what it is given, whatever the function
    /// called turns out to be.
    pub fn made(&self, at: At) -> Option<Rc<Client>> {
        let at = self.trace(at);
        let (Node::Call(callee, l) | Node::New(callee, l)) = self.w.node(at) else {
            return None;
        };
        let s = self.w.script(at);
        let list = s.list(l);
        let mut create = false;
        if let Node::Member(o, name) = s.node(callee) {
            if name == self.w.k.url && list.len() == 1 {
                let c = self.made(At {
                    file: at.file,
                    id: o,
                })?;
                let below = self.method(&Val::Client(c), name, list, at, &None)?;
                return match below.into_iter().next()? {
                    Val::Client(c) => Some(c),
                    _ => None,
                };
            }
            create = name == self.w.k.create || name == self.w.k.extend;
        }
        match self.client(at, list, &None, &[], create)? {
            Val::Client(c) => Some(c),
            _ => None,
        }
    }

    fn argument(&self, args: &Args, i: usize) -> Vals {
        match args {
            Args::Given(v) => v.get(i).cloned().unwrap_or_else(|| one(Val::Undef)),
            Args::Site { call, env, skip } => {
                let s = self.w.script(*call);
                let (Node::Call(_, l) | Node::New(_, l)) = s.node(call.id) else {
                    return one(Val::Unknown);
                };
                let list = s.list(l);
                let list = list.get(*skip..).unwrap_or_default();
                if list
                    .iter()
                    .take(i + 1)
                    .any(|&a| matches!(s.node(a), Node::Spread(_)))
                {
                    return match self.arguments(args) {
                        Some(a) => a.get(i).cloned().unwrap_or_else(|| one(Val::Undef)),
                        None => one(Val::Unknown),
                    };
                }
                match list.get(i) {
                    Some(&a) => self.eval(
                        At {
                            file: call.file,
                            id: a,
                        },
                        env,
                    ),
                    None => one(Val::Undef),
                }
            }
        }
    }

    /// All arguments, if a spread does not hide how many there are.
    fn arguments(&self, args: &Args) -> Option<Vec<Vals>> {
        match args {
            Args::Given(v) => Some(v.clone()),
            Args::Site { call, env, skip } => {
                let s = self.w.script(*call);
                let (Node::Call(_, l) | Node::New(_, l)) = s.node(call.id) else {
                    return None;
                };
                let mut out = Vec::new();
                for &a in s.list(l).get(*skip..).unwrap_or_default() {
                    let v = self.eval(
                        At {
                            file: call.file,
                            id: a,
                        },
                        env,
                    );
                    if matches!(s.node(a), Node::Spread(_)) {
                        match &v[..] {
                            [Val::Array(a)] => out.extend(a.iter().cloned()),
                            _ => return None,
                        }
                    } else {
                        out.push(v);
                    }
                }
                Some(out)
            }
        }
    }

    /// What a function returns, read in an environment.
    fn returned(&self, f: At, env: &Env) -> Vals {
        let mut out = Vals::new();
        for &r in &self.w.func(f).returns {
            self.eval(
                At {
                    file: f.file,
                    id: r,
                },
                env,
            )
            .into_iter()
            .for_each(|v| add(&mut out, v));
        }
        if out.is_empty() {
            out.push(Val::Undef);
        }
        out
    }

    /// The frame of a call.
    pub fn frame(&self, func: At, args: Args, this: Option<Val>, up: Env) -> Env {
        let mut depth = 0;
        let mut e = &up;
        while let Some(f) = e {
            depth += 1;
            e = &f.up;
        }
        if depth > 60 {
            return up;
        }
        let class = match self.w.func(func).owner {
            Owner::Class(c) if this.is_some() => Some(At {
                file: func.file,
                id: c,
            }),
            _ => None,
        };
        let up = match &this {
            // the constructors' frames, for what fields were made from
            Some(Val::Instance(i)) if up.is_none() => i.env.clone(),
            _ => up,
        };
        Some(Rc::new(Frame {
            func,
            args,
            this,
            class,
            up,
        }))
    }

    fn apply(&self, f: At, fenv: &Env, args: Args, this: Option<Val>) -> Vals {
        if self.depth.get() + 12 > DEEP || self.calls.get() >= CALLS {
            self.cuts.set(self.cuts.get() + 1);
            return one(Val::Unknown);
        }
        let env = self.frame(f, args, this, fenv.clone());
        self.calls.set(self.calls.get() + 1);
        let v = self.returned(f, &env);
        self.calls.set(self.calls.get() - 1);
        v
    }

    fn call(&self, at: At, callee: At, args: List, env: &Env) -> Vals {
        let k = &self.w.k;
        let s = self.w.script(at);
        let here = |id| At { file: at.file, id };
        let list = s.list(args);
        let arg = |i: usize| list.get(i).map(|&a| self.eval(here(a), env));
        let site = |skip| Args::Site {
            call: at,
            env: env.clone(),
            skip,
        };

        // require(id), and require.n(module)
        if let Some(v) = self.require(at, callee, list, env) {
            return v;
        }
        if let Node::Member(o, name) = s.node(callee.id) {
            let objects = self.eval(here(o), env);
            // an object made text is still told by its members, and is read
            // here, where the parameters of a wrapper are known
            if name == k.stringify
                && matches!(objects[..], [Val::Extern(n)] if self.w.str(n) == "JSON")
                && let Some(v) = arg(0)
                && v.iter().any(|v| matches!(v, Val::Object(_) | Val::Open(_)))
            {
                return one(Val::Json(Rc::new(v)));
            }
            // a client is told by the shape of the call that makes it
            if name == k.create || name == k.extend {
                let made = self.client(at, list, env, &objects, true);
                if let Some(c) = made {
                    return one(c);
                }
            }
            let mut out = Vals::new();
            for v in &objects {
                match self.method(v, name, list, at, env) {
                    Some(r) => r.into_iter().for_each(|v| add(&mut out, v)),
                    None => {
                        for f in self.member_of(here(o), v, name, callee, env) {
                            match f {
                                Val::Func(f, fenv) => {
                                    let this = this_for(v);
                                    self.apply(f, &fenv, site(0), this)
                                        .into_iter()
                                        .for_each(|v| add(&mut out, v));
                                }
                                _ => add(&mut out, Val::Result(at)),
                            }
                        }
                    }
                }
            }
            if out
                .iter()
                .all(|v| matches!(v, Val::Unknown | Val::Result(_) | Val::Undef))
                && let Some(c) = self.client(at, list, env, &objects, false)
            {
                return one(c);
            }
            return out;
        }
        let mut out = Vals::new();
        for f in self.eval(callee, env) {
            match f {
                Val::Func(f, fenv) => {
                    self.apply(f, &fenv, site(0), None)
                        .into_iter()
                        .for_each(|v| add(&mut out, v));
                }
                Val::Interop(m) => {
                    self.member(&Val::Interop(m), k.a)
                        .into_iter()
                        .for_each(|v| add(&mut out, v));
                }
                Val::Extern(name) => {
                    let v = match (self.w.str(name), arg(0)) {
                        (
                            "String" | "Object" | "encodeURIComponent" | "encodeURI" | "decodeURI",
                            Some(v),
                        ) => v,
                        _ => one(Val::Result(at)),
                    };
                    v.into_iter().for_each(|v| add(&mut out, v));
                }
                _ => add(&mut out, Val::Result(at)),
            }
        }
        if out
            .iter()
            .all(|v| matches!(v, Val::Unknown | Val::Result(_) | Val::Undef))
        {
            if let Some(c) = self.client(at, list, env, &[], false) {
                return one(c);
            }
            // a wrapper given a function: what a compiler makes of an async one
            if let [f] = list
                && let Node::Fn(_) = s.node(*f)
            {
                return self.eval(here(*f), env);
            }
        }
        out
    }

    /// `o.name`, seeing what the scripts gave a name.
    fn member_of(&self, o: At, v: &Val, name: Atom, callee: At, env: &Env) -> Vals {
        if let Node::Ref(sym) = self.w.node(o)
            && let Some(v) = self.written(callee, sym, name, env)
        {
            return v;
        }
        self.member(v, name)
    }

    /// Whether a callee is a bundler's require, and what it then gives.
    fn require(&self, at: At, callee: At, list: &[Id], env: &Env) -> Option<Vals> {
        let k = &self.w.k;
        let is_require = |n: At| match self.w.node(n) {
            Node::Ref(sym) => {
                let id = At {
                    file: n.file,
                    id: sym,
                };
                matches!(self.w.roles.get(&id), Some(Role::Require))
                    || !self.w.requires.is_empty()
                        && self.w.script(n).symbols[sym as usize]
                            .writes
                            .iter()
                            .any(|w| {
                                matches!(self.w.script(n).node(w.value), Node::Fn(f)
                                if self.w.requires.contains(&At { file: n.file, id: f }))
                            })
            }
            _ => false,
        };
        let first = At {
            file: at.file,
            id: *list.first()?,
        };
        match self.w.node(callee) {
            Node::Ref(_) if is_require(callee) => {
                let (Node::Num(key) | Node::Str(key)) = self.w.node(first) else {
                    return Some(one(Val::Unknown));
                };
                Some(self.required(at.file, key))
            }
            Node::Global(g) if self.w.str(g) == "require" => {
                let Node::Str(key) = self.w.node(first) else {
                    return Some(one(Val::Unknown));
                };
                Some(self.required(at.file, key))
            }
            Node::Member(o, name) => {
                let o = At {
                    file: at.file,
                    id: o,
                };
                if is_require(o) && (name == k.n || name == k.t) {
                    return Some(
                        self.eval(first, env)
                            .into_iter()
                            .map(|m| {
                                if name == k.n {
                                    Val::Interop(Rc::new(m))
                                } else {
                                    m
                                }
                            })
                            .collect(),
                    );
                }
                // Turbopack's context
                if let Node::Ref(sym) = self.w.node(o)
                    && let Some(Role::Module(_)) = self.w.roles.get(&At {
                        file: at.file,
                        id: sym,
                    })
                    && matches!(self.w.str(name), "i" | "r")
                    && let Node::Num(key) | Node::Str(key) = self.w.node(first)
                {
                    return Some(self.required(at.file, key));
                }
                None
            }
            _ => None,
        }
    }

    fn required(&self, file: u32, key: Atom) -> Vals {
        match self.w.by_key.get(&key).map(|m| &m[..]) {
            Some([m]) => one(Val::Module(*m)),
            // two builds use one id: the one of this script, if it has one
            Some(all) => {
                let own = all.iter().find(|&&m| {
                    self.w.modules[m as usize]
                        .func
                        .is_some_and(|f| f.file == file)
                });
                // or one module, that a bundler put in many chunks
                let own = own.or_else(|| {
                    let of = |m: u32| &self.w.modules[m as usize].exports;
                    let first = of(all[0]);
                    let named = first
                        .keys()
                        .any(|k| self.w.str(*k).len() > 3 && *k != self.w.k.default);
                    let same = |m: u32| {
                        of(m).len() == first.len() && first.keys().all(|k| of(m).contains_key(k))
                    };
                    (named && all.iter().all(|&m| same(m))).then_some(&all[0])
                });
                one(own.map_or(Val::Unknown, |m| Val::Module(*m)))
            }
            None => one(Val::Extern(
                self.w
                    .names
                    .get_or_intern(format!("{}#default", self.w.str(key))),
            )),
        }
    }

    /// Methods of strings, arrays and functions. `None` for any other.
    fn method(&self, v: &Val, name: Atom, list: &[Id], at: At, env: &Env) -> Option<Vals> {
        let k = &self.w.k;
        let here = |id| At { file: at.file, id };
        let arg = |i: usize| list.get(i).map(|&a| self.eval(here(a), env));
        match v {
            Val::Str(t) => {
                if name == k.concat {
                    let mut texts: SmallVec<[Text; 1]> = smallvec![t.clone()];
                    for &a in list {
                        let v = self.eval(here(a), env);
                        texts = cross(k.empty, &texts, &self.texts(&v));
                    }
                    return Some(texts.into_iter().map(Val::Str).collect());
                }
                if name == k.to_string || name == k.trim {
                    return Some(one(v.clone()));
                }
                let whole = |t: &Text| match t[..] {
                    [] => Some(""),
                    [Part::Lit(a)] => Some(self.w.str(a)),
                    _ => None,
                };
                let method = self.w.str(name);
                if matches!(method, "startsWith" | "endsWith" | "includes") {
                    let of = match arg(0).as_deref() {
                        Some([Val::Str(p)]) => whole(p).map(str::to_owned),
                        _ => None,
                    };
                    let Some(p) = of else {
                        return Some(one(Val::Unknown));
                    };
                    // the end that is asked about is enough
                    let end = |part: Option<&Part>, is: fn(&str, &str) -> bool| match part {
                        _ if p.is_empty() => Some(true),
                        None => Some(false),
                        Some(Part::Lit(a)) => {
                            let a = self.w.str(*a);
                            (is(a, &p) || a.len() >= p.len() || t.len() == 1).then(|| is(a, &p))
                        }
                        Some(Part::Origin) if p == "/" => Some(false),
                        _ => None,
                    };
                    let told = match method {
                        "startsWith" => end(t.first(), |a, p| a.starts_with(p)),
                        "endsWith" => end(t.last(), |a, p| a.ends_with(p)),
                        _ => whole(t).map(|t| t.contains(&p)),
                    };
                    return Some(one(told.map_or(Val::Unknown, Val::Bool)));
                }
                if matches!(method, "substring" | "slice" | "substr")
                    && let [from] = *list
                    && let Node::Num(n) = self.w.node(here(from))
                    && let (Ok(n), Some(Part::Lit(a))) = (self.w.str(n).parse::<usize>(), t.first())
                    && let Some(rest) = self.w.str(*a).get(n..)
                {
                    let mut t = t.clone();
                    t[0] = Part::Lit(self.w.names.get_or_intern(rest));
                    return Some(one(Val::Str(t)));
                }
                if name == k.replace || name == k.replace_all {
                    return Some(self.replaced(t, list.first().map(|&a| here(a)), arg(1), env));
                }
                Some(one(Val::Unknown))
            }
            Val::Array(a) => {
                if name == k.join {
                    let sep = match arg(0).as_deref() {
                        None => self.w.names.get_or_intern_static(","),
                        Some([Val::Str(t)]) => match t[..] {
                            [Part::Lit(s)] => s,
                            _ => return Some(one(Val::Unknown)),
                        },
                        _ => return Some(one(Val::Unknown)),
                    };
                    let mut texts: SmallVec<[Text; 1]> = smallvec![Text::new()];
                    for (i, item) in a.iter().enumerate() {
                        if i > 0 {
                            texts.iter_mut().for_each(|t| t.push(Part::Lit(sep)));
                        }
                        texts = cross(k.empty, &texts, &self.texts(item));
                    }
                    return Some(texts.into_iter().map(Val::Str).collect());
                }
                if name == k.filter {
                    return Some(one(v.clone()));
                }
                if name == k.map {
                    let f = arg(0)?;
                    let [Val::Func(f, fenv)] = &f[..] else {
                        return Some(one(Val::Unknown));
                    };
                    let items = a
                        .iter()
                        .map(|i| self.apply(*f, fenv, Args::Given(vec![i.clone()]), None))
                        .collect();
                    return Some(one(Val::Array(Rc::new(items))));
                }
                if name == k.concat {
                    let mut items = (**a).clone();
                    for &x in list {
                        match &self.eval(here(x), env)[..] {
                            [Val::Array(b)] => items.extend(b.iter().cloned()),
                            _ => return Some(one(Val::Unknown)),
                        }
                    }
                    return Some(one(Val::Array(Rc::new(items))));
                }
                Some(one(Val::Unknown))
            }
            Val::Func(f, fenv) => {
                if name == k.bind {
                    return Some(one(v.clone()));
                }
                if name == k.call {
                    let this = arg(0)
                        .and_then(|v| v.into_iter().next())
                        .and_then(|v| this_for(&v));
                    let args = Args::Site {
                        call: at,
                        env: env.clone(),
                        skip: 1,
                    };
                    return Some(self.apply(*f, fenv, args, this));
                }
                None
            }
            Val::Client(c) => {
                // wretch and its like: a client of an address below it
                if name == k.url
                    && let Some(a) = arg(0)
                {
                    let mut out = Vals::new();
                    for t in self.texts(&a) {
                        let base = match &c.base {
                            Base::Known(b) => {
                                let mut b = b.clone();
                                b.extend(t);
                                Base::Known(b)
                            }
                            Base::None => Base::Known(t),
                            Base::Unknown => Base::Unknown,
                        };
                        out.push(Val::Client(Rc::new(Client {
                            base,
                            whole: true,
                            ..(**c).clone()
                        })));
                    }
                    return Some(out);
                }
                Some(one(Val::Result(at)))
            }
            Val::Extern(n) if self.w.str(*n) == "Object" && name == k.assign => {
                let mut entries = Vec::new();
                let mut site = at;
                for (i, &a) in list.iter().enumerate() {
                    let v = self.eval(here(a), env);
                    if i == 0
                        && let [Val::Object(o)] = &v[..]
                    {
                        site = o.site;
                    }
                    entries.push(Entry::Spread(v));
                }
                Some(one(Val::Object(Rc::new(Object { site, entries }))))
            }
            _ => None,
        }
    }

    /// A text with its known pieces that follow each other made one.
    fn merged(&self, t: &Text) -> Text {
        let mut out = Text::new();
        for p in t {
            match (out.last_mut(), p) {
                (Some(Part::Lit(a)), Part::Lit(b)) => {
                    *a = self
                        .w
                        .names
                        .get_or_intern([self.w.str(*a), self.w.str(*b)].concat());
                }
                _ => out.push(*p),
            }
        }
        out
    }

    /// `text.replace(pattern, with)`: read where the pattern is a string found
    /// in one known piece; another leaves the text, or makes it unknown.
    fn replaced(&self, t: &Text, pattern: Option<At>, with: Option<Vals>, env: &Env) -> Vals {
        let Some(pattern) = pattern else {
            return one(Val::Unknown);
        };
        if let Node::Regex(r) = self.w.node(self.trace(pattern)) {
            let with = with.as_deref().and_then(|w| match w {
                [Val::Str(t)] => match t[..] {
                    [] => Some(""),
                    [Part::Lit(a)] => Some(self.w.str(a)),
                    _ => None,
                },
                _ => None,
            });
            // of regular expressions, those that tidy slashes are read; the
            // text stands for the others
            let t = slashes(self.w, t, self.w.str(r), with.unwrap_or("?"));
            return one(Val::Str(t));
        }
        let from = match &self.eval(pattern, env)[..] {
            [Val::Str(p)] => match self.merged(p)[..] {
                [Part::Lit(a)] => a,
                _ => return one(Val::Unknown),
            },
            // a regular expression, mostly trimming slashes: the text stands
            _ => return one(Val::Str(t.clone())),
        };
        let from = self.w.str(from);
        let with = self.texts(&with.unwrap_or_else(|| one(Val::Unknown)));
        let mut out = Vals::new();
        for w in &with {
            let mut made = Text::new();
            let mut done = from.is_empty();
            for p in &self.merged(t) {
                match p {
                    Part::Lit(a) if !done && self.w.str(*a).contains(from) => {
                        done = true;
                        let (l, r) = self.w.str(*a).split_once(from).unwrap_or_default();
                        if !l.is_empty() {
                            made.push(Part::Lit(self.w.names.get_or_intern(l)));
                        }
                        made.extend(w.iter().copied());
                        if !r.is_empty() {
                            made.push(Part::Lit(self.w.names.get_or_intern(r)));
                        }
                    }
                    p => made.push(*p),
                }
            }
            add(&mut out, Val::Str(made));
        }
        out
    }

    /// A client, if a call's arguments give one its base.
    fn client(&self, at: At, list: &[Id], env: &Env, from: &[Val], create: bool) -> Option<Val> {
        let k = &self.w.k;
        let from = match from {
            [Val::Extern(n)] => Some(*n),
            _ => None,
        };
        let make = |base| {
            Some(Val::Client(Rc::new(Client {
                site: at,
                base,
                from,
                whole: false,
            })))
        };
        let Some(&first) = list.first() else {
            return if create { make(Base::None) } else { None };
        };
        let first = At {
            file: at.file,
            id: first,
        };
        for v in self.eval(first, env) {
            match v {
                Val::Object(o) => {
                    let names = [
                        Some(k.base_url),
                        Some(k.base_url2),
                        Some(k.prefix_url),
                        create.then_some(k.prefix),
                    ];
                    let mut unknown = false;
                    for name in names.into_iter().flatten() {
                        let written = has(&o, name);
                        let v = self.lookup(&o, name);
                        match &v[..] {
                            [Val::Undef] => {}
                            [Val::Str(t)] => return make(Base::Known(t.clone())),
                            _ if written => return make(Base::Unknown),
                            [Val::Open(_)] => return make(Base::Unknown),
                            // `{timeout, ...options}`: a call of the function tells
                            _ if create
                                && let Some(open) =
                                    v.iter().find(|v| matches!(v, Val::Open(_))) =>
                            {
                                return Some(open.clone());
                            }
                            _ => unknown = true,
                        }
                    }
                    if unknown {
                        return Some(Val::Unreadable);
                    }
                    if create {
                        return make(Base::None);
                    }
                    return None;
                }
                Val::Str(t) if !create && list.len() <= 2 => {
                    // wretch("/api")
                    let Some(Part::Lit(a)) = t.first() else {
                        return None;
                    };
                    let a = self.w.str(*a);
                    let address = a.starts_with('/') && a.len() > 1 && !a.contains('.')
                        || a.starts_with("http://")
                        || a.starts_with("https://");
                    let plain = !matches!(self.w.node(at), Node::Call(c, _)
                        if matches!(self.w.script(at).node(c), Node::Member(..)));
                    if address && plain {
                        return make(Base::Known(t));
                    }
                    return None;
                }
                Val::Unknown | Val::Extern(_) | Val::Result(_) if create => {
                    return Some(Val::Unreadable);
                }
                Val::Open(f) if create => return Some(Val::Open(f)),
                _ => {}
            }
        }
        None
    }

    /// The instance `new C(other.base, …)` gives a member of: what it makes is
    /// a copy, which says nothing the other does not.
    pub fn copied(&self, at: At, class: At) -> Option<At> {
        let s = self.w.script(at);
        let Node::New(_, args) = s.node(at.id) else {
            return None;
        };
        let made = self.w.script(class);
        let c = &made.classes[class.id as usize];
        let ctor = c.ctor?;
        let params = &made.funcs[ctor as usize].param_syms;
        s.list(args).iter().zip(params).find_map(|(&arg, &sym)| {
            let Node::Member(o, read) = s.node(arg) else {
                return None;
            };
            let same = sym != TOP
                && c.fields.iter().any(|(key, w)| {
                    *key == Some(read)
                        && w.func == ctor
                        && matches!(made.node(w.value), Node::Ref(r) if r == sym)
                });
            same.then_some(At {
                file: at.file,
                id: o,
            })
        })
    }

    fn construct(&self, at: At, callee: At, args: List, env: &Env) -> Vals {
        let list = self.w.script(at).list(args);
        let mut out = Vals::new();
        for c in self.eval(callee, env) {
            let class = match &c {
                Val::Class(c, e) => Some((*c, e.clone())),
                Val::Func(f, e) => self.function_class(*f).map(|c| (c, e.clone())),
                Val::Extern(n) if self.w.str(*n) == "URL" => {
                    let here = |id| At { file: at.file, id };
                    let path = list.first().map_or_default(|&a| self.eval(here(a), env));
                    let base = list.get(1).map(|&a| self.eval(here(a), env));
                    for t in self.texts(&path) {
                        let absolute = matches!(t.first(), Some(Part::Origin))
                            || matches!(t.first(), Some(Part::Lit(a)) if self.w.str(*a).contains("://"));
                        match &base {
                            Some(b) if !absolute => {
                                let rooted = matches!(t.first(), Some(Part::Lit(a)) if self.w.str(*a).starts_with('/'));
                                for b in self.texts(b) {
                                    let mut b = if rooted { self.origin(&b) } else { b };
                                    b.extend(t.iter().copied());
                                    add(&mut out, Val::Str(b));
                                }
                            }
                            _ => add(&mut out, Val::Str(t)),
                        }
                    }
                    continue;
                }
                _ => None,
            };
            match class {
                Some((class, _)) if let Some(from) = self.copied(at, class) => {
                    match self
                        .eval(from, env)
                        .into_iter()
                        .find(|v| matches!(v, Val::Instance(i) if i.class == class))
                    {
                        Some(v) => add(&mut out, v),
                        None => add(&mut out, Val::This(class, env.clone())),
                    }
                }
                Some((class, cenv)) => add(&mut out, self.instance(at, class, &cenv, env)),
                None => match self.client(at, list, env, &[], false) {
                    Some(c) if !matches!(c, Val::Unreadable) => add(&mut out, c),
                    _ => add(&mut out, Val::Result(at)),
                },
            }
        }
        out
    }

    /// Whether an expression is `this`, or a name for it.
    fn is_own(&self, at: At) -> bool {
        let s = self.w.script(at);
        match s.node(at.id) {
            Node::This(_) => true,
            Node::Ref(sym) => {
                matches!(s.symbols[sym as usize].writes[..], [w] if matches!(s.node(w.value), Node::This(_)))
            }
            _ => false,
        }
    }

    /// The path of an address, without its query.
    fn pathname(&self, t: &Text) -> Text {
        let mut out = Text::new();
        for (i, p) in t.iter().enumerate() {
            let Part::Lit(a) = p else {
                if i > 0 || t.len() == 1 {
                    out.push(*p);
                }
                continue;
            };
            let mut s = self.w.str(*a);
            if i == 0
                && let Some(host) = s.find("://")
            {
                s = s[host + 3..].find('/').map_or("", |i| &s[host + 3 + i..]);
            }
            let end = s.find(['?', '#']);
            let s = &s[..end.unwrap_or(s.len())];
            if !s.is_empty() {
                out.push(Part::Lit(self.w.names.get_or_intern(s)));
            }
            if end.is_some() {
                break;
            }
        }
        out
    }

    /// The origin of an address.
    fn origin(&self, t: &Text) -> Text {
        match t.first() {
            Some(Part::Lit(a)) => {
                let s = self.w.str(*a);
                let start = s.find("://").map_or(0, |i| i + 3);
                match s[start..].find('/') {
                    Some(i) => smallvec![Part::Lit(self.w.names.get_or_intern(&s[..start + i]))],
                    None if t.len() == 1 => t.clone(),
                    None => smallvec![Part::Unknown],
                }
            }
            Some(Part::Origin) => smallvec![Part::Origin],
            _ => smallvec![Part::Unknown],
        }
    }

    fn instance(&self, at: At, class: At, cenv: &Env, env: &Env) -> Val {
        // the frames of the constructors, the class's own nearest
        let mut chain: SmallVec<[(At, Env); 3]> = smallvec![(class, cenv.clone())];
        while chain.len() < 10 {
            let (c, e) = chain[chain.len() - 1].clone();
            match self.parent(c, &e) {
                Some(p) if !chain.iter().any(|(c, _)| *c == p.0) => chain.push(p),
                _ => break,
            }
        }
        let mut up = cenv.clone();
        let mut args = Args::Site {
            call: at,
            env: env.clone(),
            skip: 0,
        };
        for (c, _) in &chain {
            let k = &self.w.script(*c).classes[c.id as usize];
            let Some(ctor) = k.ctor else { continue };
            let ctor = At {
                file: c.file,
                id: ctor,
            };
            let next = k.super_call.map(|s| At {
                file: c.file,
                id: s,
            });
            let here = Rc::new(Frame {
                func: ctor,
                args: std::mem::replace(&mut args, Args::Given(Vec::new())),
                this: None,
                class: None,
                up: up.clone(),
            });
            up = Some(here.clone());
            if let Some(s) = next {
                args = Args::Site {
                    call: s,
                    env: up.clone(),
                    skip: 0,
                };
            }
        }
        Val::Instance(Rc::new(Instance {
            class,
            site: at,
            env: up,
        }))
    }

    // Strings.

    /// Values as text.
    pub fn texts(&self, v: &[Val]) -> SmallVec<[Text; 1]> {
        let mut out: SmallVec<[Text; 1]> = SmallVec::new();
        for v in v {
            let t: Text = match v {
                Val::Str(t) => t.clone(),
                Val::Extern(n) if self.w.str(*n) == "location" => smallvec![Part::Origin],
                _ => smallvec![Part::Unknown],
            };
            if !out.contains(&t) {
                out.push(t);
            }
        }
        if out.is_empty() {
            out.push(smallvec![Part::Unknown]);
        }
        out
    }

    /// The identity of a client or of what may be one.
    pub fn identity(&self, v: &Val) -> Option<Identity> {
        Some(match v {
            Val::Client(c) => Identity::Site(c.site),
            Val::Result(at) => Identity::Site(*at),
            Val::Object(o) => Identity::Site(o.site),
            Val::Extern(n) => Identity::Extern(*n),
            Val::Func(f, _) => Identity::Func(*f),
            Val::Class(c, _) => Identity::Class(*c),
            Val::Instance(i) => Identity::Site(i.site),
            Val::Module(m) => Identity::Module(*m),
            _ => return None,
        })
    }
}

/// What a replacement by a regular expression does to the slashes of an
/// address: `/\/+/g` to one, `/\/+$/` to none at the end.
fn slashes(w: &World, t: &Text, pattern: &str, with: &str) -> Text {
    let pattern = pattern
        .replace("[\\/]", "/")
        .replace("[/]", "/")
        .replace("\\/", "/");
    let lit = |s: &str| Part::Lit(w.names.get_or_intern(s));
    let end = |t: &mut Text, all: bool| {
        while let Some(Part::Lit(a)) = t.last() {
            let s = w.str(*a);
            let kept = if all {
                s.trim_end_matches('/')
            } else {
                s.strip_suffix('/').unwrap_or(s)
            };
            let cut = kept.len() < s.len();
            t.pop();
            if !kept.is_empty() {
                t.push(lit(kept));
                break;
            }
            if cut && !all {
                break;
            }
        }
    };
    let start = |t: &mut Text, all: bool| {
        while let Some(Part::Lit(a)) = t.first() {
            let s = w.str(*a);
            let kept = if all {
                s.trim_start_matches('/')
            } else {
                s.strip_prefix('/').unwrap_or(s)
            };
            let cut = kept.len() < s.len();
            t.remove(0);
            if !kept.is_empty() {
                t.insert(0, lit(kept));
                break;
            }
            if cut && !all {
                break;
            }
        }
    };
    let mut out = t.clone();
    match (pattern.as_str(), with) {
        ("/+$" | "/*$", "" | "/") => end(&mut out, true),
        ("/$" | "/?$", "" | "/") => end(&mut out, false),
        ("^/+" | "^/*", "" | "/") => start(&mut out, true),
        ("^/" | "^/?", "" | "/") => start(&mut out, false),
        ("^/+|/+$" | "(^/+|/+$)" | "^/|/$", "") => {
            start(&mut out, pattern.contains('+'));
            end(&mut out, pattern.contains('+'));
            return out;
        }
        (
            "/+" | "//+" | "/{2,}" | "//" | "(/)+" | "(?<!:)/+" | "(?<!:)//+" | "(?<!:)/{2,}",
            "/",
        )
        | ("([^:]/)/+" | "([^:])/+" | "([^:])//+" | "([^:])/{2,}" | "([^:]/)//+", "$1" | "$1/") => {
            let spared = pattern.contains(':');
            let mut last = ' ';
            let mut protocol = false;
            for p in &mut out {
                let Part::Lit(a) = p else {
                    (last, protocol) = (' ', false);
                    continue;
                };
                let mut kept = String::new();
                for c in w.str(*a).chars() {
                    if c == '/' && last == '/' && !(spared && protocol) {
                        continue;
                    }
                    protocol = c == '/' && last == ':';
                    last = c;
                    kept.push(c);
                }
                *p = lit(&kept);
            }
            return out;
        }
        _ => return out,
    }
    if with == "/" {
        // `/\/?$/` to "/": exactly one there
        let there = if pattern.starts_with('^') {
            0
        } else {
            out.len()
        };
        // `/\/+$/` puts one only where there was one
        if pattern.contains(['?', '*']) || out != *t {
            out.insert(there, lit("/"));
        }
    }
    out
}

/// Puts one environment inside another, unless it is already.
pub fn stack(inner: &Env, outer: &Env) -> Env {
    let (Some(f), Some(o)) = (inner, outer) else {
        return inner.clone().or_else(|| outer.clone());
    };
    if Rc::ptr_eq(f, o) {
        return inner.clone();
    }
    Some(Rc::new(Frame {
        up: stack(&f.up, outer),
        ..(**f).clone()
    }))
}

/// Whether an object writes a member of a name itself.
pub fn has(o: &Object, name: Atom) -> bool {
    o.entries.iter().any(|e| match e {
        Entry::Member(k, ..) | Entry::Known(k, _) | Entry::Getter(k, ..) => *k == name,
        Entry::Spread(v) => v
            .iter()
            .any(|v| matches!(v, Val::Object(o) if has(o, name))),
        Entry::Anything => false,
    })
}

/// What a method called on a value sees as `this`.
pub fn this_for(v: &Val) -> Option<Val> {
    match v {
        Val::Instance(_) | Val::This(..) | Val::Object(_) | Val::Class(..) => Some(v.clone()),
        _ => None,
    }
}

fn cross(empty: Atom, a: &[Text], b: &[Text]) -> SmallVec<[Text; 1]> {
    let mut out: SmallVec<[Text; 1]> = SmallVec::new();
    for x in a {
        for y in b {
            if out.len() >= MANY {
                return out;
            }
            let mut t = x.clone();
            for p in y {
                if matches!(p, Part::Lit(a) if *a == empty) {
                    continue;
                }
                if !(matches!(p, Part::Unknown) && matches!(t.last(), Some(Part::Unknown))) {
                    t.push(*p);
                }
            }
            out.push(t);
        }
    }
    out
}
