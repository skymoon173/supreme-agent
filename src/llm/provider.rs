//! LLM Provider trait 与通用请求结构
//!
//! 所有 provider 实现统一 trait，流式响应通过 channel 返回文本块，
//! 避免复杂 async stream 类型签名，便于多 provider 复用。

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::config::provider_config::ProviderKind;
use crate::error::Result;

use super::message::{LlmMessage, ToolCall, Usage};

/// 流式响应块
#[derive(Debug, Clone)]
pub enum StreamChunk {
    /// 增量文本
    Delta(String),
    /// 工具调用 (一次性给出，部分 provider 支持流式)
    ToolCalls(Vec<ToolCall>),
    /// 完成，附带用量统计
    Done(Usage),
}

/// 工具定义 (传给 LLM)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// JSON Schema 描述参数
    pub parameters: serde_json::Value,
}

/// 补全请求
#[derive(Debug, Clone)]
pub struct CompletionRequest {
    /// 模型名 (覆盖 provider 默认)
    pub model: Option<String>,
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<ToolDefinition>,
    pub temperature: f32,
    pub max_tokens: u32,
    /// 是否启用流式
    pub stream: bool,
}

impl CompletionRequest {
    pub fn new(messages: Vec<LlmMessage>) -> Self {
        Self {
            model: None,
            messages,
            tools: Vec::new(),
            temperature: 0.7,
            max_tokens: 4096,
            stream: false,
        }
    }
}

/// Provider 统一接口
#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn model(&self) -> &str;

    /// 非流式补全，返回 assistant 消息 (含可能的工具调用)
    async fn complete(&self, request: &CompletionRequest) -> Result<LlmMessage>;

    /// 流式补全，返回 chunk 接收端
    async fn stream(
        &self,
        request: &CompletionRequest,
    ) -> Result<mpsc::Receiver<Result<StreamChunk>>>;
}
