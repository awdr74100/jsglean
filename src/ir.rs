//! What is kept of a script once its syntax tree is gone.
//!
//! Every expression becomes one small [`Node`] in a flat vector, and refers to
//! others by index. Names are resolved to symbols while the tree is at hand,
//! and destructuring is written out as member reads, so evaluation has few
//! forms to know.

use lasso::{Spur, ThreadedRodeo};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

/// An interned string: names compare as integers.
pub type Atom = Spur;
/// The interner all scripts share.
pub type Names = ThreadedRodeo<Spur, ahash::RandomState>;
/// An index into a script's nodes, functions, classes or symbols.
pub type Id = u32;
/// No function: the top level of a script.
pub const TOP: Id = u32::MAX;

/// A position as an index.
///
/// # Panics
///
/// Past 4 GB of script, which no parse gets to: positions in a script are 32
/// bits wide too.
#[must_use]
#[expect(clippy::expect_used, reason = "a wrong index would be a wrong route")]
pub fn index(n: usize) -> Id {
    Id::try_from(n).expect("a script is under 4 GB")
}

/// Something in one of the scripts.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct At {
    /// The script's index.
    pub file: u32,
    /// The index within it.
    pub id: Id,
}

/// A run of entries in [`Script::lists`] or [`Script::props`].
#[derive(Clone, Copy, Debug)]
pub struct List {
    /// First entry.
    pub start: u32,
    /// Number of entries.
    pub len: u32,
}

/// An expression.
#[derive(Clone, Copy, Debug)]
pub enum Node {
    /// Nothing that can be read.
    Opaque,
    Undef,
    Null,
    Bool(bool),
    Num(Atom),
    Str(Atom),
    /// A regular expression's pattern.
    Regex(Atom),
    /// A template or a sum: its parts, in order.
    Concat(List),
    Or(Id, Id),
    And(Id, Id),
    Nullish(Id, Id),
    Cond(Id, Id, Id),
    Not(Id),
    Equal(Id, Id),
    /// A name bound in the script.
    Ref(Id),
    /// A name bound nowhere in it.
    Global(Atom),
    Member(Id, Atom),
    Index(Id, Id),
    Call(Id, List),
    New(Id, List),
    /// Entries in [`Script::props`].
    Object(List),
    Array(List),
    Fn(Id),
    Class(Id),
    /// `this` of a function that is no arrow.
    This(Id),
    /// `super`, in a function that is no arrow.
    Super(Id),
    Spread(Id),
    /// A function's parameter, by position.
    Param(Id, u32),
    /// The parameters from a position on.
    Rest(Id, u32),
    /// The first, or the second where the first is undefined.
    Default(Id, Id),
    /// `import("…")`.
    Import(Atom),
}

const _: () = assert!(size_of::<Node>() == 16);

/// What an object's entry is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PropKind {
    Value,
    Getter,
    Setter,
    /// A computed key; `key` is meaningless.
    Computed(Id),
    /// `...value`.
    Spread,
}

/// An entry of an object literal.
#[derive(Clone, Copy, Debug)]
pub struct Prop {
    pub key: Atom,
    pub value: Id,
    pub kind: PropKind,
}

/// A condition code runs under, within another.
#[derive(Clone, Copy, Debug)]
pub struct Guard {
    /// What is tested; `TOP` where that says nothing: a loop, a `catch`.
    pub test: Id,
    /// What it has to be.
    pub holds: bool,
    /// The condition around this one, or `TOP`.
    pub outer: Id,
}

/// A value given to a name or a member.
#[derive(Clone, Copy, Debug)]
pub struct Write {
    pub value: Id,
    /// The function it is written in.
    pub func: Id,
    pub pos: u32,
    /// The condition it is written under; `TOP` where there is none.
    pub guard: Id,
}

/// `object.key = value`.
#[derive(Clone, Copy, Debug)]
pub struct MemberWrite {
    pub object: Id,
    /// `None` for a key worked out at run time.
    pub key: Option<Atom>,
    pub write: Write,
}

/// A name's declaration and what is known of its values.
#[derive(Default, Debug)]
pub struct Symbol {
    pub name: Option<Atom>,
    /// The function it belongs to.
    pub func: Id,
    pub writes: SmallVec<[Write; 1]>,
    /// Bound by a loop, a catch or something else not read.
    pub opaque: bool,
}

/// What `this` is in a function called without one that is known.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Owner {
    None,
    Class(Id),
    /// The object literal a method is written in.
    Object(Id),
}

/// A function.
#[derive(Debug)]
pub struct Func {
    /// The function it is written in, or [`TOP`].
    pub parent: Id,
    pub params: u32,
    /// Its body returns these.
    pub returns: SmallVec<[Id; 1]>,
    pub owner: Owner,
    pub arrow: bool,
    /// Symbols of its parameters that are plain names.
    pub param_syms: SmallVec<[Id; 3]>,
    pub name: Option<Atom>,
}

/// A class member.
#[derive(Clone, Copy, Debug)]
pub struct ClassMember {
    pub key: Atom,
    pub value: Id,
    pub is_static: bool,
    pub kind: PropKind,
}

/// A class, or a function used as one.
#[derive(Default, Debug)]
pub struct Class {
    pub ctor: Option<Id>,
    pub parent: Option<Id>,
    pub members: Vec<ClassMember>,
    /// `this.key = value` in the constructor and the methods.
    pub fields: Vec<(Option<Atom>, Write)>,
    /// `Object.assign(this, value)`.
    pub merges: Vec<Write>,
    pub super_call: Option<Id>,
}

/// A call or a construction, and the function it is made in.
#[derive(Clone, Copy, Debug)]
pub struct Site {
    pub node: Id,
    pub func: Id,
}

/// An import of a name: what a symbol stands for in another module.
#[derive(Clone, Copy, Debug)]
pub struct Imported {
    pub from: Atom,
    /// `None` for the whole module.
    pub name: Option<Atom>,
}

/// An export.
#[derive(Clone, Copy, Debug)]
pub enum Exported {
    Value(Id),
    From(Imported),
}

/// A script, read.
#[derive(Debug)]
pub struct Script {
    pub url: Box<str>,
    pub nodes: Vec<Node>,
    /// Where each node starts in the source.
    pub pos: Vec<u32>,
    pub lists: Vec<Id>,
    pub props: Vec<Prop>,
    pub symbols: Vec<Symbol>,
    pub funcs: Vec<Func>,
    pub classes: Vec<Class>,
    pub sites: Vec<Site>,
    pub member_writes: Vec<MemberWrite>,
    /// Writes to members of a name, by symbol: indexes of `member_writes`.
    pub written: FxHashMap<Id, SmallVec<[u32; 2]>>,
    pub imports: FxHashMap<Id, Imported>,
    pub exports: FxHashMap<Atom, Exported>,
    pub stars: Vec<Atom>,
    /// Names at the top of a script that is no module, visible to others.
    pub globals: Vec<(Atom, Id)>,
    pub is_module: bool,
    pub guards: Vec<Guard>,
}

impl Script {
    /// The entries of a list.
    pub fn list(&self, l: List) -> &[Id] {
        &self.lists[l.start as usize..(l.start + l.len) as usize]
    }

    /// The entries of an object.
    pub fn entries(&self, l: List) -> &[Prop] {
        &self.props[l.start as usize..(l.start + l.len) as usize]
    }

    /// The node at an index.
    pub fn node(&self, id: Id) -> Node {
        self.nodes[id as usize]
    }
}
