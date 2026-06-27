//! 交互式 REPL

use std::sync::Arc;

use colored::*;
use rustyline::error::ReadlineError;
use rustyline::{DefaultEditor, Result as RlResult};

use crate::agent::{Agent, AgentEvent, RunOptions};
use crate::config::Settings;
use crate::llm::{LlmClient, LlmMessage};
use crate::memory::Memory;
use crate::multi_agent::Coordinator;

use super::commands;
use super::render;

/// 运行交互式 REPL
pub async fn run_repl(
    agent: Agent,
    llm: LlmClient,
    mut settings: Settings,
    memory: Option<Arc<Memory>>,
    resume_session: Option<String>,
) {
    let mut rl = match DefaultEditor::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{}", render::err(format!("初始化输入失败: {e}")));
            return;
        }
    };

    let cwd = agent.ctx().tool_ctx.cwd.clone();

    // 会话管理：恢复已有会话或创建新会话
    let mut session_id: String;
    let mut history: Vec<LlmMessage> = Vec::new();
    let mut seq: usize = 0;

    if let (Some(mem), Some(sid)) = (&memory, &resume_session) {
        session_id = sid.clone();
        match mem.load_session_messages(&session_id).await {
            Ok(msgs) => {
                seq = msgs.len();
                let restored = msgs.len();
                history = msgs;
                render::banner();
                println!("{}", render::info(format!("工作目录: {cwd}")));
                println!("{}", render::info(format!("Provider: {}", settings.default_provider)));
                if let Ok(n) = mem.count().await {
                    println!("{}", render::info(format!("长期记忆: {n} 条")));
                }
                println!("{}",
                    render::ok(format!("已恢复会话 {sid} ({restored} 条消息)")));
                if let Some(title) = mem.list_sessions().await.ok()
                    .and_then(|s| s.into_iter().find(|s| s.id == *sid))
                    .and_then(|s| s.title) {
                    println!("{}", render::dim(format!("会话标题: {title}")));
                }
            }
            Err(e) => {
                render::banner();
                println!("{}", render::err(format!("恢复会话失败: {e}，启动新会话")));
                session_id = uuid::Uuid::new_v4().to_string();
            }
        }
    } else {
        render::banner();
        println!("{}", render::info(format!("工作目录: {cwd}")));
        println!("{}", render::info(format!("Provider: {}", settings.default_provider)));
        if let Some(mem) = &memory {
            if let Ok(n) = mem.count().await {
                println!("{}", render::info(format!("长期记忆: {n} 条")));
            }
        }
        session_id = uuid::Uuid::new_v4().to_string();
        if let Some(mem) = &memory {
            let _ = mem.upsert_session(&session_id, None).await;
        }
    }

    println!("{}", render::dim(format!("会话 ID: {session_id}")));
    println!("{}", render::dim("输入 /help 查看命令，直接输入问题开始对话"));
    println!("{}", render::dim("/sessions 列出会话 · /resume <id> 恢复会话 · /save 保存\n"));

    let prompt = format!("{} ", "supreme❯".bright_cyan().bold());

    loop {
        let line = rl.readline(&prompt);
        match line {
            Ok(input) => {
                let input = input.trim().to_string();
                if input.is_empty() {
                    continue;
                }
                let _ = rl.add_history_entry(&input);

                // 斜杠命令
                if input.starts_with('/') {
                    match commands::handle(&input, &agent, &llm, &mut settings, &mut history,
                        &memory, &mut session_id, &mut seq).await {
                        commands::CommandResult::Exit => break,
                        commands::CommandResult::Continue => {
                            println!();
                            continue;
                        }
                    }
                }

                // 普通对话
                let new_msgs = run_conversation(&input, &agent, &llm, &settings, &memory, &mut history).await;

                // 自动持久化：保存本轮新增的 user + assistant 消息
                if let Some(mem) = &memory {
                    if let Some(pair) = new_msgs {
                        // 首条消息时自动生成标题
                        if seq == 0 {
                            let title: String = input.chars().take(60).collect();
                            let _ = mem.upsert_session(&session_id, Some(&title)).await;
                        }
                        let _ = mem.save_session_message(&session_id, seq, &pair.user).await;
                        seq += 1;
                        let _ = mem.save_session_message(&session_id, seq, &pair.assistant).await;
                        seq += 1;
                    }
                }
                println!();
            }
            Err(ReadlineError::Interrupted) | Err(ReadlineError::Eof) => {
                println!("{}", render::dim("\n再见 👋 (会话已自动保存)"));
                break;
            }
            Err(e) => {
                eprintln!("{}", render::err(format!("输入错误: {e}")));
                break;
            }
        }
    }
}

/// 一轮对话新增的消息 (用于持久化)
struct NewMessages {
    user: LlmMessage,
    assistant: LlmMessage,
}

