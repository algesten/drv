//! Assign each item its role and apply the rules.
//!
//! Roles are inferred, so ordinary drv code needs no annotation:
//!
//! - **memo**: a function with `#[drv::memo]`.
//! - **input**: a type that derives `drv::Input` and no source stores, or is
//!   named `*Input`.
//! - **source**: a type an input borrows from, in its constructor or in a
//!   struct literal that builds it, a type a
//!   `*Driver`'s `process` or `execute` takes by `&mut`, or a type marked
//!   `// drv: source`.
//! - **ingest** and **execute**: functions that write a source. A writer is
//!   in the execute role when it is named `execute*`, is marked
//!   `// drv: execute` or takes a memo's output type. Otherwise it ingests.

use std::collections::{HashMap, HashSet};

use crate::rules::{self, Rule};
use crate::syntax::{
    self, Construction, Facts, Func, Items, Loc, Marker, MarkerKind, Places, Shape,
};
use crate::{Config, Finding};

pub fn check(files: &[(String, String)], crates: &[String], config: &Config) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut parsed = Vec::new();
    for (path, text) in files.iter().filter(|(path, _)| !is_test_path(path)) {
        match syn::parse_file(text) {
            Ok(ast) => {
                let markers = syntax::markers(text, &ast);
                parsed.push((path.as_str(), ast, markers));
            }
            Err(error) => findings.push(Finding {
                rule: &rules::PARSE,
                file: path.clone(),
                line: error.span().start().line,
                column: error.span().start().column + 1,
                item: String::new(),
                message: format!("the file does not parse: {error}"),
            }),
        }
    }
    let mut items = Items::default();
    for (file, (_, ast, _)) in parsed.iter().enumerate() {
        syntax::walk(file, &ast.items, &mut items);
    }
    let paths: Vec<&str> = parsed.iter().map(|(path, _, _)| *path).collect();
    let markers: Vec<&[Marker]> = parsed.iter().map(|(_, _, m)| m.as_slice()).collect();

    let projecting = projecting(&items);
    let constructions: Vec<Construction> = (items.funcs.iter())
        .map(|func| syntax::construction(func.body, &projecting))
        .collect();
    let index = Index::build(&items, &constructions, &markers, config);
    let facts: Vec<Facts> = (items.funcs.iter())
        .map(|func| syntax::scan(func.body, index.places(func)))
        .collect();
    let inside_memos = inside_memos(&items, &facts, &index);
    let mut cx = Context {
        inside_memos: &inside_memos,
        items: &items,
        facts: &facts,
        constructions: &constructions,
        projecting: &projecting,
        index: &index,
        markers: &markers,
        paths: &paths,
        crates,
        config,
        writes: Vec::new(),
        findings: Vec::new(),
    };
    for func in 0..items.funcs.len() {
        cx.function(func);
    }
    cx.single_writer();
    findings.extend(apply_markers(cx.findings, &items, &markers, &paths));
    findings
}

/// The methods that only select and borrow, such as a getter or a nested
/// input's constructor. A name counts when it is declared once, or as
/// `field.method` when the field's type declares it.
fn projecting(items: &Items) -> HashSet<String> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for func in &items.funcs {
        *count.entry(&func.name).or_default() += 1;
    }
    let mut holders: HashMap<&str, HashSet<String>> = HashMap::new();
    for (name, ty) in items.types.iter().flat_map(|ty| &ty.fields) {
        holders.entry(name).or_default().extend(syntax::head(ty));
    }
    let inputs = input_types(items);
    let inputs: HashSet<&str> = (inputs.iter())
        .filter(|(_, input)| **input)
        .map(|(name, _)| name.as_str())
        .collect();
    let builds_input = |func: &Func| match &func.sig.output {
        syn::ReturnType::Type(_, ty) => {
            syntax::head(ty).is_some_and(|name| inputs.contains(name.as_str()))
        }
        syn::ReturnType::Default => false,
    };
    let mut projecting = HashSet::new();
    // A getter may call another getter, so repeat until nothing is added.
    for _ in 0..4 {
        let mut found = Vec::new();
        for func in &items.funcs {
            // A nested input's constructor is checked where it is declared.
            if syntax::receiver(func.sig).is_none() {
                let memo = syntax::has_attr(func.attrs, "memo");
                if builds_input(func) && !memo && count[func.name.as_str()] == 1 {
                    found.push(func.name.clone());
                }
                continue;
            }
            if !builds_input(func) && !syntax::projects(func.body, &projecting) {
                continue;
            }
            if count[func.name.as_str()] == 1 {
                found.push(func.name.clone());
            }
            let Some(owner) = &func.owner else { continue };
            // Of the types a field of this name can have, only this one
            // declares the method.
            let only = |types: &HashSet<String>| {
                let same = |other: &&Func| {
                    other.name == func.name
                        && other.owner.as_ref().is_some_and(|o| types.contains(o))
                };
                types.contains(owner) && items.funcs.iter().filter(same).count() == 1
            };
            let held = (holders.iter())
                .filter(|(_, types)| only(types))
                .map(|(field, _)| format!("{field}.{}", func.name));
            found.extend(held);
        }
        projecting.extend(found);
    }
    projecting
}

/// The functions a function calls, as far as names can tell. A method
/// resolves only on `self`, to the one method of that name on the same type.
fn callees(items: &Items, facts: &[Facts], index: &Index, position: usize) -> Vec<(usize, Loc)> {
    let caller = &items.funcs[position];
    let called = (facts[position].calls.iter())
        .filter_map(|call| Some((index.resolve_call(items, call, caller)?, call.loc)));
    let on_self = |call: &&syntax::MethodCall| call.on_self;
    let methods = facts[position]
        .methods
        .iter()
        .filter(on_self)
        .filter_map(|call| {
            let own = |(callee, _): &&(usize, usize)| {
                let callee = &items.funcs[*callee];
                callee.owner.is_some() && callee.owner == caller.owner
            };
            let mut named = index.definitions.get(&call.name)?.iter().filter(own);
            match (named.next(), named.next()) {
                (Some((callee, _)), None) => Some((*callee, call.loc)),
                _ => None,
            }
        });
    called.chain(methods).collect()
}

