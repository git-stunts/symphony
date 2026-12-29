//! Pure domain model and orchestration core for `git-symphony`.
//!
//! This crate owns I/O-free domain types, wire-compatible JSON codecs, Taskalisk DAG/plan
//! admission verification, rolling frontier ranking, pure state-machine transitions, and HEXAGON
//! port trait definitions. It performs zero direct process or filesystem I/O.

#![forbid(unsafe_code)]
#![deny(missing_docs, clippy::print_stdout, clippy::print_stderr, clippy::exit)]

pub mod error;
pub mod gate;
pub mod graph;
pub mod json;
pub mod metadata;
pub mod model;
pub mod ports;
pub mod sha256;
pub mod state;
