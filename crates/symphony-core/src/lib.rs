//! Pure domain model and orchestration core for `git-symphony`.
//!
//! This crate owns I/O-free domain types, invariants, and scheduling logic.

#![forbid(unsafe_code)]
#![deny(missing_docs, clippy::print_stdout, clippy::print_stderr, clippy::exit)]

pub mod metadata;
