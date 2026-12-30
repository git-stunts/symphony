//! CLI entrypoint for `git-symphony`.

#![forbid(unsafe_code)]

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use symphony_cli::commands::{concert, conductor, events, worker};
use symphony_core::metadata::{PROGRAM_NAME, version_banner};

const EXIT_USAGE: u8 = 2;

const USAGE_TEXT: &str = "\
git-symphony — Git-native rolling-frontier merge train orchestrator for Taskalisk DAGs

Usage:
  git symphony <command> [options]

Concert commands:
  init               Initialize a concert (--train-max-issues/files/lines, --require-review, --no-review-gate)
  status             Show concert state, claims, holds, parked tasks, discoveries, and frontier
  events             Read or acknowledge the durable concert event feed
  frontier           Compute the current admissible rolling frontier across active concerts
  resume             Reconcile train worktrees, audit orphaned/held claims, and show resume frontier
  refresh-dag        Atomically swap refs/symphony/concerts/<id>/dag and bump epoch
  sync               Atomically pull/push refs/symphony/* against a Git remote with CAS
  cleanup            Remove finished concert worktrees, branches, and refs

Worker commands:
  claim-next         Atomically claim highest-priority admissible frontier task under git-locks
                     (--issue <owner/repo#N|N> claims exactly that task, or refuses with the rule)
  merge-to-train     Atomically merge (--no-ff) task branch onto active train, enforcing hard size caps
  park               Move task to parked, preserve branch, release claim/resources, file discovery
  unpark             Return a parked task to rolling frontier eligibility
  reclaim            Recover an orphaned claim while preserving its task branch (alias: unclaim)

Conductor & Dispatcher commands:
  flip-train         Create stacked next train off active train; mark prior train in-flight
  record-review      Record a commit-SHA-bound review attestation for an active or in-flight train
  check-gate         Evaluate departing train release gates (reviews, holds, optional PR gate)
  mark-landed        Mark a train landed after verifying base ancestry and READY review gate
  eject              Cleanly revert (-m 1) a boarded merge and hold impacted downstream tasks
  reconcile          Clear an ejection hold on an impacted task once its prerequisites are restored
  discoveries        Read the durable FIFO discovery queue
  discovery-add      Append a discovery ticket without parking a task
  discovery-resolve  Resolve a discovery ticket (alias: discovery-ack)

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
            concert::run_command(cmd.as_str(), &rest, stdout, stderr)
        }
        "events" => events::run(&rest, stdout, stderr),
        "claim-next" => ExitCode::from(worker::cmd_claim_next(&rest, stdout, stderr)),
        "merge-to-train" => ExitCode::from(worker::cmd_merge_to_train(&rest, stdout, stderr)),
        "park" => ExitCode::from(worker::cmd_park(&rest, stdout, stderr)),
        "unpark" => ExitCode::from(worker::cmd_unpark(&rest, stdout, stderr)),
        "reclaim" | "unclaim" => ExitCode::from(worker::cmd_reclaim(&rest, stdout, stderr)),
        "flip-train" | "record-review" | "check-gate" | "mark-landed" | "eject" | "reconcile"
        | "discoveries" | "discovery-add" | "discovery-resolve" | "discovery-ack" => {
            let cwd = match env::current_dir() {
                Ok(dir) => dir,
                Err(err) => {
                    let _ = writeln!(stderr, "{PROGRAM_NAME}: failed to read current dir: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let code = conductor::dispatch(cmd.as_str(), &rest, &cwd, stdout, stderr)
                .unwrap_or(EXIT_USAGE);
            ExitCode::from(code)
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
