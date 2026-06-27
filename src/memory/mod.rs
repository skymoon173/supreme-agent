//! 长期永久记忆系统
//!
//! 三层记忆结构：
//! - **工作记忆** (Working)：当前对话上下文窗口
//! - **情景记忆** (Episodic)：历史对话片段
//! - **语义记忆** (Semantic)：提取的知识事实、用户偏好、项目信息
//!
//! 检索方式：
//! - 向量语义相似度检索 (主)
//! - 关键词 FTS 全文检索 (辅)
//! - 二者融合排序 (hybrid)
//!
//! 存储后端：SQLite (向量以 BLOB 序列化存储)。
//! 永久持久化在 ~/.supreme-agent/memory.db。

pub mod store;
pub mod memory;

pub use memory::{Memory, MemoryEntry, MemoryKind, MemoryRecall, Consolidator};
