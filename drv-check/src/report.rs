//! Present findings, and hold existing ones in a baseline so that only new
//! breaches fail the check.

use std::collections::BTreeMap;
use std::fmt::Write;

use crate::rules::{Level, Rule};
use crate::Finding;

/// Accepted findings: how many of each rule every item may have. Lines are
/// left out so that a baseline survives unrelated edits.
#[derive(Default)]
pub struct Baseline(BTreeMap<(String, String, String), usize>);

impl Baseline {
    pub fn parse(text: &str) -> Result<Baseline, String> {
        let mut baseline = Baseline::default();
        for (number, line) in text.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            let count = fields.first().and_then(|count| count.parse::<usize>().ok());
            let (Some(count), [_, rule, file, item]) = (count, fields.as_slice()) else {
                return Err(format!("baseline line {} is malformed", number + 1));
            };
            let key = (rule.to_string(), file.to_string(), item.to_string());
            baseline.0.insert(key, count);
        }
        Ok(baseline)
    }

    /// The baseline that accepts every error among `findings`.
    pub fn of(findings: &[Finding]) -> Baseline {
        let mut baseline = Baseline::default();
        for finding in findings.iter().filter(|f| f.rule.level == Level::Error) {
            *baseline.0.entry(key(finding)).or_default() += 1;
        }
        baseline
    }

    pub fn render(&self) -> String {
        let mut text = "# drv-check baseline: count, rule, file, item\n".to_owned();
        for ((rule, file, item), count) in &self.0 {
            writeln!(text, "{count}\t{rule}\t{file}\t{item}").unwrap();
        }
        text
    }

    /// Whether each finding is accepted, in order.
    pub fn accepts(&self, findings: &[Finding]) -> Vec<bool> {
        let mut left = self.0.clone();
        let accept = |finding: &Finding| match left.get_mut(&key(finding)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                true
            }
            _ => false,
        };
        findings.iter().map(accept).collect()
    }
}

fn key(finding: &Finding) -> (String, String, String) {
    let rule = finding.rule.id.to_owned();
    (rule, finding.file.clone(), finding.item.clone())
}

/// The findings as compiler-style diagnostics, new ones only, and a summary.
pub fn text(findings: &[Finding], accepted: &[bool]) -> String {
    let mut out = String::new();
    for (finding, _) in findings
        .iter()
        .zip(accepted)
        .filter(|(_, accepted)| !**accepted)
    {
        let Finding {
            rule,
            file,
            line,
            column,
            message,
            ..
        } = finding;
        let level = level(rule);
        writeln!(out, "{level}[{}]: {message}", rule.id).unwrap();
        writeln!(out, "  --> {file}:{line}:{column}").unwrap();
        writeln!(out, "   = {} {}\n", rule.summary, rule.fix).unwrap();
    }
    let count = |wanted: Level, accepted_too: bool| {
        let matching = findings.iter().zip(accepted);
        let matching = matching.filter(|(f, a)| f.rule.level == wanted && **a == accepted_too);
        matching.count()
    };
    writeln!(
        out,
        "{} errors, {} in the baseline, {} suspects",
        count(Level::Error, false),
        count(Level::Error, true),
        count(Level::Suspect, false),
    )
    .unwrap();
    out
}

fn level(rule: &Rule) -> &'static str {
    match rule.level {
        Level::Error => "error",
        Level::Suspect => "suspect",
    }
}

/// Every finding as a JSON array, for a reviewer or another tool.
pub fn json(findings: &[Finding], accepted: &[bool]) -> String {
    let mut out = "[".to_owned();
    for (index, (finding, accepted)) in findings.iter().zip(accepted).enumerate() {
        let separator = if index == 0 { "\n" } else { ",\n" };
        write!(
            out,
            "{separator}  {{\"rule\":{},\"level\":{},\"invariant\":{},\"file\":{},\"line\":{},\
             \"column\":{},\"item\":{},\"message\":{},\"question\":{},\"no_excuse\":{},\
             \"baseline\":{accepted}}}",
            quote(finding.rule.id),
            quote(level(finding.rule)),
            finding.rule.invariant,
            quote(&finding.file),
            finding.line,
            finding.column,
            quote(&finding.item),
            quote(&finding.message),
            quote(finding.rule.question),
            quote(finding.rule.no_excuse),
        )
        .unwrap();
    }
    out.push_str("\n]\n");
    out
}

fn quote(text: &str) -> String {
    let mut out = "\"".to_owned();
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One rule in full, as `--explain` prints it.
pub fn explain(rule: &Rule) -> String {
    let invariant = match rule.invariant {
        0 => String::new(),
        n => format!(", invariant {n}"),
    };
    let section = match rule.section {
        "" => String::new(),
        section => format!("\nSee     EXAMPLE-ARCH.md#{section}"),
    };
    format!(
        "{} ({}{invariant})\n\n{}\n\nDetects {}\n\nAsk     {} No is a breach.{}\n\nFix     {}{section}\n",
        rule.id,
        level(rule),
        rule.summary,
        rule.detects,
        rule.question,
        no_excuse(rule),
        rule.fix,
    )
}

fn no_excuse(rule: &Rule) -> String {
    match rule.no_excuse {
        "" => String::new(),
        text => format!(" {text}"),
    }
}

/// One self-contained task per finding, for a reviewer that has not read
/// the architecture. `source` reads a checked file by its path.
pub fn brief(
    findings: &[Finding],
    accepted: &[bool],
    source: impl Fn(&str) -> Option<String>,
) -> String {
    let mut out = "Each finding below carries one question. Answer it from the code shown, \
                   opening the file when the excerpt is too short.\n\
                   BREACH  the answer is no. What the code is for, how small it is and how \
                   hard the fix is do not matter.\n\
                   MISREAD the answer is yes. Quote the code that shows it.\n"
        .to_owned();
    let open = findings
        .iter()
        .zip(accepted)
        .filter(|(_, accepted)| !**accepted);
    for (number, (finding, _)) in open.enumerate() {
        let Finding {
            rule,
            file,
            line,
            item,
            message,
            ..
        } = finding;
        writeln!(out, "\n## {}. {} ({})", number + 1, rule.id, level(rule)).unwrap();
        writeln!(out, "Where     {file}:{line} in `{item}`").unwrap();
        writeln!(out, "Finding   {message}").unwrap();
        writeln!(out, "Rule      {}", rule.summary).unwrap();
        writeln!(out, "Question  {}", rule.question).unwrap();
        if !rule.no_excuse.is_empty() {
            writeln!(out, "No excuse {}", rule.no_excuse).unwrap();
        }
        writeln!(out, "Fix       {}", rule.fix).unwrap();
        let Some(text) = source(file) else { continue };
        let first = line.saturating_sub(7).max(1);
        for (at, code) in (first..).zip(text.lines().skip(first - 1)).take(22) {
            let mark = if at == *line { '>' } else { ' ' };
            writeln!(out, "{mark}{at:>5} | {code}").unwrap();
        }
    }
    out
}
