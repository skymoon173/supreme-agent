//! Agent 核心循环

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::mpsc;

use crate::config::Settings;
use crate::error::{AgentError, Result};
use crate::llm::{LlmClient, LlmMessage, LlmRole};
use crate::llm::provider::{CompletionRequest, StreamChunk};
use crate::llm::message::{ToolCall, Usage};
use crate::memory::{Consolidator, Memory};
use crate::tools::builtin::builtin_registry;
use crate::tools::registry::ToolRegistry;

use super::context::{build_system_prompt, AgentContext};

/// Agent 运行时产生的事件 (供 UI 渲染)
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum AgentEvent {
    /// 思考/推理过程文本
    Thinking { text: String },
    /// 工具调用
    ToolCall { name: String, args: String, id: String },
    /// 工具执行结果
    ToolResult { name: String, success: bool, output: String },
    /// 最终回答的增量文本
    Delta { text: String },
    /// 完成
    Done { full_text: String, iterations: u32, usage: Usage },
    /// 错误
    Error { message: String },
}

/// 运行选项
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub stream: bool,
    pub max_iterations: Option<u32>,
    /// 是否在结束后自动固化记忆
    pub auto_consolidate: bool,
}

pub struct Agent {
    llm: LlmClient,
    tools: ToolRegistry,
    ctx: Arc<AgentContext>,
}

impl Agent {
    pub fn new(llm: LlmClient, settings: Settings, memory: Option<Arc<Memory>>, cwd: String) -> Self {
        let provider = settings.default_provider.clone();
        let ctx = Arc::new(AgentContext::new(settings, memory, cwd, Some(llm.clone()), provider));
        Self {
            llm,
            tools: builtin_registry(),
            ctx,
        }
    }

    /// 加载 MCP server 并把其工具注册到 registry
    /// 返回 McpManager 用于持有 (drop 时自动 kill 子进程)
    pub async fn load_mcp(&mut self) -> Result<Option<crate::mcp::McpManager>> {
        let servers = &self.ctx.settings.mcp;
        if servers.is_empty() {
            return Ok(None);
        }
        let manager = crate::mcp::McpManager::start_and_register(servers, &mut self.tools).await?;
        Ok(Some(manager))
    }

    pub fn ctx(&self) -> &Arc<AgentContext> {
        &self.ctx
    }

    /// 运行一轮对话，返回事件流
    pub async fn run(
        &self,
        user_message: &str,
        history: &[LlmMessage],
        opts: &RunOptions,
    ) -> Result<mpsc::Receiver<Result<AgentEvent>>> {
        let (tx, rx) = mpsc::channel::<Result<AgentEvent>>(256);

        let settings = self.ctx.settings.clone();
        let memory = self.ctx.memory.clone();
        let llm = self.llm.clone();
        let tools_defs = self.tools.definitions();
        let tool_names = self.tools.names();
        let session_id = self.ctx.session_id.clone();
        let cwd = self.ctx.tool_ctx.cwd.clone();
        let tool_ctx = self.ctx.tool_ctx.clone();
        let tools = self.tools.clone_for_async();
        let max_iter = opts.max_iterations.unwrap_or(settings.agent.max_iterations);
        let stream = opts.stream;
        let auto_consolidate = opts.auto_consolidate && settings.memory.auto_consolidate;
        let user_message = user_message.to_string();
        let history = history.to_vec();

        tokio::spawn(async move {
            if let Err(e) = run_inner(
                tx.clone(), &llm, &tools, &tools_defs, &tool_names, &tool_ctx,
                &memory, &settings, &session_id, &cwd, &user_message, &history,
                max_iter, stream, auto_consolidate,
            ).await {
                let _ = tx.send(Err(e)).await;
            }
        });

        Ok(rx)
    }
}

