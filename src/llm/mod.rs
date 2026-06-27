//! 多 Provider LLM 统一接口
//!
//! 支持 OpenAI / Anthropic / Gemini / Ollama，统一为相同的消息格式与
//! 流式响应接口。通过 `LlmClient` 统一调用，底层按 ProviderKind 分发。

pub mod message;
pub mod provider;
pub mod providers;
pub mod client;
pub mod embedding;

pub use message::{LlmMessage, LlmRole, ToolCall, ToolCallFunction, Usage};
pub use provider::{LlmProvider, CompletionRequest};
pub use client::LlmClient;
pub use embedding::{Embedder, EmbeddingProvider};
