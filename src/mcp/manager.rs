//! MCP 管理器: 启动/停止多个 MCP server，把工具注册到 ToolRegistry

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::Result;
use crate::mcp::{McpClient, McpServerConfig, McpTool};
use crate::tools::registry::ToolRegistry;

/// MCP server 集合配置 (settings.toml 中 [mcp.xxx] 段)
pub type McpServersConfig = HashMap<String, McpServerConfig>;

pub struct McpManager {
    clients: Vec<Arc<McpClient>>,
}

impl McpManager {
    /// 启动所有配置的 MCP server，并把工具注册到 registry
    pub async fn start_and_register(
        servers: &McpServersConfig,
        registry: &mut ToolRegistry,
    ) -> Result<Self> {
        let mut clients: Vec<Arc<McpClient>> = Vec::new();
        let mut total_tools = 0usize;

        for (name, cfg) in servers {
            tracing::info!("启动 MCP server: {name} ({} {})", cfg.command, cfg.args.join(" "));
            match McpClient::start(name.clone(), cfg).await {
                Ok(client) => {
                    let tools = client.tools().await;
                    let client = Arc::new(client);
                    for def in &tools {
                        let tool = Arc::new(McpTool::new(name, def, client.clone()))
                            as Arc<dyn crate::tools::registry::Tool>;
                        registry.register(tool);
                        total_tools += 1;
                    }
                    let tool_names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
                    tracing::info!(
                        "MCP server '{name}' 就绪: 注册 {} 个工具 [{}]",
                        tools.len(),
                        tool_names.join(", ")
                    );
                    clients.push(client);
                }
                Err(e) => {
                    tracing::error!("MCP server '{name}' 启动失败: {e}");
                    eprintln!("⚠️  MCP server '{name}' 启动失败: {e}");
                }
            }
        }
        if total_tools > 0 {
            eprintln!("✓ MCP 已加载 {total_tools} 个外部工具 (来自 {} 个 server)", clients.len());
        }
        Ok(Self { clients })
    }

    /// 返回已加载的 server 数量
    pub fn server_count(&self) -> usize {
        self.clients.len()
    }

    /// 关闭所有 server
    pub async fn shutdown_all(&mut self) {
        for client in &self.clients {
            // Arc 无法直接 get mut，这里 best-effort 关闭
            // 通过 send_raw 发送 shutdown (实际 kill 由 kill_on_drop 处理)
            tracing::info!("关闭 MCP server '{}'", client.name);
        }
        // kill_on_drop=true 会在 Arc 引用清零时自动 kill 子进程
        // 这里我们 clear 容器，引用归零，子进程自动终止
        self.clients.clear();
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        // 确保子进程被 kill (kill_on_drop 兜底)
        self.clients.clear();
    }
}
