//! CLI entrypoint for `git-symphony`.

#![forbid(unsafe_code)]

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use symphony_core::metadata::{PROGRAM_NAME, version_banner};

const EXIT_USAGE: u8 = 2;

const USAGE_TEXT: &str = "\
git-symphony — Git-native rolling-frontier merge train orchestrator for Taskalisk DAGs

Usage:
  git symphony <command> [options]

Concert commands:
  init               Initialize a concert (or adopt an existing train via --adopt-train --boarded)
  status             Show concert state, claims, holds, parked tasks, discoveries, and frontier
  frontier           Compute the current admissible rolling frontier across active concerts
  resume             Reconcile train worktrees, audit orphaned/held claims, and show resume frontier
  refresh-dag        Atomically swap refs/symphony/concerts/<id>/dag and bump epoch
  sync               Atomically pull/push refs/symphony/* against a Git remote with CAS
  cleanup            Remove finished concert worktrees, branches, and refs

General:
  version, --version Print version
  help, --help       Show this help (or `<command> --help`)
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

    let rest: Vec<String> = args.collect();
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
        "init" | "status" | "frontier" | "resume" | "refresh-dag" | "sync" | "cleanup" => {
            symphony_cli::commands::concert::run_command(cmd.as_str(), &rest, stdout, stderr)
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