fn inside_memos(items: &Items, facts: &[Facts], index: &Index) -> HashSet<usize> {
    let mut callers: HashMap<usize, Vec<usize>> = HashMap::new();
    for caller in 0..items.funcs.len() {
        for (callee, _) in callees(items, facts, index, caller) {
            callers.entry(callee).or_default().push(caller);
        }
    }
    let mut inside: HashSet<usize> = HashSet::new();
    loop {
        let cached = |caller: &usize| index.memos.contains(caller) || inside.contains(caller);
        let found: Vec<usize> = (callers.iter())
            .filter(|(callee, by)| !inside.contains(*callee) && by.iter().all(cached))
            .map(|(callee, _)| *callee)
            .collect();
        if found.is_empty() {
            return inside;
        }
        inside.extend(found);
    }
}

fn is_test_path(path: &str) -> bool {
    let mut parts = path.split('/');
    let file = parts.next_back().unwrap_or_default();
    file == "build.rs" || parts.any(|part| matches!(part, "tests" | "benches" | "examples"))
}

/// The role of every type and function, by name.
struct Index {
    /// The positions of the memos among the functions.
    memos: HashSet<usize>,
    /// Memos over plain values only, such as cron arithmetic. Calling one
    /// asks nothing about application state.
    leaf_memos: HashSet<usize>,
    /// Whether each declared type is an input.
    inputs: HashMap<String, bool>,
    sources: HashSet<String>,
    /// Types a memo returns.
    outputs: HashSet<String>,
    /// Field names whose type is a source: `model` in `model: Model`.
    source_fields: HashMap<String, String>,
    /// The type of each field of each struct.
    layout: HashMap<(String, String), String>,
    /// The `&mut self` methods that source types declare.
    mutating: HashSet<String>,
    /// The position and file of every function with each name.
    definitions: HashMap<String, Vec<(usize, usize)>>,
    /// The functions declared outside any `impl`.
    free: HashSet<usize>,
}

/// Method calls that work a fact out of a collection.
const DERIVATIONS: &[&str] = &[
    "filter",
    "filter_map",
    "sort",
    "sort_by",
    "sort_by_key",
    "sort_unstable",
    "sort_unstable_by",
    "sort_unstable_by_key",
    "count",
    "len",
    "sum",
    "fold",
    "min",
    "max",
    "min_by",
    "max_by",
    "min_by_key",
    "max_by_key",
    "group_by",
    "chunk_by",
    "partition",
    "dedup",
    "find",
    "find_map",
    "any",
    "all",
    "position",
];

impl Index {
    fn build(
        items: &Items,
        constructions: &[Construction],
        markers: &[&[Marker]],
        config: &Config,
    ) -> Index {
        let mut index = Index {
            memos: HashSet::new(),
            leaf_memos: HashSet::new(),
            inputs: HashMap::new(),
            sources: config.sources.iter().cloned().collect(),
            outputs: HashSet::new(),
            source_fields: HashMap::new(),
            layout: HashMap::new(),
            mutating: HashSet::new(),
            definitions: HashMap::new(),
            free: HashSet::new(),
        };
        index.inputs = input_types(items);
        for ty in &items.types {
            for (field, field_type) in &ty.fields {
                if let Some(head) = syntax::plain_head(field_type) {
                    index.layout.insert((ty.name.clone(), field.clone()), head);
                }
            }
            let marked = |m: &Marker| m.kind == MarkerKind::Source && attached(m, ty.lines);
            if markers[ty.file].iter().any(marked) {
                index.sources.insert(ty.name.clone());
            }
        }
        for (position, func) in items.funcs.iter().enumerate() {
            if func.owner.is_none() {
                index.free.insert(position);
            }
            let named = index.definitions.entry(func.name.clone()).or_default();
            named.push((position, func.file));
            if syntax::has_attr(func.attrs, "memo") {
                index.memos.insert(position);
                let reads_state = syntax::params(func.sig)
                    .flat_map(|(_, ty)| syntax::named_types(ty))
                    .any(|name| !items.aliases.contains(&name));
                if !reads_state {
                    index.leaf_memos.insert(position);
                }
            }
        }
        for func in &items.funcs {
            let owner = func.owner.as_deref().unwrap_or_default();
            let driver_method =
                owner.ends_with("Driver") && matches!(func.name.as_str(), "process" | "execute");
            for (_, ty) in syntax::params(func.sig) {
                let borrowed = index.is_projection(func) && syntax::is_shared_ref(ty);
                let written = driver_method && syntax::is_mut_ref(ty);
                let Some(name) = syntax::plain_head(ty).filter(|_| borrowed || written) else {
                    continue;
                };
                if syntax::is_application_type(&name) && !index.is_input(&name) {
                    index.sources.insert(name);
                }
            }
        }
        // A field name that has one type wherever it is declared.
        let mut fields: HashMap<&str, HashSet<Option<String>>> = HashMap::new();
        for (name, ty) in items.types.iter().flat_map(|ty| &ty.fields) {
            fields
                .entry(name)
                .or_default()
                .insert(syntax::plain_head(ty));
        }
        let field_types: HashMap<String, String> = (fields.into_iter())
            .filter(|(_, types)| types.len() == 1)
            .filter_map(|(name, types)| Some((name.to_owned(), types.into_iter().next()??)))
            .collect();
        // An input built as a struct literal borrows from sources as well.
        for (func, construction) in items.funcs.iter().zip(constructions) {
            for literal in &construction.literals {
                if !index.is_input(index.literal_type(func, literal)) {
                    continue;
                }
                for field in &literal.fields {
                    let trace = construction.trace(field);
                    let Some((root, member)) = trace.origin else {
                        continue;
                    };
                    // A value copied out of a source names no source type.
                    let ty = match (root.as_str(), member) {
                        ("self", Some(member)) if trace.borrowed => {
                            field_types.get(member).cloned()
                        }
                        ("self", _) => None,
                        (root, _) => syntax::params(func.sig)
                            .find(|(name, ty)| {
                                name == root && (trace.borrowed || syntax::is_shared_ref(ty))
                            })
                            .and_then(|(_, ty)| syntax::plain_head(ty)),
                    };
                    if let Some(ty) = ty {
                        if syntax::is_application_type(&ty) && !index.is_input(&ty) {
                            index.sources.insert(ty);
                        }
                    }
                }
            }
        }
        for position in &index.memos {
            if let syn::ReturnType::Type(_, ty) = &items.funcs[*position].sig.output {
                index.outputs.extend(syntax::named_types(ty));
            }
        }
        // What a memo returns is derived, so it is not a source, unless the
        // project says otherwise. An alias could name either.
        let declared: HashSet<&String> = config.sources.iter().collect();
        let marked: HashSet<String> = (items.types.iter())
            .filter(|ty| {
                let source = |m: &Marker| m.kind == MarkerKind::Source && attached(m, ty.lines);
                markers[ty.file].iter().any(source)
            })
            .map(|ty| ty.name.clone())
            .collect();
        let explicit = |name: &String| declared.contains(name) || marked.contains(name);
        let outputs = std::mem::take(&mut index.outputs);
        index.sources.retain(|name| {
            explicit(name) || (!outputs.contains(name) && !items.aliases.contains(name))
        });
        index.outputs = (outputs.into_iter())
            .filter(|name| !index.sources.contains(name) && !items.aliases.contains(name))
            .collect();
        // A snapshot that holds a source whole is that source under another
        // name. One with `&mut self` methods is a component that owns it.
        let owners: HashSet<&str> = (items.funcs.iter())
            .filter(|func| syntax::params(func.sig).next().is_none())
            .filter(|func| func.sig.receiver().is_some_and(|r| r.mutability.is_some()))
            .filter_map(|func| func.owner.as_deref())
            .collect();
        loop {
            let held: Vec<String> = (items.types.iter())
                .filter(|ty| !index.sources.contains(&ty.name) && !owners.contains(&*ty.name))
                .filter(|ty| !index.is_input(&ty.name) && !index.outputs.contains(&ty.name))
                .filter(|ty| {
                    ty.holds.iter().any(|held| {
                        let names = syntax::named_types(held);
                        names.iter().any(|name| index.sources.contains(name))
                    })
                })
                .map(|ty| ty.name.clone())
                .collect();
            if held.is_empty() {
                break;
            }
            index.sources.extend(held);
        }
        for (name, ty) in &field_types {
            if index.sources.contains(ty) {
                index.source_fields.insert(name.clone(), ty.clone());
            }
        }
        let mutates = |func: &&Func| {
            let on_source = func
                .owner
                .as_ref()
                .is_some_and(|o| index.sources.contains(o));
            on_source && syntax::receiver(func.sig).is_some_and(|r| r.mutability.is_some())
        };
        index.mutating = (items.funcs.iter())
            .filter(mutates)
            .map(|func| func.name.clone())
            .collect();
        index
    }

