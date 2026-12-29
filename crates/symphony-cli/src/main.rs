//! CLI entrypoint for `git-symphony`.

#![forbid(unsafe_code)]

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use symphony_cli::commands::worker;
use symphony_core::metadata::{PROGRAM_NAME, version_banner};

const EXIT_USAGE: u8 = 2;

const USAGE_TEXT: &str = "\
git-symphony — Git-native rolling-frontier merge train orchestrator for Taskalisk DAGs

Usage:
  git symphony <command> [options]

General:
  version, --version Print version
  help, --help       Show this help
";

fn run<I, Out, Err>(mut args: I, stdout: &mut Out, stderr: &mut Err) -> ExitCode
where
    I: Iterator<Item = String>,
    Out: Write,
    Err: Write,
{
    let Some(cmd) = args.next() else {
        let _ = stdout.write_all(USAGE_TEXT.as_bytes());
        return ExitCode::from(EXIT_USAGE);
    };

    match cmd.as_str() {
        "--help" | "-h" | "help" => {
            if stdout.write_all(USAGE_TEXT.as_bytes()).is_err() {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        "--version" | "version" => {
            if writeln!(stdout, "{}", version_banner()).is_err() {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        "claim-next" => {
            let rest: Vec<String> = args.collect();
            ExitCode::from(worker::cmd_claim_next(&rest, stdout, stderr))
        }
        "merge-to-train" => {
            let rest: Vec<String> = args.collect();
            ExitCode::from(worker::cmd_merge_to_train(&rest, stdout, stderr))
        }
        "park" => {
            let rest: Vec<String> = args.collect();
            ExitCode::from(worker::cmd_park(&rest, stdout, stderr))
        }
        "unpark" => {
            let rest: Vec<String> = args.collect();
            ExitCode::from(worker::cmd_unpark(&rest, stdout, stderr))
        }
        "reclaim" | "unclaim" => {
            let rest: Vec<String> = args.collect();
            ExitCode::from(worker::cmd_reclaim(&rest, stdout, stderr))
        }
        unknown => {
            let _ = writeln!(
                stderr,
                "{PROGRAM_NAME}: unknown command: {unknown} (run 'git symphony --help')"
            );
            ExitCode::from(EXIT_USAGE)
        }
    }
}

fn main() -> ExitCode {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run(env::args().skip(1), &mut stdout, &mut stderr)
}
