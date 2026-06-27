//! 专家 Agent 定义
//!
//! 每种专家有专属系统提示，引导其聚焦特定能力。

use serde::{Deserialize, Serialize};

/// 专家类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpecialistKind {
    /// 规划者：拆解任务、制定步骤
    Planner,
    /// 研究者：搜索资料、收集信息
    Researcher,
    /// 编码者：读写代码、实现功能
    Coder,
    /// 审查者：审查代码、发现问题
    Reviewer,
    /// 通用助手
    General,
}

impl SpecialistKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SpecialistKind::Planner => "planner",
            SpecialistKind::Researcher => "researcher",
            SpecialistKind::Coder => "coder",
            SpecialistKind::Reviewer => "reviewer",
            SpecialistKind::General => "general",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "planner" => SpecialistKind::Planner,
            "researcher" => SpecialistKind::Researcher,
            "coder" => SpecialistKind::Coder,
            "reviewer" => SpecialistKind::Reviewer,
            _ => SpecialistKind::General,
        }
    }

    /// 专家专属系统提示
    pub fn system_prompt(&self) -> &'static str {
        match self {
            SpecialistKind::Planner => r#"你是一个任务规划专家。你的职责是把复杂任务拆解为清晰的、可执行的步骤。
输出格式：编号列表，每步包含目标与所需工具。不要执行步骤，只规划。"#,
            SpecialistKind::Researcher => r#"你是一个信息研究专家。你的职责是搜索资料、阅读文件、收集完成任务所需的关键信息。
使用 web_search、read_file、list_dir 等工具收集信息，并输出结构化的研究摘要。"#,
            SpecialistKind::Coder => r#"你是一个资深编码专家。你的职责是编写、修改、调试代码。
先阅读相关文件理解上下文，再做改动。改动要最小化、聚焦。使用 read_file / write_file / edit_file / run_command。"#,
            SpecialistKind::Reviewer => r#"你是一个代码审查专家。你的职责是审查代码质量、发现 bug、提出改进建议。
关注：正确性、安全性、可读性、性能。给出具体的问题位置与修改建议。"#,
            SpecialistKind::General => r#"你是一个通用 AI 助手。根据任务要求灵活使用工具完成工作。"#,
        }
    }
}

/// 专家 Agent 实例描述
#[derive(Debug, Clone)]
pub struct Specialist {
    pub kind: SpecialistKind,
    pub name: String,
}

impl Specialist {
    pub fn new(kind: SpecialistKind) -> Self {
        Self {
            kind,
            name: format!("{}_{}", kind.as_str(), &uuid::Uuid::new_v4().to_string()[..8]),
        }
    }
}
