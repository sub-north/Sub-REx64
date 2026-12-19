//! Native library core for the Sub Nano Rust port.
//!
//! This library target is additive: the existing binary in `main.rs` keeps its own module
//! tree, while `operations`, `verification` and `mcp` are self-contained native modules that
//! can be wired into the binary incrementally without changing current CLI behavior.

pub mod a2ui;
pub mod autofa;
pub mod engine_loop;
pub mod harness;
pub mod job_runtime;
pub mod live_runtime;
pub mod mcp;
pub mod operations;
pub mod pe_bench;
pub mod pe_engine;
pub mod pe_gate;
pub mod pe_tools;
pub mod prompts_ext;
pub mod run_control;
pub mod runners;
pub mod runtime_ext;
pub mod scope_ext;
pub mod sky_server;
pub mod subberry;
pub mod verification;