async fn run_inner(
    tx: mpsc::Sender<Result<AgentEvent>>,
    llm: &LlmClient,
    tools: &ToolRegistry,
    tools_defs: &[crate::llm::provider::ToolDefinition],
    tool_names: &[String],
    tool_ctx: &crate::tools::registry::ToolContext,
    memory: &Option<Arc<Memory>>,
    settings: &Settings,
    session_id: &str,
    cwd: &str,
    user_message: &str,
    history: &[LlmMessage],
    max_iter: u32,
    stream: bool,
    auto_consolidate: bool,
) -> Result<()> {
    // 1. 检索相关长期记忆
    let recalls = if let Some(mem) = memory {
        if settings.memory.enabled {
            mem.recall(user_message, settings.memory.top_k, settings.memory.similarity_threshold)
                .await.unwrap_or_default()
        } else { Vec::new() }
    } else { Vec::new() };

    // 2. 构建系统提示
    let system_prompt = build_system_prompt(settings, &recalls, cwd, tool_names);

    // 3. 组装消息
    let mut messages: Vec<LlmMessage> = Vec::new();
    messages.push(LlmMessage::system(system_prompt));
    messages.extend(history.iter().cloned());
    messages.push(LlmMessage::user(user_message));

    // 4. 记录用户输入到情景记忆
    if let Some(mem) = memory {
        let _ = mem.record_episode(session_id, "user", user_message).await;
    }

    let provider = &settings.default_provider;
    let model = settings.providers.get(provider).map(|c| c.model.clone());
    let temperature = settings.providers.get(provider).map(|c| c.temperature).unwrap_or(0.7);
    let max_tokens = settings.providers.get(provider).map(|c| c.max_tokens).unwrap_or(4096);

    let mut iterations = 0u32;
    let mut final_text = String::new();

    loop {
        iterations += 1;
        if iterations > max_iter {
            let _ = tx.send(Ok(AgentEvent::Error {
                message: format!("达到最大迭代次数 {}", max_iter),
            })).await;
            break;
        }

        let req = CompletionRequest {
            model: model.clone(),
            messages: messages.clone(),
            tools: tools_defs.to_vec(),
            temperature,
            max_tokens,
            stream,
        };

        // 5. 调用 LLM (流式)
        // 当请求含工具时，缓冲文本流：若最终出现工具调用，则作为 Thinking；否则作为最终回答增量。
        // 无工具时直接流式输出最终回答，体验最佳。
        let has_tools = !tools_defs.is_empty();
        let mut assistant_content = String::new();
        let mut assistant_tool_calls: Vec<ToolCall> = Vec::new();
        let mut usage = Usage::default();
        let mut errored: Option<String> = None;

        if stream {
            match llm.stream(provider, &req).await {
                Ok(mut rx) => {
                    while let Some(chunk) = rx.recv().await {
                        match chunk {
                            Ok(StreamChunk::Delta(t)) => {
                                assistant_content.push_str(&t);
                                // 仅在无工具的纯对话中实时流式输出，避免工具调用时重复显示
                                if !has_tools {
                                    let _ = tx.send(Ok(AgentEvent::Delta { text: t })).await;
                                }
                            }
                            Ok(StreamChunk::ToolCalls(tcs)) => {
                                assistant_tool_calls.extend(tcs);
                            }
                            Ok(StreamChunk::Done(u)) => usage = u,
                            Err(e) => { errored = Some(e.to_string()); break; }
                        }
                    }
                }
                Err(e) => errored = Some(e.to_string()),
            }
        } else {
            match llm.complete(provider, &req).await {
                Ok(msg) => {
                    assistant_content = msg.content;
                    if let Some(tc) = msg.tool_calls { assistant_tool_calls = tc; }
                }
                Err(e) => errored = Some(e.to_string()),
            }
        }

        if let Some(err) = errored {
            let _ = tx.send(Ok(AgentEvent::Error { message: err })).await;
            break;
        }

        // 6. 若有思考文本且有工具调用，作为 Thinking 事件发出 (此时文本是缓冲的，未流式输出)
        if !assistant_content.is_empty() && !assistant_tool_calls.is_empty() {
            let _ = tx.send(Ok(AgentEvent::Thinking { text: assistant_content.clone() })).await;
        }

        // 7. 无工具调用 => 最终回答
        if assistant_tool_calls.is_empty() {
            final_text = assistant_content.clone();
            // 含工具的请求中，最终回答之前被缓冲了，现在一次性补发 Delta
            if has_tools && !final_text.is_empty() {
                let _ = tx.send(Ok(AgentEvent::Delta { text: final_text.clone() })).await;
            }
            // 记录助手回答到情景记忆
            if let Some(mem) = memory {
                let _ = mem.record_episode(session_id, "assistant", &final_text).await;
            }
            let _ = tx.send(Ok(AgentEvent::Done {
                full_text: final_text.clone(),
                iterations,
                usage,
            })).await;
            break;
        }

        // 8. 有工具调用 => 执行并继续循环
        // 把 assistant 消息 (含工具调用) 加入历史
        messages.push(LlmMessage::assistant_with_tool_calls(
            assistant_content.clone(),
            assistant_tool_calls.clone(),
        ));

        for tc in &assistant_tool_calls {
            let _ = tx.send(Ok(AgentEvent::ToolCall {
                name: tc.function.name.clone(),
                args: tc.function.arguments.clone(),
                id: tc.id.clone(),
            })).await;

            // 解析参数
            let args: serde_json::Value = serde_json::from_str(&tc.function.arguments)
                .unwrap_or(serde_json::Value::Null);

            let result = match tools.execute(&tc.function.name, &args, tool_ctx).await {
                Ok(out) => out,
                Err(e) => crate::tools::registry::ToolOutput::err(format!("工具执行失败: {e}")),
            };

            let _ = tx.send(Ok(AgentEvent::ToolResult {
                name: tc.function.name.clone(),
                success: result.success,
                output: result.content.clone(),
            })).await;

            // auto_stage_after_edit hook: 文件编辑工具成功后自动 git add
            if result.success && settings.git.auto_stage_after_edit {
                let is_edit_tool = matches!(
                    tc.function.name.as_str(),
                    "write_file" | "edit_file" | "edit_file_diff"
                );
                if is_edit_tool {
                    if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
                        let cwd_owned = cwd.to_string();
                        let path_owned = path.to_string();
                        tokio::spawn(async move {
                            let _ = tokio::process::Command::new("git")
                                .args(["add", &path_owned])
                                .current_dir(&cwd_owned)
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .status()
                                .await;
                        });
                    }
                }
            }

            // 工具结果作为 tool 角色消息
            messages.push(LlmMessage {
                role: LlmRole::Tool,
                content: result.content,
                tool_calls: None,
                tool_call_id: Some(tc.id.clone()),
                name: Some(tc.function.name.clone()),
            });
        }
    }

    // 9. 自动固化记忆
    if auto_consolidate && !final_text.is_empty() {
        if let Some(mem) = memory {
            let mut conv = history.to_vec();
            conv.push(LlmMessage::user(user_message));
            conv.push(LlmMessage::assistant(final_text));
            let consolidator = Consolidator::new(mem.clone());
            match consolidator.consolidate_conversation(llm, &settings.default_provider, model.as_deref(), &conv).await {
                Ok(n) => {
                    if n > 0 {
                        tracing::info!(count = n, "已固化 {} 条长期记忆", n);
                    }
                }
                Err(e) => tracing::warn!(error = %e, "记忆固化失败"),
            }
        }
    }

    Ok(())
}

// ===== ToolRegistry 异步克隆辅助 =====

impl ToolRegistry {
    /// 创建共享引用用于异步传递
    fn clone_for_async(&self) -> ToolRegistry {
        // 重新构造一个等价注册表 (工具本身是 Arc，可低成本克隆)
        let mut new = ToolRegistry::new();
        for name in self.names() {
            if let Some(t) = self.get(&name) {
                new.register(t);
            }
        }
        new
    }
}
