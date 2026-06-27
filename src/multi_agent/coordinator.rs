//! 多 Agent 编排器
//!
//! 评估任务复杂度 → LLM 拆解为子任务 → 并行/串行调度专家 Agent → 综合结果。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::agent::{Agent, RunOptions};
use crate::config::Settings;
use crate::error::{AgentError, Result};
use crate::llm::{LlmClient, LlmMessage};
use crate::llm::provider::CompletionRequest;
use crate::memory::Memory;

use super::specialist::{Specialist, SpecialistKind};

/// 子任务
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubTask {
    pub id: String,
    pub specialist: String,
    pub task: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

/// 子任务结果
#[derive(Debug, Clone, Serialize)]
pub struct SubTaskResult {
    pub id: String,
    pub specialist: String,
    pub task: String,
    pub result: String,
    pub success: bool,
}

/// 委派计划
#[derive(Debug, Clone, Serialize)]
pub struct DelegationPlan {
    pub subtasks: Vec<SubTask>,
    pub rationale: String,
}

/// 编排器事件
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum CoordinatorEvent {
    /// 计划已生成
    Plan { plan: DelegationPlan },
    /// 专家开始执行
    SpecialistStart { id: String, specialist: String, task: String },
    /// 专家完成
    SpecialistDone { result: SubTaskResult },
    /// 综合阶段增量
    Delta { text: String },
    /// 完成
    Done { final_text: String },
    /// 错误
    Error { message: String },
}

pub struct Coordinator {
    llm: LlmClient,
    settings: Settings,
    memory: Option<Arc<Memory>>,
    cwd: String,
}

impl Coordinator {
    pub fn new(llm: LlmClient, settings: Settings, memory: Option<Arc<Memory>>, cwd: String) -> Self {
        Self { llm, settings, memory, cwd }
    }

    /// 评估是否需要委派 (简单启发式 + LLM 判断)
    pub async fn should_delegate(&self, task: &str) -> Result<bool> {
        if !self.settings.agent.multi_agent_enabled {
            return Ok(false);
        }
        // 启发式：包含多步骤关键词或较长
        let hints = ["然后", "接着", "并且", "同时", "第一步", "1.", "2.", "以及", "和", "再"];
        let hint_count = hints.iter().filter(|h| task.contains(*h)).count();
        if hint_count >= 2 || task.len() > 200 {
            return Ok(true);
        }
        // 用 LLM 判断复杂度 (轻量调用)
        let req = CompletionRequest {
            model: None,
            messages: vec![LlmMessage::user(format!(
                "判断以下任务是否复杂到需要拆分给多个专家并行处理。只回答 true 或 false。\n任务: {task}"
            ))],
            tools: Vec::new(),
            temperature: 0.0,
            max_tokens: 8,
            stream: false,
        };
        let resp = self.llm.complete(&self.settings.default_provider, &req).await?;
        Ok(resp.content.trim().to_lowercase().contains("true"))
    }

    /// 委派执行复杂任务，返回事件流
    pub async fn delegate(
        &self,
        task: &str,
        history: &[LlmMessage],
    ) -> Result<mpsc::Receiver<Result<CoordinatorEvent>>> {
        let (tx, rx) = mpsc::channel::<Result<CoordinatorEvent>>(128);

        let llm = self.llm.clone();
        let settings = self.settings.clone();
        let memory = self.memory.clone();
        let cwd = self.cwd.clone();
        let task = task.to_string();
        let history = history.to_vec();

        tokio::spawn(async move {
            if let Err(e) = delegate_inner(&tx, &llm, &settings, &memory, &cwd, &task, &history).await {
                let _ = tx.send(Ok(CoordinatorEvent::Error { message: e.to_string() })).await;
            }
        });

        Ok(rx)
    }
}

async fn delegate_inner(
    tx: &mpsc::Sender<Result<CoordinatorEvent>>,
    llm: &LlmClient,
    settings: &Settings,
    memory: &Option<Arc<Memory>>,
    cwd: &str,
    task: &str,
    history: &[LlmMessage],
) -> Result<()> {
    // 1. 生成委派计划
    let plan_prompt = format!(
        r#"你是任务编排器。将以下复杂任务拆解为 2~5 个子任务，分配给合适的专家。

专家类型: planner(规划), researcher(研究), coder(编码), reviewer(审查), general(通用)

输出 JSON:
{{
  "rationale": "拆解理由",
  "subtasks": [
    {{"id":"t1","specialist":"researcher","task":"子任务描述","depends_on":[]}},
    {{"id":"t2","specialist":"coder","task":"子任务描述","depends_on":["t1"]}}
  ]
}}

依赖关系用 depends_on 指明。无依赖的子任务将并行执行。

主任务: {task}

相关历史:
{}
"#,
        history.iter().take(3).map(|m| format!("[{:?}] {}", m.role, m.content.chars().take(200).collect::<String>())).collect::<Vec<_>>().join("\n")
    );

    let req = CompletionRequest {
        model: None,
        messages: vec![LlmMessage::user(plan_prompt)],
        tools: Vec::new(),
        temperature: 0.2,
        max_tokens: 1500,
        stream: false,
    };
    let resp = llm.complete(&settings.default_provider, &req).await?;
    let plan = parse_plan(&resp.content).unwrap_or(DelegationPlan {
        rationale: "自动拆解".into(),
        subtasks: vec![SubTask {
            id: "t1".into(),
            specialist: "general".into(),
            task: task.to_string(),
            depends_on: vec![],
        }],
    });

    let _ = tx.send(Ok(CoordinatorEvent::Plan { plan: plan.clone() })).await;

    // 2. 按依赖拓扑执行
    let mut results: Vec<SubTaskResult> = Vec::new();
    let mut completed: std::collections::HashSet<String> = std::collections::HashSet::new();

    while completed.len() < plan.subtasks.len() {
        // 找出依赖已满足的子任务
        let ready: Vec<SubTask> = plan
            .subtasks
            .iter()
            .filter(|st| !completed.contains(&st.id) && st.depends_on.iter().all(|d| completed.contains(d)))
            .cloned()
            .collect();

        if ready.is_empty() {
            break;
        }

        // 并行执行就绪子任务
        let mut handles = Vec::new();
        for st in ready {
            let tx = tx.clone();
            let llm = llm.clone();
            let settings = settings.clone();
            let memory = memory.clone();
            let cwd = cwd.to_string();
            let prior_results = results.clone();
            handles.push(tokio::spawn(async move {
                let _ = tx.send(Ok(CoordinatorEvent::SpecialistStart {
                    id: st.id.clone(),
                    specialist: st.specialist.clone(),
                    task: st.task.clone(),
                })).await;

                let result = run_specialist(&llm, &settings, &memory, &cwd, &st, &prior_results).await;
                let res = match result {
                    Ok(text) => SubTaskResult {
                        id: st.id.clone(),
                        specialist: st.specialist.clone(),
                        task: st.task.clone(),
                        result: text,
                        success: true,
                    },
                    Err(e) => SubTaskResult {
                        id: st.id.clone(),
                        specialist: st.specialist.clone(),
                        task: st.task.clone(),
                        result: format!("执行失败: {e}"),
                        success: false,
                    },
                };
                let _ = tx.send(Ok(CoordinatorEvent::SpecialistDone { result: res.clone() })).await;
                res
            }));
        }

        for handle in handles {
            match handle.await {
                Ok(res) => {
                    completed.insert(res.id.clone());
                    results.push(res);
                }
                Err(e) => {
                    return Err(AgentError::Coordinator(format!("专家任务 panic: {e}")));
                }
            }
        }
    }

    // 3. 综合结果
    let _ = tx.send(Ok(CoordinatorEvent::Delta { text: "\n".into() })).await;
    let synthesis = synthesize(llm, settings, task, &results).await?;

    let _ = tx.send(Ok(CoordinatorEvent::Done { final_text: synthesis.clone() })).await;

    // 记录到记忆
    if let Some(mem) = memory {
        let _ = mem.remember(
            crate::memory::MemoryKind::Decision,
            format!("多 Agent 协作完成任务: {task}\n综合结果: {}", synthesis.chars().take(500).collect::<String>()),
            0.7,
            vec!["multi-agent".into()],
            Some("coordinator".into()),
        ).await;
    }

    Ok(())
}

/// 运行单个专家子任务
async fn run_specialist(
    llm: &LlmClient,
    settings: &Settings,
    memory: &Option<Arc<Memory>>,
    cwd: &str,
    subtask: &SubTask,
    prior_results: &[SubTaskResult],
) -> Result<String> {
    let kind = SpecialistKind::from_str(&subtask.specialist);
    let specialist_prompt = kind.system_prompt();

    // 构造带专家提示的 settings
    let mut spec_settings = settings.clone();
    spec_settings.agent.system_prompt = format!("{}\n\n你是专家团队的一员。专注完成分配给你的子任务。", specialist_prompt);

    // 把前序结果作为上下文
    let context = if prior_results.is_empty() {
        String::new()
    } else {
        let mut s = String::from("\n前序专家的结果可供参考:\n");
        for r in prior_results {
            s.push_str(&format!("[{}] {}:\n{}\n\n", r.specialist, r.task, r.result));
        }
        s
    };

    let agent = Agent::new(llm.clone(), spec_settings, memory.clone(), cwd.to_string());
    let opts = RunOptions {
        stream: false,
        max_iterations: Some(15),
        auto_consolidate: false,
    };

    let full_task = if context.is_empty() {
        subtask.task.clone()
    } else {
        format!("{}\n{}", subtask.task, context)
    };

    let mut rx = agent.run(&full_task, &[], &opts).await?;
    let mut final_text = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            Ok(crate::agent::AgentEvent::Done { full_text, .. }) => {
                final_text = full_text;
            }
            Ok(crate::agent::AgentEvent::Error { message }) => {
                return Err(AgentError::Coordinator(format!("专家出错: {message}")));
            }
            _ => {}
        }
    }
    if final_text.is_empty() {
        final_text = "(专家未产出结果)".to_string();
    }
    Ok(final_text)
}