    /// The type a struct literal builds, with `Self` resolved.
    fn literal_type<'a>(&self, func: &'a Func, literal: &'a syntax::Literal) -> &'a str {
        match (literal.ty.as_str(), &func.owner) {
            ("Self", Some(owner)) => owner,
            (ty, _) => ty,
        }
    }

    /// A type that derives `drv::Input` and can borrow, or is named
    /// `*Input`. When a name is declared more than once, every declaration
    /// must agree.
    fn is_input(&self, name: &str) -> bool {
        match self.inputs.get(name) {
            Some(input) => *input,
            None => named_input(name),
        }
    }

    /// An input constructor: `impl FooInput { fn new(..) -> Self }`.
    fn is_projection(&self, func: &Func) -> bool {
        let Some(owner) = &func.owner else {
            return false;
        };
        let returns_self = match &func.sig.output {
            syn::ReturnType::Type(_, ty) => {
                syntax::head(ty).is_some_and(|name| name == "Self" || name == *owner)
            }
            syn::ReturnType::Default => false,
        };
        self.is_input(owner)
            && !func.in_trait_impl
            && syntax::receiver(func.sig).is_none()
            && returns_self
    }

    fn places(&self, func: &Func) -> Places<'_> {
        let mut params: HashMap<String, String> = syntax::params(func.sig)
            .filter(|(_, ty)| syntax::is_mut_ref(ty))
            .filter_map(|(name, ty)| Some((name, syntax::plain_head(ty)?)))
            .filter(|(_, ty)| self.sources.contains(ty))
            .collect();
        let given = syntax::params(func.sig)
            .map(|(name, _)| name)
            .filter(|name| !params.contains_key(name))
            .collect();
        if let Some(owner) = func.owner.as_ref().filter(|o| self.sources.contains(*o)) {
            if syntax::receiver(func.sig).is_some_and(|r| r.mutability.is_some()) {
                params.insert("self".to_owned(), owner.clone());
            }
        }
        let mut types: HashMap<String, String> = syntax::params(func.sig)
            .filter_map(|(name, ty)| Some((name, syntax::plain_head(ty)?)))
            .collect();
        if let Some(owner) = &func.owner {
            types.insert("self".to_owned(), owner.clone());
        }
        Places {
            params,
            types,
            layout: &self.layout,
            sources: &self.sources,
            mutating: &self.mutating,
            fields: &self.source_fields,
            given,
        }
    }

    /// The function a call names: the only one with that name, or the only
    /// one in the calling file.
    fn resolve(&self, name: &str, file: usize) -> Option<usize> {
        match self.definitions.get(name)?.as_slice() {
            [(position, _)] => Some(*position),
            named => {
                // A call by path names a free function before a method of
                // the same name: `fn due(&self) { due(&self.runs) }`.
                let free = |(position, _): &&(usize, usize)| self.free.contains(position);
                let only = |mut found: std::vec::IntoIter<&(usize, usize)>| match (
                    found.next(),
                    found.next(),
                ) {
                    (Some((position, _)), None) => Some(*position),
                    _ => None,
                };
                let local = |(_, at): &&(usize, usize)| *at == file;
                only(named.iter().filter(free).collect::<Vec<_>>().into_iter())
                    .or_else(|| {
                        only(
                            named
                                .iter()
                                .filter(free)
                                .filter(local)
                                .collect::<Vec<_>>()
                                .into_iter(),
                        )
                    })
                    .or_else(|| only(named.iter().filter(local).collect::<Vec<_>>().into_iter()))
            }
        }
    }

    /// The function a call by path names. `Type::name` and `Self::name` name
    /// a function of that type, `module::name` a free one.
    fn resolve_call(&self, items: &Items, call: &syntax::Call, caller: &Func) -> Option<usize> {
        let mut segments = call.path.rsplit("::").skip(1);
        let Some(qualifier) = segments.next() else {
            return self.resolve(&call.name, caller.file);
        };
        let owner = match qualifier {
            "Self" => caller.owner.clone(),
            name if name.starts_with(char::is_uppercase) => Some(name.to_owned()),
            _ => None,
        };
        let fits = |(position, _): &&(usize, usize)| items.funcs[*position].owner == owner;
        let named = self.definitions.get(&call.name)?;
        let mut found = named.iter().filter(fits);
        match (found.next(), found.next()) {
            (Some((position, _)), None) => Some(*position),
            (Some(_), Some(_)) => {
                let mut local = named
                    .iter()
                    .filter(fits)
                    .filter(|(_, at)| *at == caller.file);
                match (local.next(), local.next()) {
                    (Some((position, _)), None) => Some(*position),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether the function at `position` is a memo over application state.
    fn is_query(&self, position: usize) -> bool {
        self.memos.contains(&position) && !self.leaf_memos.contains(&position)
    }
}

/// Whether each declared type is an input: it derives `drv::Input` or
/// implements `drv::ToStatic` by hand, or it is named `*Input` and a memo
/// takes it, directly or inside another input. When a name is declared more
/// than once, every declaration must agree. A value type that a source
/// stores, such as a `Peer` in a `Room`, derives `Input` only so a collection
/// of it can be an input's field. It is built during ingest, not for a memo.
fn input_types(items: &Items) -> HashMap<String, bool> {
    let declared = |ty: &syntax::TypeDef| {
        syntax::derives(ty.attrs, "Input") || items.to_static.contains(&ty.name)
    };
    let mut taken: HashSet<String> = (items.funcs.iter())
        .filter(|func| syntax::has_attr(func.attrs, "memo"))
        .flat_map(|func| syntax::params(func.sig))
        .flat_map(|(_, ty)| syntax::named_types(ty))
        .collect();
    let holds = |ty: &syntax::TypeDef| -> Vec<String> {
        let held = ty.holds.iter();
        held.flat_map(|ty| syntax::named_types(ty)).collect()
    };
    let nested = |ty: &&syntax::TypeDef| declared(ty) || taken.contains(&ty.name);
    let inside: Vec<String> = items.types.iter().filter(nested).flat_map(holds).collect();
    taken.extend(inside);
    let mut inputs: HashMap<String, bool> = HashMap::new();
    for ty in &items.types {
        let input = declared(ty) || (named_input(&ty.name) && taken.contains(&ty.name));
        *inputs.entry(ty.name.clone()).or_insert(true) &= input;
    }
    // A stored type's own fields are stored too, so repeat until settled.
    loop {
        let mut stored: HashSet<String> = (items.types.iter())
            .filter(|holder| !inputs[&holder.name])
            .flat_map(holds)
            .collect();
        stored.extend(items.macro_names.iter().cloned());
        let data = |(name, input): &(&String, &bool)| {
            **input && !named_input(name) && stored.contains(*name)
        };
        let found: Vec<String> = inputs
            .iter()
            .filter(data)
            .map(|(name, _)| name.clone())
            .collect();
        if found.is_empty() {
            return inputs;
        }
        for name in found {
            inputs.insert(name, false);
        }
    }
}

fn named_input(name: &str) -> bool {
    name.ends_with("Input") && name != "Input"
}

/// Whether a marker sits directly above an item, around its attributes.
fn attached(marker: &Marker, lines: syntax::Lines) -> bool {
    (lines.start..=lines.name).contains(&marker.target)
}

struct Write {
    source: String,
    func: usize,
    loc: Loc,
    /// The source with the crate that declares it, when several crates
    /// declare a type of that name.
    key: String,
    /// Through the writer's own `self`: a copy its type holds.
    own: bool,
}

struct Context<'a> {
    /// Plain functions that only memos call: their work is already cached.
    inside_memos: &'a HashSet<usize>,
    items: &'a Items<'a>,
    facts: &'a [Facts],
    constructions: &'a [Construction],
    projecting: &'a HashSet<String>,
    index: &'a Index,
    markers: &'a [&'a [Marker]],
    paths: &'a [&'a str],
    crates: &'a [String],
    config: &'a Config,
    writes: Vec<Write>,
    findings: Vec<Finding>,
}

