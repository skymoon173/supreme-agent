//! Agent 上下文管理

use crate::config::Settings;
use crate::memory::{Memory, MemoryRecall};
use crate::tools::registry::ToolContext;

/// Agent 运行上下文
pub struct AgentContext {
    pub settings: Settings,
    pub memory: Option<std::sync::Arc<Memory>>,
    pub tool_ctx: ToolContext,
    pub session_id: String,
}

impl AgentContext {
    pub fn new(settings: Settings, memory: Option<std::sync::Arc<Memory>>, cwd: String, llm: Option<crate::llm::LlmClient>, provider: String) -> Self {
        let session_id = uuid::Uuid::new_v4().to_string();
        let mut tool_ctx = ToolContext::new(cwd);
        tool_ctx.memory = memory.clone();
        tool_ctx.llm = llm;
        tool_ctx.provider = provider;
        // 危险命令审批回调 (从 stdin 读取 y/n)
        if settings.cli.command_approval {
            tool_ctx.command_approval = Some(std::sync::Arc::new(|cmd: &str| -> bool {
                use std::io::{self, BufRead, Write};
                let preview: String = cmd.chars().take(80).collect();
                print!("⚠️  危险命令待确认: {preview}  [y/N] ");
                let _ = io::stdout().flush();
                let mut line = String::new();
                if io::stdin().lock().read_line(&mut line).is_err() {
                    return false;
                }
                matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
            }));
        }
        Self { settings, memory, tool_ctx, session_id }
    }

    /// 检索与查询相关的记忆
    pub async fn recall_memories(&self, query: &str) -> Vec<MemoryRecall> {
        let Some(memory) = &self.memory else { return Vec::new() };
        if !self.settings.memory.enabled {
            return Vec::new();
        }
        memory
            .recall(query, self.settings.memory.top_k, self.settings.memory.similarity_threshold)
            .await
            .unwrap_or_default()
    }
}

/// 构建系统提示词，注入记忆与工作目录信息
pub fn build_system_prompt(
    settings: &Settings,
    recalls: &[MemoryRecall],
    cwd: &str,
    tool_names: &[String],
) -> String {
    let mut prompt = settings.agent.system_prompt.clone();

    prompt.push_str("\n\n=== 环境信息 ===\n");
    prompt.push_str(&format!("操作系统: {}\n", std::env::consts::OS));
    prompt.push_str(&format!("当前工作目录: {cwd}\n"));
    prompt.push_str(&format!("当前时间: {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S")));
    prompt.push_str(&format!("\n可用工具: {}\n", tool_names.join(", ")));

    if !recalls.is_empty() {
        prompt.push_str("\n=== 相关长期记忆 ===\n");
        prompt.push_str("以下是从永久记忆中检索到的相关信息，可参考但需结合实际验证：\n\n");
        for (i, r) in recalls.iter().enumerate() {
            prompt.push_str(&format!(
                "[{:?}] {}\n", r.entry.kind, r.entry.content
            ));
            let _ = i;
        }
    }

    prompt.push_str("\n=== 工作方式 ===\n");
    prompt.push_str("当需要使用工具时，调用对应函数。工具执行后会返回结果，你基于结果继续推理。\n");
    prompt.push_str("回答用户问题前，若涉及用户偏好/项目信息/历史决策，先用 recall_memory 检索记忆。\n");
    prompt.push_str("获得重要信息时，用 remember 存入长期记忆。\n");
    prompt.push_str("\n=== 文件编辑指南 ===\n");
    prompt.push_str("编辑文件时优先用 edit_file_diff (search-replace 块),可一次应用多处修改,精准高效。格式:\n");
    prompt.push_str("<<<<<<< SEARCH\n原文(精确匹配,含缩进)\n=======\n新内容\n>>>>>>> REPLACE\n");
    prompt.push_str("每块原文必须在文件中唯一。整文件重写时才用 write_file。\n");

    prompt
}
