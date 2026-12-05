//! Shared English interface copy and display formatting for applications.
//!
//! `text!(common::close)` expands to a string literal, so it also works in
//! constants, patterns, and standard formatting macros.

mod path_label;
pub use path_label::path_label;

include!(concat!(env!("OUT_DIR"), "/text.rs"));
