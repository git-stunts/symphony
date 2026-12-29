//! CLI entrypoint for `git-symphony`.

#![forbid(unsafe_code)]

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use symphony_cli::commands::conductor;
use symphony_core::metadata::{PROGRAM_NAME, version_banner};

const EXIT_USAGE: u8 = 2;

const USAGE_TEXT: &str = "\
git-symphony — Git-native rolling-frontier merge train orchestrator for Taskalisk DAGs

Usage:
  git symphony <command> [options]

Conductor & Dispatcher commands:
  flip-train         Create stacked next train off active train; mark prior train in-flight
  mark-landed        Mark a train as landed on main
  eject              Cleanly revert (-m 1) a boarded merge and hold impacted downstream tasks
  reconcile          Clear an ejection hold on an impacted task once its prerequisites are restored
  discoveries        Read the durable FIFO discovery queue
  discovery-add      Append a discovery ticket without parking a task
  discovery-resolve  Resolve a discovery ticket (alias: discovery-ack)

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
        subcmd => {
            let rest: Vec<String> = args.collect();
            let cwd = match env::current_dir() {
                Ok(dir) => dir,
                Err(err) => {
                    let _ = writeln!(stderr, "{PROGRAM_NAME}: failed to read current dir: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if let Some(code) = conductor::dispatch(subcmd, &rest, &cwd, stdout, stderr) {
                return ExitCode::from(code);
            }
            let _ = writeln!(
                stderr,
                "{PROGRAM_NAME}: unknown command: {subcmd} (run 'git symphony --help')"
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
