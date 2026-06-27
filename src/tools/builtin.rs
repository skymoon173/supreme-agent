//! 内置工具注册

use std::sync::Arc;

use super::exec_tool::RunCommandTool;
use super::fs_tool::{EditFileDiffTool, EditFileTool, ListDirTool, ReadFileTool, WriteFileTool};
use super::git_tool::{GitAddTool, GitBranchTool, GitCommitAllTool, GitCommitTool, GitDiffTool, GitLogTool, GitShowTool, GitStatusTool};
use super::memory_tool::{ListMemoryTool, RecallMemoryTool, RememberMemoryTool};
use super::registry::ToolRegistry;
use super::search_tool::WebSearchTool;

/// 创建包含全部内置工具的注册表
pub fn builtin_registry() -> ToolRegistry {
    let mut reg = ToolRegistry::new();
    reg.register(Arc::new(ReadFileTool));
    reg.register(Arc::new(WriteFileTool));
    reg.register(Arc::new(EditFileTool));
    reg.register(Arc::new(EditFileDiffTool));
    reg.register(Arc::new(ListDirTool));
    reg.register(Arc::new(RunCommandTool));
    reg.register(Arc::new(WebSearchTool));
    reg.register(Arc::new(GitStatusTool));
    reg.register(Arc::new(GitDiffTool));
    reg.register(Arc::new(GitLogTool));
    reg.register(Arc::new(GitAddTool));
    reg.register(Arc::new(GitCommitTool));
    reg.register(Arc::new(GitCommitAllTool));
    reg.register(Arc::new(GitShowTool));
    reg.register(Arc::new(GitBranchTool));
    reg.register(Arc::new(RecallMemoryTool));
    reg.register(Arc::new(RememberMemoryTool));
    reg.register(Arc::new(ListMemoryTool));
    reg
}
