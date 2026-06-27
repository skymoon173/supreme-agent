//! 文本嵌入 (Embedding)
//!
//! 支持两种模式：
//! 1. 远程嵌入：调用 OpenAI 兼容 embedding API (text-embedding-3-small 等)
//! 2. 本地兜底：确定性哈希嵌入，无需网络与密钥，保证离线可用
//!
//! 嵌入向量用于长期记忆的语义检索。

use async_trait::async_trait;
use reqwest::Client as HttpClient;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::config::provider_config::{ProviderConfig, ProviderKind};
use crate::error::{AgentError, Result};

/// 嵌入接口
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
    fn dim(&self) -> usize;
    fn name(&self) -> &str;
}

/// OpenAI 兼容嵌入
pub struct OpenAiEmbedding {
    client: HttpClient,
    api_base: String,
    api_key: String,
    model: String,
    dim: usize,
}

impl OpenAiEmbedding {
    pub fn new(cfg: &ProviderConfig) -> Self {
        let emb_model = if cfg.embedding_model.is_empty() {
            "text-embedding-3-small".to_string()
        } else {
            cfg.embedding_model.clone()
        };
        // 根据常见 embedding 模型名推断维度
        let dim = if emb_model.starts_with("nomic-embed") {
            768
        } else if emb_model.starts_with("text-embedding-3-large") {
            3072
        } else if emb_model.starts_with("text-embedding-3") {
            1536
        } else if emb_model.starts_with("text-embedding-ada") {
            1536
        } else if emb_model.starts_with("mxbai-embed-large") {
            1024
        } else if emb_model.contains("bge-") {
            1024
        } else {
            1536
        };
        Self {
            client: HttpClient::new(),
            api_base: cfg.api_base.trim_end_matches('/').to_string(),
            api_key: cfg.api_key.clone(),
            model: emb_model,
            dim,
        }
    }
}

#[async_trait]
impl EmbeddingProvider for OpenAiEmbedding {
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/embeddings", self.api_base);
        let body = json!({
            "model": self.model,
            "input": texts,
        });

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(AgentError::Llm(format!(
                "嵌入接口返回 {status}: {text}"
            )));
        }

        let parsed: EmbeddingResponse = serde_json::from_str(&text)
            .map_err(|e| AgentError::Llm(format!("解析嵌入响应失败: {e}")))?;

        let mut out = Vec::with_capacity(parsed.data.len());
        for d in parsed.data {
            out.push(d.embedding);
        }
        Ok(out)
    }

    fn dim(&self) -> usize {
        self.dim
    }

    fn name(&self) -> &str {
        "openai-embedding"
    }
}

#[derive(Debug, Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingData>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingData {
    embedding: Vec<f32>,
}

/// 本地兜底嵌入：基于字符 n-gram 哈希
///
/// 确定性、离线可用，质量低于真实语义嵌入，但足以做关键词级检索。
/// 用于没有 embedding 模型的 provider (如 Anthropic / Ollama 未配嵌入)。
pub struct LocalHashEmbedding {
    dim: usize,
}

impl LocalHashEmbedding {
    pub fn new(dim: usize) -> Self {
        Self { dim }
    }

    /// 提取 2-gram 与 3-gram 特征，哈希到固定维度
    fn embed_one(&self, text: &str) -> Vec<f32> {
        let mut vec = vec![0.0f32; self.dim];
        let normalized = text.to_lowercase();
        let chars: Vec<char> = normalized.chars().collect();

        // 字符 n-gram
        for n in [2usize, 3] {
            if chars.len() < n {
                continue;
            }
            for window in chars.windows(n) {
                let gram: String = window.iter().collect();
                let mut hasher = Sha256::new();
                hasher.update(gram.as_bytes());
                let hash = hasher.finalize();
                let idx = u32::from_be_bytes([
                    hash[0], hash[1], hash[2], hash[3],
                ]) as usize % self.dim;
                // 符号由 hash 决定，模拟随机投影
                let sign = if hash[4] & 1 == 0 { 1.0 } else { -1.0 };
                vec[idx] += sign;
            }
        }

        // 单词级特征
        for word in normalized.split_whitespace() {
            let mut hasher = Sha256::new();
            hasher.update(word.as_bytes());
            let hash = hasher.finalize();
            let idx = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]) as usize % self.dim;
            let sign = if hash[4] & 1 == 0 { 1.0 } else { -1.0 };
            vec[idx] += sign * 2.0; // 词级权重更高
        }

        // L2 归一化
        let norm: f32 = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            for v in vec.iter_mut() {
                *v /= norm;
            }
        }
        vec
    }
}

#[async_trait]
impl EmbeddingProvider for LocalHashEmbedding {
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| self.embed_one(t)).collect())
    }

    fn dim(&self) -> usize {
        self.dim
    }

    fn name(&self) -> &str {
        "local-hash-embedding"
    }
}

/// 嵌入器：根据配置选择远程或本地嵌入
pub struct Embedder {
    provider: Box<dyn EmbeddingProvider>,
}

impl Embedder {
    /// 根据配置构建。优先用 embedding_provider 指定的 provider；
    /// 否则若默认 provider 支持 embedding 则用之；否则用本地兜底。
    pub fn build(
        settings: &crate::config::Settings,
    ) -> Result<Self> {
        // 优先尝试指定的 embedding provider
        let emb_provider_name = if settings.memory.embedding_provider.is_empty() {
            settings.default_provider.clone()
        } else {
            settings.memory.embedding_provider.clone()
        };

        if let Some(cfg) = settings.providers.get(&emb_provider_name) {
            match cfg.kind {
                ProviderKind::OpenAi | ProviderKind::Gemini => {
                    if !cfg.api_key.is_empty() && !cfg.embedding_model.is_empty() {
                        return Ok(Self {
                            provider: Box::new(OpenAiEmbedding::new(cfg)),
                        });
                    }
                }
                ProviderKind::Ollama => {
                    // Ollama 也可做 embedding，但复用 OpenAI 客户端逻辑需调整路径
                    // 这里若配置了 embedding_model，用 OpenAI 兼容路径 (Ollama 支持 /v1/embeddings)
                    if !cfg.embedding_model.is_empty() {
                        let mut ollama_cfg = cfg.clone();
                        ollama_cfg.api_base =
                            format!("{}/v1", cfg.api_base.trim_end_matches('/'));
                        return Ok(Self {
                            provider: Box::new(OpenAiEmbedding::new(&ollama_cfg)),
                        });
                    }
                }
                _ => {}
            }
        }

        // 兜底：本地哈希嵌入
        Ok(Self {
            provider: Box::new(LocalHashEmbedding::new(settings.memory.embedding_dim)),
        })
    }

    pub async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.provider.embed(texts).await
    }

    pub async fn embed_one(&self, text: &str) -> Result<Vec<f32>> {
        let mut v = self.provider.embed(&[text.to_string()]).await?;
        Ok(v.remove(0))
    }

    pub fn dim(&self) -> usize {
        self.provider.dim()
    }

    pub fn name(&self) -> &str {
        self.provider.name()
    }
}
