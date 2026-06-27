//! Ollama 本地模型 Provider
//!
//! Ollama 使用 /api/chat 接口，流式为逐行 JSON (非 SSE)。
//! 工具调用通过 message.tool_calls 返回。

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::Client as HttpClient;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;

use crate::config::provider_config::ProviderKind;
use crate::error::{AgentError, Result};

use super::super::message::{LlmMessage, LlmRole, ToolCall, ToolCallFunction, Usage};
use super::super::provider::{CompletionRequest, LlmProvider, StreamChunk};

pub struct OllamaProvider {
    client: HttpClient,
    api_base: String,
    model: String,
}

impl OllamaProvider {
    pub fn new(api_base: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            client: HttpClient::new(),
            api_base: api_base.into().trim_end_matches('/').to_string(),
            model: model.into(),
        }
    }

    fn build_body(&self, req: &CompletionRequest, stream: bool) -> serde_json::Value {
        let messages: Vec<serde_json::Value> = req
            .messages
            .iter()
            .map(|m| {
                let role = match m.role {
                    LlmRole::System => "system",
                    LlmRole::User => "user",
                    LlmRole::Assistant => "assistant",
                    LlmRole::Tool => "tool",
                };
                let mut v = json!({ "role": role, "content": m.content });
                if let Some(tc) = &m.tool_calls {
                    v["tool_calls"] = json!(tc);
                }
                v
            })
            .collect();

        let mut body = json!({
            "model": req.model.clone().unwrap_or_else(|| self.model.clone()),
            "messages": messages,
            "stream": stream,
            "options": {
                "temperature": req.temperature,
                "num_predict": req.max_tokens as i64,
            }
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
impl LlmProvider for OllamaProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Ollama
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<LlmMessage> {
        let body = self.build_body(req, false);
        let url = format!("{}/api/chat", self.api_base);

        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(AgentError::Llm(format!("Ollama 接口返回 {status}: {text}")));
        }

        let resp: OllamaResponse = serde_json::from_str(&text)
            .map_err(|e| AgentError::Llm(format!("解析响应失败: {e}; 原文: {text}")))?;

        Ok(LlmMessage {
            role: LlmRole::Assistant,
            content: resp.message.content,
            tool_calls: resp.message.tool_calls,
            tool_call_id: None,
            name: None,
        })
    }

    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> Result<mpsc::Receiver<Result<StreamChunk>>> {
        let body = self.build_body(req, true);
        let url = format!("{}/api/chat", self.api_base);

        let resp = self.client.post(&url).json(&body).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(AgentError::Llm(format!(
                "Ollama 流式接口返回 {status}: {text}"
            )));
        }

        let (tx, rx) = mpsc::channel::<Result<StreamChunk>>(128);
        let mut byte_stream = resp.bytes_stream();

        tokio::spawn(async move {
            let mut buffer = String::new();
            let mut acc_tool_calls: Vec<ToolCall> = Vec::new();

            while let Some(chunk_res) = byte_stream.next().await {
                match chunk_res {
                    Ok(bytes) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                        // 每行一个 JSON 对象
                        while let Some(pos) = buffer.find('\n') {
                            let line = buffer[..pos].trim().to_string();
                            buffer = buffer[pos + 1..].to_string();
                            if line.is_empty() {
                                continue;
                            }
                            let Ok(parsed) =
                                serde_json::from_str::<OllamaStreamChunk>(&line)
                            else {
                                continue;
                            };
                            if let Some(c) = parsed.message.content {
                                if !c.is_empty() {
                                    let _ = tx.send(Ok(StreamChunk::Delta(c))).await;
                                }
                            }
                            if let Some(tcs) = parsed.message.tool_calls {
                                for tc in tcs {
                                    acc_tool_calls.push(tc);
                                }
                            }
                            if parsed.done {
                                if !acc_tool_calls.is_empty() {
                                    let _ = tx
                                        .send(Ok(StreamChunk::ToolCalls(
                                            std::mem::take(&mut acc_tool_calls),
                                        )))
                                        .await;
                                }
                                let _ = tx.send(Ok(StreamChunk::Done(Usage::default()))).await;
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(AgentError::Llm(format!("流读取错误: {e}")))).await;
                        return;
                    }
                }
            }
            let _ = tx.send(Ok(StreamChunk::Done(Usage::default()))).await;
        });

        Ok(rx)
    }
}

#[derive(Debug, Deserialize)]
struct OllamaResponse {
    message: OllamaMessage,
}

#[derive(Debug, Deserialize)]
struct OllamaMessage {
    #[serde(default)]
    content: String,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Debug, Deserialize)]
struct OllamaStreamChunk {
    message: OllamaStreamMessage,
    #[serde(default)]
    done: bool,
}

#[derive(Debug, Deserialize)]
struct OllamaStreamMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCall>>,
}

// 防止未使用告警 (ToolCallFunction 在 ToolCall 中使用)
#[allow(dead_code)]
type _UseToolCallFunction = ToolCallFunction;
