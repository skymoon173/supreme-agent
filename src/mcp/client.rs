//! MCP 客户端: 通过 stdio JSON-RPC 2.0 与单个 MCP server 通信

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{oneshot, Mutex};

use crate::error::{AgentError, Result};
use crate::mcp::{
    JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, McpCallResult, McpToolDef,
};

/// MCP server 配置
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct McpServerConfig {
    /// 可执行命令 (如 npx / node / python)
    pub command: String,
    /// 命令参数
    #[serde(default)]
    pub args: Vec<String>,
    /// 环境变量
    #[serde(default)]
    pub env: HashMap<String, String>,
}

/// MCP 客户端
pub struct McpClient {
    /// server 名称
    pub name: String,
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    /// 等待响应的请求映射: id -> oneshot sender
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    id_counter: AtomicU64,
    /// server 返回的工具列表
    tools: Mutex<Vec<McpToolDef>>,
}

impl McpClient {
    /// 启动并初始化 MCP server
    pub async fn start(name: String, cfg: &McpServerConfig) -> Result<Self> {
        let mut cmd = tokio::process::Command::new(&cfg.command);
        cmd.args(&cfg.args)
            .envs(cfg.env.iter().map(|(k, v)| (k.clone(), v.clone())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit()) // server 日志输出到 stderr
            .kill_on_drop(true);

        // Windows 隐藏控制台窗口
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            AgentError::Other(anyhow::anyhow!(
                "启动 MCP server '{name}' 失败 (命令: {} {}): {e}",
                cfg.command,
                cfg.args.join(" ")
            ))
        })?;

        let stdin = child.stdin.take()
            .ok_or_else(|| AgentError::Other(anyhow::anyhow!("MCP server '{name}' 无 stdin")))?;
        let stdout = child.stdout.take()
            .ok_or_else(|| AgentError::Other(anyhow::anyhow!("MCP server '{name}' 无 stdout")))?;

        let stdin = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        // 启动 reader task
        let pending_clone = pending.clone();
        let name_clone = name.clone();
        tokio::spawn(reader_task(stdout, pending_clone, name_clone));

        let client = Self {
            name,
            child,
            stdin,
            pending,
            id_counter: AtomicU64::new(1),
            tools: Mutex::new(Vec::new()),
        };

        // 握手
        client.initialize().await?;
        // 发现工具
        client.refresh_tools().await?;

