//! What the checks read from source text: items, `// drv:` markers and the
//! facts of a function body. Everything here is syntax. Types are matched by
//! name, so an alias or a generic parameter hides a type from the checks.

use std::collections::{HashMap, HashSet};

use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, BinOp, Block, Expr, FnArg, Item, Macro, Member, Pat, Signature, Type};

/// The first line of an item including its attributes, the line that names
/// it and its last line.
#[derive(Clone, Copy)]
pub struct Lines {
    pub start: usize,
    pub name: usize,
    pub end: usize,
}

pub struct Func<'a> {
    pub file: usize,
    pub name: String,
    /// The self type of the surrounding `impl` or `trait`.
    pub owner: Option<String>,
    pub in_trait_impl: bool,
    pub sig: &'a Signature,
    pub body: &'a Block,
    pub attrs: &'a [Attribute],
    pub lines: Lines,
}

impl Func<'_> {
    pub fn display(&self) -> String {
        match &self.owner {
            Some(owner) => format!("{owner}::{}", self.name),
            None => self.name.clone(),
        }
    }
}

pub struct TypeDef<'a> {
    pub file: usize,
    pub name: String,
    pub attrs: &'a [Attribute],
    pub fields: Vec<(String, &'a Type)>,
    /// The type of everything the type stores: fields with or without a
    /// name, and those of an enum's variants.
    pub holds: Vec<&'a Type>,
    pub lines: Lines,
}

#[derive(Default)]
pub struct Items<'a> {
    pub funcs: Vec<Func<'a>>,
    pub types: Vec<TypeDef<'a>>,
    /// Names declared with `type`. An alias hides what it names, so it is
    /// never taken for a source or a memo's output.
    pub aliases: HashSet<String>,
    /// Types with a hand-written `impl drv::ToStatic`.
    pub to_static: HashSet<String>,
    /// Every name inside a macro used as an item, which may declare types
    /// this reader cannot see.
    pub macro_names: HashSet<String>,
}

/// Collect the functions and types of one file, skipping test code.
pub fn walk<'a>(file: usize, items: &'a [Item], out: &mut Items<'a>) {
    for item in items {
        match item {
            Item::Fn(f) if !is_test(&f.attrs) => out.funcs.push(Func {
                file,
                name: f.sig.ident.to_string(),
                owner: None,
                in_trait_impl: false,
                sig: &f.sig,
                body: &f.block,
                attrs: &f.attrs,
                lines: lines(f, &f.sig.ident),
            }),
            Item::Impl(i) if !is_test(&i.attrs) => {
                let owner = head(&i.self_ty);
                let implements = |name: &str| {
                    let path = i.trait_.as_ref().map(|(_, path, _)| path);
                    path.and_then(|path| path.segments.last())
                        .is_some_and(|segment| segment.ident == name)
                };
                if implements("ToStatic") {
                    out.to_static.extend(owner.clone());
                }
                for member in &i.items {
                    let syn::ImplItem::Fn(f) = member else {
                        continue;
                    };
                    if is_test(&f.attrs) {
                        continue;
                    }
                    out.funcs.push(Func {
                        file,
                        name: f.sig.ident.to_string(),
                        owner: owner.clone(),
                        in_trait_impl: i.trait_.is_some(),
                        sig: &f.sig,
                        body: &f.block,
                        attrs: &f.attrs,
                        lines: lines(f, &f.sig.ident),
                    });
                }
            }
            Item::Trait(t) if !is_test(&t.attrs) => {
                for member in &t.items {
                    let syn::TraitItem::Fn(f) = member else {
                        continue;
                    };
                    let Some(body) = &f.default else { continue };
                    out.funcs.push(Func {
                        file,
                        name: f.sig.ident.to_string(),
                        owner: Some(t.ident.to_string()),
                        in_trait_impl: false,
                        sig: &f.sig,
                        body,
                        attrs: &f.attrs,
                        lines: lines(f, &f.sig.ident),
                    });
                }
            }
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    walk(file, items, out);
                }
            }
            Item::Struct(s) if !is_test(&s.attrs) => out.types.push(TypeDef {
                file,
                name: s.ident.to_string(),
                attrs: &s.attrs,
                fields: (s.fields.iter())
                    .filter_map(|f| Some((f.ident.as_ref()?.to_string(), &f.ty)))
                    .collect(),
                holds: s.fields.iter().map(|f| &f.ty).collect(),
                lines: lines(s, &s.ident),
            }),
            Item::Enum(e) if !is_test(&e.attrs) => out.types.push(TypeDef {
                file,
                name: e.ident.to_string(),
                attrs: &e.attrs,
                fields: Vec::new(),
                holds: (e.variants.iter())
                    .flat_map(|variant| variant.fields.iter().map(|f| &f.ty))
                    .collect(),
                lines: lines(e, &e.ident),
            }),
            Item::Macro(item) => names(item.mac.tokens.clone(), &mut out.macro_names),
            Item::Type(alias) => {
                out.aliases.insert(alias.ident.to_string());
            }
            _ => {}
        }
    }
}

fn names(tokens: proc_macro2::TokenStream, out: &mut HashSet<String>) {
    for token in tokens {
        match token {
            proc_macro2::TokenTree::Ident(name) => {
                out.insert(name.to_string());
            }
            proc_macro2::TokenTree::Group(group) => names(group.stream(), out),
            _ => {}
        }
    }
}

fn is_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let path = attr.path();
        if path.segments.last().is_some_and(|s| s.ident == "test") {
            return true;
        }
        match &attr.meta {
            syn::Meta::List(list) if path.is_ident("cfg") => {
                let tokens = list.tokens.to_string();
                tokens.contains("test") && !tokens.contains("not")
            }
            _ => false,
        }
    })
}

fn lines(item: &impl Spanned, name: &syn::Ident) -> Lines {
    let span = item.span();
    Lines {
        start: span.start().line,
        name: name.span().start().line,
        end: span.end().line,
    }
}

