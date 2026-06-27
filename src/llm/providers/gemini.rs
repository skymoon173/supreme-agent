//! Google Gemini Provider
//!
//! Gemini API 使用 model/user 角色、parts 内容结构、generateContent 接口。
//! 流式通过 streamGenerateContent?alt=sse 返回 SSE。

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

pub struct GeminiProvider {
    client: HttpClient,
    api_base: String,
    api_key: String,
    model: String,
}

impl GeminiProvider {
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

    fn build_body(&self, req: &CompletionRequest) -> (Option<serde_json::Value>, serde_json::Value) {
        let mut system_instruction: Option<serde_json::Value> = None;
        let mut contents: Vec<serde_json::Value> = Vec::new();

        for m in &req.messages {
            match m.role {
                LlmRole::System => {
                    system_instruction = Some(json!({ "parts": [{ "text": m.content }] }));
                }
                LlmRole::User => {
                    contents.push(json!({
                        "role": "user",
                        "parts": [{ "text": m.content }]
                    }));
                }
                LlmRole::Assistant => {
                    let mut parts: Vec<serde_json::Value> = Vec::new();
                    if !m.content.is_empty() {
                        parts.push(json!({ "text": m.content }));
                    }
                    if let Some(tcs) = &m.tool_calls {
                        for tc in tcs {
                            let input = serde_json::from_str::<serde_json::Value>(
                                &tc.function.arguments,
                            )
                            .unwrap_or(json!({}));
                            parts.push(json!({
                                "functionCall": {
                                    "name": tc.function.name,
                                    "args": input,
                                }
                            }));
                        }
                    }
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
                LlmRole::Tool => {
                    // functionResponse
                    let name = m.name.clone().unwrap_or_default();
                    let response = serde_json::from_str::<serde_json::Value>(&m.content)
                        .unwrap_or(json!({ "result": m.content }));
                    contents.push(json!({
                        "role": "user",
                        "parts": [{
                            "functionResponse": {
                                "name": name,
                                "response": response,
                            }
                        }]
                    }));
                }
            }
        }

        let mut body = json!({
            "contents": contents,
            "generationConfig": {
                "temperature": req.temperature,
                "maxOutputTokens": req.max_tokens,
            }
        });

        if !req.tools.is_empty() {
            body["tools"] = json!([{
                "functionDeclarations": req.tools.iter().map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })).collect::<Vec<_>>()
            }]);
        }

        (system_instruction, body)
    }
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gemini
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<LlmMessage> {
        let (sys, mut body) = self.build_body(req);
        if let Some(s) = sys {
            body["systemInstruction"] = s;
        }
        let model = req.model.clone().unwrap_or_else(|| self.model.clone());
        let url = format!(
            "{}/models/{}:generateContent",
            self.api_base, model
        );

        let resp = self
            .client
            .post(&url)
            .query(&[("key", &self.api_key)])
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(AgentError::Llm(format!("Gemini 接口返回 {status}: {text}")));
        }

        let resp: GeminiResponse = serde_json::from_str(&text)
            .map_err(|e| AgentError::Llm(format!("解析响应失败: {e}; 原文: {text}")))?;

        let candidate = resp
            .candidates
            .into_iter()
            .next()
            .ok_or_else(|| AgentError::Llm("Gemini 响应没有 candidates".into()))?;

        let mut content = String::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let mut idx = 0;

        for part in candidate.content.parts {
            if let Some(t) = part.text {
                content.push_str(&t);
            }
            if let Some(fc) = part.function_call {
                let args = serde_json::to_string(&fc.args).unwrap_or_else(|_| "{}".into());
                tool_calls.push(ToolCall {
                    id: format!("call_{idx}"),
                    r#type: "function".into(),
                    function: ToolCallFunction {
                        name: fc.name,
                        arguments: args,
                    },
                });
                idx += 1;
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
        let (sys, mut body) = self.build_body(req);
        if let Some(s) = sys {
            body["systemInstruction"] = s;
        }
        let model = req.model.clone().unwrap_or_else(|| self.model.clone());
        let url = format!(
            "{}/models/{}:streamGenerateContent",
            self.api_base, model
        );

        let resp = self
            .client
            .post(&url)
            .query(&[("key", &self.api_key), ("alt", &"sse".to_string())])
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(AgentError::Llm(format!(
                "Gemini 流式接口返回 {status}: {text}"
            )));
        }

        let (tx, rx) = mpsc::channel::<Result<StreamChunk>>(128);
        let mut byte_stream = resp.bytes_stream();

        tokio::spawn(async move {
            let mut buffer = String::new();
            let mut tool_idx = 0usize;

            while let Some(chunk_res) = byte_stream.next().await {
                match chunk_res {
                    Ok(bytes) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                        while let Some(pos) = buffer.find('\n') {
                            let line = buffer[..pos].trim().to_string();
                            buffer = buffer[pos + 1..].to_string();
                            if let Some(data) = line.strip_prefix("data:") {
                                let data = data.trim();
                                if data.is_empty() {
                                    continue;
                                }
                                let Ok(parsed) =
                                    serde_json::from_str::<GeminiResponse>(data)
                                else {
                                    continue;
                                };
                                if let Some(candidate) = parsed.candidates.into_iter().next() {
                                    for part in candidate.content.parts {
                                        if let Some(t) = part.text {
                                            if !t.is_empty() {
                                                let _ = tx
                                                    .send(Ok(StreamChunk::Delta(t)))
                                                    .await;
                                            }
                                        }
                                        if let Some(fc) = part.function_call {
                                            let args = serde_json::to_string(&fc.args)
                                                .unwrap_or_else(|_| "{}".into());
                                            let tc = ToolCall {
                                                id: format!("call_{tool_idx}"),
                                                r#type: "function".into(),
                                                function: ToolCallFunction {
                                                    name: fc.name,
                                                    arguments: args,
                                                },
                                            };
                                            tool_idx += 1;
                                            let _ = tx
                                                .send(Ok(StreamChunk::ToolCalls(vec![tc])))
                                                .await;
                                        }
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
            let _ = tx.send(Ok(StreamChunk::Done(Usage::default()))).await;
        });

        Ok(rx)
    }
}

#[derive(Debug, Deserialize)]
struct GeminiResponse {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
}

#[derive(Debug, Deserialize)]
struct GeminiCandidate {
    content: GeminiContent,
}

#[derive(Debug, Deserialize)]
struct GeminiContent {
    parts: Vec<GeminiPart>,
}

#[derive(Debug, Deserialize)]
struct GeminiPart {
    text: Option<String>,
    #[serde(rename = "functionCall")]
    function_call: Option<FunctionCall>,
}

#[derive(Debug, Deserialize)]
struct FunctionCall {
    name: String,
    args: serde_json::Value,
}
