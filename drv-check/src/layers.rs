//! Crate tiers, read from directory names and `Cargo.toml` files.
//!
//! `crates/driver-mic/core` is the core of driver `driver-mic`. The tiers,
//! lowest first, are `state-*`, `platform-*`, `driver-*` and `runtime*`.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::rules;
use crate::Finding;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    State,
    Platform,
    Driver,
    Runtime,
}

struct Member {
    dir: String,
    name: String,
    text: String,
    /// The tier and the directory that names it, such as `driver-mic`.
    tier: Option<(Tier, String)>,
    /// `core` or `native*`, from the directory below the tier.
    side: String,
    /// Dependency name in the manifest and the member it resolves to.
    dependencies: Vec<(String, usize)>,
}

/// `manifests` holds each `Cargo.toml` as its directory and its text.
pub fn check(manifests: &[(String, String)]) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut members = Vec::new();
    let mut tables = Vec::new();
    let mut shared: HashMap<String, toml::Value> = HashMap::new();
    for (dir, text) in manifests {
        let table = match text.parse::<toml::Table>() {
            Ok(table) => table,
            Err(error) => {
                findings.push(Finding {
                    rule: &rules::PARSE,
                    file: manifest_path(dir),
                    line: 1,
                    column: 1,
                    item: String::new(),
                    message: format!("the manifest does not parse: {}", error.message()),
                });
                continue;
            }
        };
        if let Some(dependencies) = lookup(&table, &["workspace", "dependencies"]) {
            for (name, value) in dependencies {
                shared.insert(name.clone(), rebase(value, dir));
            }
        }
        let Some(name) = lookup(&table, &["package"]).and_then(|p| p.get("name")?.as_str()) else {
            continue;
        };
        let (tier, side) = classify(dir);
        members.push(Member {
            dir: dir.clone(),
            name: name.to_owned(),
            text: text.clone(),
            tier,
            side,
            dependencies: Vec::new(),
        });
        tables.push(table);
    }

    let by_dir: HashMap<&str, usize> =
        (members.iter().enumerate().map(|(i, m)| (m.dir.as_str(), i))).collect();
    let by_name: HashMap<&str, usize> = (members
        .iter()
        .enumerate()
        .map(|(i, m)| (m.name.as_str(), i)))
    .collect();
    let resolved: Vec<Vec<(String, usize)>> = (members.iter().zip(&tables))
        .map(|(member, table)| {
            (dependencies(table).into_iter())
                .filter_map(|(key, value)| {
                    let value = match value.get("workspace").and_then(toml::Value::as_bool) {
                        Some(true) => shared.get(&key)?.clone(),
                        _ => rebase(&value, &member.dir),
                    };
                    let package = value.get("package").and_then(toml::Value::as_str);
                    let target = match value.get("path").and_then(toml::Value::as_str) {
                        Some(path) => by_dir.get(path).copied(),
                        None => by_name.get(package.unwrap_or(&key)).copied(),
                    };
                    Some((key, target?))
                })
                .collect()
        })
        .collect();
    for (member, dependencies) in members.iter_mut().zip(resolved) {
        member.dependencies = dependencies;
    }

    for (from, member) in members.iter().enumerate() {
        for (target, path) in reachable(&members, from) {
            let Some(reason) = forbidden(member, &members[target], path.len() == 1) else {
                continue;
            };
            let first = &member.dependencies[path[0]].0;
            let via = match path.len() {
                1 => String::new(),
                _ => format!(" through `{first}`"),
            };
            let declared = |line: &&str| line.trim_start().starts_with(first.as_str());
            let line = member.text.lines().position(|line| declared(&line));
            findings.push(Finding {
                rule: &rules::LAYER_DEPS,
                file: manifest_path(&member.dir),
                line: line.map_or(1, |line| line + 1),
                column: 1,
                item: member.name.clone(),
                message: format!(
                    "`{}` depends on `{}`{via}: {reason}",
                    member.name, members[target].name
                ),
            });
        }
    }
    findings
}

fn manifest_path(dir: &str) -> String {
    match dir {
        "" => "Cargo.toml".to_owned(),
        dir => format!("{dir}/Cargo.toml"),
    }
}