        Ok(client)
    }

    /// MCP initialize 握手
    async fn initialize(&self) -> Result<()> {
        let params = serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "supreme-agent", "version": env!("CARGO_PKG_VERSION") }
        });
        let _resp: Value = self.request("initialize", Some(params)).await?;

        // 发送 initialized 通知
        let notif = JsonRpcNotification {
            jsonrpc: "2.0",
            method: "notifications/initialized".to_string(),
            params: None::<Value>,
        };
        self.send_raw(&serde_json::to_value(notif)?).await?;
        Ok(())
    }

    /// 刷新工具列表
    pub async fn refresh_tools(&self) -> Result<()> {
        let resp: Value = self.request("tools/list", None::<Value>).await?;
        // 响应可能是 { tools: [...] } 或直接是数组
        let tools: Vec<McpToolDef> = if let Some(arr) = resp.as_array() {
            serde_json::from_value(Value::Array(arr.clone()))
                .map_err(|e| AgentError::Other(anyhow::anyhow!("解析工具列表失败: {e}")))?
        } else if let Some(tools_val) = resp.get("tools") {
            serde_json::from_value(tools_val.clone())
                .map_err(|e| AgentError::Other(anyhow::anyhow!("解析工具列表失败: {e}")))?
        } else {
            Vec::new()
        };
        let count = tools.len();
        *self.tools.lock().await = tools;
        tracing::info!("MCP server '{}' 提供 {} 个工具", self.name, count);
        Ok(())
    }

    /// 返回当前工具列表快照
    pub async fn tools(&self) -> Vec<McpToolDef> {
        self.tools.lock().await.clone()
    }

    /// 调用工具
    pub async fn call_tool(&self, name: &str, args: &Value) -> Result<McpCallResult> {
        let params = serde_json::json!({
            "name": name,
            "arguments": args,
        });
        let resp: Value = self.request("tools/call", Some(params)).await?;
        let result: McpCallResult = serde_json::from_value(resp.clone())
            .map_err(|e| AgentError::Other(anyhow::anyhow!(
                "MCP server '{}' 调用结果解析失败: {e} (原始: {resp})", self.name
            )))?;
        Ok(result)
    }

    /// 发送 JSON-RPC 请求并等待响应
    async fn request<T: Serialize>(&self, method: &str, params: Option<T>) -> Result<Value> {
        let id = self.id_counter.fetch_add(1, Ordering::SeqCst);
        let req = JsonRpcRequest {
            jsonrpc: "2.0",
            id,
            method: method.to_string(),
            params,
        };
        let req_val = serde_json::to_value(&req)?;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        self.send_raw(&req_val).await?;

        // 等待响应 (带超时)
        let resp_val = tokio::time::timeout(std::time::Duration::from_secs(60), rx)
            .await
            .map_err(|_| AgentError::Other(anyhow::anyhow!(
                "MCP server '{}' 请求 '{}' 超时 (60s)", self.name, method
            )))?
            .map_err(|_| AgentError::Other(anyhow::anyhow!(
                "MCP server '{}' 请求 '{}' 响应通道关闭", self.name, method
            )))?;

        // 检查错误
        if let Some(err_obj) = resp_val.as_object().and_then(|m| m.get("error")) {
            let msg = err_obj.get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("未知错误");
            let code = err_obj.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
            return Err(AgentError::Other(anyhow::anyhow!(
                "MCP server '{}' 返回错误 [{}]: {}", self.name, code, msg
            )));
        }
        // 返回 result 字段
        Ok(resp_val.get("result").cloned().unwrap_or(Value::Null))
    }

    /// 发送原始 JSON (一行)
    async fn send_raw(&self, value: &Value) -> Result<()> {
        let mut line = serde_json::to_string(value)?;
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await
            .map_err(|e| AgentError::Other(anyhow::anyhow!(
                "写入 MCP server '{}' stdin 失败: {e}", self.name
            )))?;
        stdin.flush().await
            .map_err(|e| AgentError::Other(anyhow::anyhow!(
                "flush MCP server '{}' stdin 失败: {e}", self.name
            )))?;
        Ok(())
    }

    /// 优雅关闭
    pub async fn shutdown(&mut self) -> Result<()> {
        // 尝试发送 shutdown 请求 (best-effort)
        let _ = self.request::<Value>("shutdown", None).await;
        let _ = self.send_raw(&serde_json::to_value(JsonRpcNotification {
            jsonrpc: "2.0",
            method: "exit".to_string(),
            params: None::<Value>,
        })?).await;
        // 强制 kill
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        Ok(())
    }
}

/// 后台 reader task: 逐行读取 server stdout，分发响应到对应 oneshot
async fn reader_task(
    stdout: ChildStdout,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    server_name: String,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => {
                tracing::warn!("MCP server '{}' stdout 已关闭", server_name);
                break;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::error!("读取 MCP server '{}' stdout 失败: {e}", server_name);
                break;
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 解析 JSON (用 std::result::Result 避免与项目 Result<T> 别名冲突)
        let parsed: std::result::Result<Value, _> = serde_json::from_str(trimmed);
        let Ok(msg) = parsed else {
            tracing::warn!("MCP server '{}' 输出非 JSON: {}", server_name, trimmed);
            continue;
        };
        // 通知类消息 (无 id) — 忽略
        let Some(id) = msg.get("id").and_then(|v| v.as_u64()) else {
            tracing::debug!("MCP server '{}' 通知: {}", server_name, trimmed);
            continue;
        };
        // 响应消息: 取出对应 sender
        let mut map = pending.lock().await;
        if let Some(sender) = map.remove(&id) {
            let _ = sender.send(msg);
        }
    }
    // 通知所有等待者通道关闭
    let mut map = pending.lock().await;
    map.clear();
}

// 编译期检查 JsonRpcResponse 可被反序列化 (用于 type-check)
#[allow(dead_code)]
fn _type_check() -> JsonRpcResponse<Value> {
    JsonRpcResponse { jsonrpc: String::new(), id: 0, result: None, error: None }
}
