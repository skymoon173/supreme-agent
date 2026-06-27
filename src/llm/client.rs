//! 统一 LLM 客户端
//!
//! 根据 ProviderKind 构建并缓存对应 provider，对外提供统一 complete / stream 接口。
//! 支持运行时切换 provider 与模型。

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::config::provider_config::{ProviderConfig, ProviderKind};
use crate::error::{AgentError, Result};

use super::message::{LlmMessage, Usage};
use super::provider::{CompletionRequest, LlmProvider, StreamChunk};
use super::providers::{anthropic::AnthropicProvider, gemini::GeminiProvider, ollama::OllamaProvider, openai::OpenAiProvider};

/// 统一 LLM 客户端
#[derive(Clone)]
pub struct LlmClient {
    inner: Arc<LlmClientInner>,
}

struct LlmClientInner {
    providers: tokio::sync::RwLock<HashMap<String, Arc<dyn LlmProvider>>>,
}

impl LlmClient {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(LlmClientInner {
                providers: tokio::sync::RwLock::new(HashMap::new()),
            }),
        }
    }

    /// 注册 / 更新一个 provider
    pub async fn register(&self, name: impl Into<String>, provider: Arc<dyn LlmProvider>) {
        self.inner.providers.write().await.insert(name.into(), provider);
    }

    /// 根据配置构建并注册 provider
    pub async fn register_from_config(
        &self,
        name: impl Into<String>,
        cfg: &ProviderConfig,
    ) -> Result<()> {
        let provider: Arc<dyn LlmProvider> = match cfg.kind {
            ProviderKind::OpenAi => Arc::new(OpenAiProvider::new(
                &cfg.api_base,
                &cfg.api_key,
                &cfg.model,
            )),
            ProviderKind::Anthropic => Arc::new(AnthropicProvider::new(
                &cfg.api_base,
                &cfg.api_key,
                &cfg.model,
            )),
            ProviderKind::Gemini => Arc::new(GeminiProvider::new(
                &cfg.api_base,
                &cfg.api_key,
                &cfg.model,
            )),
            ProviderKind::Ollama => Arc::new(OllamaProvider::new(&cfg.api_base, &cfg.model)),
        };
        self.register(name, provider).await;
        Ok(())
    }

    /// 从设置批量注册全部 provider
    pub async fn from_settings(
        settings: &crate::config::Settings,
    ) -> Result<Self> {
        let client = Self::new();
        for (name, cfg) in &settings.providers {
            // Ollama 无需密钥，其他必须有密钥
            if cfg.kind != ProviderKind::Ollama && cfg.api_key.is_empty() {
                tracing::debug!(provider = %name, "跳过未配置密钥的 provider");
                continue;
            }
            if let Err(e) = client.register_from_config(name, cfg).await {
                tracing::warn!(provider = %name, error = %e, "注册 provider 失败");
            }
        }
        Ok(client)
    }

    /// 获取指定 provider
    pub async fn get(&self, name: &str) -> Result<Arc<dyn LlmProvider>> {
        self.inner
            .providers
            .read()
            .await
            .get(name)
            .cloned()
            .ok_or_else(|| AgentError::Llm(format!("provider '{name}' 未注册或未配置密钥")))
    }

    /// 列出已注册 provider
    pub async fn list(&self) -> Vec<String> {
        self.inner.providers.read().await.keys().cloned().collect()
    }

    /// 非流式补全
    pub async fn complete(
        &self,
        provider: &str,
        req: &CompletionRequest,
    ) -> Result<LlmMessage> {
        let p = self.get(provider).await?;
        p.complete(req).await
    }

    /// 流式补全
    pub async fn stream(
        &self,
        provider: &str,
        req: &CompletionRequest,
    ) -> Result<mpsc::Receiver<Result<StreamChunk>>> {
        let p = self.get(provider).await?;
        p.stream(req).await
    }

    /// 消费流式响应，收集为完整消息 (用于内部 agent 不需要逐字显示时)
    pub async fn stream_to_message(
        &self,
        provider: &str,
        req: &CompletionRequest,
    ) -> Result<LlmMessage> {
        let mut rx = self.stream(provider, req).await?;
        let mut content = String::new();
        let mut tool_calls = Vec::new();
        let mut _usage = Usage::default();

        while let Some(chunk) = rx.recv().await {
            match chunk? {
                StreamChunk::Delta(t) => content.push_str(&t),
                StreamChunk::ToolCalls(tcs) => tool_calls.extend(tcs),
                StreamChunk::Done(u) => _usage = u,
            }
        }

        Ok(LlmMessage {
            role: crate::llm::LlmRole::Assistant,
            content,
            tool_calls: if tool_calls.is_empty() { None } else { Some(tool_calls) },
            tool_call_id: None,
            name: None,
        })
    }
}

impl Default for LlmClient {
    fn default() -> Self {
        Self::new()
    }
}
