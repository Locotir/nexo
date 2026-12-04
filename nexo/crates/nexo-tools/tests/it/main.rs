//! One test binary for the crate: one `mod` per former `tests/*.rs` file. `mcp_stdio.rs` (its own harness,
//! `harness = false`) stays a binary of its own.

mod debug_windows;
mod diagnostics_kinds;
mod mcp_http;
mod mcp_robust;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../../../nexo-agent/tests/scratch/mod.rs"]
mod scratch;