#[derive(PartialEq, Eq)]
enum Role {
    Ingest,
    Execute,
}

impl Context<'_> {
    fn function(&mut self, position: usize) {
        let func = &self.items.funcs[position];
        let facts = &self.facts[position];
        for at in &facts.fixed_sleeps {
            let message = "waits a fixed duration instead of until an event or a deadline";
            self.report(&rules::FIXED_SLEEP, func, *at, message.to_owned());
        }
        if self.index.memos.contains(&position) {
            return self.memo(func, facts);
        }
        if self.index.is_projection(func) {
            return self.projection(func, facts);
        }
        self.input_literals(position);
        // A memo is asked with sources, not with an answer already worked
        // out of one: that answer is the derivation, left outside.
        let asked: Vec<(Loc, String)> = (facts.calls.iter())
            .filter_map(|call| {
                let (answer, source) = call.worked.as_ref()?;
                let callee = self.index.resolve(&call.name, func.file)?;
                let item = func.display();
                let memo = &self.items.funcs[callee].name;
                (self.index.memos.contains(&callee)).then(|| {
                    let message = format!(
                        "`{item}` works out `.{answer}()` from source `{source}` to ask memo `{memo}`"
                    );
                    (call.loc, message)
                })
            })
            .collect();
        for (at, message) in asked {
            self.report(&rules::DERIVES_OUTSIDE_MEMO, func, at, message);
        }
        if facts.writes.is_empty() && facts.forwards {
            // Handing a source to a function that writes it is a write.
            if let Some(source) = self.written(position) {
                // One helper deep. Further out is the main loop, which
                // reaches every phase.
                self.phase_mix(position, &source, 2);
            }
        }
        let holds_source = !self.index.places(func).params.is_empty();
        let marked = self.marked_role(func);
        if !facts.writes.is_empty() || (holds_source && marked.is_some()) {
            return self.writer(position, marked);
        }
        // A function that sequences ingest and execute steps is a loop. A
        // loop asks memos and passes their answers on: a condition it tests
        // on a source itself is the decision, left outside the memo.
        if self.sequences(position) {
            let item = func.display();
            // Branching on a memo's answer is what a loop does.
            let asks = |calls: &HashSet<String>| {
                calls.iter().any(|name| {
                    self.index.resolve(name, func.file).is_some_and(|callee| {
                        self.index.memos.contains(&callee)
                            || self
                                .query(callee, usize::MAX, &mut HashSet::new())
                                .is_some()
                    })
                })
            };
            let tested: Vec<Loc> = (self.facts[position].condition_calls.iter())
                .filter(|(_, calls)| !asks(calls))
                .map(|(at, _)| *at)
                .collect();
            for at in tested {
                let message = format!("`{item}` decides from source state while sequencing steps");
                self.report(&rules::DECIDES_OUTSIDE_MEMO, func, at, message);
            }
        }
        self.reader(position);
    }

    fn report(&mut self, rule: &'static Rule, func: &Func, at: Loc, message: String) {
        self.findings.push(Finding {
            rule,
            file: self.paths[func.file].to_owned(),
            line: at.line,
            column: at.column,
            item: func.display(),
            message,
        });
    }

    fn memo(&mut self, func: &Func, facts: &Facts) {
        let item = func.display();
        let takes_mut = syntax::receiver(func.sig).is_some_and(|r| r.mutability.is_some())
            || syntax::params(func.sig).any(|(_, ty)| syntax::is_mut_ref(ty));
        if takes_mut {
            let message = format!("memo `{item}` takes `&mut`");
            self.report(&rules::MEMO_IMPURE, func, signature(func), message);
        }
        let impure = facts.calls.iter().filter(|call| self.is_impure(&call.path));
        for call in impure.collect::<Vec<_>>() {
            let message = format!("memo `{item}` calls `{}`", call.path);
            self.report(&rules::MEMO_IMPURE, func, call.loc, message);
        }
        const CHANNELS: &[&str] = &[
            "send",
            "try_send",
            "recv",
            "try_recv",
            "recv_timeout",
            "lock",
            "spawn",
        ];
        for call in (facts.methods.iter()).filter(|call| CHANNELS.contains(&call.name.as_str())) {
            let message = format!("memo `{item}` calls `.{}()`", call.name);
            self.report(&rules::MEMO_IMPURE, func, call.loc, message);
        }
    }

    fn is_impure(&self, path: &str) -> bool {
        const IMPURE: &[&str] = &[
            "Instant::now",
            "SystemTime::now",
            "File::open",
            "File::create",
            "fs::",
            "env::",
            "process::",
            "net::",
            "thread::",
            "tokio::",
            "rand::",
        ];
        let path = format!("::{path}");
        let configured = self.config.impure.iter().map(String::as_str);
        IMPURE.iter().copied().chain(configured).any(|pattern| {
            let pattern = format!("::{pattern}");
            if pattern.ends_with("::") {
                path.contains(&pattern)
            } else {
                path.ends_with(&pattern)
            }
        })
    }

    fn projection(&mut self, func: &Func, facts: &Facts) {
        let shape = facts.shapes.iter().map(|(shape, at)| {
            let what = match shape {
                Shape::Closure => "runs a closure",
                Shape::Branch => "branches",
                Shape::Loop => "loops",
                Shape::Try => "uses `?`",
                Shape::Macro => "expands a macro",
            };
            (*at, what.to_owned())
        });
        let method = (facts.methods.iter())
            .filter(|call| !syntax::BORROWS.contains(&call.name.as_str()))
            .filter(|call| !self.projecting.contains(&call.name))
            .map(|call| (call.loc, format!("calls `.{}()`", call.name)));
        // A constructor such as `Some(..)` or another input's `new` computes nothing.
        let computes = |name: &str| name != "new" && name.starts_with(char::is_lowercase);
        let call = (facts.calls.iter())
            .filter(|call| computes(&call.name))
            .map(|call| (call.loc, format!("calls `{}`", call.path)));
        if let Some((at, what)) = shape.chain(method).chain(call).min() {
            let message = format!("input constructor `{}` {what}", func.display());
            self.report(&rules::INPUT_COMPUTES, func, at, message);
        }
    }

    /// An input built as a struct literal is a projection too.
    fn input_literals(&mut self, position: usize) {
        let func = &self.items.funcs[position];
        // `to_static` copies an input into its owned twin.
        if func.in_trait_impl && func.name == "to_static" {
            return;
        }
        let construction = &self.constructions[position];
        for literal in &construction.literals {
            let ty = self.index.literal_type(func, literal);
            if !self.index.is_input(ty) {
                continue;
            }
            let computed = (literal.fields.iter())
                .find_map(|field| Some((&field.name, construction.trace(field).computes?)));
            if let Some((field, what)) = computed {
                let message = format!("input `{ty}` is built with a computed `{field}`: {what}");
                self.report(&rules::INPUT_COMPUTES, func, literal.loc, message);
            }
        }
    }

    fn marked_role(&self, func: &Func) -> Option<Role> {
        let marker = (self.markers[func.file].iter())
            .filter(|marker| attached(marker, func.lines))
            .find_map(|marker| match marker.kind {
                MarkerKind::Ingest => Some(Role::Ingest),
                MarkerKind::Execute => Some(Role::Execute),
                _ => None,
            });
        marker.or_else(|| {
            let name = func.name.as_str();
            if name.starts_with("execute") {
                Some(Role::Execute)
            } else if ["process", "ingest", "dispatch"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                Some(Role::Ingest)
            } else {
                None
            }
        })
    }

    fn writer(&mut self, position: usize, marked: Option<Role>) {
        let func = &self.items.funcs[position];
        let facts = &self.facts[position];
        let item = func.display();
        let takes_answer = syntax::params(func.sig)
            .flat_map(|(_, ty)| syntax::named_types(ty))
            .any(|name| self.index.outputs.contains(&name));
        let role = marked.unwrap_or(if takes_answer {
            Role::Execute
        } else {
            Role::Ingest
        });
        let phase = match role {
            Role::Ingest => "ingest",
            Role::Execute => "execute",
        };
        if let Some((source, _)) = facts.writes.first() {
            // A function that writes mixes phases however far down the
            // memo is.
            self.phase_mix(position, source, usize::MAX);
        }
        for at in &facts.source_conditions {
            let message = format!("`{item}` decides from source state during {phase}");
            self.report(&rules::DECIDES_OUTSIDE_MEMO, func, *at, message);
        }
        // A fact worked out of a source where it is written is a decision
        // too, whether or not a branch tests it on the spot.
        // A source finding its own element to change, and a driver reading
        // the source it manages, are not judged here.
        let keeper = func
            .owner
            .as_ref()
            .is_some_and(|owner| self.index.sources.contains(owner) || owner.ends_with("Driver"));
        if !facts.writes.is_empty() && !keeper {
            let derived = facts.methods.iter().filter(|call| {
                let name = call.name.as_str();
                let direct = name == "dedup" || name.starts_with("sort");
                DERIVATIONS.contains(&name)
                    && name != "len"
                    && (direct || call.iterates)
                    && !call.fixed
            });
            let found: Vec<(Loc, String)> = derived
                .filter_map(|call| {
                    Some((
                        call.loc,
                        format!(
                            "`{item}` derives `.{}()` from source `{}` during {phase}",
                            call.name,
                            call.source.as_ref()?
                        ),
                    ))
                })
                .collect();
            // One chain is one derivation, however many steps it takes.
            let mut lines = HashSet::new();
            for (at, message) in found {
                let tested = facts.source_conditions.iter().any(|c| c.line == at.line);
                if !tested && lines.insert(at.line) {
                    self.report(&rules::DECIDES_OUTSIDE_MEMO, func, at, message);
                }
            }
        }
        if role == Role::Execute && facts.writes.is_empty() && !facts.forwards {
            let message = format!("`{item}` executes without writing its intent to the source");
            self.report(&rules::EXECUTE_NO_INTENT, func, signature(func), message);
        }
        // A source may change itself: its own methods are not a second
        // writer, nor are the free functions beside it that they call.
        let beside = |source: &str| {
            let declares = |ty: &syntax::TypeDef| {
                ty.name == source
                    && crate_of(self.crates, self.paths[ty.file])
                        == crate_of(self.crates, self.paths[func.file])
            };
            func.owner.is_none() && self.items.types.iter().any(declares)
        };
        let own = |source: &str| func.owner.as_deref() == Some(source) || beside(source);
        let (items, paths, crates) = (self.items, self.paths, self.crates);
        let home = crate_of(crates, paths[func.file]);
        for (source, loc) in facts.writes.iter().filter(|(source, _)| !own(source)) {
            // `Source` in one driver crate is not `Source` in another.
            let declaring: HashSet<String> = (items.types.iter())
                .filter(|ty| ty.name == *source)
                .map(|ty| crate_of(crates, paths[ty.file]))
                .collect();
            let key = match declaring.len() {
                0 | 1 => source.clone(),
                _ if declaring.contains(&home) => format!("{home}::{source}"),
                // Which of them is written cannot be told from the name.
                _ => continue,
            };
            self.writes.push(Write {
                key,
                source: source.clone(),
                func: position,
                loc: *loc,
                own: facts.own_writes.contains(loc),
            });
        }
    }

    fn phase_mix(&mut self, position: usize, source: &str, depth: usize) {
        let func = &self.items.funcs[position];
        let item = func.display();
        let Some((at, chain)) = self.query(position, depth, &mut HashSet::new()) else {
            return;
        };
        let (memo, via) = chain.split_last().unwrap();
        let name = |position: &usize| self.items.funcs[*position].name.clone();
        let via = match via {
            [] => String::new(),
            via => {
                let names: Vec<String> = via.iter().map(name).collect();
                format!(" through `{}`", names.join("` and `"))
            }
        };
        let message = format!(
            "`{item}` writes `{source}` and queries memo `{}`{via}",
            name(memo)
        );
        self.report(&rules::PHASE_MIX, func, at, message);
    }

    /// The first call that reaches a memo within `depth` calls, then the
    /// functions it goes through and the memo.
    fn query(
        &self,
        position: usize,
        depth: usize,
        seen: &mut HashSet<usize>,
    ) -> Option<(Loc, Vec<usize>)> {
        if depth == 0 || !seen.insert(position) {
            return None;
        }
        let callees = callees(self.items, self.facts, self.index, position);
        callees.into_iter().find_map(|(callee, at)| {
            if self.index.memos.contains(&callee) {
                return self.index.is_query(callee).then(|| (at, vec![callee]));
            }
            // A helper that writes and queries is reported itself.
            if !self.facts[callee].writes.is_empty() {
                return None;
            }
            let (_, mut chain) = self.query(callee, depth - 1, seen)?;
            chain.insert(0, callee);
            Some((at, chain))
        })
    }

    /// Whether a function calls an ingest or execute step, or a helper that
    /// writes a source.
    fn sequences(&self, position: usize) -> bool {
        let callees = callees(self.items, self.facts, self.index, position);
        callees.into_iter().any(|(callee, _)| {
            let step = &self.items.funcs[callee];
            let memo = self.index.memos.contains(&callee);
            !memo && (self.marked_role(step).is_some() || !self.facts[callee].writes.is_empty())
        })
    }

    /// The source a function writes through a helper it hands the source to.
    /// Calling an ingest or execute function is the main loop's job, so that
    /// does not count.
    fn written(&self, position: usize) -> Option<String> {
        let callees = callees(self.items, self.facts, self.index, position);
        callees.into_iter().find_map(|(callee, _)| {
            let helper = &self.items.funcs[callee];
            let phase = self.marked_role(helper).is_some() || self.index.memos.contains(&callee);
            let (source, _) = self.facts[callee].writes.first().filter(|_| !phase)?;
            Some(source.clone())
        })
    }

    fn reader(&mut self, position: usize) {
        let func = &self.items.funcs[position];
        let facts = &self.facts[position];
        let item = func.display();
        // `len` and the sorts act on a collection directly. The rest derive
        // only over an iteration: `Option::filter` and `a.min(b)` do not.
        let derivation = |call: &&syntax::MethodCall| {
            let name = call.name.as_str();
            let direct = name == "len" || name == "dedup" || name.starts_with("sort");
            DERIVATIONS.contains(&name) && (direct || call.iterates) && !call.fixed
        };
        let receiver = syntax::receiver(func.sig);

        let on_source = func
            .owner
            .as_ref()
            .is_some_and(|o| self.index.sources.contains(o));
        if on_source && receiver.is_some() && !func.in_trait_impl {
            let derived = facts.methods.iter().filter(derivation);
            let at = derived.map(|call| call.loc).min();
            if let Some(at) = at {
                let message = format!("`{item}` derives a fact on the source itself");
                self.report(&rules::DERIVES_OUTSIDE_MEMO, func, at, message);
            }
            return;
        }

        let takes_mut = receiver.is_some_and(|r| r.mutability.is_some())
            || syntax::params(func.sig).any(|(_, ty)| syntax::is_mut_ref(ty));
        let returns = matches!(func.sig.output, syn::ReturnType::Type(..));
        // The answer of a memo, reached directly or through plain functions,
        // that a branch or a closure then decides from.
        let decided = |name: &String| {
            let bound = |(local, call): &(String, String)| {
                call == name && facts.deciding_names.contains(local)
            };
            facts.deciding_calls.contains(name) || facts.bindings.iter().any(bound)
        };
        let memo = (facts.calls.iter())
            .filter(|call| decided(&call.name))
            .find_map(|call| {
                let callee = self.index.resolve(&call.name, func.file)?;
                if self.index.memos.contains(&callee) {
                    return self.index.is_query(callee).then(|| call.name.clone());
                }
                let (_, chain) = self.query(callee, usize::MAX, &mut HashSet::new())?;
                chain
                    .last()
                    .map(|memo| self.items.funcs[*memo].name.clone())
            });
        let cached = self.inside_memos.contains(&position);
        let decides_on_memo = memo.is_some();
        if let (Some(memo), true, false, false) = (memo, returns, takes_mut, cached) {
            let message = format!("`{item}` decides from memo `{memo}` outside a memo");
            self.report(&rules::DERIVES_OUTSIDE_MEMO, func, signature(func), message);
        }

        // A plain function that works a fact out of a source it is given.
        let given: HashSet<String> = syntax::params(func.sig)
            .filter(|(_, ty)| !syntax::is_mut_ref(ty))
            .filter(|(_, ty)| {
                syntax::plain_head(ty).is_some_and(|t| self.index.sources.contains(&t))
            })
            .map(|(name, _)| name)
            .collect();
        let from_source = |call: &&syntax::MethodCall| {
            call.root.as_ref().is_some_and(|root| given.contains(root))
        };
        // A function that builds an input answers to `input-computes`.
        let literals = self.constructions[position].literals.iter();
        let mut built = literals.map(|literal| self.index.literal_type(func, literal));
        let builds = built.any(|ty| self.index.is_input(ty));
        // A source compared with an input is the cache key of a hand-written
        // `ToStatic`.
        let keys = syntax::params(func.sig)
            .flat_map(|(_, ty)| syntax::named_types(ty))
            .any(|name| self.index.is_input(&name));
        // An input is a memo's key. A plain function that derives from one
        // is the memo's body without the memo.
        let keyed: HashSet<String> = syntax::params(func.sig)
            .filter(|(_, ty)| syntax::plain_head(ty).is_some_and(|t| self.index.is_input(&t)))
            .map(|(name, _)| name)
            .collect();
        let from_input = |call: &&syntax::MethodCall| {
            call.root.as_ref().is_some_and(|root| keyed.contains(root))
        };
        let plain = returns && !takes_mut && !cached && !builds && !func.in_trait_impl;
        if let (true, true, Some(call)) = (
            plain,
            given.is_empty(),
            facts.methods.iter().filter(derivation).find(from_input),
        ) {
            let root = call.root.as_deref().unwrap_or_default();
            let message = format!(
                "`{item}` derives `.{}()` from input `{root}` outside a memo",
                call.name
            );
            self.report(&rules::DERIVES_OUTSIDE_MEMO, func, call.loc, message);
        }
        if let (true, false, false, false) = (returns, takes_mut, cached, builds) {
            if let Some(call) = facts.methods.iter().filter(derivation).find(from_source) {
                let root = call.root.as_deref().unwrap_or_default();
                let message = format!("`{item}` derives `.{}()` from source `{root}`", call.name);
                self.report(&rules::DERIVES_OUTSIDE_MEMO, func, call.loc, message);
            } else if let (Some(at), false, false, false) = (
                facts.source_tests.iter().min(),
                given.is_empty(),
                decides_on_memo,
                keys,
            ) {
                let message = format!("`{item}` decides from source state outside a memo");
                self.report(&rules::DERIVES_OUTSIDE_MEMO, func, *at, message);
            }
        }

        let answers: HashSet<String> = syntax::params(func.sig)
            .filter(|(_, ty)| !syntax::is_array(ty))
            .filter(|(_, ty)| {
                let mut names = syntax::named_types(ty).into_iter();
                names.any(|name| self.index.outputs.contains(&name) && !self.index.is_input(&name))
            })
            .map(|(name, _)| name)
            .collect();
        for call in facts.methods.iter().filter(derivation) {
            if let Some(root) = call.root.as_ref().filter(|root| answers.contains(*root)) {
                let message = format!(
                    "`{item}` derives `.{}()` from memo output `{root}`",
                    call.name
                );
                self.report(&rules::DERIVES_OUTSIDE_MEMO, func, call.loc, message);
            }
        }
    }

    /// Report the writes to each source that come from outside its owner.
    fn single_writer(&mut self) {
        let writes = std::mem::take(&mut self.writes);
        let mut keys: Vec<&str> = writes.iter().map(|w| w.key.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            let of_source: Vec<&Write> = writes.iter().filter(|w| w.key == key).collect();
            let source = of_source[0].source.as_str();
            let (items, paths, crates) = (self.items, self.paths, self.crates);
            let krate = |w: &Write| crate_of(crates, paths[items.funcs[w.func].file]);
            let Some(home) = most_common(of_source.iter().map(|w| krate(w))) else {
                continue;
            };
            let owner = |w: &Write| items.funcs[w.func].owner.clone();
            let at_home = of_source.iter().filter(|w| krate(w) == home);
            // Within the owning crate only drivers compete. Its other types
            // and functions are the one runtime dispatch, or a driver's helpers.
            let driver =
                |owner: &Option<String>| owner.as_ref().is_some_and(|o| o.ends_with("Driver"));
            let owning_type =
                most_common(at_home.filter_map(|w| owner(w).filter(|o| o.ends_with("Driver"))));
            let mut reported = HashSet::new();
            for write in of_source {
                let func = &items.funcs[write.func];
                let outside = (krate(write) != home && !write.own)
                    || (driver(&func.owner) && func.owner != owning_type);
                if !outside || !reported.insert(write.func) {
                    continue;
                }
                let owner = match &owning_type {
                    Some(owner) => format!("`{owner}`"),
                    None => format!("the functions of `{}`", name_of(&home)),
                };
                let message = format!("`{}` writes `{source}`, which {owner} owns", func.display());
                self.report(&rules::SINGLE_WRITER, func, write.loc, message);
            }
        }
    }
}