/// 综合各专家结果
async fn synthesize(
    llm: &LlmClient,
    settings: &Settings,
    original_task: &str,
    results: &[SubTaskResult],
) -> Result<String> {
    let mut summary = String::new();
    for r in results {
        summary.push_str(&format!("### [{}] {}\n{}\n\n", r.specialist, r.task, r.result));
    }

    let prompt = format!(
        r#"你是编排器。以下是各专家完成子任务的结果。请综合为对用户原始任务的完整、连贯回答。

原始任务: {original_task}

专家结果:
{summary}

请直接给出最终回答 (中文)，整合各专家的成果，去除冗余，确保逻辑清晰。"#
    );

    let req = CompletionRequest {
        model: None,
        messages: vec![LlmMessage::user(prompt)],
        tools: Vec::new(),
        temperature: 0.5,
        max_tokens: settings.providers.get(&settings.default_provider).map(|c| c.max_tokens).unwrap_or(4096),
        stream: true,
    };

    let mut rx = llm.stream(&settings.default_provider, &req).await?;
    let mut full = String::new();
    while let Some(chunk) = rx.recv().await {
        match chunk {
            Ok(crate::llm::provider::StreamChunk::Delta(t)) => full.push_str(&t),
            _ => {}
        }
    }
    Ok(full)
}

fn parse_plan(text: &str) -> Option<DelegationPlan> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let json_str = &text[start..=end];
    #[derive(Deserialize)]
    struct RawPlan {
        #[serde(default)] rationale: String,
        subtasks: Vec<SubTask>,
    }
    let raw: RawPlan = serde_json::from_str(json_str).ok()?;
    Some(DelegationPlan {
        rationale: raw.rationale,
        subtasks: raw.subtasks,
    })
}

// 防止未使用告警
#[allow(dead_code)]
fn _use_specialist() -> Specialist {
    Specialist::new(SpecialistKind::General)
}
