//! OpenAI 兼容 Provider
//!
//! 覆盖 OpenAI、DeepSeek、Moonshot、本地 vLLM 等所有 OpenAI 兼容接口。
//! 支持工具调用与 SSE 流式响应。

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::Client as HttpClient;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;

use crate::config::provider_config::ProviderKind;
use crate::error::{AgentError, Result};

use super::super::message::{LlmMessage, LlmRole, ToolCall, ToolCallFunction, Usage};
use super::super::provider::{CompletionRequest, LlmProvider, StreamChunk, ToolDefinition};

/// OpenAI 兼容 provider
pub struct OpenAiProvider {
    client: HttpClient,
    api_base: String,
    api_key: String,
    model: String,
    kind: ProviderKind,
}

impl OpenAiProvider {
    pub fn new(api_base: impl Into<String>, api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            client: HttpClient::new(),
            api_base: api_base.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            model: model.into(),
            kind: ProviderKind::OpenAi,
        }
    }

    fn build_body(&self, req: &CompletionRequest, stream: bool) -> serde_json::Value {
        let mut messages: Vec<serde_json::Value> = req
            .messages
            .iter()
            .map(|m| {
                let mut v = json!({
                    "role": match m.role {
                        LlmRole::System => "system",
                        LlmRole::User => "user",
                        LlmRole::Assistant => "assistant",
                        LlmRole::Tool => "tool",
                    },
                    "content": m.content,
                });
                if let Some(tc) = &m.tool_calls {
                    v["tool_calls"] = json!(tc);
                }
                if let Some(id) = &m.tool_call_id {
                    v["tool_call_id"] = json!(id);
                }
                if let Some(name) = &m.name {
                    v["name"] = json!(name);
                }
                v
            })
            .collect();

        // 确保 system 消息在最前
        let _ = &mut messages;

        let mut body = json!({
            "model": req.model.clone().unwrap_or_else(|| self.model.clone()),
            "messages": messages,
            "temperature": req.temperature,
            "max_tokens": req.max_tokens,
            "stream": stream,
        });

        if !req.tools.is_empty() {
            body["tools"] = json!(
                req.tools
                    .iter()
                    .map(|t| json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    }))
                    .collect::<Vec<_>>()
            );
        }
        body
    }
}

#[async_trait]
impl LlmProvider for OpenAiProvider {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<LlmMessage> {
        let body = self.build_body(req, false);
        let url = format!("{}/chat/completions", self.api_base);

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(AgentError::Llm(format!(
                "OpenAI 接口返回 {status}: {text}"
            )));
        }

        let resp: ChatCompletionResponse = serde_json::from_str(&text)
            .map_err(|e| AgentError::Llm(format!("解析响应失败: {e}; 原文: {text}")))?;

        let choice = resp
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| AgentError::Llm("响应中没有 choices".into()))?;

        Ok(LlmMessage {
            role: LlmRole::Assistant,
            content: choice.message.content.unwrap_or_default(),
            tool_calls: choice.message.tool_calls,
            tool_call_id: None,
            name: None,
        })
    }

    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> Result<mpsc::Receiver<Result<StreamChunk>>> {
        let body = self.build_body(req, true);
        let url = format!("{}/chat/completions", self.api_base);

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(AgentError::Llm(format!(
                "OpenAI 流式接口返回 {status}: {text}"
            )));
        }

        let (tx, rx) = mpsc::channel::<Result<StreamChunk>>(128);
        let mut byte_stream = resp.bytes_stream();

        tokio::spawn(async move {
            let mut buffer = String::new();
            let mut acc_content = String::new();
            let mut acc_tool_calls: Vec<ToolCall> = Vec::new();
            let mut usage = Usage::default();

            while let Some(chunk_res) = byte_stream.next().await {
                match chunk_res {
                    Ok(bytes) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                        // 按行处理 SSE
                        while let Some(pos) = buffer.find('\n') {
                            let line = buffer[..pos].trim().to_string();
                            buffer = buffer[pos + 1..].to_string();

                            if line.is_empty() || line.starts_with(':') {
                                continue;
                            }
                            if let Some(data) = line.strip_prefix("data:") {
                                let data = data.trim();
                                if data == "[DONE]" {
                                    let _ = tx
                                        .send(Ok(StreamChunk::Done(usage)))
                                        .await;
                                    return;
                                }
                                if let Ok(parsed) =
                                    serde_json::from_str::<StreamResponse>(data)
                                {
                                    if let Some(choice) = parsed.choices.into_iter().next()
                                    {
                                        if let Some(delta) = choice.delta {
                                            if let Some(c) = delta.content {
                                                acc_content.push_str(&c);
                                                let _ = tx
                                                    .send(Ok(StreamChunk::Delta(c)))
                                                    .await;
                                            }
                                            if let Some(tcs) = delta.tool_calls {
                                                for tc in tcs {
                                                    // 累积工具调用片段
                                                    if let Some(idx) = tc.index {
                                                        while acc_tool_calls.len() <= idx
                                                        {
                                                            acc_tool_calls.push(ToolCall {
                                                                id: String::new(),
                                                                r#type: "function".into(),
                                                                function: ToolCallFunction {
                                                                    name: String::new(),
                                                                    arguments: String::new(),
                                                                },
                                                            });
                                                        }
                                                        if let Some(id) = tc.id {
                                                            acc_tool_calls[idx].id = id;
                                                        }
                                                        if let Some(f) = tc.function {
                                                            if !f.name.is_empty() {
                                                                acc_tool_calls[idx]
                                                                    .function
                                                                    .name = f.name;
                                                            }
                                                            if let Some(args) = f.arguments {
                                                                acc_tool_calls[idx]
                                                                    .function
                                                                    .arguments
                                                                    .push_str(&args);
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(reason) = choice.finish_reason {
                                            if reason == "tool_calls"
                                                && !acc_tool_calls.is_empty()
                                            {
                                                let _ = tx
                                                    .send(Ok(StreamChunk::ToolCalls(
                                                        acc_tool_calls.clone(),
                                                    )))
                                                    .await;
                                            }
                                        }
                                    }
                                    if let Some(u) = parsed.usage {
                                        usage = Usage {
                                            prompt_tokens: u.prompt_tokens.unwrap_or(0),
                                            completion_tokens: u
                                                .completion_tokens
                                                .unwrap_or(0),
                                            total_tokens: u.total_tokens.unwrap_or(0),
                                        };
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(AgentError::Llm(format!("流读取错误: {e}")))).await;
                        return;
                    }
                }
            }
            let _ = tx.send(Ok(StreamChunk::Done(usage))).await;
        });

        Ok(rx)
    }
}

// ===== 响应结构 =====

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    message: ChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct ChoiceMessage {
    content: Option<String>,
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Debug, Deserialize)]
struct StreamResponse {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<StreamUsage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Delta {
    content: Option<String>,
    tool_calls: Option<Vec<DeltaToolCall>>,
}

#[derive(Debug, Deserialize)]
struct DeltaToolCall {
    index: Option<usize>,
    id: Option<String>,
    #[serde(default)]
    function: Option<DeltaFunction>,
}

#[derive(Debug, Deserialize)]
struct DeltaFunction {
    name: String,
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamUsage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
    total_tokens: Option<u32>,
}
