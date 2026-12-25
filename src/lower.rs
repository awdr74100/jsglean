//! From oxc's syntax tree to [`Script`].

use std::borrow::Cow;

use oxc_allocator::Allocator;
use oxc_ast::ast::{Class as ClassTree, *};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};
use oxc_syntax::operator::{AssignmentOperator, BinaryOperator, LogicalOperator, UnaryOperator};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::ir::{self, *};

/// Reads a script. `None` if it cannot be parsed.
pub fn lower(url: &str, source: &str, names: &Names) -> Option<Script> {
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, source, SourceType::unambiguous()).parse();
    if parsed.fatal_error {
        return None;
    }
    let program = arena.alloc(parsed.program);
    let built = SemanticBuilder::new()
        .with_build_nodes(false)
        .build(program);
    let scoping = built.semantic.into_scoping();
    let size = source.len() / 8;
    let mut symbols = Vec::with_capacity(scoping.symbols_len());
    symbols.resize_with(scoping.symbols_len(), || Symbol {
        func: TOP,
        ..Symbol::default()
    });
    let mut l = Lower {
        scoping: &scoping,
        names,
        func: TOP,
        guard: TOP,
        method: None,
        at: 0,
        out: Script {
            url: url.into(),
            nodes: Vec::with_capacity(size),
            pos: Vec::with_capacity(size),
            lists: Vec::with_capacity(size / 2),
            props: Vec::new(),
            symbols,
            funcs: Vec::new(),
            classes: Vec::new(),
            sites: Vec::new(),
            member_writes: Vec::new(),
            written: FxHashMap::default(),
            imports: FxHashMap::default(),
            exports: FxHashMap::default(),
            stars: Vec::new(),
            globals: Vec::new(),
            is_module: false,
            guards: Vec::new(),
        },
    };
    l.statements(&program.body);
    let mut out = l.out;
    if !out.is_module {
        let root = scoping.root_scope_id();
        out.globals = scoping
            .symbol_ids()
            .filter(|&s| scoping.symbol_scope_id(s) == root)
            .map(|s| {
                (
                    names.get_or_intern(scoping.symbol_name(s)),
                    index(s.index()),
                )
            })
            .collect();
    }
    old_classes(&mut out, names);
    out.nodes.shrink_to_fit();
    out.pos.shrink_to_fit();
    out.lists.shrink_to_fit();
    Some(out)
}

struct Lower<'s> {
    scoping: &'s Scoping,
    names: &'s Names,
    /// The function being read.
    func: Id,
    /// The condition what is read runs under.
    guard: Id,
    at: u32,
    /// The class whose method the function read next is: `this.m = function`.
    method: Option<Id>,
    out: Script,
}

