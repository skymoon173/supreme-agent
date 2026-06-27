//! 高级记忆 API：语义检索、混合排序、记忆固化
//!
//! `Memory` 是 Agent 的"大脑记忆区"，提供：
//! - `remember`: 存储一条记忆 (自动生成嵌入)
//! - `recall`: 语义检索相关记忆 (向量 + FTS 混合)
//! - `consolidate`: 从对话中提取值得长期记住的事实
//! - `record_episode`: 记录对话片段 (情景记忆)

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::Result;
use crate::llm::embedding::Embedder;

use super::store::{EpisodeRow, MemoryRow, Store, now_iso};

/// 记忆类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryKind {
    /// 事实知识
    Fact,
    /// 用户偏好
    Preference,
    /// 项目信息
    Project,
    /// 决策记录
    Decision,
    /// 技能/方法
    Skill,
    /// 对话片段
    Episodic,
}

impl MemoryKind {
    fn as_str(&self) -> &'static str {
        match self {
            MemoryKind::Fact => "fact",
            MemoryKind::Preference => "preference",
            MemoryKind::Project => "project",
            MemoryKind::Decision => "decision",
            MemoryKind::Skill => "skill",
            MemoryKind::Episodic => "episodic",
        }
    }
}

/// 记忆条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    pub kind: MemoryKind,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 重要性 0.0 ~ 1.0
    pub importance: f32,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub created_at: String,
}

/// 检索结果
#[derive(Debug, Clone)]
pub struct MemoryRecall {
    pub entry: MemoryEntry,
    /// 综合得分 0.0 ~ 1.0
    pub score: f32,
    pub vector_score: Option<f32>,
    pub fts_score: Option<f32>,
}

/// 记忆系统
pub struct Memory {
    store: Arc<Store>,
    embedder: Arc<Embedder>,
    dim: usize,
}

impl Memory {
    pub fn new(store: Arc<Store>, embedder: Arc<Embedder>) -> Result<Self> {
        Ok(Self {
            store,
            dim: embedder.dim(),
            embedder,
        })
    }

    /// 存储一条记忆 (自动生成嵌入)
    pub async fn remember(
        &self,
        kind: MemoryKind,
        content: impl Into<String>,
        importance: f32,
        tags: Vec<String>,
        source: Option<String>,
    ) -> Result<MemoryEntry> {
        let content = content.into();
        let vector = self.embedder.embed_one(&content).await.ok();
        let id = Uuid::new_v4().to_string();
        let created_at = now_iso();

        let row = MemoryRow {
            id: id.clone(),
            kind: kind.as_str().to_string(),
            content: content.clone(),
            summary: None,
            importance: importance as f64,
            tags: if tags.is_empty() {
                None
            } else {
                Some(tags.join(","))
            },
            source: source.clone(),
            vector,
            dim: Some(self.dim),
            created_at: created_at.clone(),
            last_accessed: None,
            access_count: 0,
        };
        self.store.insert_memory(&row).await?;

        Ok(MemoryEntry {
            id,
            kind,
            content,
            summary: None,
            importance,
            tags,
            source,
            created_at,
        })
    }

