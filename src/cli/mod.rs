//! CLI 界面
//!
//! 交互式 REPL + 斜杠命令 + 富文本渲染 + 流式输出。

pub mod render;
pub mod commands;
pub mod repl;
pub mod run_once;

pub use repl::run_repl;
