#![recursion_limit = "256"]
//! Library surface for `win-cu-mcp`, exposed for Windows integration tests and embedders.

pub mod protocol;
pub mod server;
pub mod tools;

pub use server::{handle_line, run_stdio, PROTOCOL_VERSION, SERVER_NAME, SERVER_VERSION};
pub use tools::ToolContext;
