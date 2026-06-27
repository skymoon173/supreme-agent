//! 工具 trait 与注册表

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

use crate::error::Result;
use crate::llm::provider::ToolDefinition;

/// 工具执行上下文，提供共享资源
#[derive(Clone)]
pub struct ToolContext {
    /// 当前工作目录
    pub cwd: String,
    /// 长期记忆 (可选)
    pub memory: Option<Arc<crate::memory::Memory>>,
    /// LLM 客户端 (供高级工具使用)
    pub llm: Option<crate::llm::LlmClient>,
    /// 默认 provider
    pub provider: String,
    /// 危险命令审批回调 (返回 true 表示允许执行)。REPL 模式下从 stdin 读取确认。
    pub command_approval: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
}

impl ToolContext {
    pub fn new(cwd: impl Into<String>) -> Self {
        Self {
            cwd: cwd.into(),
            memory: None,
            llm: None,
            provider: String::new(),
            command_approval: None,
        }
    }
}

/// 工具输出
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutput {
    /// 返回给 LLM 的文本内容
    pub content: String,
    /// 是否执行成功
    pub success: bool,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self { content: content.into(), success: true }
    }
    pub fn err(content: impl Into<String>) -> Self {
        Self { content: content.into(), success: false }
    }

    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| self.content.clone())
    }
}

impl From<String> for ToolOutput {
    fn from(s: String) -> Self {
        Self::ok(s)
    }
}

/// 工具 trait
#[async_trait]
pub trait Tool: Send + Sync {
    /// 工具名
    fn name(&self) -> &str;
    /// 工具描述
    fn description(&self) -> &str;
    /// 参数 JSON Schema
    fn parameters(&self) -> Value;

    /// 执行工具
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput>;

    /// 转为 LLM 工具定义
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name().to_string(),
            description: self.description().to_string(),
            parameters: self.parameters(),
        }
    }
}

/// 工具注册表
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
        }
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// 所有工具定义 (传给 LLM)
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools.values().map(|t| t.definition()).collect()
    }

    /// 执行工具
    pub async fn execute(
        &self,
        name: &str,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        let tool = self
            .get(name)
            .ok_or_else(|| crate::error::AgentError::Tool(format!("未知工具: {name}")))?;
        tool.execute(args, ctx).await
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}