/// The name of a type with references and paths stripped: `&'a mut a::B<C>`
/// is `B`.
pub fn head(ty: &Type) -> Option<String> {
    match ty {
        Type::Reference(r) => head(&r.elem),
        Type::Paren(p) => head(&p.elem),
        Type::Group(g) => head(&g.elem),
        Type::Path(p) => Some(p.path.segments.last()?.ident.to_string()),
        _ => None,
    }
}

/// The name of a type that takes no type arguments: `&Model` is `Model`,
/// while `&Map<Run>` could be either type and is neither.
pub fn plain_head(ty: &Type) -> Option<String> {
    match ty {
        Type::Reference(r) => plain_head(&r.elem),
        Type::Paren(p) => plain_head(&p.elem),
        Type::Group(g) => plain_head(&g.elem),
        Type::Path(p) => {
            let segment = p.path.segments.last()?;
            let generic = match &segment.arguments {
                syn::PathArguments::None => false,
                syn::PathArguments::AngleBracketed(a) => {
                    (a.args.iter()).any(|arg| !matches!(arg, syn::GenericArgument::Lifetime(_)))
                }
                syn::PathArguments::Parenthesized(_) => true,
            };
            (!generic).then(|| segment.ident.to_string())
        }
        _ => None,
    }
}

/// Whether an attribute names `path`, alone or as its last segment.
pub fn has_attr(attrs: &[Attribute], name: &str) -> bool {
    (attrs.iter()).any(|attr| attr.path().segments.last().is_some_and(|s| s.ident == name))
}

pub fn derives(attrs: &[Attribute], name: &str) -> bool {
    let mut found = false;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        let _ = attr.parse_nested_meta(|meta| {
            found |= meta.path.segments.last().is_some_and(|s| s.ident == name);
            Ok(())
        });
    }
    found
}

/// `self` and how a method takes it.
pub fn receiver(sig: &Signature) -> Option<&syn::Receiver> {
    sig.inputs.iter().find_map(|arg| match arg {
        FnArg::Receiver(r) => Some(r),
        FnArg::Typed(_) => None,
    })
}

/// The named parameters of a function with their types.
pub fn params(sig: &Signature) -> impl Iterator<Item = (String, &Type)> {
    sig.inputs.iter().filter_map(|arg| match arg {
        FnArg::Typed(typed) => match &*typed.pat {
            Pat::Ident(ident) => Some((ident.ident.to_string(), &*typed.ty)),
            _ => None,
        },
        FnArg::Receiver(_) => None,
    })
}

pub fn is_mut_ref(ty: &Type) -> bool {
    matches!(ty, Type::Reference(r) if r.mutability.is_some())
}

pub fn is_shared_ref(ty: &Type) -> bool {
    matches!(ty, Type::Reference(r) if r.mutability.is_none())
}

/// Every application type a type mentions: `Option<Vec<Tile>>` names `Tile`.
/// Standard containers and generic parameters are not application types.
/// `[T; N]` or a reference to one: a collection whose size the code fixes.
pub fn is_array(ty: &Type) -> bool {
    match ty {
        Type::Array(_) => true,
        Type::Reference(reference) => is_array(&reference.elem),
        _ => false,
    }
}

pub fn named_types(ty: &Type) -> Vec<String> {
    struct Names(Vec<String>);
    impl<'ast> Visit<'ast> for Names {
        fn visit_type_path(&mut self, path: &'ast syn::TypePath) {
            if let Some(segment) = path.path.segments.last() {
                let name = segment.ident.to_string();
                // `Map<Tile>` names `Tile`: a generic type is a container.
                let container = matches!(&segment.arguments, syn::PathArguments::AngleBracketed(a)
                    if a.args.iter().any(|arg| matches!(arg, syn::GenericArgument::Type(_))));
                if is_application_type(&name) && !container {
                    self.0.push(name);
                }
            }
            visit::visit_type_path(self, path);
        }
    }
    let mut names = Names(Vec::new());
    names.visit_type(ty);
    names.0
}

pub fn is_application_type(name: &str) -> bool {
    const STANDARD: &[&str] = &[
        "Option",
        "Result",
        "Vec",
        "Box",
        "Arc",
        "Rc",
        "Cow",
        "String",
        "Self",
        "HashMap",
        "HashSet",
        "BTreeMap",
        "BTreeSet",
        "VecDeque",
        "Vector",
        "OrdMap",
        "OrdSet",
        "Cell",
        "RefCell",
        "Mutex",
        "RwLock",
        "Sender",
        "Receiver",
        "Duration",
        "Instant",
        "SystemTime",
        "Path",
        "PathBuf",
        "PhantomData",
        "Iterator",
        "IntoIterator",
        "Fn",
        "FnMut",
        "FnOnce",
    ];
    name.len() > 1 && name.starts_with(char::is_uppercase) && !STANDARD.contains(&name)
}

#[derive(Debug, PartialEq, Eq)]
pub enum MarkerKind {
    Source,
    Ingest,
    Execute,
    Allow { rule: String, reason: String },
    Invalid(String),
}

pub struct Marker {
    pub line: usize,
    /// The first line of code the marker applies to.
    pub target: usize,
    pub kind: MarkerKind,
}

/// Read the `// drv:` comments of a file. A marker alone on its line applies
/// to the next line of code. A marker after code applies to its own line.
pub fn markers(text: &str, ast: &syn::File) -> Vec<Marker> {
    /// The string literals and doc comments of a file, as line and column
    /// ranges. A marker quoted inside one is not a marker.
    struct Quoted(Vec<((usize, usize), (usize, usize))>);
    impl<'ast> Visit<'ast> for Quoted {
        fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
            let (start, end) = (lit.span().start(), lit.span().end());
            self.0
                .push(((start.line, start.column), (end.line, end.column)));
        }
    }
    let mut quoted = Quoted(Vec::new());
    quoted.visit_file(ast);

    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let Some(at) = line.find("// drv:") else {
            continue;
        };
        let before = line[..at].trim();
        let column = line[..at].chars().count();
        let inside = |(start, end): &((usize, usize), (usize, usize))| {
            (*start..*end).contains(&(index + 1, column))
        };
        if quoted.0.iter().any(inside) {
            continue;
        }
        let target = if before.is_empty() {
            let rest = lines[index + 1..].iter();
            let comments = rest.take_while(|l| l.trim().is_empty() || l.trim().starts_with("//"));
            index + 1 + comments.count()
        } else {
            index
        };
        found.push(Marker {
            line: index + 1,
            target: target + 1,
            kind: marker_kind(line[at + "// drv:".len()..].trim()),
        });
    }
    found
}

