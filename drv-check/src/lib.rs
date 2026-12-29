//! Check a `drv` application against the query-driven architecture described
//! in [`EXAMPLE-ARCH.md`](https://github.com/algesten/drv/blob/main/EXAMPLE-ARCH.md).
//!
//! `drv-check` is an optional extra beside `drv`. It reads source text and
//! `Cargo.toml` files and never takes part in compiling the application, so
//! it adds nothing to build times. The [`rules`] module is the catalogue of
//! what it checks. The README lists how the role of each item is inferred.
//!
//! Three comments adjust the result where inference falls short:
//!
//! ```text
//! // drv: source
//! pub struct Clock { pub now: Instant }
//!
//! // drv: execute
//! fn open(&self, cap: &mut MicCapture) { /* … */ }
//!
//! // drv: allow(decides-outside-memo) the worker reports no id on close
//! if cap.device_id.is_none() { return; }
//! ```

use std::path::Path;

mod check;
mod layers;
pub mod report;
pub mod rules;
mod syntax;

pub use rules::{Level, Rule, RULES};

/// Project settings, read from `drv-check.toml` in the checked root.
#[derive(Default)]
pub struct Config {
    /// Paths below the root to leave unchecked.
    pub exclude: Vec<String>,
    /// Types to treat as sources in addition to the inferred ones.
    pub sources: Vec<String>,
    /// Paths a memo must not call, such as `reqwest::`, in addition to the
    /// built-in ones.
    pub impure: Vec<String>,
}

#[derive(Debug)]
pub struct Finding {
    pub rule: &'static Rule,
    /// Path from the checked root, with `/` separators.
    pub file: String,
    pub line: usize,
    pub column: usize,
    /// The function or crate the finding is in.
    pub item: String,
    pub message: String,
}

/// Check every crate below `root`.
pub fn check_dir(root: &Path) -> Result<Vec<Finding>, String> {
    let config = read_config(root)?;
    let mut files = Vec::new();
    let mut manifests = Vec::new();
    collect(root, "", &config, &mut files, &mut manifests)?;
    Ok(check_files(&files, &manifests, &config))
}

fn read_config(root: &Path) -> Result<Config, String> {
    let path = root.join("drv-check.toml");
    if !path.exists() {
        return Ok(Config::default());
    }
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
    let text = std::fs::read_to_string(&path).map_err(|e| failed(&e))?;
    let table = text.parse::<toml::Table>().map_err(|e| failed(&e))?;
    let mut config = Config::default();
    for (key, value) in &table {
        let list = match key.as_str() {
            "exclude" => &mut config.exclude,
            "sources" => &mut config.sources,
            "impure" => &mut config.impure,
            _ => return Err(failed(&format!("unknown key `{key}`"))),
        };
        let strings = value.as_array().and_then(|values| {
            let strings = values.iter().map(|v| v.as_str().map(str::to_owned));
            strings.collect::<Option<Vec<String>>>()
        });
        *list = strings.ok_or_else(|| failed(&format!("`{key}` must be a list of strings")))?;
    }
    Ok(config)
}

fn collect(
    root: &Path,
    dir: &str,
    config: &Config,
    files: &mut Vec<(String, String)>,
    manifests: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{}: {error}", root.join(dir).display());
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(root.join(dir)).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, entry.file_type().map_err(failed)?.is_dir()));
    }
    entries.sort();
    for (name, is_dir) in entries {
        let path = match dir {
            "" => name.clone(),
            dir => format!("{dir}/{name}"),
        };
        let excluded = |prefix: &String| path == *prefix || path.starts_with(&format!("{prefix}/"));
        if name.starts_with('.') || config.exclude.iter().any(excluded) {
            continue;
        }
        if is_dir {
            if name != "target" && name != "node_modules" {
                collect(root, &path, config, files, manifests)?;
            }
        } else if name == "Cargo.toml" {
            let text = std::fs::read_to_string(root.join(&path)).map_err(failed)?;
            manifests.push((dir.to_owned(), text));
        } else if name.ends_with(".rs") {
            let text = std::fs::read_to_string(root.join(&path)).map_err(failed)?;
            files.push((path, text));
        }
    }
    Ok(())
}

/// Check sources held in memory. `files` pairs each `.rs` path with its
/// text. `manifests` pairs each crate directory with its `Cargo.toml` text.
/// The root crate's directory is the empty string.
pub fn check_files(
    files: &[(String, String)],
    manifests: &[(String, String)],
    config: &Config,
) -> Vec<Finding> {
    let crates: Vec<String> = manifests.iter().map(|(dir, _)| dir.clone()).collect();
    let mut findings = layers::check(manifests);
    findings.extend(check::check(files, &crates, config));
    findings.sort_by(|a, b| {
        let key = |f: &Finding| (f.file.clone(), f.line, f.column, f.rule.id);
        key(a).cmp(&key(b))
    });
    findings
}
