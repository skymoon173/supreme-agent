//! 配置数据结构定义

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::provider_config::{ProviderConfig, ProviderKind};

/// 全局配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// 当前默认使用的 provider 名称
    pub default_provider: String,

    /// 各 LLM 提供方配置，key 为 provider 名称
    #[serde(default)]
    pub providers: HashMap<String, ProviderConfig>,

    /// 记忆系统配置
    #[serde(default)]
    pub memory: MemoryConfig,

    /// Agent 行为配置
    #[serde(default)]
    pub agent: AgentConfig,

    /// CLI 界面配置
    #[serde(default)]
    pub cli: CliConfig,

    /// MCP 服务器配置 (key 为 server 名称)
    #[serde(default)]
    pub mcp: HashMap<String, crate::mcp::McpServerConfig>,

    /// Git 自动化配置
    #[serde(default)]
    pub git: GitConfig,
}

impl Default for Settings {
    fn default() -> Self {
        let mut providers = HashMap::new();

        providers.insert(
            "openai".into(),
            ProviderConfig {
                kind: ProviderKind::OpenAi,
                api_base: "https://api.openai.com/v1".into(),
                api_key: String::new(),
                model: "gpt-4o-mini".into(),
                embedding_model: "text-embedding-3-small".into(),
                max_tokens: 4096,
                temperature: 0.7,
            },
        );

        providers.insert(
            "deepseek".into(),
            ProviderConfig {
                kind: ProviderKind::OpenAi,
                api_base: "https://api.deepseek.com/v1".into(),
                api_key: String::new(),
                model: "deepseek-chat".into(),
                embedding_model: "text-embedding-3-small".into(),
                max_tokens: 4096,
                temperature: 0.7,
            },
        );

        providers.insert(
            "anthropic".into(),
            ProviderConfig {
                kind: ProviderKind::Anthropic,
                api_base: "https://api.anthropic.com".into(),
                api_key: String::new(),
                model: "claude-3-5-sonnet-20241022".into(),
                embedding_model: String::new(),
                max_tokens: 4096,
                temperature: 0.7,
            },
        );

        providers.insert(
            "ollama".into(),
            ProviderConfig {
                kind: ProviderKind::Ollama,
                api_base: "http://localhost:11434".into(),
                api_key: String::new(),
                model: "llama3.1".into(),
                embedding_model: "nomic-embed-text".into(),
                max_tokens: 4096,
                temperature: 0.7,
            },
        );

        providers.insert(
            "gemini".into(),
            ProviderConfig {
                kind: ProviderKind::Gemini,
                api_base: "https://generativelanguage.googleapis.com/v1beta".into(),
                api_key: String::new(),
                model: "gemini-1.5-flash".into(),
                embedding_model: "text-embedding-004".into(),
                max_tokens: 4096,
                temperature: 0.7,
            },
        );

        Self {
            default_provider: "openai".into(),
            providers,
            memory: MemoryConfig::default(),
            agent: AgentConfig::default(),
            cli: CliConfig::default(),
            mcp: HashMap::new(),
            git: GitConfig::default(),
        }
    }
}

impl Settings {
    /// 用环境变量覆盖 API 密钥，按约定读取:
    /// OPENAI_API_KEY / DEEPSEEK_API_KEY / ANTHROPIC_API_KEY / GEMINI_API_KEY / OLLAMA_API_KEY
    pub fn with_env_overrides(mut self) -> Self {
        for (name, cfg) in self.providers.iter_mut() {
            let env_key = format!(
                "{}_API_KEY",
                name.to_uppercase().replace('-', "_")
            );
            if let Ok(val) = std::env::var(&env_key) {
                if !val.is_empty() {
                    cfg.api_key = val;
                }
            }
        }
        self
    }

    /// 获取默认 provider 配置
    pub fn default_provider_config(&self) -> crate::error::Result<&ProviderConfig> {
        self.providers
            .get(&self.default_provider)
            .ok_or_else(|| {
                crate::error::AgentError::Config(format!(
                    "默认 provider '{}' 不存在于配置中",
                    self.default_provider
                ))
            })
    }
}

/// 记忆系统配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryConfig {
    /// 是否启用长期记忆
    pub enabled: bool,
    /// 检索时返回的记忆条数
    pub top_k: usize,
    /// 相似度阈值 (0.0 ~ 1.0)，低于此值的记忆不会被召回
    pub similarity_threshold: f32,
    /// 用于生成嵌入的 provider 名称 (为空则用默认 provider)
    pub embedding_provider: String,
    /// 嵌入向量维度 (用于本地兜底哈希嵌入)
    pub embedding_dim: usize,
    /// 是否在每轮对话后自动固化重要记忆
    pub auto_consolidate: bool,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            top_k: 5,
            similarity_threshold: 0.25,
            embedding_provider: String::new(),
            embedding_dim: 256,
            auto_consolidate: true,
        }
    }
}

/// Agent 行为配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// 最大迭代次数 (防止无限循环)
    pub max_iterations: u32,
    /// 系统提示词
    pub system_prompt: String,
    /// 是否启用多 Agent 协调
    pub multi_agent_enabled: bool,
    /// 触发多 agent 的复杂度阈值 (0~1)
    pub delegation_threshold: f32,
}

impl Default for AgentConfig {
    fn default() -> Self {
        let system_prompt = r#"你是 Supreme Agent —— 一个最强命令行 AI 助手，能力超越 codex 和 claude code。

你拥有：
- 永久长期记忆：可以记住用户的偏好、历史决策和项目知识
- 多 Agent 协调：面对复杂任务可委派专家 Agent 并行处理
- 强大的工具系统：文件读写、命令执行、Git 操作、Web 搜索、记忆查询

工作原则：
1. 优先使用工具获取真实信息，不臆测
2. 复杂任务先规划再执行
3. 重要信息主动存入长期记忆
4. 简洁直接，用中文回答
5. 修改代码前先阅读相关文件

当需要使用工具时，严格按 JSON 格式调用。"#
            .into();

        Self {
            max_iterations: 25,
            system_prompt,
            multi_agent_enabled: true,
            delegation_threshold: 0.6,
        }
    }
}

/// CLI 界面配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliConfig {
    /// 是否启用流式输出
    pub streaming: bool,
    /// 是否显示思考过程
    pub show_thinking: bool,
    /// 主题: dark / light
    pub theme: String,
    /// 危险命令执行前是否需要用户确认 (沙箱)
    #[serde(default = "default_true")]
    pub command_approval: bool,
}

fn default_true() -> bool { true }

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            streaming: true,
            show_thinking: true,
            theme: "dark".into(),
            command_approval: true,
        }
    }
}

/// Git 自动化配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitConfig {
    /// 编辑文件后自动 git add 暂存 (默认 false)
    #[serde(default)]
    pub auto_stage_after_edit: bool,
    /// agent 修改文件后自动提交 (默认 false，谨慎)
    #[serde(default)]
    pub auto_commit: bool,
    /// 自动提交时的消息前缀
    #[serde(default = "default_commit_prefix")]
    pub auto_commit_prefix: String,
}

fn default_commit_prefix() -> String { "chore(agent):".into() }

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            auto_stage_after_edit: false,
            auto_commit: false,
            auto_commit_prefix: "chore(agent):".into(),
        }
    }
}