impl Lower<'_> {
    fn atom(&self, s: &str) -> Atom {
        self.names.get_or_intern(s)
    }

    fn text(&self, s: &oxc_str::JSStr) -> Atom {
        self.names.get_or_intern(&*cow(s))
    }

    fn node(&mut self, n: Node) -> Id {
        self.out.nodes.push(n);
        self.out.pos.push(self.at);
        index(self.out.nodes.len() - 1)
    }

    fn list(&mut self, ids: &[Id]) -> List {
        let start = index(self.out.lists.len());
        self.out.lists.extend_from_slice(ids);
        List {
            start,
            len: index(ids.len()),
        }
    }

    fn write(&self, value: Id) -> Write {
        Write {
            value,
            func: self.func,
            pos: self.at,
            guard: self.guard,
        }
    }

    /// Reads what runs only if a condition is true, or false.
    fn when<T>(&mut self, test: Id, holds: bool, f: impl FnOnce(&mut Self) -> T) -> T {
        let outer = self.guard;
        self.guard = index(self.out.guards.len());
        self.out.guards.push(Guard { test, holds, outer });
        let r = f(self);
        self.guard = outer;
        r
    }

    fn maybe<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.when(TOP, true, f)
    }

    /// The function whose `this` is seen here.
    fn this_func(&self) -> Id {
        let mut f = self.func;
        while f != TOP && self.out.funcs[f as usize].arrow {
            f = self.out.funcs[f as usize].parent;
        }
        f
    }

    // Statements.

    fn statements(&mut self, body: &[Statement]) {
        for s in body {
            self.statement(s);
        }
    }

    fn statement(&mut self, s: &Statement) {
        self.at = s.span().start;
        match s {
            Statement::BlockStatement(b) => self.statements(&b.body),
            Statement::ExpressionStatement(e) => {
                self.expr(&e.expression);
            }
            Statement::IfStatement(i) => {
                let test = self.expr(&i.test);
                self.when(test, true, |l| l.statement(&i.consequent));
                if let Some(a) = &i.alternate {
                    self.when(test, false, |l| l.statement(a));
                }
            }
            Statement::ReturnStatement(r) => {
                if let Some(a) = &r.argument {
                    let id = self.expr(a);
                    if self.func != TOP {
                        self.out.funcs[self.func as usize].returns.push(id);
                    }
                }
            }
            Statement::ThrowStatement(t) => {
                self.expr(&t.argument);
            }
            Statement::ForStatement(f) => {
                match &f.init {
                    Some(ForStatementInit::VariableDeclaration(v)) => self.variables(v),
                    Some(e) => {
                        if let Some(e) = e.as_expression() {
                            self.expr(e);
                        }
                    }
                    None => {}
                }
                self.maybe(|l| {
                    if let Some(t) = &f.test {
                        l.expr(t);
                    }
                    if let Some(u) = &f.update {
                        l.expr(u);
                    }
                    l.statement(&f.body);
                });
            }
            Statement::ForInStatement(f) => self.each(&f.left, &f.right, &f.body),
            Statement::ForOfStatement(f) => self.each(&f.left, &f.right, &f.body),
            Statement::WhileStatement(w) => self.maybe(|l| {
                l.expr(&w.test);
                l.statement(&w.body);
            }),
            Statement::DoWhileStatement(w) => {
                self.maybe(|l| l.statement(&w.body));
                self.expr(&w.test);
            }
            Statement::SwitchStatement(s) => {
                self.expr(&s.discriminant);
                self.maybe(|l| {
                    for c in &s.cases {
                        if let Some(t) = &c.test {
                            l.expr(t);
                        }
                        l.statements(&c.consequent);
                    }
                });
            }
            Statement::TryStatement(t) => {
                self.statements(&t.block.body);
                if let Some(h) = &t.handler {
                    if let Some(p) = &h.param {
                        let id = self.node(Node::Opaque);
                        self.bind(&p.pattern, id);
                    }
                    self.maybe(|l| l.statements(&h.body.body));
                }
                if let Some(f) = &t.finalizer {
                    self.statements(&f.body);
                }
            }
            Statement::LabeledStatement(l) => self.statement(&l.body),
            Statement::WithStatement(w) => {
                self.expr(&w.object);
                self.statement(&w.body);
            }
            _ => {
                if let Some(d) = s.as_declaration() {
                    self.declaration(d);
                } else if let Some(m) = s.as_module_declaration() {
                    self.out.is_module = true;
                    self.module(m);
                }
            }
        }
    }

    fn each(&mut self, left: &ForStatementLeft, right: &Expression, body: &Statement) {
        self.expr(right);
        self.maybe(|l| {
            let item = l.node(Node::Opaque);
            match left {
                ForStatementLeft::VariableDeclaration(v) => {
                    for d in &v.declarations {
                        l.bind(&d.id, item);
                    }
                }
                _ => {
                    if let Some(t) = left.as_assignment_target() {
                        l.assign(t, item);
                    }
                }
            }
            l.statement(body);
        });
    }

    fn declaration(&mut self, d: &Declaration) {
        match d {
            Declaration::VariableDeclaration(v) => self.variables(v),
            Declaration::FunctionDeclaration(f) => {
                self.function_declaration(f);
            }
            Declaration::ClassDeclaration(c) => {
                self.class_declaration(c);
            }
            _ => {}
        }
    }

    fn function_declaration(&mut self, f: &Function) -> Id {
        let id = self.function(f, Owner::None);
        if let Some(name) = &f.id {
            let sym = index(name.symbol_id().index());
            // hoisted: written before anything else of its scope
            let w = Write {
                value: id,
                func: self.func,
                pos: 0,
                guard: TOP,
            };
            self.declare(sym, &name.name);
            self.out.symbols[sym as usize].writes.push(w);
        }
        id
    }

    fn class_declaration(&mut self, c: &ClassTree) -> Id {
        let id = self.class(c);
        if let Some(name) = &c.id {
            let sym = index(name.symbol_id().index());
            let w = self.write(id);
            self.declare(sym, &name.name);
            self.out.symbols[sym as usize].writes.push(w);
        }
        id
    }

    fn variables(&mut self, v: &VariableDeclaration) {
        for d in &v.declarations {
            self.at = d.span.start;
            match &d.init {
                Some(e) => {
                    let value = self.expr(e);
                    self.at = d.span.start;
                    self.bind(&d.id, value);
                }
                None => {
                    if let BindingPattern::BindingIdentifier(b) = &d.id {
                        self.declare(index(b.symbol_id().index()), &b.name);
                    }
                }
            }
        }
    }

    fn declare(&mut self, sym: Id, name: &str) {
        let name = self.atom(name);
        let func = self.func;
        let s = &mut self.out.symbols[sym as usize];
        s.name = Some(name);
        s.func = func;
    }

    fn module(&mut self, m: &ModuleDeclaration) {
        match m {
            ModuleDeclaration::ImportDeclaration(i) => {
                let from = self.text(&i.source.value);
                for s in i.specifiers.iter().flatten() {
                    let (local, name) = match s {
                        ImportDeclarationSpecifier::ImportSpecifier(s) => {
                            (&s.local, Some(self.atom(&s.imported.name())))
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                            (&s.local, Some(self.atom("default")))
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (&s.local, None),
                    };
                    let sym = index(local.symbol_id().index());
                    self.declare(sym, &local.name);
                    self.out.imports.insert(sym, Imported { from, name });
                }
            }
            ModuleDeclaration::ExportAllDeclaration(e) => {
                let from = self.text(&e.source.value);
                match &e.exported {
                    Some(n) => {
                        let n = self.atom(&n.name());
                        self.out
                            .exports
                            .insert(n, Exported::From(Imported { from, name: None }));
                    }
                    None => self.out.stars.push(from),
                }
            }
            ModuleDeclaration::ExportDefaultDeclaration(e) => {
                let id = match &e.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        self.function_declaration(f)
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => self.class_declaration(c),
                    d => match d.as_expression() {
                        Some(e) => self.expr(e),
                        None => return,
                    },
                };
                let name = self.atom("default");
                self.out.exports.insert(name, Exported::Value(id));
            }
            ModuleDeclaration::ExportDeclaration(e) => {
                self.declaration(&e.declaration);
                let mut syms = Vec::new();
                match &e.declaration {
                    Declaration::VariableDeclaration(v) => {
                        for d in &v.declarations {
                            bound(&d.id, &mut syms);
                        }
                    }
                    Declaration::FunctionDeclaration(f) => {
                        syms.extend(
                            f.id.as_ref()
                                .map(|i| (index(i.symbol_id().index()), i.name.to_string())),
                        );
                    }
                    Declaration::ClassDeclaration(c) => {
                        syms.extend(
                            c.id.as_ref()
                                .map(|i| (index(i.symbol_id().index()), i.name.to_string())),
                        );
                    }
                    _ => {}
                }
                for (sym, name) in syms {
                    let id = self.node(Node::Ref(sym));
                    let name = self.atom(&name);
                    self.out.exports.insert(name, Exported::Value(id));
                }
            }
            ModuleDeclaration::ExportNamedDeclaration(e) => {
                for s in &e.specifiers {
                    let id = match &s.local {
                        ModuleExportName::IdentifierReference(r) => self.reference(r),
                        _ => continue,
                    };
                    let name = self.atom(&s.exported.name());
                    self.out.exports.insert(name, Exported::Value(id));
                }
            }
            ModuleDeclaration::ExportFromDeclaration(e) => {
                let from = self.text(&e.source.value);
                for s in &e.specifiers {
                    let name = self.atom(&s.exported.name());
                    let local = self.atom(&s.local.name());
                    self.out.exports.insert(
                        name,
                        Exported::From(Imported {
                            from,
                            name: Some(local),
                        }),
                    );
                }
            }
            _ => {}
        }
    }

    // Binding.

    /// Gives a pattern's names their parts of `value`.
    fn bind(&mut self, p: &BindingPattern, value: Id) {
        match p {
            BindingPattern::BindingIdentifier(b) => {
                let sym = index(b.symbol_id().index());
                self.declare(sym, &b.name);
                let w = self.write(value);
                self.out.symbols[sym as usize].writes.push(w);
            }
            BindingPattern::ObjectPattern(o) => {
                for p in &o.properties {
                    let part = self.part(value, &p.key);
                    self.bind(&p.value, part);
                }
                if let Some(r) = &o.rest {
                    self.bind(&r.argument, value);
                }
            }
            BindingPattern::ArrayPattern(a) => {
                for (i, e) in a.elements.iter().enumerate() {
                    if let Some(p) = e.as_binding_pattern() {
                        let part = self.element(value, i);
                        self.bind(p, part);
                    }
                }
                if let Some(r) = &a.rest {
                    let id = self.node(Node::Opaque);
                    self.bind(&r.argument, id);
                }
            }
            BindingPattern::AssignmentPattern(a) => {
                let d = self.maybe(|l| l.expr(&a.right));
                let id = self.node(Node::Default(value, d));
                self.bind(&a.left, id);
            }
        }
    }

    fn part(&mut self, value: Id, key: &PropertyKey) -> Id {
        match self.key(key) {
            Ok(k) => self.node(Node::Member(value, k)),
            Err(k) => self.node(Node::Index(value, k)),
        }
    }

    fn element(&mut self, value: Id, i: usize) -> Id {
        let n = self.atom(&i.to_string());
        let n = self.node(Node::Num(n));
        self.node(Node::Index(value, n))
    }

    /// Gives an assignment's target its value.
    fn assign(&mut self, t: &AssignmentTarget, value: Id) {
        match t {
            AssignmentTarget::AssignmentTargetIdentifier(r) => {
                if let Some(sym) = self.symbol(r) {
                    let w = self.write(value);
                    self.out.symbols[sym as usize].writes.push(w);
                } else {
                    // a global given a value: a member of the global object
                    let window = self.atom("window");
                    let object = self.node(Node::Global(window));
                    let key = Some(self.atom(&r.name));
                    let write = self.write(value);
                    self.out
                        .member_writes
                        .push(MemberWrite { object, key, write });
                }
            }
            AssignmentTarget::ObjectAssignmentTarget(o) => {
                for p in &o.properties {
                    match p {
                        AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
                            let k = self.atom(&p.binding.name);
                            let mut part = self.node(Node::Member(value, k));
                            if let Some(d) = &p.init {
                                let d = self.expr(d);
                                part = self.node(Node::Default(part, d));
                            }
                            if let Some(sym) = self.symbol(&p.binding) {
                                let w = self.write(part);
                                self.out.symbols[sym as usize].writes.push(w);
                            }
                        }
                        AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                            let part = self.part(value, &p.name);
                            self.assign_default(&p.binding, part);
                        }
                    }
                }
                if let Some(r) = &o.rest {
                    self.assign(&r.target, value);
                }
            }
            AssignmentTarget::ArrayAssignmentTarget(a) => {
                for (i, e) in a.elements.iter().enumerate() {
                    if let Some(t) = e.as_assignment_target_maybe_default() {
                        let part = self.element(value, i);
                        self.assign_default(t, part);
                    }
                }
            }
            _ => {
                if let Some(m) = t.as_member_expression() {
                    self.member_write(m, value);
                }
            }
        }
    }

    fn assign_default(&mut self, t: &AssignmentTargetMaybeDefault, value: Id) {
        match t {
            AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
                let init = self.expr(&d.init);
                let id = self.node(Node::Default(value, init));
                self.assign(&d.binding, id);
            }
            _ => {
                if let Some(t) = t.as_assignment_target() {
                    self.assign(t, value);
                }
            }
        }
    }

    fn member_write(&mut self, m: &MemberExpression, value: Id) {
        let at = self.at;
        let (object, key) = match m {
            MemberExpression::StaticMemberExpression(m) => {
                (self.expr(&m.object), Some(self.atom(&m.property.name)))
            }
            MemberExpression::PrivateFieldExpression(m) => {
                (self.expr(&m.object), Some(self.private(&m.field.name)))
            }
            MemberExpression::ComputedMemberExpression(m) => {
                let o = self.expr(&m.object);
                let k = self.expr(&m.expression);
                let k = match self.out.node(k) {
                    Node::Str(a) | Node::Num(a) => Some(a),
                    _ => None,
                };
                (o, k)
            }
        };
        self.at = at;
        let write = self.write(value);
        self.record_write(object, key, write);
    }

    fn record_write(&mut self, object: Id, key: Option<Atom>, write: Write) {
        // var _this = this
        let object = match self.out.node(object) {
            Node::Ref(sym) => match self.out.symbols[sym as usize].writes[..] {
                [w] if matches!(self.out.node(w.value), Node::This(_)) => w.value,
                _ => object,
            },
            _ => object,
        };
        if let Node::This(f) = self.out.node(object)
            && f != TOP
            && let Owner::Class(c) = self.own_class(f)
        {
            self.out.classes[c as usize].fields.push((key, write));
            return;
        }
        let i = index(self.out.member_writes.len());
        self.out
            .member_writes
            .push(MemberWrite { object, key, write });
        if let Node::Ref(sym) = self.out.node(object) {
            self.out.written.entry(sym).or_default().push(i);
        }
    }

    /// The class `this` is of in a function: its own if it is in none, since
    /// a plain function that writes to `this` is a constructor.
    fn own_class(&mut self, f: Id) -> Owner {
        if self.out.funcs[f as usize].owner == Owner::None {
            self.out.classes.push(ir::Class {
                ctor: Some(f),
                ..Default::default()
            });
            self.out.funcs[f as usize].owner = Owner::Class(index(self.out.classes.len()) - 1);
        }
        self.out.funcs[f as usize].owner
    }

    fn private(&self, name: &str) -> Atom {
        self.atom(&format!("#{name}"))
    }

    fn symbol(&self, r: &IdentifierReference) -> Option<Id> {
        let id = r.reference_id.get()?;
        Some(index(self.scoping.get_reference(id).symbol_id()?.index()))
    }

    fn reference(&mut self, r: &IdentifierReference) -> Id {
        let n = match self.symbol(r) {
            Some(s) => Node::Ref(s),
            None if r.name == "undefined" => Node::Undef,
            None if r.name == "arguments" && self.this_func() != TOP => {
                Node::Rest(self.this_func(), 0)
            }
            None => Node::Global(self.atom(&r.name)),
        };
        self.node(n)
    }

    /// A property's name, or the expression that gives it.
    fn key(&mut self, k: &PropertyKey) -> Result<Atom, Id> {
        match k {
            PropertyKey::StaticIdentifier(i) => Ok(self.atom(&i.name)),
            PropertyKey::StaticStringLiteral(s) => Ok(self.text(&s.value)),
            PropertyKey::StaticNumericLiteral(n) => Ok(self.atom(&number(n.value))),
            PropertyKey::PrivateIdentifier(i) => Ok(self.private(&i.name)),
            _ => match k.as_expression() {
                Some(Expression::StringLiteral(s)) => Ok(self.text(&s.value)),
                Some(Expression::NumericLiteral(n)) => Ok(self.atom(&number(n.value))),
                Some(e) => Err(self.expr(e)),
                None => Err(self.node(Node::Opaque)),
            },
        }
    }

    // Expressions.

    fn expr(&mut self, e: &Expression) -> Id {
        let at = e.span().start;
        self.at = at;
        let n = match e {
            Expression::StringLiteral(s) => Node::Str(self.text(&s.value)),
            Expression::NumericLiteral(n) => Node::Num(self.atom(&number(n.value))),
            Expression::BooleanLiteral(b) => Node::Bool(b.value),
            Expression::NullLiteral(_) => Node::Null,
            Expression::RegExpLiteral(r) => Node::Regex(self.atom(&r.regex.pattern.text)),
            Expression::TemplateLiteral(t) => self.template(t),
            Expression::Identifier(r) => return self.reference(r),
            Expression::ThisExpression(_) => Node::This(self.this_func()),
            Expression::Super(_) => Node::Super(self.this_func()),
            Expression::ParenthesizedExpression(p) => return self.expr(&p.expression),
            Expression::AwaitExpression(a) => return self.expr(&a.argument),
            Expression::YieldExpression(y) => match &y.argument {
                Some(a) => return self.expr(a),
                None => Node::Undef,
            },
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::CallExpression(c) => self.call(c),
                c => match c.as_member_expression() {
                    Some(m) => self.member(m),
                    None => Node::Opaque,
                },
            },
            Expression::CallExpression(c) => self.call(c),
            Expression::NewExpression(c) => {
                let callee = self.expr(&c.callee);
                let args = self.arguments(&c.arguments);
                Node::New(callee, args)
            }
            Expression::ArrayExpression(a) => {
                let mut ids: SmallVec<[Id; 8]> = SmallVec::new();
                for e in &a.elements {
                    ids.push(match e {
                        ArrayExpressionElement::SpreadElement(s) => {
                            let v = self.expr(&s.argument);
                            self.node(Node::Spread(v))
                        }
                        e => match e.as_expression() {
                            Some(e) => self.expr(e),
                            None => self.node(Node::Undef),
                        },
                    });
                }
                Node::Array(self.list(&ids))
            }
            Expression::ObjectExpression(o) => return self.object(o),
            Expression::FunctionExpression(f) => {
                let id = self.function(f, Owner::None);
                if let Some(name) = &f.id {
                    let sym = index(name.symbol_id().index());
                    self.declare(sym, &name.name);
                    let w = self.write(id);
                    self.out.symbols[sym as usize].writes.push(w);
                }
                return id;
            }
            Expression::ArrowFunctionExpression(f) => return self.arrow(f),
            Expression::ClassExpression(c) => return self.class_declaration(c),
            Expression::AssignmentExpression(a) => return self.assignment(a),
            Expression::SequenceExpression(s) => {
                let mut last = 0;
                for e in &s.expressions {
                    last = self.expr(e);
                }
                return last;
            }
            Expression::ConditionalExpression(c) => {
                let t = self.expr(&c.test);
                let a = self.when(t, true, |l| l.expr(&c.consequent));
                let b = self.when(t, false, |l| l.expr(&c.alternate));
                Node::Cond(t, a, b)
            }
            Expression::LogicalExpression(b) => {
                let l = self.expr(&b.left);
                let r = match b.operator {
                    LogicalOperator::Or => self.when(l, false, |x| x.expr(&b.right)),
                    LogicalOperator::And => self.when(l, true, |x| x.expr(&b.right)),
                    LogicalOperator::Coalesce => self.maybe(|x| x.expr(&b.right)),
                };
                match b.operator {
                    LogicalOperator::Or => Node::Or(l, r),
                    LogicalOperator::And => Node::And(l, r),
                    LogicalOperator::Coalesce => Node::Nullish(l, r),
                }
            }
            Expression::BinaryExpression(b) => self.binary(b),
            Expression::UnaryExpression(u) => {
                let a = self.expr(&u.argument);
                match u.operator {
                    UnaryOperator::Void => Node::Undef,
                    UnaryOperator::LogicalNot => match self.out.node(a) {
                        // as minifiers write true and false
                        Node::Num(n) => Node::Bool(self.names.resolve(&n) == "0"),
                        _ => Node::Not(a),
                    },
                    UnaryOperator::Delete => {
                        if let Node::Member(o, k) = self.out.node(a) {
                            let v = self.node(Node::Opaque);
                            let w = self.write(v);
                            self.record_write(o, Some(k), w);
                        }
                        Node::Opaque
                    }
                    _ => Node::Opaque,
                }
            }
            Expression::UpdateExpression(u) => {
                if let SimpleAssignmentTarget::AssignmentTargetIdentifier(r) = &u.argument
                    && let Some(s) = self.symbol(r)
                {
                    self.out.symbols[s as usize].opaque = true;
                }
                Node::Opaque
            }
            Expression::ImportExpression(i) => match &i.source {
                Expression::StringLiteral(s) => Node::Import(self.text(&s.value)),
                Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
                    match t.quasis.first().and_then(|q| q.value.cooked.as_ref()) {
                        Some(s) => Node::Import(self.text(s)),
                        None => Node::Opaque,
                    }
                }
                e => {
                    self.expr(e);
                    Node::Opaque
                }
            },
            Expression::TaggedTemplateExpression(t) => {
                self.expr(&t.tag);
                // most tags keep the text: gql`query {…}`
                self.template(&t.quasi)
            }
            Expression::ImportMeta(_) => Node::Global(self.atom("import.meta")),
            Expression::JSXElement(_) | Expression::JSXFragment(_) => Node::Opaque,
            _ => match e.as_member_expression() {
                Some(m) => self.member(m),
                None => Node::Opaque,
            },
        };
        self.at = at;
        let id = self.node(n);
        if matches!(n, Node::Call(..) | Node::New(..)) {
            let site = Site {
                node: id,
                func: self.func,
            };
            self.out.sites.push(site);
            self.after_call(n, site);
        }
        id
    }

    /// Notes what a call may do to the names and objects it is given.
    fn after_call(&mut self, n: Node, site: Site) {
        let (Node::Call(callee, args) | Node::New(callee, args)) = n else {
            return;
        };
        let args: SmallVec<[Id; 8]> = self.out.list(args).into();
        if let Node::Member(o, name) = self.out.node(callee)
            && self.names.resolve(&name) == "assign"
            && matches!(self.out.node(o), Node::Global(g) if self.names.resolve(&g) == "Object")
            && let Some((&target, sources)) = args.split_first()
        {
            for &s in sources {
                let w = self.write(s);
                match self.out.node(target) {
                    Node::This(f) if f != TOP => {
                        if let Owner::Class(c) = self.own_class(f) {
                            self.out.classes[c as usize].merges.push(w);
                        }
                    }
                    Node::Ref(sym) => {
                        let i = index(self.out.member_writes.len());
                        let spread = self.node(Node::Spread(s));
                        let write = Write { value: spread, ..w };
                        self.out.member_writes.push(MemberWrite {
                            object: target,
                            key: None,
                            write,
                        });
                        self.out.written.entry(sym).or_default().push(i);
                    }
                    Node::Member(..) => {
                        let spread = self.node(Node::Spread(s));
                        let write = Write { value: spread, ..w };
                        self.out.member_writes.push(MemberWrite {
                            object: target,
                            key: None,
                            write,
                        });
                    }
                    _ => {}
                }
            }
            return;
        }
        if let Node::Super(f) = self.out.node(callee)
            && f != TOP
            && let Owner::Class(c) = self.out.funcs[f as usize].owner
        {
            self.out.classes[c as usize].super_call = Some(site.node);
        }
    }

    fn template(&mut self, t: &TemplateLiteral) -> Node {
        let mut ids: SmallVec<[Id; 8]> = SmallVec::new();
        for (i, q) in t.quasis.iter().enumerate() {
            let text = q.value.cooked.as_ref().map_or_default(cow);
            if !text.is_empty() {
                let a = self.atom(&text);
                ids.push(self.node(Node::Str(a)));
            }
            if let Some(e) = t.expressions.get(i) {
                ids.push(self.expr(e));
            }
        }
        match ids[..] {
            [] => Node::Str(self.atom("")),
            [one] if t.expressions.is_empty() => self.out.node(one),
            _ => Node::Concat(self.list(&ids)),
        }
    }

    fn binary(&mut self, b: &BinaryExpression) -> Node {
        if b.operator == BinaryOperator::Addition {
            // a long sum is one list, not a tree as deep as it is long
            let mut parts = vec![&b.right];
            let mut left = &b.left;
            while let Expression::BinaryExpression(x) = left
                && x.operator == BinaryOperator::Addition
            {
                parts.push(&x.right);
                left = &x.left;
            }
            parts.push(left);
            let ids: SmallVec<[Id; 8]> = parts.into_iter().rev().map(|e| self.expr(e)).collect();
            return Node::Concat(self.list(&ids));
        }
        // typeof x > "u", as compilers write `typeof x === "undefined"`
        if let (Expression::UnaryExpression(u), Expression::StringLiteral(t)) = (&b.left, &b.right)
            && u.operator == UnaryOperator::Typeof
        {
            use BinaryOperator as Op;
            let undefined = match (b.operator, t.value.as_str().unwrap_or_default()) {
                (Op::GreaterThan, "u") | (Op::StrictEquality | Op::Equality, "undefined") => {
                    Some(true)
                }
                (Op::LessThan, "u") | (Op::StrictInequality | Op::Inequality, "undefined") => {
                    Some(false)
                }
                _ => None,
            };
            if let Some(undefined) = undefined {
                let l = self.expr(&u.argument);
                let r = self.node(Node::Undef);
                let e = Node::Equal(l, r);
                return if undefined {
                    e
                } else {
                    Node::Not(self.node(e))
                };
            }
        }
        let l = self.expr(&b.left);
        let r = self.expr(&b.right);
        match b.operator {
            BinaryOperator::StrictEquality | BinaryOperator::Equality => Node::Equal(l, r),
            BinaryOperator::StrictInequality | BinaryOperator::Inequality => {
                let e = self.node(Node::Equal(l, r));
                Node::Not(e)
            }
            _ => Node::Opaque,
        }
    }

    fn member(&mut self, m: &MemberExpression) -> Node {
        match m {
            MemberExpression::StaticMemberExpression(m) => {
                let o = self.expr(&m.object);
                Node::Member(o, self.atom(&m.property.name))
            }
            MemberExpression::PrivateFieldExpression(m) => {
                let o = self.expr(&m.object);
                Node::Member(o, self.private(&m.field.name))
            }
            MemberExpression::ComputedMemberExpression(m) => {
                let o = self.expr(&m.object);
                let k = self.expr(&m.expression);
                match self.out.node(k) {
                    Node::Str(a) => Node::Member(o, a),
                    _ => Node::Index(o, k),
                }
            }
        }
    }

    fn arguments(&mut self, args: &[Argument]) -> List {
        let mut ids: SmallVec<[Id; 8]> = SmallVec::new();
        for a in args {
            ids.push(match a {
                Argument::SpreadElement(s) => {
                    let v = self.expr(&s.argument);
                    self.node(Node::Spread(v))
                }
                a => match a.as_expression() {
                    Some(e) => self.expr(e),
                    None => self.node(Node::Opaque),
                },
            });
        }
        self.list(&ids)
    }

    fn call(&mut self, c: &CallExpression) -> Node {
        let callee = self.expr(&c.callee);
        let args = self.arguments(&c.arguments);
        Node::Call(callee, args)
    }

    fn assignment(&mut self, a: &AssignmentExpression) -> Id {
        use AssignmentOperator as Op;
        if a.operator == Op::Assign {
            if let AssignmentTarget::StaticMemberExpression(m) = &a.left
                && matches!(m.object, Expression::ThisExpression(_))
                && matches!(a.right, Expression::FunctionExpression(_))
                && self.this_func() != TOP
                && let Owner::Class(c) = self.own_class(self.this_func())
            {
                self.method = Some(c);
            }
            let value = self.expr(&a.right);
            // written once its value is known: `o.url = base + o.url`
            self.at = a.span.end.saturating_sub(1);
            self.assign(&a.left, value);
            return value;
        }
        // x op= y is x = x op y
        let old = match &a.left {
            AssignmentTarget::AssignmentTargetIdentifier(r) => self.reference(r),
            t => match t.as_member_expression() {
                Some(m) => {
                    let n = self.member(m);
                    self.node(n)
                }
                None => self.node(Node::Opaque),
            },
        };
        let right = self.expr(&a.right);
        let n = match a.operator {
            Op::Addition => Node::Concat(self.list(&[old, right])),
            Op::LogicalOr => Node::Or(old, right),
            Op::LogicalNullish => Node::Nullish(old, right),
            Op::LogicalAnd => Node::And(old, right),
            _ => Node::Opaque,
        };
        self.at = a.span.end.saturating_sub(1);
        let value = self.node(n);
        self.assign(&a.left, value);
        value
    }

    fn object(&mut self, o: &ObjectExpression) -> Id {
        let at = self.at;
        // reserved first, so that methods can name the object they are in
        let id = self.node(Node::Opaque);
        let mut props: Vec<Prop> = Vec::with_capacity(o.properties.len());
        let none = self.atom("");
        for p in &o.properties {
            match p {
                ObjectPropertyKind::SpreadProperty(s) => {
                    let value = self.expr(&s.argument);
                    props.push(Prop {
                        key: none,
                        value,
                        kind: PropKind::Spread,
                    });
                }
                ObjectPropertyKind::ObjectProperty(p) => {
                    let key = self.key(&p.key);
                    let value = match &p.value {
                        Expression::FunctionExpression(f) if f.id.is_none() => {
                            self.function(f, Owner::Object(id))
                        }
                        e => self.expr(e),
                    };
                    props.push(self.prop(key, value, PropKind::Value));
                }
                ObjectPropertyKind::MethodProperty(p) => {
                    let key = self.key(&p.key);
                    let value = self.function(&p.value, Owner::Object(id));
                    let kind = match p.kind {
                        ObjectMethodKind::Method => PropKind::Value,
                        ObjectMethodKind::Get => PropKind::Getter,
                        ObjectMethodKind::Set => PropKind::Setter,
                    };
                    props.push(self.prop(key, value, kind));
                }
            }
        }
        let start = index(self.out.props.len());
        let len = index(props.len());
        self.out.props.append(&mut props);
        self.out.nodes[id as usize] = Node::Object(List { start, len });
        self.at = at;
        id
    }

    fn prop(&self, key: Result<Atom, Id>, value: Id, kind: PropKind) -> Prop {
        match key {
            Ok(key) => Prop { key, value, kind },
            Err(k) => Prop {
                key: self.atom(""),
                value,
                kind: PropKind::Computed(k),
            },
        }
    }

    // Functions and classes.

    fn enter(&mut self, owner: Owner, arrow: bool, params: &FormalParameters) -> (Id, Id, u32) {
        let id = index(self.out.funcs.len());
        self.out.funcs.push(Func {
            parent: self.func,
            params: index(params.items.len()),
            returns: SmallVec::new(),
            owner,
            arrow,
            param_syms: SmallVec::new(),
            name: None,
        });
        let saved = (
            id,
            std::mem::replace(&mut self.func, id),
            std::mem::replace(&mut self.guard, TOP),
        );
        for (i, p) in params.items.iter().enumerate() {
            self.at = p.span.start;
            let mut value = self.node(Node::Param(id, index(i)));
            if let Some(d) = &p.initializer {
                let d = self.maybe(|l| l.expr(d));
                value = self.node(Node::Default(value, d));
            }
            let sym = match &p.pattern {
                BindingPattern::BindingIdentifier(b) => index(b.symbol_id().index()),
                _ => TOP,
            };
            self.out.funcs[id as usize].param_syms.push(sym);
            self.bind(&p.pattern, value);
        }
        if let Some(r) = &params.rest {
            let value = self.node(Node::Rest(id, index(params.items.len())));
            self.bind(&r.rest.argument, value);
        }
        saved
    }

    fn leave(&mut self, (id, func, guard): (Id, Id, Id)) -> Id {
        self.func = func;
        self.guard = guard;
        self.node(Node::Fn(id))
    }

    fn function(&mut self, f: &Function, owner: Owner) -> Id {
        let owner = match self.method.take() {
            Some(c) if owner == Owner::None => Owner::Class(c),
            _ => owner,
        };
        let saved = self.enter(owner, false, &f.params);
        if let Some(b) = &f.body {
            self.statements(&b.statements);
        }
        self.out.funcs[saved.0 as usize].name =
            f.id.as_ref().map(|i| self.names.get_or_intern(&*i.name));
        self.leave(saved)
    }

    fn arrow(&mut self, f: &ArrowFunctionExpression) -> Id {
        let saved = self.enter(Owner::None, true, &f.params);
        match &f.body {
            ArrowFunctionBody::FunctionBody(b) => self.statements(&b.statements),
            b => {
                if let Some(e) = b.as_expression() {
                    let id = self.expr(e);
                    self.out.funcs[saved.0 as usize].returns.push(id);
                }
            }
        }
        self.leave(saved)
    }

    fn class(&mut self, c: &ClassTree) -> Id {
        let parent = c.heritage.as_ref().map(|h| self.expr(&h.expression));
        let class = index(self.out.classes.len());
        self.out.classes.push(ir::Class {
            parent,
            ..Default::default()
        });
        for e in &c.body.body {
            match e {
                ClassElement::MethodDefinition(m) => {
                    let key = self.key(&m.key);
                    let value = self.function(&m.value, Owner::Class(class));
                    let Node::Fn(f) = self.out.node(value) else {
                        continue;
                    };
                    if m.kind == MethodDefinitionKind::Constructor {
                        self.out.classes[class as usize].ctor = Some(f);
                        continue;
                    }
                    let kind = match m.kind {
                        MethodDefinitionKind::Get => PropKind::Getter,
                        MethodDefinitionKind::Set => PropKind::Setter,
                        _ => PropKind::Value,
                    };
                    if let Ok(key) = key {
                        self.out.classes[class as usize].members.push(ClassMember {
                            key,
                            value,
                            is_static: m.r#static,
                            kind,
                        });
                    }
                }
                ClassElement::PropertyDefinition(p) => {
                    let key = self.key(&p.key);
                    // an initializer runs as a method would, with its `this`
                    let id = index(self.out.funcs.len());
                    self.out.funcs.push(Func {
                        parent: self.func,
                        params: 0,
                        returns: SmallVec::new(),
                        owner: Owner::Class(class),
                        arrow: false,
                        param_syms: SmallVec::new(),
                        name: None,
                    });
                    let func = std::mem::replace(&mut self.func, id);
                    let guard = std::mem::replace(&mut self.guard, TOP);
                    let value = match &p.value {
                        Some(e) => self.expr(e),
                        None => self.node(Node::Undef),
                    };
                    self.func = func;
                    self.guard = guard;
                    if let Ok(key) = key {
                        self.out.classes[class as usize].members.push(ClassMember {
                            key,
                            value,
                            is_static: p.r#static,
                            kind: PropKind::Value,
                        });
                    }
                }
                ClassElement::StaticBlock(b) => self.statements(&b.body),
                _ => {}
            }
        }
        self.node(Node::Class(class))
    }
}

