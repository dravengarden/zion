//! Zion: scoped, filesystem-backed shared memory for coding agents.

pub mod adapters;
pub mod api;
pub mod cli;
pub mod consolidation;
pub mod evidence;
pub mod fs;
pub mod json;
pub mod mcp;
pub mod metrics;
pub mod migration;
pub mod model;
pub mod prompts;
pub mod reflection;
pub mod retrieval;
pub mod schema;
pub mod service;
pub mod store;
pub mod text;
#[rustfmt::skip]
#[allow(clippy::all)]
pub mod unicode_tables;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub mod oracle;
