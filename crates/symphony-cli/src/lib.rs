//! Library surface for `git-symphony` CLI adapters and orchestration wiring.
//!
//! This crate owns process-boundary adapters (`git`, `git-locks`, `taskalisk`,
//! and wall-clock time) while keeping all pure domain logic in `symphony-core`.

#![forbid(unsafe_code)]
#![deny(missing_docs, clippy::print_stdout, clippy::print_stderr, clippy::exit)]

pub mod adapters;
pub mod commands;
