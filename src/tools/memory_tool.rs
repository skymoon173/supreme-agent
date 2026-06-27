//! 记忆工具：检索、存储、列出长期记忆

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::Result;
use crate::memory::{MemoryKind};
use crate::tools::registry::{Tool, ToolContext, ToolOutput};

pub struct RecallMemoryTool;
#[async_trait]
impl Tool for RecallMemoryTool {
    fn name(&self) -> &str { "recall_memory" }
    fn description(&self) -> &str {
        "从长期永久记忆中语义检索与查询相关的记忆 (用户偏好、项目信息、历史决策等)。回答用户问题前应先检索相关记忆。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "检索查询" },
                "top_k": { "type": "integer", "description": "返回条数 (默认 5)", "default": 5 }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let Some(memory) = &ctx.memory else {
            return Ok(ToolOutput::ok("记忆系统未启用。"));
        };
        #[derive(Deserialize)]
        struct Args { query: String, #[serde(default)] top_k: Option<usize> }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| crate::error::AgentError::Tool(format!("参数错误: {e}")))?;

        let top_k = a.top_k.unwrap_or(5);
        let settings = crate::config::load_settings().unwrap_or_default();
        let recalls = memory.recall(&a.query, top_k, settings.memory.similarity_threshold).await?;
        if recalls.is_empty() {
            return Ok(ToolOutput::ok(format!("未找到与 \"{}\" 相关的记忆。", a.query)));
        }
        let mut out = format!("检索到 {} 条相关记忆:\n\n", recalls.len());
        for (i, r) in recalls.iter().enumerate() {
            out.push_str(&format!(
                "{}. [{:?}] (得分 {:.2}) {}\n", i + 1, r.entry.kind, r.score, r.entry.content
            ));
            if !r.entry.tags.is_empty() {
                out.push_str(&format!("   标签: {}\n", r.entry.tags.join(", ")));
            }
        }
        Ok(ToolOutput::ok(out))
    }
}

pub struct RememberMemoryTool;
#[async_trait]
impl Tool for RememberMemoryTool {
    fn name(&self) -> &str { "remember" }
    fn description(&self) -> &str {
        "将一条重要信息永久存入长期记忆 (跨会话保留)。用于记住用户偏好、项目关键信息、重要决策等。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "kind": { "type": "string", "enum": ["fact","preference","project","decision","skill"], "description": "记忆类型" },
                "content": { "type": "string", "description": "记忆内容" },
                "importance": { "type": "number", "description": "重要性 0.0~1.0 (默认 0.6)", "default": 0.6 },
                "tags": { "type": "array", "items": {"type":"string"}, "description": "标签 (可选)" }
            },
            "required": ["kind", "content"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let Some(memory) = &ctx.memory else {
            return Ok(ToolOutput::err("记忆系统未启用。"));
        };
        #[derive(Deserialize)]
        struct Args { kind: String, content: String, #[serde(default)] importance: Option<f32>, #[serde(default)] tags: Vec<String> }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| crate::error::AgentError::Tool(format!("参数错误: {e}")))?;
        let kind = match a.kind.as_str() {
            "preference" => MemoryKind::Preference,
            "project" => MemoryKind::Project,
            "decision" => MemoryKind::Decision,
            "fact" => MemoryKind::Fact,
            "skill" => MemoryKind::Skill,
            _ => MemoryKind::Fact,
        };
        let entry = memory
            .remember(kind, &a.content, a.importance.unwrap_or(0.6), a.tags, Some("agent".into()))
            .await?;
        Ok(ToolOutput::ok(format!("已记住 [{:?}]: {} (id: {})", entry.kind, entry.content, entry.id)))
    }
}

pub struct ListMemoryTool;
#[async_trait]
impl Tool for ListMemoryTool {
    fn name(&self) -> &str { "list_memory" }
    fn description(&self) -> &str { "统计长期记忆数量。" }
    fn parameters(&self) -> Value { json!({"type":"object","properties":{}}) }
    async fn execute(&self, _args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let Some(memory) = &ctx.memory else {
            return Ok(ToolOutput::ok("记忆系统未启用。"));
        };
        let count = memory.count().await?;
        Ok(ToolOutput::ok(format!("长期记忆总数: {}", count)))
    }
}