fn marker_kind(text: &str) -> MarkerKind {
    match text {
        "source" => MarkerKind::Source,
        "ingest" => MarkerKind::Ingest,
        "execute" => MarkerKind::Execute,
        _ => match text
            .strip_prefix("allow(")
            .and_then(|rest| rest.split_once(')'))
        {
            Some((rule, reason)) => MarkerKind::Allow {
                rule: rule.trim().to_owned(),
                reason: reason.trim().to_owned(),
            },
            None => MarkerKind::Invalid(text.to_owned()),
        },
    }
}

/// Methods that borrow or copy a value without deriving anything from it.
pub const BORROWS: &[&str] = &[
    "as_str",
    "as_ref",
    "as_deref",
    "as_slice",
    "as_path",
    "borrow",
    "clone",
    "copied",
    "cloned",
    "get",
    "is_some",
    "is_none",
    "contains",
    "contains_key",
];

/// Where a value comes from and whether producing it took work.
#[derive(Clone)]
pub struct Value {
    /// The field or local the value is given to.
    pub name: String,
    /// The variable the value starts from, and the first field read from
    /// it: `m` and `runs` for `&m.runs[key].context`.
    pub origin: Option<(String, Option<String>)>,
    /// Whether the value is taken by reference: `&m.runs`.
    pub borrowed: bool,
    /// What the value computes, when it is more than a borrow.
    pub computes: Option<String>,
}

pub struct Literal {
    pub ty: String,
    pub loc: Loc,
    pub fields: Vec<Value>,
}

/// The struct literals of a function body and the locals they may use.
#[derive(Default)]
pub struct Construction {
    pub literals: Vec<Literal>,
    locals: HashMap<String, Value>,
}

impl Construction {
    /// Follow a value through `let` bindings to the parameter it starts
    /// from. Report whether it was borrowed and the first computation on the
    /// way.
    pub fn trace<'a>(&'a self, value: &'a Value) -> Trace<'a> {
        let mut trace = Trace {
            origin: None,
            borrowed: value.borrowed,
            computes: value.computes.as_deref(),
        };
        let mut current = value;
        for _ in 0..8 {
            let Some(origin) = &current.origin else {
                return trace;
            };
            let Some(local) = self.locals.get(&origin.0) else {
                trace.origin = Some(origin);
                return trace;
            };
            trace.borrowed |= local.borrowed;
            trace.computes = trace.computes.or(local.computes.as_deref());
            current = local;
        }
        trace
    }
}

pub struct Trace<'a> {
    pub origin: Option<&'a (String, Option<String>)>,
    pub borrowed: bool,
    pub computes: Option<&'a str>,
}

/// `projecting` names the methods that only select and borrow, such as a
/// getter. Calling one computes nothing.
pub fn construction(body: &Block, projecting: &HashSet<String>) -> Construction {
    struct Build<'p>(Construction, &'p HashSet<String>);
    impl<'ast> Visit<'ast> for Build<'_> {
        fn visit_expr_struct(&mut self, literal: &'ast syn::ExprStruct) {
            let name = |member: &Member| match member {
                Member::Named(name) => name.to_string(),
                Member::Unnamed(index) => index.index.to_string(),
            };
            if let Some(segment) = literal.path.segments.last() {
                self.0.literals.push(Literal {
                    ty: segment.ident.to_string(),
                    loc: loc(literal),
                    fields: (literal.fields.iter())
                        .map(|field| value(name(&field.member), &field.expr, self.1))
                        .collect(),
                });
            }
            visit::visit_expr_struct(self, literal);
        }

        /// `RunsInput::new(a, b)` builds an input from its arguments, as a
        /// literal does from its fields.
        fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
            if let Expr::Path(callee) = &*call.func {
                let mut segments = callee.path.segments.iter().rev();
                let ty = segments.nth(1).map(|segment| segment.ident.to_string());
                if let Some(ty) = ty.filter(|ty| ty.starts_with(char::is_uppercase)) {
                    let argument =
                        |(index, arg)| value(format!("argument {}", index + 1), arg, self.1);
                    self.0.literals.push(Literal {
                        ty,
                        loc: loc(call),
                        fields: call.args.iter().enumerate().map(argument).collect(),
                    });
                }
            }
            visit::visit_expr_call(self, call);
        }

        fn visit_local(&mut self, local: &'ast syn::Local) {
            struct Names(Vec<String>);
            impl<'ast> Visit<'ast> for Names {
                fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
                    self.0.push(pat.ident.to_string());
                }
            }
            if let Some(init) = &local.init {
                let mut names = Names(Vec::new());
                names.visit_pat(&local.pat);
                for name in names.0 {
                    let value = value(name.clone(), &init.expr, self.1);
                    self.0.locals.insert(name, value);
                }
            }
            visit::visit_local(self, local);
        }
    }
    let mut build = Build(Construction::default(), projecting);
    build.visit_block(body);
    build.0
}

/// Whether a function body is one expression that only selects and borrows.
pub fn projects(body: &Block, projecting: &HashSet<String>) -> bool {
    match body.stmts.as_slice() {
        [syn::Stmt::Expr(expr, None)] => computes(expr, projecting).is_none(),
        _ => false,
    }
}

