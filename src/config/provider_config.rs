//! LLM 提供方配置

use serde::{Deserialize, Serialize};

/// 提供方类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// OpenAI 兼容接口 (OpenAI / DeepSeek / Moonshot / 本地 vLLM 等)
    OpenAi,
    /// Anthropic Claude
    Anthropic,
    /// Google Gemini
    Gemini,
    /// Ollama 本地模型
    Ollama,
}

impl std::fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProviderKind::OpenAi => write!(f, "openai"),
            ProviderKind::Anthropic => write!(f, "anthropic"),
            ProviderKind::Gemini => write!(f, "gemini"),
            ProviderKind::Ollama => write!(f, "ollama"),
        }
    }
}

/// 单个提供方配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// 提供方类型
    pub kind: ProviderKind,
    /// API 基地址
    pub api_base: String,
    /// API 密钥
    #[serde(default)]
    pub api_key: String,
    /// 默认对话模型
    pub model: String,
    /// 嵌入模型 (无则为空)
    #[serde(default)]
    pub embedding_model: String,
    /// 最大输出 token 数
    pub max_tokens: u32,
    /// 采样温度
    pub temperature: f32,
}
