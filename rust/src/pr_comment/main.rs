mod details;
mod report;
mod sections;
mod text;

use clap::{Parser, ValueEnum};
use serde_json::Value;
use std::fs;
use std::io::{self, Read, Write};
use std::process::ExitCode;
use text::*;

#[derive(Clone, Copy, ValueEnum)]
enum Gate {
    None,
    High,
    Critical,
}

#[derive(Parser)]
#[command(
    name = "crg-render-pr-comment",
    about = "Render a risk-scored PR comment from code-review-graph detect-changes JSON."
)]
struct Args {
    /// Path to detect-changes JSON output, or '-' for stdin.
    #[arg(long, default_value = "-")]
    input: String,
    /// Path to write the Markdown comment, or '-' for stdout.
    #[arg(long, default_value = "-")]
    output: String,
    /// Fail the gate with exit 3 when the score reaches the threshold.
    #[arg(long, value_enum, default_value = "none")]
    fail_on_risk: Gate,
    #[arg(long, default_value_t = 10, allow_negative_numbers = true)]
    max_functions: i64,
    #[arg(long, default_value_t = 5, allow_negative_numbers = true)]
    max_flows: i64,
    /// Add graph context for a comma-separated list of sections, or all.
    #[arg(long, default_value = "", value_name = "SECTIONS")]
    details: String,
    /// Skip writing the Markdown body (gate-only mode).
    #[arg(long)]
    quiet: bool,
}
impl Args {
    fn read(&self) -> io::Result<String> {
        if self.input != "-" {
            return fs::read_to_string(&self.input);
        }
        let mut s = String::new();
        io::stdin().read_to_string(&mut s)?;
        Ok(s)
    }
    fn write(&self, body: &str) -> io::Result<()> {
        let artifact = format!("{body}\n");
        if self.output == "-" {
            io::stdout().lock().write_all(artifact.as_bytes())
        } else {
            fs::write(&self.output, artifact)
        }
    }
    fn run(&self) -> u8 {
        let requested = match details::parse(&self.details) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: argument --details: {e}");
                return 2;
            }
        };
        let input = match self.read() {
            Ok(s) => s,
            Err(e) => {
                file_error("read input", &self.input, &e);
                return 2;
            }
        };
        let report = serde_json::from_str::<Value>(&input)
            .ok()
            .filter(Value::is_object);
        let mut status = 0;
        let body = if let Some(report) = &report {
            match report::render(report, self.max_functions, self.max_flows, &requested) {
                Ok(body) => body,
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    return 1;
                }
            }
        } else {
            let mut lines = base();
            if input.trim() == "No changes detected." {
                lines.push("No analyzable code changes detected against the base branch.".into());
            } else {
                status = 4;
                let detail = input.trim().chars().take(400).collect::<String>();
                eprintln!(
                    "ERROR: detect-changes produced no analysis; this is NOT an all-clear: {}",
                    if detail.is_empty() {
                        "(no output)"
                    } else {
                        &detail
                    }
                );
                let escaped = escape(&input, 400);
                lines.extend(["**The change analysis did not run, so this pull request has not been reviewed by code-review-graph.** This is not an all-clear.","","```",if escaped.is_empty(){"(no output)"}else{&escaped},"```"].map(str::to_owned));
            }
            finish(lines)
        };
        if !self.quiet
            && let Err(e) = self.write(&body)
        {
            file_error("write output", &self.output, &e);
            return 2;
        }
        if let Some(report) = report {
            let threshold = match self.fail_on_risk {
                Gate::None => None,
                Gate::High => Some(("high", 0.7)),
                Gate::Critical => Some(("critical", 0.85)),
            };
            let n = score(&report["risk_score"]).expect("risk was validated during rendering");
            if let Some((name, threshold)) = threshold
                && n >= threshold
            {
                eprintln!(
                    "ERROR: Risk gate breached: overall risk {n:.2} >= {name} threshold {threshold:.2}"
                );
                return 3;
            }
        }
        status
    }
}
fn file_error(action: &str, path: &str, e: &io::Error) {
    if let Some(errno) = e.raw_os_error() {
        let full = e.to_string();
        let message = full
            .split_once(" (os error ")
            .map_or(full.as_str(), |p| p.0);
        eprintln!("ERROR: Cannot {action} file {path}: [Errno {errno}] {message}: '{path}'");
    } else {
        eprintln!("ERROR: Cannot {action} file {path}: {e}");
    }
}
fn main() -> ExitCode {
    ExitCode::from(Args::parse().run())
}
