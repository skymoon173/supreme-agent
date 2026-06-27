//! 配置系统
//!
//! 管理 Agent 的全局配置，包括 LLM 提供方、API 密钥、模型选择、
//! 记忆系统参数等。配置文件位于 `~/.supreme-agent/config.toml`，
//! API 密钥优先从环境变量读取。

pub mod settings;
pub mod provider_config;

pub use settings::{Settings, MemoryConfig, AgentConfig, CliConfig, GitConfig};
pub use provider_config::{ProviderConfig, ProviderKind};

use crate::error::{AgentError, Result};
use std::path::{Path, PathBuf};

/// 配置目录名
pub const CONFIG_DIR_NAME: &str = "supreme-agent";
/// 配置文件名
pub const CONFIG_FILE_NAME: &str = "config.toml";
/// 数据库文件名
pub const DB_FILE_NAME: &str = "memory.db";

/// 获取配置目录路径 (~/.supreme-agent)
pub fn config_dir() -> Result<PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| {
        AgentError::Config("无法确定用户主目录".into())
    })?;
    Ok(home.join(CONFIG_DIR_NAME))
}

/// 获取配置文件完整路径
pub fn config_file_path() -> Result<PathBuf> {
    Ok(config_dir()?.join(CONFIG_FILE_NAME))
}

/// 获取数据库文件完整路径
pub fn db_file_path() -> Result<PathBuf> {
    Ok(config_dir()?.join(DB_FILE_NAME))
}

/// 确保配置目录存在
pub fn ensure_config_dir() -> Result<()> {
    let dir = config_dir()?;
    if !dir.exists() {
        std::fs::create_dir_all(&dir)?;
    }
    Ok(())
}

/// 加载配置：优先读取配置文件，缺失则使用默认值并写入模板
pub fn load_settings() -> Result<Settings> {
    ensure_config_dir()?;
    let path = config_file_path()?;
    if path.exists() {
        let content = std::fs::read_to_string(&path)?;
        let settings: Settings = toml::from_str(&content)
            .map_err(|e| AgentError::Config(format!("解析配置文件失败: {e}")))?;
        Ok(settings.with_env_overrides())
    } else {
        let settings = Settings::default();
        // 写入模板配置文件方便用户编辑
        if let Ok(toml_str) = toml::to_string_pretty(&settings) {
            let _ = std::fs::write(&path, toml_str);
        }
        Ok(settings.with_env_overrides())
    }
}

/// 保存配置到文件
pub fn save_settings(settings: &Settings) -> Result<()> {
    ensure_config_dir()?;
    let path = config_file_path()?;
    let toml_str = toml::to_string_pretty(settings)
        .map_err(|e| AgentError::Config(format!("序列化配置失败: {e}")))?;
    std::fs::write(&path, toml_str)?;
    Ok(())
}

/// 将路径规范化为绝对路径字符串
pub fn abs_path_str(p: &Path) -> Result<String> {
    let canonical = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()?.join(p)
    };
    Ok(canonical.to_string_lossy().to_string())
}