fn value(name: String, expr: &Expr, projecting: &HashSet<String>) -> Value {
    let mut member = None;
    let mut current = expr;
    let origin = loop {
        match current {
            Expr::Path(path) => break path.path.get_ident().map(|root| root.to_string()),
            Expr::Field(field) => {
                if let Member::Named(name) = &field.member {
                    member = Some(name.to_string());
                }
            }
            _ => {}
        }
        match step(current) {
            Some(next) => current = next,
            None => break None,
        }
    };
    Value {
        name,
        origin: origin.map(|root| (root, member)),
        borrowed: matches!(expr, Expr::Reference(_)),
        computes: computes(expr, projecting),
    }
}

/// What an expression does beyond selecting and borrowing.
fn computes(expr: &Expr, projecting: &HashSet<String>) -> Option<String> {
    let all = |exprs: &mut dyn Iterator<Item = &Expr>| {
        let mut found = None;
        for expr in exprs {
            found = found.or_else(|| computes(expr, projecting));
        }
        found
    };
    let computes = |expr: &Expr| computes(expr, projecting);
    match expr {
        Expr::Lit(_) | Expr::Path(_) => None,
        Expr::Reference(r) => computes(&r.expr),
        Expr::Paren(p) => computes(&p.expr),
        Expr::Group(g) => computes(&g.expr),
        Expr::Cast(c) => computes(&c.expr),
        Expr::Field(f) => computes(&f.base),
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => computes(&u.expr),
        Expr::Index(i) => computes(&i.expr).or_else(|| computes(&i.index)),
        Expr::Tuple(t) => all(&mut t.elems.iter()),
        Expr::Array(a) => all(&mut a.elems.iter()),
        Expr::Struct(s) => all(&mut s.fields.iter().map(|field| &field.expr)),
        Expr::MethodCall(call)
            if BORROWS.contains(&call.method.to_string().as_str())
                || projecting.contains(&call.method.to_string())
                || projecting.contains(&through_field(call)) =>
        {
            computes(&call.receiver).or_else(|| all(&mut call.args.iter()))
        }
        Expr::MethodCall(call) => Some(format!("calls `.{}()`", call.method)),
        Expr::Call(call) => match &*call.func {
            Expr::Path(callee) => {
                let path = path_text(&callee.path);
                let name = path.rsplit("::").next().unwrap_or_default();
                // A constructor such as `Some(..)` or another input's `new`.
                if name == "new"
                    || name.starts_with(char::is_uppercase)
                    || projecting.contains(name)
                {
                    all(&mut call.args.iter())
                } else {
                    Some(format!("calls `{path}`"))
                }
            }
            _ => Some("calls a function".to_owned()),
        },
        Expr::Closure(_) => Some("runs a closure".to_owned()),
        // `match decoded { Ok(form) => form, Err(e) => return refuse(e) }`
        // unwraps what arrived: the other arm leaves.
        Expr::Match(matched) => {
            let mut stays = matched.arms.iter().filter(|arm| !diverges(&arm.body));
            match (stays.next(), stays.next()) {
                (Some(arm), None) if matched.arms.len() > 1 => computes(&arm.body),
                _ => Some("branches".to_owned()),
            }
        }
        Expr::If(_) => Some("branches".to_owned()),
        Expr::Try(_) => Some("uses `?`".to_owned()),
        Expr::Macro(_) => Some("expands a macro".to_owned()),
        _ => Some("computes a value".to_owned()),
    }
}

/// `field.method` for `x.field.method()`: the field names the type whose
/// method is called.
fn through_field(call: &syn::ExprMethodCall) -> String {
    match &*call.receiver {
        Expr::Field(field) => match &field.member {
            Member::Named(name) => format!("{name}.{}", call.method),
            Member::Unnamed(_) => String::new(),
        },
        _ => String::new(),
    }
}

/// The sources a function can reach: its parameters by name, and struct
/// fields whose type is a source wherever they appear in a path.
#[derive(Clone)]
pub struct Places<'a> {
    pub params: HashMap<String, String>,
    pub fields: &'a HashMap<String, String>,
    /// The type of each parameter, and of `self`.
    pub types: HashMap<String, String>,
    /// The type of each field of each struct: `(Engine, data)` is `Snapshot`.
    pub layout: &'a HashMap<(String, String), String>,
    pub sources: &'a HashSet<String>,
    /// The `&mut self` methods that source types declare.
    pub mutating: &'a HashSet<String>,
    /// Everything else the function is given: the event, the action, keys
    /// and callbacks.
    pub given: HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Loc {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Shape {
    Closure,
    Branch,
    Loop,
    Try,
    Macro,
}

pub struct Call {
    /// The callee as written: `std::fs::read`.
    pub path: String,
    /// Its last segment: `read`.
    pub name: String,
    /// The source an argument is worked out of at the call: `contains_key`
    /// on a source answers a question before the callee is asked.
    pub worked: Option<(String, String)>,
    pub loc: Loc,
}

pub struct MethodCall {
    pub name: String,
    /// Whether the receiver is `self` itself, not something it holds.
    pub on_self: bool,
    /// The variable the receiver chain starts from.
    pub root: Option<String>,
    /// Whether the receiver chain walks a collection: `x.iter().filter(..)`
    /// does, `option.filter(..)` does not.
    pub iterates: bool,
    /// Whether the chain starts from an array the code writes out, a set
    /// that cannot grow.
    pub fixed: bool,
    /// The source the receiver chain reads, when it reads one.
    pub source: Option<String>,
    pub loc: Loc,
}

/// What a function body does, in source order.
#[derive(Default)]
pub struct Facts {
    /// Source types written directly: an assignment or a mutating method.
    pub writes: Vec<(String, Loc)>,
    /// A source passed on to another function.
    pub forwards: bool,
    /// A method called on the component itself, which may write any of the
    /// sources it holds.
    pub steps: bool,
    /// Branch conditions that read a source and nothing else.
    pub source_conditions: Vec<Loc>,
    /// What each of those conditions calls.
    pub condition_calls: Vec<(Loc, HashSet<String>)>,
    /// Conditions and comparisons that read a source, whatever else they
    /// read: a function that only reads decides with every one of them.
    pub source_tests: Vec<Loc>,
    pub calls: Vec<Call>,
    pub methods: Vec<MethodCall>,
    pub shapes: Vec<(Shape, Loc)>,
    pub fixed_sleeps: Vec<Loc>,
    /// Functions called inside a branch condition or a closure, where the
    /// result decides something.
    pub deciding_calls: HashSet<String>,
    /// Locals read inside a branch condition or a closure.
    pub deciding_names: HashSet<String>,
    /// Writes that go through the function's own `self`, so to a copy its
    /// type holds.
    pub own_writes: Vec<Loc>,
    /// Whether the body leaves early with anything but an error.
    pub returns: bool,
    /// Each local with the functions called to produce it.
    pub bindings: Vec<(String, String)>,
}

pub fn scan(body: &Block, places: Places) -> Facts {
    let mut scan = Scan {
        places,
        facts: Facts::default(),
        dispatching: 0,
    };
    scan.visit_block(body);
    scan.facts
}

struct Scan<'a> {
    /// The function's sources, and the local names bound to parts of them.
    places: Places<'a>,
    facts: Facts,
    /// How many enclosing branches read the event or the action. A branch
    /// inside one applies that event, whatever else it reads.
    dispatching: usize,
}

impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        let at = loc(expr);
        let mut dispatch = false;
        match expr {
            Expr::Assign(assign) => self.write(&assign.left),
            Expr::Binary(binary) if is_assignment(&binary.op) => self.write(&binary.left),
            Expr::Binary(binary) if is_comparison(&binary.op) => self.test(expr),
            Expr::MethodCall(call) => {
                let name = call.method.to_string();
                if MUTATORS.contains(&name.as_str()) || self.places.mutating.contains(&name) {
                    self.write(&call.receiver);
                }
                self.forward(&call.args);
                self.sleep(&name, &call.args, at);
                let on_self =
                    matches!(&*call.receiver, Expr::Path(path) if path.path.is_ident("self"));
                self.facts.steps |= on_self && !self.places.params.contains_key("self");
                self.facts.methods.push(MethodCall {
                    on_self,
                    name,
                    root: root(&call.receiver),
                    iterates: iterates(&call.receiver),
                    fixed: fixed(&call.receiver),
                    source: source_of(&call.receiver, &self.places),
                    loc: loc(&call.method),
                });
            }
            Expr::Call(call) => {
                self.forward(&call.args);
                if let Expr::Path(callee) = &*call.func {
                    let path = path_text(&callee.path);
                    let name = path.rsplit("::").next().unwrap_or_default().to_owned();
                    self.sleep(&name, &call.args, at);
                    let places = self.shared();
                    let worked = call.args.iter().find_map(|arg| worked(arg, &places));
                    self.facts.calls.push(Call {
                        path,
                        name,
                        worked,
                        loc: at,
                    });
                }
            }
            Expr::Let(binding) => self.bind(&binding.pat, &binding.expr),
            Expr::ForLoop(repeat) => {
                self.facts.shapes.push((Shape::Loop, at));
                self.bind(&repeat.pat, &repeat.expr);
            }
            Expr::If(branch) => {
                self.facts.shapes.push((Shape::Branch, at));
                let acts = self.acts(|scan| {
                    scan.visit_block(&branch.then_branch);
                    if let Some((_, otherwise)) = &branch.else_branch {
                        scan.visit_expr(otherwise);
                    }
                });
                dispatch = self.condition(&branch.cond, acts);
            }
            Expr::Match(branch) => {
                self.facts.shapes.push((Shape::Branch, at));
                let acts = self.acts(|scan| {
                    for arm in &branch.arms {
                        scan.visit_expr(&arm.body);
                    }
                });
                dispatch = self.condition(&branch.expr, acts);
                for arm in &branch.arms {
                    if let Some((_, guard)) = &arm.guard {
                        // A guard on an arm that matches the action reads it.
                        let acts = !dispatch && self.acts(|scan| scan.visit_expr(&arm.body));
                        self.condition(guard, acts);
                    }
                }
            }
            Expr::While(repeat) => {
                self.facts.shapes.push((Shape::Loop, at));
                // `while queue.len() > LIMIT` keeps a collection within bounds.
                struct Len(bool);
                impl<'ast> Visit<'ast> for Len {
                    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
                        self.0 |= call.method == "len";
                        visit::visit_expr_method_call(self, call);
                    }
                }
                let mut bounds = Len(false);
                bounds.visit_expr(&repeat.cond);
                let acts = !bounds.0 && self.acts(|scan| scan.visit_block(&repeat.body));
                self.condition(&repeat.cond, acts);
            }
            Expr::Return(leave) => {
                let error = matches!(leave.expr.as_deref(), Some(Expr::Call(call))
                    if matches!(&*call.func, Expr::Path(p) if p.path.is_ident("Err")));
                self.facts.returns |= !error;
            }
            Expr::Loop(_) => self.facts.shapes.push((Shape::Loop, at)),
            Expr::Closure(closure) => {
                self.facts.shapes.push((Shape::Closure, at));
                self.deciding(&closure.body);
            }
            Expr::Try(_) => self.facts.shapes.push((Shape::Try, at)),
            _ => {}
        }
        self.dispatching += usize::from(dispatch);
        visit::visit_expr(self, expr);
        self.dispatching -= usize::from(dispatch);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if let Some(init) = &local.init {
            // `let .. else` is a branch.
            if init.diverge.is_some() {
                self.deciding(&init.expr);
            }
            self.bind(&local.pat, &init.expr);
            let mut used = Used::default();
            used.visit_expr(&init.expr);
            let mut names = Used::default();
            names.visit_pat(&local.pat);
            for name in &names.bound {
                let calls = used.calls.iter().map(|call| (name.clone(), call.clone()));
                self.facts.bindings.extend(calls);
            }
        }
        visit::visit_local(self, local);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        self.facts.shapes.push((Shape::Macro, loc(mac)));
        // `matches!` is a branch written as a macro.
        let decides = mac.path.is_ident("matches") || mac.path.is_ident("ensure");
        for expr in macro_arguments(mac) {
            if decides {
                self.deciding(&expr);
                self.test(&expr);
            }
            self.visit_expr(&expr);
        }
    }
}