    /// 语义检索：向量相似度 + FTS 混合排序
    pub async fn recall(&self, query: &str, top_k: usize, threshold: f32) -> Result<Vec<MemoryRecall>> {
        let q_vec = self.embedder.embed_one(query).await.ok();
        let all = self.store.load_all_memories().await?;

        // FTS 命中的 id 集合
        let fts_ids = self.store.fts_search_memories(query, top_k * 3).await.unwrap_or_default();
        let fts_rank: std::collections::HashMap<String, f32> = fts_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), 1.0 - i as f32 * 0.05))
            .collect();

        let mut scored: Vec<MemoryRecall> = Vec::new();

        for row in all {
            let mut vector_score: Option<f32> = None;
            if let (Some(q), Some(v)) = (&q_vec, &row.vector) {
                if v.len() == q.len() {
                    let s = cosine_similarity(q, v);
                    vector_score = Some(s);
                }
            }
            let fts_score = fts_rank.get(&row.id).copied();

            // 混合得分: 向量 0.6 + FTS 0.3 + 重要性 0.1
            let mut score = 0.0f32;
            let mut weight_sum = 0.0f32;
            if let Some(vs) = vector_score {
                score += vs * 0.6;
                weight_sum += 0.6;
            }
            if let Some(fs) = fts_score {
                score += fs * 0.3;
                weight_sum += 0.3;
            }
            // 重要性 boost
            score += (row.importance as f32) * 0.1;
            weight_sum += 0.1;

            let final_score = if weight_sum > 0.0 {
                score / weight_sum.max(0.1)
            } else {
                0.0
            };

            if final_score < threshold && vector_score.map_or(true, |v| v < threshold) {
                continue;
            }

            let kind = parse_kind(&row.kind);
            let entry = MemoryEntry {
                id: row.id.clone(),
                kind,
                content: row.content.clone(),
                summary: row.summary.clone(),
                importance: row.importance as f32,
                tags: row
                    .tags
                    .as_deref()
                    .map(|s| s.split(',').map(|t| t.to_string()).collect())
                    .unwrap_or_default(),
                source: row.source.clone(),
                created_at: row.created_at.clone(),
            };

            scored.push(MemoryRecall {
                entry,
                score: final_score,
                vector_score,
                fts_score,
            });
        }

        // 排序并取 top_k
        scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);

        // 更新访问计数 (异步不阻塞返回)
        for r in &scored {
            let store = self.store.clone();
            let id = r.entry.id.clone();
            tokio::spawn(async move {
                let _ = store.touch_memory(&id).await;
            });
        }

        Ok(scored)
    }

    /// 记录对话片段 (情景记忆)
    pub async fn record_episode(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
    ) -> Result<()> {
        let vector = self.embedder.embed_one(content).await.ok();
        let row = EpisodeRow {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            role: role.to_string(),
            content: content.to_string(),
            vector,
            dim: Some(self.dim),
            created_at: now_iso(),
        };
        self.store.insert_episode(&row).await
    }

    /// 加载最近对话 (用于恢复上下文)
    pub async fn recent_episodes(&self, session_id: &str, limit: usize) -> Result<Vec<EpisodeRow>> {
        self.store.load_recent_episodes(session_id, limit).await
    }

    pub async fn count(&self) -> Result<i64> {
        self.store.count_memories().await
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        self.store.delete_memory(id).await
    }

    // ===== 会话持久化 =====

    /// 创建/更新会话
    pub async fn upsert_session(&self, id: &str, title: Option<&str>) -> Result<()> {
        self.store.upsert_session(id, title).await
    }

    /// 列出所有会话
    pub async fn list_sessions(&self) -> Result<Vec<crate::memory::store::SessionRow>> {
        self.store.list_sessions().await
    }

    /// 更新会话标题
    pub async fn set_session_title(&self, id: &str, title: &str) -> Result<()> {
        self.store.set_session_title(id, title).await
    }

    /// 保存一条消息到会话 (含工具调用信息)
    pub async fn save_session_message(
        &self,
        session_id: &str,
        seq: usize,
        msg: &crate::llm::LlmMessage,
    ) -> Result<()> {
        let role = match msg.role {
            crate::llm::LlmRole::System => "system",
            crate::llm::LlmRole::User => "user",
            crate::llm::LlmRole::Assistant => "assistant",
            crate::llm::LlmRole::Tool => "tool",
        };
        let tool_calls_json = match &msg.tool_calls {
            Some(tcs) if !tcs.is_empty() => Some(serde_json::to_string(tcs).unwrap_or_default()),
            _ => None,
        };
        self.store.save_session_message(
            session_id,
            seq,
            role,
            &msg.content,
            tool_calls_json.as_deref(),
            msg.tool_call_id.as_deref(),
            msg.name.as_deref(),
        ).await
    }

    /// 加载会话所有消息，重建为 LlmMessage 列表
    pub async fn load_session_messages(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::llm::LlmMessage>> {
        let stored = self.store.load_session_messages(session_id).await?;
        let mut out = Vec::with_capacity(stored.len());
        for m in stored {
            let role = match m.role.as_str() {
                "system" => crate::llm::LlmRole::System,
                "user" => crate::llm::LlmRole::User,
                "assistant" => crate::llm::LlmRole::Assistant,
                _ => crate::llm::LlmRole::Tool,
            };
            let tool_calls = m.tool_calls
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok());
            out.push(crate::llm::LlmMessage {
                role,
                content: m.content,
                tool_calls,
                tool_call_id: m.tool_call_id,
                name: m.name,
            });
        }
        Ok(out)
    }

    /// 删除会话及其所有消息
    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        self.store.delete_session(session_id).await
    }

    pub fn store(&self) -> Arc<Store> {
        self.store.clone()
    }
}

