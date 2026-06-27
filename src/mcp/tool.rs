//! MCP 工具包装器: 把远端 MCP 工具适配到本地 Tool trait

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::error::Result;
use crate::mcp::{McpClient, McpToolDef};
use crate::tools::registry::{Tool, ToolContext, ToolOutput};

/// 包装单个 MCP 工具
pub struct McpTool {
    /// 工具全名: mcp_{server}_{tool}
    full_name: String,
    /// 完整描述 (含来源标注)
    desc_full: String,
    /// 参数 schema
    params: Value,
    /// 远端工具名 (原始名)
    remote_name: String,
    /// MCP 客户端
    client: Arc<McpClient>,
}

impl McpTool {
    pub fn new(server_name: &str, def: &McpToolDef, client: Arc<McpClient>) -> Self {
        let full_name = format!("mcp_{}_{}", server_name, def.name);
        let base_desc = def.description.clone().unwrap_or_else(|| format!("MCP 工具: {}", def.name));
        let desc_full = format!("[MCP/{}] {}", client.name, base_desc);
        let params = def.input_schema.clone().unwrap_or_else(|| json!({
            "type": "object",
            "properties": {}
        }));
        Self {
            full_name,
            desc_full,
            params,
            remote_name: def.name.clone(),
            client,
        }
    }
}

#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.full_name
    }

    fn description(&self) -> &str {
        &self.desc_full
    }

    fn parameters(&self) -> Value {
        self.params.clone()
    }

    async fn execute(&self, args: &Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let result = self.client.call_tool(&self.remote_name, args).await?;
        // 拼接所有 text 内容
        let mut text_parts: Vec<String> = Vec::new();
        for c in &result.content {
            if c.kind == "text" {
                if let Some(t) = &c.text {
                    text_parts.push(t.clone());
                }
            } else {
                // 非 text 内容 (image 等) 用占位
                text_parts.push(format!("[{} 内容]", c.kind));
            }
        }
        let content = text_parts.join("\n");
        if result.is_error {
            Ok(ToolOutput::err(format!("MCP 工具返回错误: {content}")))
        } else {
            Ok(ToolOutput::ok(content))
        }
    }
}
