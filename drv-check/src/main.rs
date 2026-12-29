use std::path::PathBuf;
use std::process::ExitCode;

use drv_check::report::{self, Baseline};
use drv_check::{rules, Level, RULES};

const USAGE: &str = "\
Check a drv application against EXAMPLE-ARCH.md.

Usage: drv-check [ROOT] [OPTIONS]

  ROOT                    Directory to check. Defaults to the current one.
  --json                  Print every finding as JSON.
  --brief                 Print each finding as a task for a reviewer: the
                          question to answer, what does not excuse it, the fix
                          and the code.
  --baseline FILE         Accept the errors recorded in FILE.
  --write-baseline FILE   Record the current errors in FILE.
  --rules                 List the rules.
  --explain RULE          Describe one rule.

Exits with 1 when an error is outside the baseline. Suspects never fail.";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("drv-check: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<ExitCode, String> {
    let mut root = PathBuf::from(".");
    let mut json = false;
    let mut brief = false;
    let mut baseline = None;
    let mut write_baseline = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            "--rules" => {
                for rule in RULES {
                    println!("{:<22}{}", rule.id, rule.summary);
                }
                return Ok(ExitCode::SUCCESS);
            }
            "--explain" => {
                let id = value()?;
                let rule = rules::rule(&id).ok_or(format!("unknown rule `{id}`"))?;
                print!("{}", report::explain(rule));
                return Ok(ExitCode::SUCCESS);
            }
            "--json" => json = true,
            "--brief" => brief = true,
            "--baseline" => baseline = Some(value()?),
            "--write-baseline" => write_baseline = Some(value()?),
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            path => root = PathBuf::from(path),
        }
    }

    let findings = drv_check::check_dir(&root)?;
    if let Some(path) = write_baseline {
        let text = Baseline::of(&findings).render();
        std::fs::write(&path, text).map_err(|error| format!("{path}: {error}"))?;
    }
    let baseline = match baseline {
        Some(path) => {
            let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
            Baseline::parse(&text).map_err(|error| format!("{path}: {error}"))?
        }
        None => Baseline::default(),
    };
    let accepted = baseline.accepts(&findings);
    if json {
        print!("{}", report::json(&findings, &accepted));
    } else if brief {
        let source = |file: &str| std::fs::read_to_string(root.join(file)).ok();
        print!("{}", report::brief(&findings, &accepted, source));
    } else {
        print!("{}", report::text(&findings, &accepted));
    }
    let failed = |(finding, accepted): (&drv_check::Finding, &bool)| {
        finding.rule.level == Level::Error && !accepted
    };
    Ok(match findings.iter().zip(&accepted).any(failed) {
        true => ExitCode::FAILURE,
        false => ExitCode::SUCCESS,
    })
}