/// 记忆固化器：从对话中提取值得长期记住的信息
pub struct Consolidator {
    memory: Arc<Memory>,
}

impl Consolidator {
    pub fn new(memory: Arc<Memory>) -> Self {
        Self { memory }
    }

    /// 使用 LLM 提取对话中的可记忆事实，并存入长期记忆
    pub async fn consolidate_conversation(
        &self,
        llm: &crate::llm::LlmClient,
        provider: &str,
        model: Option<&str>,
        conversation: &[crate::llm::LlmMessage],
    ) -> Result<usize> {
        // 构造对话摘要文本
        let conv_text: String = conversation
            .iter()
            .filter(|m| !m.content.is_empty())
            .map(|m| format!("[{}] {}", role_label(m.role), m.content))
            .collect::<Vec<_>>()
            .join("\n");

        if conv_text.trim().is_empty() {
            return Ok(0);
        }

        let prompt = format!(
            r#"分析以下对话，提取值得长期记住的关键信息。只提取真正重要、跨会话有价值的内容，忽略临时性细节。

提取类别：
- preference: 用户偏好与习惯
- project: 项目相关信息 (技术栈、架构、目录结构等)
- decision: 重要决策及原因
- fact: 通用事实知识
- skill: 方法论与技巧

按 JSON 数组输出，每项格式：
{{"kind":"preference","content":"具体内容","importance":0.0到1.0,"tags":["标签"]}}

若没有值得记忆的内容，输出 []。不要输出其他内容。

对话：
{conv_text}"#
        );

        let req = crate::llm::provider::CompletionRequest {
            model: model.map(|s| s.to_string()),
            messages: vec![crate::llm::LlmMessage::user(prompt)],
            tools: Vec::new(),
            temperature: 0.3,
            max_tokens: 2048,
            stream: false,
        };

        let resp = llm.complete(provider, &req).await?;
        let text = resp.content.trim();

        // 提取 JSON 数组 (容错处理包裹)
        let json_str = extract_json_array(text).unwrap_or_else(|| text.to_string());
        let facts: Vec<ExtractedFact> = match serde_json::from_str(&json_str) {
            Ok(v) => v,
            Err(_) => return Ok(0),
        };

        let mut count = 0;
        for fact in facts.into_iter().take(10) {
            let kind = match fact.kind.as_str() {
                "preference" => MemoryKind::Preference,
                "project" => MemoryKind::Project,
                "decision" => MemoryKind::Decision,
                "fact" => MemoryKind::Fact,
                "skill" => MemoryKind::Skill,
                _ => MemoryKind::Fact,
            };
            let importance = fact.importance.clamp(0.0, 1.0);
            self.memory
                .remember(kind, fact.content, importance, fact.tags, Some("consolidator".into()))
                .await?;
            count += 1;
        }
        Ok(count)
    }
}

#[derive(Debug, Deserialize)]
struct ExtractedFact {
    kind: String,
    content: String,
    #[serde(default = "default_importance")]
    importance: f32,
    #[serde(default)]
    tags: Vec<String>,
}

fn default_importance() -> f32 {
    0.5
}

fn extract_json_array(s: &str) -> Option<String> {
    let start = s.find('[')?;
    let end = s.rfind(']')?;
    if end > start {
        Some(s[start..=end].to_string())
    } else {
        None
    }
}

fn role_label(role: crate::llm::LlmRole) -> &'static str {
    match role {
        crate::llm::LlmRole::User => "用户",
        crate::llm::LlmRole::Assistant => "助手",
        crate::llm::LlmRole::System => "系统",
        crate::llm::LlmRole::Tool => "工具",
    }
}

fn parse_kind(s: &str) -> MemoryKind {
    match s {
        "fact" => MemoryKind::Fact,
        "preference" => MemoryKind::Preference,
        "project" => MemoryKind::Project,
        "decision" => MemoryKind::Decision,
        "skill" => MemoryKind::Skill,
        "episodic" => MemoryKind::Episodic,
        _ => MemoryKind::Fact,
    }
}

/// 余弦相似度
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a * norm_b)
}
