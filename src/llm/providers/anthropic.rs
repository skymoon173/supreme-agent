//! Anthropic Claude Provider
//!
//! 处理 Claude 独特的消息格式：system 为独立字段、content 为 block 数组、
//! 工具调用通过 tool_use content block 返回。流式采用 SSE 事件模型。

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::Client as HttpClient;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;

use crate::config::provider_config::ProviderKind;
use crate::error::{AgentError, Result};

use super::super::message::{LlmMessage, LlmRole, ToolCall, ToolCallFunction};
use super::super::provider::{CompletionRequest, LlmProvider, StreamChunk};

const ANTHROPIC_VERSION: &str = "2023-06-01";

pub struct AnthropicProvider {
    client: HttpClient,
    api_base: String,
    api_key: String,
    model: String,
}

impl AnthropicProvider {
    pub fn new(
        api_base: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            client: HttpClient::new(),
            api_base: api_base.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            model: model.into(),
        }
    }

    /// 把统一消息转换为 Anthropic 格式 (system 单独提取)
    fn build_body(&self, req: &CompletionRequest) -> (Option<String>, serde_json::Value) {
        let mut system_text: Option<String> = None;
        let mut messages: Vec<serde_json::Value> = Vec::new();

        for m in &req.messages {
            match m.role {
                LlmRole::System => {
                    // 合并所有 system 消息
                    match &mut system_text {
                        Some(s) => {
                            s.push('\n');
                            s.push_str(&m.content);
                        }
                        None => system_text = Some(m.content.clone()),
                    }
                }
                LlmRole::Tool => {
                    // tool 结果作为 user 消息中的 tool_result block
                    let tool_id = m.tool_call_id.clone().unwrap_or_default();
                    messages.push(json!({
                        "role": "user",
                        "content": [{
                            "type": "tool_result",
                            "tool_use_id": tool_id,
                            "content": m.content,
                        }]
                    }));
                }
                LlmRole::User => {
                    messages.push(json!({ "role": "user", "content": m.content }));
                }
                LlmRole::Assistant => {
                    // assistant 消息可能含 tool_calls
                    if let Some(tcs) = &m.tool_calls {
                        let mut content: Vec<serde_json::Value> = Vec::new();
                        if !m.content.is_empty() {
                            content.push(json!({ "type": "text", "text": m.content }));
                        }
                        for tc in tcs {
                            content.push(json!({
                                "type": "tool_use",
                                "id": tc.id,
                                "name": tc.function.name,
                                "input": serde_json::from_str::<serde_json::Value>(
                                    &tc.function.arguments
                                ).unwrap_or(json!({})),
                            }));
                        }
                        messages.push(json!({ "role": "assistant", "content": content }));
                    } else {
                        messages.push(json!({ "role": "assistant", "content": m.content }));
                    }
                }
            }
        }

        let mut body = json!({
            "model": req.model.clone().unwrap_or_else(|| self.model.clone()),
            "max_tokens": req.max_tokens,
            "messages": messages,
            "temperature": req.temperature,
        });

        if !req.tools.is_empty() {
            body["tools"] = json!(
                req.tools
                    .iter()
                    .map(|t| json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    }))
                    .collect::<Vec<_>>()
            );
        }

        (system_text, body)
    }
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<LlmMessage> {
        let (system, mut body) = self.build_body(req);
        body["stream"] = json!(false);
        if let Some(s) = system {
            body["system"] = json!(s);
        }
        let url = format!("{}/v1/messages", self.api_base);

        let resp = self
            .client
            .post(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(AgentError::Llm(format!("Anthropic 接口返回 {status}: {text}")));
        }

        let resp: AnthropicResponse = serde_json::from_str(&text)
            .map_err(|e| AgentError::Llm(format!("解析响应失败: {e}; 原文: {text}")))?;

        let mut content = String::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();

        for block in resp.content {
            match block {
                ContentBlock::Text { text } => content.push_str(&text),
                ContentBlock::ToolUse { id, name, input } => {
                    let args = serde_json::to_string(&input).unwrap_or_else(|_| "{}".into());
                    tool_calls.push(ToolCall {
                        id,
                        r#type: "function".into(),
                        function: ToolCallFunction { name, arguments: args },
                    });
                }
            }
        }

        Ok(LlmMessage {
            role: LlmRole::Assistant,
            content,
            tool_calls: if tool_calls.is_empty() { None } else { Some(tool_calls) },
            tool_call_id: None,
            name: None,
        })
    }

    async fn stream(
        &self,
        req: &CompletionRequest,
    ) -> Result<mpsc::Receiver<Result<StreamChunk>>> {
        let (system, mut body) = self.build_body(req);
        body["stream"] = json!(true);
        if let Some(s) = system {
            body["system"] = json!(s);
        }
        let url = format!("{}/v1/messages", self.api_base);

        let resp = self
            .client
            .post(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(AgentError::Llm(format!(
                "Anthropic 流式接口返回 {status}: {text}"
            )));
        }

        let (tx, rx) = mpsc::channel::<Result<StreamChunk>>(128);
        let mut byte_stream = resp.bytes_stream();

        tokio::spawn(async move {
            let mut buffer = String::new();
            // 当前 tool_use block 累积器: index -> (id, name, input_json_string)
            let mut tool_acc: std::collections::HashMap<usize, (String, String, String)> =
                std::collections::HashMap::new();

            while let Some(chunk_res) = byte_stream.next().await {
                match chunk_res {
                    Ok(bytes) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                        while let Some(pos) = buffer.find('\n') {
                            let line = buffer[..pos].trim().to_string();
                            buffer = buffer[pos + 1..].to_string();
                            if line.is_empty() {
                                continue;
                            }
                            // 解析 SSE 事件
                            if let Some(data) = line.strip_prefix("data:") {
                                let data = data.trim();
                                if data.is_empty() {
                                    continue;
                                }
                                let Ok(evt) =
                                    serde_json::from_str::<AnthropicStreamEvent>(data)
                                else {
                                    continue;
                                };
                                match evt.event_type.as_str() {
                                    "content_block_start" => {
                                        if let Some(block) = evt.index.and_then(|i| {
                                            evt.content_block.map(|b| (i, b))
                                        }) {
                                            let (idx, b) = block;
                                            if b.block_type == "tool_use" {
                                                tool_acc.insert(
                                                    idx,
                                                    (
                                                        b.id.unwrap_or_default(),
                                                        b.name.unwrap_or_default(),
                                                        String::new(),
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                    "content_block_delta" => {
                                        if let Some(delta) = evt.delta {
                                            match delta.delta_type.as_str() {
                                                "text_delta" => {
                                                    if let Some(t) = delta.text {
                                                        let _ = tx
                                                            .send(Ok(StreamChunk::Delta(t)))
                                                            .await;
                                                    }
                                                }
                                                "input_json_delta" => {
                                                    if let (Some(idx), Some(pj)) =
                                                        (evt.index, delta.partial_json)
                                                    {
                                                        if let Some(entry) =
                                                            tool_acc.get_mut(&idx)
                                                        {
                                                            entry.2.push_str(&pj);
                                                        }
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    "content_block_stop" => {
                                        if let Some(idx) = evt.index {
                                            if let Some((id, name, args)) = tool_acc.remove(&idx)
                                            {
                                                let tc = ToolCall {
                                                    id,
                                                    r#type: "function".into(),
                                                    function: ToolCallFunction {
                                                        name,
                                                        arguments: if args.is_empty() {
                                                            "{}".into()
                                                        } else {
                                                            args
                                                        },
                                                    },
                                                };
                                                let _ = tx
                                                    .send(Ok(StreamChunk::ToolCalls(vec![tc])))
                                                    .await;
                                            }
                                        }
                                    }
                                    "message_stop" => {
                                        let _ = tx
                                            .send(Ok(StreamChunk::Done(
                                                super::super::message::Usage::default(),
                                            )))
                                            .await;
                                        return;
                                    }
                                    _ => {}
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
            let _ = tx
                .send(Ok(StreamChunk::Done(
                    super::super::message::Usage::default(),
                )))
                .await;
        });

        Ok(rx)
    }
}

// ===== Anthropic 响应结构 =====

#[derive(Debug, Deserialize)]
struct AnthropicResponse {
    content: Vec<ContentBlock>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
}

#[derive(Debug, Deserialize)]
struct AnthropicStreamEvent {
    #[serde(rename = "type")]
    event_type: String,
    index: Option<usize>,
    content_block: Option<ContentBlockStart>,
    delta: Option<StreamDelta>,
}

#[derive(Debug, Deserialize)]
struct ContentBlockStart {
    #[serde(rename = "type")]
    block_type: String,
    id: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamDelta {
    #[serde(rename = "type")]
    delta_type: String,
    text: Option<String>,
    partial_json: Option<String>,
}