/// The directory of the crate a file belongs to.
fn crate_of(crates: &[String], path: &str) -> String {
    let inside = |dir: &&String| dir.is_empty() || path.starts_with(&format!("{dir}/"));
    let found = crates.iter().filter(inside).max_by_key(|dir| dir.len());
    found.cloned().unwrap_or_default()
}

/// Where a function is named.
fn signature(func: &Func) -> Loc {
    Loc {
        line: func.lines.name,
        column: 1,
    }
}

fn most_common<T: Ord + Clone>(values: impl Iterator<Item = T>) -> Option<T> {
    let mut values: Vec<T> = values.collect();
    values.sort();
    let mut best: Option<(usize, T)> = None;
    for group in values.chunk_by(|a, b| a == b) {
        if best.as_ref().is_none_or(|(count, _)| group.len() > *count) {
            best = Some((group.len(), group[0].clone()));
        }
    }
    best.map(|(_, value)| value)
}

fn name_of(dir: &str) -> &str {
    match dir {
        "" => "this crate",
        dir => dir,
    }
}

/// Drop the findings an `allow` marker covers, and report markers that are
/// malformed, unattached or unused.
fn apply_markers(
    mut findings: Vec<Finding>,
    items: &Items,
    markers: &[&[Marker]],
    paths: &[&str],
) -> Vec<Finding> {
    let mut problems = Vec::new();
    for (file, markers) in markers.iter().enumerate() {
        let spans = (items
            .funcs
            .iter()
            .filter(|f| f.file == file)
            .map(|f| f.lines))
        .chain(
            items
                .types
                .iter()
                .filter(|t| t.file == file)
                .map(|t| t.lines),
        );
        let spans: Vec<syntax::Lines> = spans.collect();
        // The innermost item a marker is attached to.
        let item = |marker: &Marker| {
            let attached = spans.iter().filter(|lines| attached(marker, **lines));
            attached.max_by_key(|lines| lines.start).copied()
        };
        for marker in markers.iter() {
            let problem = match &marker.kind {
                MarkerKind::Invalid(text) => Some(format!("unknown marker `{text}`")),
                MarkerKind::Allow { rule, .. } if rules::rule(rule).is_none() => {
                    Some(format!("`allow` names the unknown rule `{rule}`"))
                }
                MarkerKind::Allow { reason, .. } if reason.is_empty() => {
                    Some("`allow` needs a reason after the rule".to_owned())
                }
                MarkerKind::Allow { rule, .. } => {
                    let (start, end) = match item(marker) {
                        Some(lines) => (lines.start, lines.end),
                        None => (marker.target, marker.target),
                    };
                    let before = findings.len();
                    findings.retain(|finding| {
                        finding.file != paths[file]
                            || finding.rule.id != rule
                            || !(start..=end).contains(&finding.line)
                    });
                    (findings.len() == before).then(|| format!("`allow({rule})` allows nothing"))
                }
                _ if item(marker).is_none() => {
                    Some("the marker is not directly above an item".to_owned())
                }
                _ => None,
            };
            if let Some(message) = problem {
                problems.push(Finding {
                    rule: &rules::MARKER,
                    file: paths[file].to_owned(),
                    line: marker.line,
                    column: 1,
                    item: String::new(),
                    message,
                });
            }
        }
    }
    findings.extend(problems);
    findings
}
