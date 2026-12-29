//! `EXAMPLE-ARCH.md` and the rule catalogue describe the same architecture.
//! The document's own examples must pass the rules, its anti-patterns must
//! fail them, and each side must name the other.

use std::collections::BTreeSet;

use drv_check::{check_files, Config, RULES};

const DOCUMENT: &str = include_str!("../../EXAMPLE-ARCH.md");

#[test]
fn the_examples_pass_and_the_anti_patterns_fail() {
    let mut examples = Vec::new();
    let mut anti_patterns = Vec::new();
    for (index, block) in rust_blocks().into_iter().enumerate() {
        let path = format!("crates/runtime/src/example_{index}.rs");
        // Statements such as the main loop parse once wrapped in a function.
        let wrapped = format!("fn example() {{\n{block}\n}}");
        let text = match (syn::parse_file(&block), syn::parse_file(&wrapped)) {
            (Ok(_), _) => block.clone(),
            (Err(_), Ok(_)) => wrapped,
            (Err(_), Err(_)) => continue,
        };
        match block.contains("ANTI-PATTERN") {
            true => anti_patterns.push((path, text)),
            false => examples.push((path, text)),
        }
    }
    assert!(
        examples.len() >= 20,
        "only {} examples parsed",
        examples.len()
    );

    let findings = check_files(&examples, &[], &Config::default());
    let lines: Vec<String> = (findings.iter())
        .map(|f| format!("{} {}:{} {}", f.rule.id, f.file, f.line, f.message))
        .collect();
    assert!(
        lines.is_empty(),
        "the document breaks its own rules:\n{}",
        lines.join("\n")
    );

    let findings = check_files(&anti_patterns, &[], &Config::default());
    let rules: Vec<&str> = findings.iter().map(|f| f.rule.id).collect();
    assert_eq!(rules, ["input-computes"]);
}

fn rust_blocks() -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in DOCUMENT.lines() {
        match &mut current {
            None if line == "```rust" => current = Some(String::new()),
            None => {}
            Some(block) if line == "```" => blocks.push(std::mem::take(block)),
            Some(block) => {
                block.push_str(line);
                block.push('\n');
            }
        }
        if line == "```" {
            current = None;
        }
    }
    blocks
}

#[test]
fn every_rule_points_at_a_section_that_names_it() {
    let anchors: BTreeSet<String> = (DOCUMENT.lines())
        .filter(|line| line.starts_with('#'))
        .map(|line| {
            let title = line.trim_start_matches('#').trim().to_lowercase();
            let kept = title
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-');
            kept.collect::<String>().replace(' ', "-")
        })
        .collect();
    // A tag reads *drv-check: `one`, `two`*.
    let tagged: BTreeSet<&str> = (DOCUMENT.split("*drv-check: ").skip(1))
        .filter_map(|rest| rest.split('*').next())
        .flat_map(|tag| tag.split('`').skip(1).step_by(2))
        .collect();
    let architecture: BTreeSet<&str> = (RULES.iter())
        .filter(|rule| rule.invariant > 0)
        .map(|rule| rule.id)
        .collect();
    assert_eq!(
        tagged, architecture,
        "the document's tags and the rules differ"
    );
    for rule in RULES.iter().filter(|rule| rule.invariant > 0) {
        assert!(
            anchors.contains(rule.section),
            "{} names no section",
            rule.id
        );
        assert!(rule.invariant <= 4);
    }
}