fn lookup<'a>(table: &'a toml::Table, path: &[&str]) -> Option<&'a toml::Table> {
    path.iter()
        .try_fold(table, |table, key| table.get(*key)?.as_table())
}

/// Express a dependency's `path` from the checked root instead of from the
/// manifest that declares it.
fn rebase(value: &toml::Value, dir: &str) -> toml::Value {
    let mut value = match value {
        toml::Value::Table(_) => value.clone(),
        version => toml::Value::Table(toml::Table::from_iter([(
            "version".to_owned(),
            version.clone(),
        )])),
    };
    if let Some(path) = value.get("path").and_then(toml::Value::as_str) {
        let mut parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        let joined = toml::Value::String(parts.join("/"));
        value
            .as_table_mut()
            .unwrap()
            .insert("path".to_owned(), joined);
    }
    value
}

fn classify(dir: &str) -> (Option<(Tier, String)>, String) {
    let parts: Vec<&str> = dir.split('/').collect();
    let tier_of = |part: &str| {
        if part.starts_with("state-") {
            Some(Tier::State)
        } else if part.starts_with("platform-") {
            Some(Tier::Platform)
        } else if part.starts_with("driver-") {
            Some(Tier::Driver)
        } else if part == "runtime" || part.starts_with("runtime-") {
            Some(Tier::Runtime)
        } else {
            None
        }
    };
    let found = (parts.iter().enumerate())
        .rev()
        .find_map(|(at, part)| Some((at, tier_of(part)?)));
    match found {
        Some((at, tier)) => {
            let side = parts.get(at + 1).copied().unwrap_or_default();
            (Some((tier, parts[at].to_owned())), side.to_owned())
        }
        None => (None, String::new()),
    }
}

/// The dependencies a crate builds with, on every target.
fn dependencies(table: &toml::Table) -> BTreeMap<String, toml::Value> {
    let mut found = BTreeMap::new();
    let mut add = |table: Option<&toml::Table>| {
        for (name, value) in table.into_iter().flatten() {
            found.insert(name.clone(), value.clone());
        }
    };
    add(lookup(table, &["dependencies"]));
    for target in lookup(table, &["target"])
        .into_iter()
        .flat_map(|t| t.values())
    {
        add(target.get("dependencies").and_then(toml::Value::as_table));
    }
    found
}

/// Every member a crate depends on, with the indices of the dependencies
/// that lead there.
fn reachable(members: &[Member], from: usize) -> Vec<(usize, Vec<usize>)> {
    let mut seen = HashSet::from([from]);
    let mut found: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut queue: Vec<(usize, Vec<usize>)> = vec![(from, Vec::new())];
    while !queue.is_empty() {
        let mut next = Vec::new();
        for (at, path) in queue {
            for (index, (_, target)) in members[at].dependencies.iter().enumerate() {
                if seen.insert(*target) {
                    let mut path = path.clone();
                    path.push(index);
                    found.push((*target, path.clone()));
                    next.push((*target, path));
                }
            }
        }
        queue = next;
    }
    found
}

/// `direct` is whether `from` names `to` in its own manifest.
fn forbidden(from: &Member, to: &Member, direct: bool) -> Option<&'static str> {
    if from.side == "core" && to.side.starts_with("native") {
        return Some("a core crate knows nothing about any platform");
    }
    let (from_tier, from_unit) = from.tier.as_ref()?;
    let (to_tier, to_unit) = to.tier.as_ref()?;
    if from_tier < to_tier {
        return Some(match from_tier {
            Tier::State => "a state crate depends on no platform, driver or runtime crate",
            Tier::Platform => "a platform crate sits below the drivers and the runtime",
            _ => "the runtime composes drivers, so a driver cannot depend on it",
        });
    }
    if *from_tier == Tier::Driver && *to_tier == Tier::Driver && from_unit != to_unit {
        return Some("drivers must not know about each other");
    }
    // A platform crate may sit on a state crate, so only the driver's own
    // dependency counts.
    if *from_tier == Tier::Driver && *to_tier == Tier::State && direct {
        return Some(
            "a driver knows no user-decision source: shared value types live in a primitive crate",
        );
    }
    None
}
