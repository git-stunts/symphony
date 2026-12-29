//! Smoke tests for the `git-symphony` CLI binary scaffold.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use std::process::{Command, Output};
use symphony_core::metadata::{PROGRAM_NAME, VERSION};

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_git-symphony"))
        .args(args)
        .output()
        .expect("git-symphony binary should execute")
}

#[test]
fn version_flag_prints_program_name_and_workspace_version() {
    // Oracle: bin/git-symphony --version prints "git-symphony <version>\n" and exits 0.
    let output = run_cli(&["--version"]);

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{PROGRAM_NAME} {VERSION}\n")
    );
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn version_subcommand_matches_version_flag() {
    let flag_output = run_cli(&["--version"]);
    let subcmd_output = run_cli(&["version"]);
    let expected = format!("{PROGRAM_NAME} {VERSION}\n");

    assert_eq!(subcmd_output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&subcmd_output.stdout), expected);
    assert_eq!(subcmd_output.stdout, flag_output.stdout);
    assert_eq!(String::from_utf8_lossy(&subcmd_output.stderr), "");
}

#[test]
fn help_flag_prints_usage_and_exits_zero() {
    // Oracle: bin/git-symphony --help prints Usage and exits 0.
    let output = run_cli(&["--help"]);
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert_eq!(output.status.code(), Some(0));
    assert!(stdout.contains("Usage:"));
    assert!(stdout.contains("git symphony"));
    assert!(stdout.contains("--version"));
    assert!(stdout.contains("--help"));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn short_help_flag_and_help_subcommand_match_help_flag() {
    let long_help = run_cli(&["--help"]);
    let short_help = run_cli(&["-h"]);
    let subcmd_help = run_cli(&["help"]);

    assert_eq!(short_help.status.code(), Some(0));
    assert_eq!(subcmd_help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&short_help.stdout).contains("Usage:"));
    assert_eq!(short_help.stdout, long_help.stdout);
    assert_eq!(subcmd_help.stdout, long_help.stdout);
    assert_eq!(String::from_utf8_lossy(&short_help.stderr), "");
    assert_eq!(String::from_utf8_lossy(&subcmd_help.stderr), "");
}

#[test]
fn missing_arguments_print_usage_and_exit_two() {
    // Oracle: bin/git-symphony with 0 args prints usage and exits 2.
    let output = run_cli(&[]);
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert_eq!(output.status.code(), Some(2));
    assert!(stdout.contains("Usage:"));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn unknown_command_reports_error_on_stderr_and_exits_two() {
    // Oracle: bin/git-symphony unknown command writes usage error to stderr and exits 2.
    let output = run_cli(&["not-a-command"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert!(stderr.contains("unknown command: not-a-command"));
    assert!(stderr.contains("--help"));
}
