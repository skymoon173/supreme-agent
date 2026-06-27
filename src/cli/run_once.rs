//! 单次问答模式

use std::sync::Arc;

use colored::*;

use crate::agent::{Agent, AgentEvent, RunOptions};
use crate::config::Settings;
use crate::llm::{LlmClient, LlmMessage};
use crate::memory::Memory;
use crate::multi_agent::Coordinator;

use super::render;

/// 单次执行查询并输出结果
pub async fn run_once(
    agent: Agent,
    llm: LlmClient,
    settings: Settings,
    memory: Option<Arc<Memory>>,
    query: &str,
) -> anyhow::Result<()> {
    let history: Vec<LlmMessage> = Vec::new();

    // 复杂任务自动委派多 Agent
    if settings.agent.multi_agent_enabled {
        let coord = Coordinator::new(
            llm.clone(),
            settings.clone(),
            memory.clone(),
            agent.ctx().tool_ctx.cwd.clone(),
        );
        let should = coord.should_delegate(query).await.unwrap_or(false);
        if should {
            println!("{}", render::dim("检测到复杂任务，启动多 Agent 协作..."));
            match coord.delegate(query, &history).await {
                Ok(mut rx) => {
                    let mut final_text = String::new();
                    while let Some(ev) = rx.recv().await {
                        match ev {
                            Ok(crate::multi_agent::CoordinatorEvent::Plan { plan }) => {
                                println!("\n{}", render::title("委派计划"));
                                println!("  {}", render::dim(&plan.rationale));
                                for st in &plan.subtasks {
                                    let dep = if st.depends_on.is_empty() {
                                        String::new()
                                    } else {
                                        render::dim(format!("  (依赖: {})", st.depends_on.join(",")))
                                    };
                                    println!("  {} [{}] {}{}",
                                        st.id.green(),
                                        st.specialist.yellow(),
                                        st.task,
                                        dep);
                                }
                            }
                            Ok(crate::multi_agent::CoordinatorEvent::SpecialistStart { id, specialist, task }) => {
                                println!("\n{} [{}:{}] {}",
                                    "▸".bright_blue(), specialist, id, render::dim(&task));
                            }
                            Ok(crate::multi_agent::CoordinatorEvent::SpecialistDone { result }) => {
                                let icon = if result.success { "✓".green() } else { "✗".red() };
                                println!("{} [{}:{}] {}", icon, result.specialist, result.id,
                                    render::oneline(&result.result, 100));
                            }
                            Ok(crate::multi_agent::CoordinatorEvent::Done { final_text: ft }) => {
                                final_text = ft;
                            }
                            Ok(crate::multi_agent::CoordinatorEvent::Error { message }) => {
                                println!("{}", render::err(format!("协调错误: {message}")));
                            }
                            _ => {}
                        }
                    }
                    if !final_text.is_empty() {
                        println!("\n{}", render::title("回答"));
                        println!("{final_text}");
                    }
                    return Ok(());
                }
                Err(e) => {
                    println!("{}", render::warn(format!("多 Agent 协调失败，回退到单 Agent: {e}")));
                }
            }
        }
    }

    // 单 Agent 模式
    let opts = RunOptions {
        stream: settings.cli.streaming,
        max_iterations: None,
        auto_consolidate: true,
    };

    let mut rx = agent.run(query, &history, &opts).await?;

    let mut full_text = String::new();
    use std::io::Write;
    let mut stdout = std::io::stdout();
    let mut first_delta = true;

    while let Some(event) = rx.recv().await {
        match event {
            Ok(AgentEvent::Thinking { text }) => {
                if !text.trim().is_empty() {
                    println!("{} {}", "💭".dimmed(), render::dim(&text));
                }
            }
            Ok(AgentEvent::ToolCall { name, args, .. }) => {
                println!("{} {} {}", "🔧".blue(), name.cyan().bold(), render::dim(&args));
            }
            Ok(AgentEvent::ToolResult { name, success, output }) => {
                let icon = if success { "✓".green() } else { "✗".red() };
                println!("  {} {} {}", icon, name.cyan(), render::dim(render::oneline(&output, 120)));
            }
            Ok(AgentEvent::Delta { text }) => {
                if first_delta {
                    print!("{}", "🤖 ".bright_magenta());
                    first_delta = false;
                }
                print!("{text}");
                let _ = stdout.flush();
                full_text.push_str(&text);
            }
            Ok(AgentEvent::Done { full_text: ft, iterations, usage }) => {
                if !first_delta {
                    println!();
                }
                full_text = ft;
                let meta = format!("{} 轮迭代", iterations);
                let tok = if usage.total_tokens > 0 {
                    format!(" · {} tokens", usage.total_tokens)
                } else { String::new() };
                eprintln!("{}", render::dim(format!("  {meta}{tok}")));
            }
            Ok(AgentEvent::Error { message }) => {
                eprintln!("{}", render::err(format!("错误: {message}")));
            }
            Err(e) => {
                eprintln!("{}", render::err(format!("{e}")));
            }
        }
    }

    if full_text.is_empty() {
        println!("{}", render::warn("未生成回答。"));
    }

    Ok(())
}
