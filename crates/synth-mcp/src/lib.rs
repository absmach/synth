// SPDX-License-Identifier: Apache-2.0

#![allow(clippy::similar_names)]

//! Synth Model Context Protocol (MCP) Server.
//!
//! Provides stdio and HTTP JSON-RPC 2.0 servers exposing Synth EDA
//! compilation, validation, patching, preview layout, and KiCad export
//! tools to AI agents and LLM clients.

pub mod audit;
pub mod call_log;
pub mod cloud_endpoint;
pub mod datasheet;
pub mod evidence;
mod findings;
pub mod outcome;
pub mod server;
pub mod tools;

pub use audit::{AuditEvent, AuditLogger};
pub use cloud_endpoint::{CloudMcpServer, RateLimiter};
pub use server::{SERVER_INSTRUCTIONS, handle_jsonrpc_request, run_sse_server, run_stdio_server};
pub use tools::{McpToolInfo, call_tool, list_tools, set_test_ngspice};
