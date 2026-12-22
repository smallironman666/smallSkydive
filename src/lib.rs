//! smallSkydive — a small, local-first, MCP-native computer-use sidecar for coding agents.
//!
//! The crate is split into a platform-independent core (protocol, router, policy,
//! configuration, MCP) and a macOS backend (Accessibility, ScreenCaptureKit /
//! screencapture, CGEvent).

pub mod backend;
pub mod config;
pub mod decider;
pub mod macos;
pub mod mcp;
pub mod policy;
pub mod protocol;
pub mod replay;
pub mod router;
pub mod stream;
pub mod trace;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