impl Scan<'_> {
    /// Follow a reference into a source through the local it is bound to:
    /// `let run = model.runs.get_mut(id).unwrap()`.
    fn bind(&mut self, pat: &Pat, value: &Expr) {
        const UNWRAPS: &[&str] = &[
            "unwrap",
            "expect",
            "or_default",
            "or_insert",
            "or_insert_with",
        ];
        const BORROWS: &[&str] = &[
            "get_mut",
            "entry",
            "iter_mut",
            "values_mut",
            "as_mut",
            "first_mut",
            "last_mut",
        ];
        let mut value = value;
        let source = loop {
            match value {
                Expr::Try(attempt) => value = &attempt.expr,
                Expr::MethodCall(call) if UNWRAPS.contains(&call.method.to_string().as_str()) => {
                    value = &call.receiver;
                }
                Expr::MethodCall(call) if BORROWS.contains(&call.method.to_string().as_str()) => {
                    break source_of(&call.receiver, &self.places);
                }
                Expr::Reference(reference) => break source_of(&reference.expr, &self.places),
                _ => return,
            }
        };
        let Some(source) = source else { return };
        struct Names(Vec<String>);
        impl<'ast> Visit<'ast> for Names {
            fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
                self.0.push(pat.ident.to_string());
            }
        }
        let mut names = Names(Vec::new());
        names.visit_pat(pat);
        for name in names.0 {
            self.places.params.insert(name, source.clone());
        }
    }

    fn write(&mut self, target: &Expr) {
        if let Some(source) = source_of(target, &self.places) {
            if root(target).as_deref() == Some("self") && !self.places.params.contains_key("self") {
                self.facts.own_writes.push(loc(target));
            }
            self.facts.writes.push((source, loc(target)));
        }
    }

    fn forward(&mut self, args: &Punctuated<Expr, syn::Token![,]>) {
        self.facts.forwards |= args.iter().any(|arg| match arg {
            Expr::Reference(r) if r.mutability.is_some() => {
                source_of(&r.expr, &self.places).is_some()
            }
            Expr::Path(_) => root(arg).is_some_and(|name| self.places.params.contains_key(&name)),
            _ => false,
        });
    }

    fn sleep(&mut self, name: &str, args: &Punctuated<Expr, syn::Token![,]>, at: Loc) {
        const WAITS: &[&str] = &[
            "sleep",
            "interval",
            "interval_at",
            "timeout",
            "recv_timeout",
            "park_timeout",
            "wait_timeout",
        ];
        // The system calls take their timeout last, in milliseconds.
        const POLLS: &[&str] = &["poll", "epoll_wait"];
        let fixed = WAITS.contains(&name) && args.iter().any(is_literal_duration);
        let polls = POLLS.contains(&name) && args.last().is_some_and(is_positive_literal);
        if fixed || polls {
            self.facts.fixed_sleeps.push(at);
        }
    }

    /// Note what an expression in a deciding position calls and reads.
    fn deciding(&mut self, expr: &Expr) {
        let mut used = Used::default();
        used.visit_expr(expr);
        self.facts.deciding_calls.extend(used.calls);
        self.facts.deciding_names.extend(used.names);
    }

    /// Whether a branch body changes a source, hands one on or leaves the
    /// function. A branch that only rejects or skips decides nothing.
    fn acts(&self, visit: impl FnOnce(&mut Scan)) -> bool {
        let mut body = Scan {
            places: self.places.clone(),
            facts: Facts::default(),
            dispatching: 0,
        };
        visit(&mut body);
        let facts = body.facts;
        !facts.writes.is_empty() || facts.forwards || facts.returns || facts.steps
    }

    /// Returns whether the condition reads the event or the action.
    fn condition(&mut self, condition: &Expr, acts: bool) -> bool {
        self.deciding(condition);
        self.test(condition);
        let mut reads = Reads {
            places: &self.places,
            bound: HashSet::new(),
            source: false,
            other: false,
            key: false,
        };
        reads.expr(condition);
        // Each part of `a && b` is a test of its own: one that reads only
        // stored state decides, whatever the part beside it reads.
        let mut parts = Vec::new();
        conjuncts(condition, &mut parts);
        let decides = parts.iter().any(|part| {
            let mut reads = Reads {
                places: &self.places,
                bound: HashSet::new(),
                source: false,
                other: false,
                key: false,
            };
            reads.expr(part);
            // `if let Some(run) = m.runs.get(&event.run)` finds what the
            // event is about. A comparison of what is stored there decides.
            let addresses = matches!(part, Expr::Let(_)) && reads.key;
            reads.source && !reads.other && !addresses
        });
        if acts && decides && self.dispatching == 0 {
            let mut used = Used::default();
            used.visit_expr(condition);
            self.facts.source_conditions.push(loc(condition));
            self.facts
                .condition_calls
                .push((loc(condition), used.calls));
        }
        reads.other
    }
}

/// The parts of a condition joined by `&&` or `||`.
fn conjuncts<'a>(condition: &'a Expr, parts: &mut Vec<&'a Expr>) {
    match condition {
        Expr::Binary(binary) if matches!(binary.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) => {
            conjuncts(&binary.left, parts);
            conjuncts(&binary.right, parts);
        }
        Expr::Paren(paren) => conjuncts(&paren.expr, parts),
        other => parts.push(other),
    }
}

impl Scan<'_> {
    fn test(&mut self, expr: &Expr) {
        let places = self.shared();
        let mut reads = Reads {
            places: &places,
            bound: HashSet::new(),
            source: false,
            other: false,
            key: false,
        };
        reads.expr(expr);
        if reads.source {
            self.facts.source_tests.push(loc(expr));
        }
    }
}

impl Scan<'_> {
    /// The places with a source behind a shared reference counted too: it
    /// is read all the same.
    fn shared(&self) -> Places<'_> {
        let mut places = self.places.clone();
        for (name, ty) in &self.places.types {
            if places.sources.contains(ty) {
                places.params.entry(name.clone()).or_insert(ty.clone());
            }
        }
        places
    }
}