/// 执行一轮对话，返回新增的 user/assistant 消息 (用于持久化)
async fn run_conversation(
    input: &str,
    agent: &Agent,
    llm: &LlmClient,
    settings: &Settings,
    memory: &Option<Arc<Memory>>,
    history: &mut Vec<LlmMessage>,
) -> Option<NewMessages> {
    // 复杂任务自动委派多 Agent
    if settings.agent.multi_agent_enabled {
        let coord = Coordinator::new(
            llm.clone(),
            settings.clone(),
            memory.clone(),
            agent.ctx().tool_ctx.cwd.clone(),
        );
        let should = coord.should_delegate(input).await.unwrap_or(false);
        if should {
            println!("{}", render::dim("检测到复杂任务，启动多 Agent 协作..."));
            match coord.delegate(input, history).await {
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
                        let user_msg = LlmMessage::user(input.to_string());
                        let asst_msg = LlmMessage::assistant(final_text);
                        history.push(user_msg.clone());
                        history.push(asst_msg.clone());
                        return Some(NewMessages { user: user_msg, assistant: asst_msg });
                    }
                    return None;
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

    let rx = match agent.run(input, history, &opts).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{}", render::err(format!("启动 Agent 失败: {e}")));
            return None;
        }
    };

    let mut full_text = String::new();
    let mut in_final = false;
    let mut first_delta = true;

    // 处理事件流
    consume_events(rx, &mut full_text, &mut in_final, &mut first_delta).await;

    let result = if !full_text.is_empty() {
        let user_msg = LlmMessage::user(input.to_string());
        let asst_msg = LlmMessage::assistant(full_text.clone());
        history.push(user_msg.clone());
        history.push(asst_msg.clone());
        Some(NewMessages { user: user_msg, assistant: asst_msg })
    } else {
        None
    };
    if !in_final && full_text.is_empty() {
        println!();
    }
    result
}

async fn consume_events(
    mut rx: tokio::sync::mpsc::Receiver<crate::error::Result<AgentEvent>>,
    full_text: &mut String,
    in_final: &mut bool,
    first_delta: &mut bool,
) {
    use std::io::Write;
    use std::collections::HashMap;
    use std::time::Instant;
    let mut stdout = std::io::stdout();
    let mut tool_timers: HashMap<String, Instant> = HashMap::new();
    let mut tool_counter: usize = 0;

    while let Some(event) = rx.recv().await {
        match event {
            Ok(AgentEvent::Thinking { text }) => {
                if !text.trim().is_empty() {
                    let lines = text.lines().count();
                    let hint = if lines > 1 { format!(" ({lines} 行)", ) } else { String::new() };
                    println!("{} {}{}",
                        "💭".dimmed(),
                        render::dim(&text),
                        render::dim(&hint));
                }
            }
            Ok(AgentEvent::ToolCall { name, args, id }) => {
                tool_counter += 1;
                tool_timers.insert(id.clone(), Instant::now());
                let args_preview = render::oneline(&args, 100);
                println!("{} [{}] {} {}",
                    "🔧".blue(),
                    tool_counter,
                    name.cyan().bold(),
                    render::dim(&args_preview));
            }
            Ok(AgentEvent::ToolResult { name, success, output }) => {
                // 取出计时 (用 name 匹配，单 agent 串行足够)
                let elapsed = tool_timers.values().next().map(|t| t.elapsed());
                let _ = tool_timers.clear();
                let icon = if success { "✓".green() } else { "✗".red() };
                let time_str = elapsed
                    .map(|d| {
                        let ms = d.as_millis();
                        if ms < 1000 { format!(" {ms}ms") }
                        else { format!(" {:.1}s", d.as_secs_f64()) }
                    })
                    .unwrap_or_default();
                let out_preview = render::oneline(&output, 120);
                println!("  {} {} {}{}",
                    icon,
                    name.cyan(),
                    render::dim(&out_preview),
                    render::dim(&time_str).yellow());
            }
            Ok(AgentEvent::Delta { text }) => {
                if *first_delta {
                    *in_final = true;
                    *first_delta = false;
                    print!("{}", "🤖 ".bright_magenta());
                }
                print!("{text}");
                let _ = stdout.flush();
                full_text.push_str(&text);
            }
            Ok(AgentEvent::Done { full_text: ft, iterations, usage }) => {
                if *in_final {
                    println!();
                }
                *full_text = ft;
                let meta = format!("{} 轮迭代", iterations);
                let tok = if usage.total_tokens > 0 {
                    format!(" · {} tokens", usage.total_tokens)
                } else { String::new() };
                eprintln!("{}", render::dim(format!("  {meta}{tok}")));
            }
            Ok(AgentEvent::Error { message }) => {
                eprintln!();
                eprintln!("{}", render::err(format!("错误: {message}")));
            }
            Err(e) => {
                eprintln!();
                eprintln!("{}", render::err(format!("{e}")));
            }
        }
    }
}

/// 单次问答模式 (非交互)
pub async fn run_once(
    agent: Agent,
    llm: LlmClient,
    settings: Settings,
    memory: Option<Arc<Memory>>,
    query: &str,
) -> RlResult<()> {
    let mut history: Vec<LlmMessage> = Vec::new();
    let opts = RunOptions {
        stream: settings.cli.streaming,
        max_iterations: None,
        auto_consolidate: true,
    };
    let rx = match agent.run(query, &history, &opts).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{}", render::err(format!("{e}")));
            return Ok(());
        }
    };
    let mut full_text = String::new();
    let mut in_final = false;
    let mut first_delta = true;
    consume_events(rx, &mut full_text, &mut in_final, &mut first_delta).await;
    if !full_text.is_empty() {
        history.push(LlmMessage::user(query.to_string()));
        history.push(LlmMessage::assistant(full_text));
    }
    Ok(())
}