/// A JavaScript string as text: a lone surrogate has no other form.
fn cow<'a>(s: &oxc_str::JSStr<'a>) -> Cow<'a, str> {
    s.as_str()
        .map_or_else(|| s.display().to_string().into(), Cow::Borrowed)
}

fn number(n: f64) -> String {
    n.to_string()
}

fn bound(p: &BindingPattern, out: &mut Vec<(Id, String)>) {
    match p {
        BindingPattern::BindingIdentifier(b) => {
            out.push((index(b.symbol_id().index()), b.name.to_string()));
        }
        BindingPattern::ObjectPattern(o) => {
            for p in &o.properties {
                bound(&p.value, out);
            }
            if let Some(r) = &o.rest {
                bound(&r.argument, out);
            }
        }
        BindingPattern::ArrayPattern(a) => {
            for e in &a.elements {
                if let Some(p) = e.as_binding_pattern() {
                    bound(p, out);
                }
            }
        }
        BindingPattern::AssignmentPattern(a) => bound(&a.left, out),
    }
}

/// Gives functions used as classes their methods: `F.prototype.m = f`, and
/// the lists of `{key, value}` compilers hand to a helper beside the class.
fn old_classes(s: &mut Script, names: &Names) {
    let prototype = names.get_or_intern_static("prototype");
    let (key, value) = (
        names.get_or_intern_static("key"),
        names.get_or_intern_static("value"),
    );
    let mut found: Vec<(Id, Atom, Id)> = Vec::new();
    for w in &s.member_writes {
        if let (Some(k), Node::Member(o, p)) = (w.key, s.node(w.object))
            && p == prototype
            && let Node::Ref(sym) = s.node(o)
        {
            found.push((sym, k, w.write.value));
        }
        // F.prototype = {m: f}
        if w.key == Some(prototype)
            && let (Node::Ref(sym), Node::Object(l)) = (s.node(w.object), s.node(w.write.value))
        {
            found.extend(
                s.entries(l)
                    .iter()
                    .filter(|p| p.kind == PropKind::Value)
                    .map(|p| (sym, p.key, p.value)),
            );
        }
    }
    for site in &s.sites {
        let Node::Call(_, args) = s.node(site.node) else {
            continue;
        };
        let args = s.list(args);
        if !(2..=4).contains(&args.len()) {
            continue;
        }
        let Node::Ref(sym) = s.node(args[0]) else {
            continue;
        };
        let Node::Array(l) = s.node(args[1]) else {
            continue;
        };
        for &e in s.list(l) {
            let Node::Object(l) = s.node(e) else { break };
            let get = |k| s.entries(l).iter().find(|p| p.key == k).map(|p| p.value);
            let (Some(k), Some(v)) = (get(key), get(value)) else {
                continue;
            };
            if let Node::Str(k) = s.node(k) {
                found.push((sym, k, v));
            }
        }
    }
    for (sym, key, value) in found {
        let writes = &s.symbols[sym as usize].writes;
        let Some(f) = writes.iter().find_map(|w| match s.node(w.value) {
            Node::Fn(f) => Some(f),
            _ => None,
        }) else {
            continue;
        };
        let c = if let Owner::Class(c) = s.funcs[f as usize].owner {
            c
        } else {
            s.classes.push(ir::Class {
                ctor: Some(f),
                ..Default::default()
            });
            s.funcs[f as usize].owner = Owner::Class(index(s.classes.len()) - 1);
            index(s.classes.len()) - 1
        };
        if let Node::Fn(m) = s.node(value) {
            // what the method wrote to `this` it wrote to this class
            if let Owner::Class(own) = s.funcs[m as usize].owner
                && own != c
                && s.classes[own as usize].ctor == Some(m)
            {
                let fields = std::mem::take(&mut s.classes[own as usize].fields);
                s.classes[c as usize].fields.extend(fields);
            }
            s.funcs[m as usize].owner = Owner::Class(c);
        }
        s.classes[c as usize].members.push(ClassMember {
            key,
            value,
            is_static: false,
            kind: PropKind::Value,
        });
    }
}
