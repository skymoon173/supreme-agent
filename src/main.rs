//! Supreme Agent — 最强命令行 AI 助手
//!
//! 超越 codex 和 claude code：永久长期记忆 + 多 Agent 协调 + 多模型支持 + 可扩展工具系统。

mod config;
mod error;
mod llm;
mod memory;
mod tools;
mod agent;
mod multi_agent;
mod cli;
mod mcp;

use std::sync::Arc;

use clap::{Parser, Subcommand};
use colored::*;

use crate::agent::Agent;
use crate::config::{load_settings, Settings};
use crate::error::Result;
use crate::llm::LlmClient;
use crate::memory::{Memory, MemoryKind};
use crate::memory::store::Store;

#[derive(Parser, Debug)]
#[command(
    name = "supreme",
    version,
    about = "最强 Agent 命令行助手 — 永久记忆 · 多 Agent 协调 · 多模型支持",
    long_about = None
)]
struct Cli {
    /// 指定使用的 LLM 提供方 (覆盖默认)
    #[arg(long, short = 'p')]
    provider: Option<String>,

    /// 指定模型 (覆盖配置)
    #[arg(long, short = 'm')]
    model: Option<String>,

    /// 禁用长期记忆
    #[arg(long)]
    no_memory: bool,

    /// 禁用多 Agent 协调
    #[arg(long)]
    no_agents: bool,

    /// 禁用流式输出
    #[arg(long)]
    no_stream: bool,

    /// 恢复指定会话 ID (交互模式下加载历史)
    #[arg(long)]
    resume: Option<String>,

    /// 单次问答 (非交互模式)，直接给出问题
    query: Option<String>,

    /// 子命令
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// 初始化配置文件
    Init,
    /// 列出已配置的 provider
    Providers,
    /// 记忆管理
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// 直接存入一条记忆
    Remember {
        /// 类型: fact/preference/project/decision/skill
        #[arg(short, long, default_value = "fact")]
        kind: String,
        /// 内容
        content: String,
    },
    /// 会话管理
    Sessions {
        #[command(subcommand)]
        action: Option<SessionAction>,
    },
}

#[derive(Subcommand, Debug)]
enum SessionAction {
    /// 列出所有会话 (默认)
    List,
    /// 删除指定会话
    Delete { id: String },
}

#[derive(Subcommand, Debug)]
enum MemoryAction {
    /// 查看记忆统计
    Stats,
    /// 检索记忆
    Recall {
        query: String,
        #[arg(short, long, default_value_t = 5)]
        top: usize,
    },
    /// 清空所有记忆
    Clear,
}