/// A comparison or a logical operator: the expression is a yes or a no.
fn is_comparison(op: &syn::BinOp) -> bool {
    use syn::BinOp::{And, Eq, Ge, Gt, Le, Lt, Ne, Or};
    matches!(
        op,
        And(_) | Or(_) | Eq(_) | Ne(_) | Lt(_) | Le(_) | Gt(_) | Ge(_)
    )
}

/// The functions an expression calls, the locals it reads and the names a
/// pattern binds.
#[derive(Default)]
struct Used {
    calls: HashSet<String>,
    names: HashSet<String>,
    bound: Vec<String>,
}

impl<'ast> Visit<'ast> for Used {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(callee) = &*call.func {
            if let Some(segment) = callee.path.segments.last() {
                self.calls.insert(segment.ident.to_string());
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        if let Some(name) = path.path.get_ident() {
            self.names.insert(name.to_string());
        }
    }

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.bound.push(pat.ident.to_string());
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        for expr in macro_arguments(mac) {
            self.visit_expr(&expr);
        }
    }
}

/// Methods that change their receiver.
const MUTATORS: &[&str] = &[
    "push",
    "push_back",
    "push_front",
    "push_str",
    "pop",
    "pop_back",
    "pop_front",
    "insert",
    "remove",
    "retain",
    "clear",
    "extend",
    "append",
    "truncate",
    "drain",
    "take",
    "replace",
    "get_mut",
    "entry",
    "iter_mut",
    "values_mut",
    "as_mut",
    "sort",
    "sort_by",
    "sort_by_key",
    "dedup",
    "swap",
    "split_off",
    "resize",
    "update",
    "alter",
    "set",
];

fn is_assignment(op: &BinOp) -> bool {
    matches!(
        op,
        BinOp::AddAssign(_)
            | BinOp::SubAssign(_)
            | BinOp::MulAssign(_)
            | BinOp::DivAssign(_)
            | BinOp::RemAssign(_)
            | BinOp::BitXorAssign(_)
            | BinOp::BitAndAssign(_)
            | BinOp::BitOrAssign(_)
            | BinOp::ShlAssign(_)
            | BinOp::ShrAssign(_)
    )
}

/// The source a place expression belongs to: `inv.mics` through a source
/// parameter, or `self.data.model.runs` through a source-typed field.
/// Whether an expression leaves the function or the loop.
fn diverges(expr: &Expr) -> bool {
    match expr {
        Expr::Return(_) | Expr::Continue(_) | Expr::Break(_) => true,
        Expr::Block(block) => match block.block.stmts.last() {
            Some(syn::Stmt::Expr(last, _)) => diverges(last),
            _ => false,
        },
        _ => false,
    }
}

/// Methods that answer a question about a collection or an option.
const ANSWERS: &[&str] = &[
    "contains_key",
    "contains",
    "is_empty",
    "is_some",
    "is_none",
    "len",
    "any",
    "all",
];

/// The answer and the source of an argument worked out of a source.
fn worked(arg: &Expr, places: &Places) -> Option<(String, String)> {
    match arg {
        Expr::Unary(unary) => worked(&unary.expr, places),
        Expr::Paren(paren) => worked(&paren.expr, places),
        Expr::Binary(binary) => {
            worked(&binary.left, places).or_else(|| worked(&binary.right, places))
        }
        Expr::MethodCall(call) => {
            let name = call.method.to_string();
            let source = source_of(&call.receiver, places)?;
            ANSWERS.contains(&name.as_str()).then_some((name, source))
        }
        _ => None,
    }
}

fn source_of(expr: &Expr, places: &Places) -> Option<String> {
    let mut members = Vec::new();
    let mut current = expr;
    let root = loop {
        current = match current {
            Expr::Field(field) => {
                if let Member::Named(name) = &field.member {
                    members.push(name.to_string());
                }
                &field.base
            }
            Expr::Path(path) => break path.path.get_ident()?.to_string(),
            other => step(other)?,
        };
    };
    if let Some(source) = places.params.get(&root) {
        return Some(source.clone());
    }
    // Follow the declared field types: `self.data.model` is a `Model`.
    let mut ty = places.types.get(&root);
    for member in members.iter().rev() {
        ty = ty.and_then(|ty| places.layout.get(&(ty.clone(), member.clone())));
        if let Some(source) = ty.filter(|ty| places.sources.contains(*ty)) {
            return Some(source.clone());
        }
    }
    members
        .iter()
        .find_map(|name| places.fields.get(name))
        .cloned()
}

/// One step from a place expression toward the variable it starts from.
fn step(expr: &Expr) -> Option<&Expr> {
    Some(match expr {
        Expr::Field(field) => &field.base,
        Expr::MethodCall(call) => &call.receiver,
        Expr::Index(index) => &index.expr,
        Expr::Paren(paren) => &paren.expr,
        Expr::Group(group) => &group.expr,
        Expr::Reference(reference) => &reference.expr,
        Expr::Unary(unary) => &unary.expr,
        Expr::Try(attempt) => &attempt.expr,
        _ => return None,
    })
}

fn fixed(expr: &Expr) -> bool {
    let mut current = expr;
    while let Some(next) = step(current) {
        current = next;
    }
    matches!(current, Expr::Array(_))
}

fn iterates(expr: &Expr) -> bool {
    const WALKS: &[&str] = &[
        "iter",
        "iter_mut",
        "into_iter",
        "values",
        "values_mut",
        "keys",
        "drain",
        "chars",
        "lines",
    ];
    let mut current = expr;
    loop {
        match current {
            Expr::MethodCall(call) if WALKS.contains(&call.method.to_string().as_str()) => {
                return true;
            }
            _ => {}
        }
        match step(current) {
            Some(next) => current = next,
            None => return false,
        }
    }
}

