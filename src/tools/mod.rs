//! 工具系统
//!
//! 可扩展的工具注册表，所有工具实现统一 `Tool` trait。
//! Agent 通过 LLM 的 function calling 调用工具。

pub mod registry;
pub mod builtin;
pub mod fs_tool;
pub mod exec_tool;
pub mod git_tool;
pub mod search_tool;
pub mod memory_tool;

pub use registry::{Tool, ToolRegistry, ToolContext, ToolOutput};
