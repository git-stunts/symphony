//! Consolidated integration test harness for `symphony-cli`.

mod black_box_parity;
mod check_gate;
mod claim_issue_selector;
mod cli_smoke;
mod clock_adapter;
mod concert;
mod conductor;
mod flip_train_backpressure;
mod flip_train_guards;
mod git_refs_and_cas;
mod git_remote_cas;
mod git_worktrees_and_merges;
mod locks_and_taskalisk;
mod mark_landed_ancestry;
mod mark_landed_review_gate;
mod record_review;
mod stable_cwd;
mod train_limits;
mod verify_cmd_gate;
mod wave_boundary;
mod worker;