/// The variable a place expression starts from.
fn root(expr: &Expr) -> Option<String> {
    let mut current = expr;
    loop {
        if let Expr::Path(path) = current {
            return Some(path.path.get_ident()?.to_string());
        }
        current = step(current)?;
    }
}

fn is_literal_duration(expr: &Expr) -> bool {
    struct Literal(bool);
    impl<'ast> Visit<'ast> for Literal {
        fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
            if let Expr::Path(callee) = &*call.func {
                let path = path_text(&callee.path);
                let constructor =
                    path.contains("Duration::from_") || path.ends_with("Duration::new");
                self.0 |= constructor && call.args.iter().all(|arg| matches!(arg, Expr::Lit(_)));
            }
            visit::visit_expr_call(self, call);
        }
    }
    let mut literal = Literal(false);
    literal.visit_expr(expr);
    literal.0
}

/// A whole number above zero written out: `100`, not `-1` or `0`.
fn is_positive_literal(expr: &Expr) -> bool {
    let Expr::Lit(literal) = expr else {
        return false;
    };
    let syn::Lit::Int(number) = &literal.lit else {
        return false;
    };
    number.base10_parse::<u64>().is_ok_and(|n| n > 0)
}

/// What a branch condition reads.
struct Reads<'a> {
    places: &'a Places<'a>,
    /// Closure parameters, which name parts of what the closure iterates.
    bound: HashSet<String>,
    source: bool,
    /// Reads the event, the action or anything else given.
    other: bool,
    /// Uses something given as the key of a lookup in a source. The key
    /// says which record, not what to do with it.
    key: bool,
}

impl Reads<'_> {
    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Lit(_) => {}
            Expr::Let(binding) => self.expr(&binding.expr),
            Expr::Paren(paren) => self.expr(&paren.expr),
            Expr::Group(group) => self.expr(&group.expr),
            Expr::Reference(reference) => self.expr(&reference.expr),
            Expr::Unary(unary) => self.expr(&unary.expr),
            Expr::Try(attempt) => self.expr(&attempt.expr),
            Expr::Cast(cast) => self.expr(&cast.expr),
            Expr::Binary(binary) => {
                self.expr(&binary.left);
                self.expr(&binary.right);
            }
            Expr::Tuple(tuple) => tuple.elems.iter().for_each(|e| self.expr(e)),
            Expr::Array(array) => array.elems.iter().for_each(|e| self.expr(e)),
            Expr::Call(call) => {
                // A callback the function was given decides for its caller.
                let callee = root(&call.func);
                self.other |= callee.is_some_and(|name| self.places.given.contains(&name));
                call.args.iter().for_each(|e| self.expr(e));
            }
            Expr::Closure(closure) => {
                struct Bound<'b>(&'b mut HashSet<String>);
                impl<'ast> Visit<'ast> for Bound<'_> {
                    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
                        self.0.insert(pat.ident.to_string());
                    }
                }
                for input in &closure.inputs {
                    Bound(&mut self.bound).visit_pat(input);
                }
                self.expr(&closure.body);
            }
            Expr::Macro(mac) => {
                for argument in macro_arguments(&mac.mac) {
                    self.expr(&argument);
                }
            }
            Expr::Path(path) => match path.path.get_ident().map(ToString::to_string) {
                Some(name) if self.places.params.contains_key(&name) => self.source = true,
                Some(name) if self.bound.contains(&name) => {}
                Some(name) if name.starts_with(char::is_lowercase) => self.other = true,
                // Constants and enum variants are not state.
                _ => {}
            },
            Expr::Field(_) | Expr::MethodCall(_) | Expr::Index(_) => {
                let bound = root(expr).is_some_and(|name| self.bound.contains(&name));
                // Taking the next item from a queue reads an event.
                const TAKES: &[&str] = &["pop", "pop_front", "pop_back", "take", "next", "recv"];
                let mut takes = false;
                let mut current = Some(expr);
                while let Some(part) = current {
                    takes |= matches!(part, Expr::MethodCall(call)
                        if TAKES.contains(&call.method.to_string().as_str()));
                    current = step(part);
                }
                if takes {
                    self.other = true;
                } else if source_of(expr, self.places).is_some() {
                    self.source = true;
                } else if !bound {
                    self.other |= root(expr).is_some();
                }
                self.arguments(expr);
            }
            // A block or nested branch may read anything.
            _ => self.other = true,
        }
    }

    /// Read the arguments along a place expression: `a.get(&key)[index]`.
    fn arguments(&mut self, expr: &Expr) {
        let mut current = expr;
        loop {
            match current {
                Expr::MethodCall(call) => {
                    const LOOKUPS: &[&str] = &[
                        "get",
                        "get_mut",
                        "contains_key",
                        "contains",
                        "get_key_value",
                        "entry",
                    ];
                    let lookup = LOOKUPS.contains(&call.method.to_string().as_str())
                        && source_of(&call.receiver, self.places).is_some();
                    call.args.iter().for_each(|e| self.argument(e, lookup));
                }
                Expr::Index(index) => {
                    let lookup = source_of(&index.expr, self.places).is_some();
                    self.argument(&index.index, lookup);
                }
                Expr::Path(_) => return,
                _ => {}
            }
            match step(current) {
                Some(next) => current = next,
                None => return self.expr(current),
            }
        }
    }
}

impl Reads<'_> {
    fn argument(&mut self, expr: &Expr, lookup: bool) {
        let other = self.other;
        self.expr(expr);
        if lookup && self.other && !other {
            self.other = false;
            self.key = true;
        }
    }
}

/// The arguments of a macro such as `matches!` or `ensure!`, when they are
/// expressions.
fn macro_arguments(mac: &Macro) -> Vec<Expr> {
    mac.parse_body_with(Punctuated::<Expr, syn::Token![,]>::parse_terminated)
        .map(|arguments| arguments.into_iter().collect())
        .unwrap_or_default()
}

fn path_text(path: &syn::Path) -> String {
    let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    segments.join("::")
}

fn loc(node: &impl Spanned) -> Loc {
    let start = node.span().start();
    Loc {
        line: start.line,
        column: start.column + 1,
    }
}
