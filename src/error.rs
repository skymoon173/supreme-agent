//! 全局错误类型
//!
//! 统一处理 Agent 运行过程中可能出现的各类错误。

use thiserror::Error;

/// Agent 运行错误
#[derive(Error, Debug)]
pub enum AgentError {
    #[error("LLM 提供方错误: {0}")]
    Llm(String),

    #[error("配置错误: {0}")]
    Config(String),

    #[error("记忆系统错误: {0}")]
    Memory(String),

    #[error("工具执行错误: {0}")]
    Tool(String),

    #[error("多 Agent 协调错误: {0}")]
    Coordinator(String),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("HTTP 错误: {0}")]
    Http(#[from] reqwest::Error),

    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),

    #[error("解析错误: {0}")]
    Parse(String),

    #[error("任务已达最大迭代次数 {0}")]
    MaxIterations(u32),

    #[error("其他错误: {0}")]
    Other(#[from] anyhow::Error),
}

pub type Result<T> = std::result::Result<T, AgentError>;