#[tokio::main]
async fn main() {
    // 初始化日志
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(false)
        .init();

    let cli = Cli::parse();

    if let Err(e) = run(cli).await {
        eprintln!("{} {}", "错误:".red().bold(), e);
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    // 加载配置
    let mut settings = load_settings()?;

    // 处理子命令
    if let Some(cmd) = &cli.command {
        return run_subcommand(cmd, &settings).await;
    }

    // 应用 CLI 覆盖
    if let Some(p) = &cli.provider {
        if !settings.providers.contains_key(p) {
            return Err(error::AgentError::Config(format!("provider '{p}' 不存在")));
        }
        settings.default_provider = p.clone();
    }
    if let Some(m) = &cli.model {
        if let Some(c) = settings.providers.get_mut(&settings.default_provider) {
            c.model = m.clone();
        }
    }
    if cli.no_memory {
        settings.memory.enabled = false;
    }
    if cli.no_agents {
        settings.agent.multi_agent_enabled = false;
    }
    if cli.no_stream {
        settings.cli.streaming = false;
    }

    // 初始化 LLM 客户端
    let llm = LlmClient::from_settings(&settings).await?;
    let registered = llm.list().await;
    if registered.is_empty() {
        eprintln!("{}", "警告: 未注册任何 LLM provider。".yellow().bold());
        eprintln!("{}", "请设置环境变量或在配置文件中填入 API 密钥。".bright_black());
        eprintln!("{}", format!("配置文件: {:?}", config::config_file_path()?).bright_black());
        eprintln!("{}", "示例: set OPENAI_API_KEY=sk-...".bright_black());
        eprintln!();
    } else if !registered.contains(&settings.default_provider) {
        eprintln!("{}", format!(
            "警告: 默认 provider '{}' 未注册 (缺少密钥)，已切换到 '{}'",
            settings.default_provider, registered[0]
        ).yellow());
        settings.default_provider = registered[0].clone();
    }

    // 初始化记忆系统
    let memory = if settings.memory.enabled {
        init_memory(&settings).await?
    } else {
        None
    };

    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".into());

    let mut agent = Agent::new(llm.clone(), settings.clone(), memory.clone(), cwd);
    // 加载 MCP server (如果有配置)
    let _mcp_manager = agent.load_mcp().await?;

    // 单次问答 or 交互 REPL
    if let Some(query) = &cli.query {
        cli::run_once::run_once(agent, llm, settings, memory, query).await
            .map_err(|e| error::AgentError::Other(anyhow::anyhow!("{e}")))?;
    } else {
        cli::run_repl(agent, llm, settings, memory, cli.resume.clone()).await;
    }

    Ok(())
}

async fn init_memory(settings: &Settings) -> Result<Option<Arc<Memory>>> {
    let db_path = config::db_file_path()?;
    let store = Arc::new(Store::open(&db_path)?);
    let embedder = Arc::new(crate::llm::embedding::Embedder::build(settings)?);
    let memory = Arc::new(Memory::new(store, embedder)?);
    Ok(Some(memory))
}

async fn run_subcommand(cmd: &Commands, settings: &Settings) -> Result<()> {
    match cmd {
        Commands::Init => {
            config::ensure_config_dir()?;
            config::save_settings(settings)?;
            println!("{} 配置已初始化: {:?}",
                "✓".green(),
                config::config_file_path()?
            );
            Ok(())
        }
        Commands::Providers => {
            println!("{}", "已配置的 Provider:".bright_cyan().bold());
            for (name, cfg) in &settings.providers {
                let has_key = !cfg.api_key.is_empty() || matches!(cfg.kind, config::ProviderKind::Ollama);
                let status = if has_key { "✓".green() } else { "✗".red() };
                let cur = if *name == settings.default_provider { " ← 默认".yellow().to_string() } else { String::new() };
                println!("  {status} {} ({}) model={}{}",
                    name.yellow(), cfg.kind, cfg.model.green(), cur);
            }
            Ok(())
        }
        Commands::Remember { kind, content } => {
            let memory = init_memory(settings).await?.unwrap();
            let k = match kind.as_str() {
                "preference" => MemoryKind::Preference,
                "project" => MemoryKind::Project,
                "decision" => MemoryKind::Decision,
                "skill" => MemoryKind::Skill,
                _ => MemoryKind::Fact,
            };
            let entry = memory.remember(k, content, 0.7, vec![], Some("cli".into())).await?;
            println!("{} 已记住 [{:?}]: {}", "✓".green(), entry.kind, entry.content);
            Ok(())
        }
        Commands::Memory { action } => {
            let memory = init_memory(settings).await?.unwrap();
            match action {
                MemoryAction::Stats => {
                    let n = memory.count().await?;
                    println!("长期记忆总数: {}", n.to_string().green().bold());
                    Ok(())
                }
                MemoryAction::Recall { query, top } => {
                    let recalls = memory.recall(query, *top, 0.0).await?;
                    if recalls.is_empty() {
                        println!("{}", "未找到相关记忆".bright_black());
                    } else {
                        for (i, r) in recalls.iter().enumerate() {
                            println!("{}. [{:?}] ({:.2}) {}",
                                i + 1, r.entry.kind, r.score, r.entry.content);
                        }
                    }
                    Ok(())
                }
                MemoryAction::Clear => {
                    let store = memory.store();
                    // 简单清空: 删除并重建
                    let db_path = config::db_file_path()?;
                    drop(store);
                    std::fs::remove_file(&db_path)?;
                    println!("{} 已清空所有长期记忆", "✓".green());
                    Ok(())
                }
            }
        }
        Commands::Sessions { action } => {
            let memory = init_memory(settings).await?.unwrap();
            match action {
                None | Some(SessionAction::List) => {
                    let sessions = memory.list_sessions().await?;
                    if sessions.is_empty() {
                        println!("{}", "暂无持久化会话".bright_black());
                    } else {
                        println!("{}", "持久化会话:".bright_cyan().bold());
                        for s in sessions {
                            let title = s.title.unwrap_or_else(|| "(无标题)".into());
                            println!("  {} {} {}",
                                s.id.chars().take(8).collect::<String>().yellow(),
                                title,
                                format!("({} 条消息 · {})", s.message_count, s.updated_at).bright_black());
                        }
                        println!("{}", "\n用 supreme --resume <完整ID> 恢复会话".bright_black());
                    }
                    Ok(())
                }
                Some(SessionAction::Delete { id }) => {
                    // 支持短 ID 前缀匹配
                    let sessions = memory.list_sessions().await?;
                    let matched: Vec<_> = sessions.iter().filter(|s| s.id.starts_with(&*id)).collect();
                    match matched.len() {
                        0 => {
                            eprintln!("{}", "未找到匹配的会话".red());
                            Ok(())
                        }
                        1 => {
                            memory.delete_session(&matched[0].id).await?;
                            println!("{} 已删除会话 {}", "✓".green(), matched[0].id.yellow());
                            Ok(())
                        }
                        _ => {
                            eprintln!("{}", format!("ID 前缀 '{}' 匹配到 {} 个会话，请提供更长的前缀", id, matched.len()).red());
                            Ok(())
                        }
                    }
                }
            }
        }
    }
}
