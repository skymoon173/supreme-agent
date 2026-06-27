//! 斜杠命令处理

use std::sync::Arc;

use colored::*;

use crate::agent::Agent;
use crate::config::Settings;
use crate::llm::LlmClient;
use crate::memory::MemoryKind;
use crate::multi_agent::Coordinator;

use super::render;

/// 斜杠命令执行结果
pub enum CommandResult {
    /// 继续 REPL
    Continue,
    /// 退出
    Exit,
}

/// 处理斜杠命令
pub async fn handle(
    input: &str,
    agent: &Agent,
    llm: &LlmClient,
    settings: &mut Settings,
    history: &mut Vec<crate::llm::LlmMessage>,
    memory: &Option<Arc<crate::memory::Memory>>,
    session_id: &mut String,
    seq: &mut usize,
) -> CommandResult {
    let parts: Vec<&str> = input[1..].splitn(2, ' ').collect();
    let cmd = parts[0];
    let arg = parts.get(1).map(|s| s.trim()).unwrap_or("");

    match cmd {
        "help" | "h" | "?" => {
            println!("{}", render::title("可用命令"));
            let cmds = [
                ("/help", "显示此帮助"),
                ("/provider [名称]", "查看/切换 LLM 提供方"),
                ("/model [名称]", "查看/切换当前模型"),
                ("/memory", "查看长期记忆统计"),
                ("/recall <查询>", "手动检索长期记忆"),
                ("/remember <类型> <内容>", "手动存入记忆 (类型: fact/preference/project/decision/skill)"),
                ("/tools", "列出可用工具"),
                ("/commit [message|auto]", "自动暂存并提交 (auto=让 AI 生成 message)"),
                ("/agents <任务>", "强制多 Agent 协作处理任务"),
                ("/sessions", "列出所有持久化会话"),
                ("/resume <id>", "恢复指定会话 (历史将载入)"),
                ("/save", "保存当前会话"),
                ("/title <标题>", "设置当前会话标题"),
                ("/forget-session", "删除当前会话"),
                ("/config", "查看当前配置"),
                ("/clear", "清空当前对话历史 (不影响持久化)"),
                ("/exit", "退出"),
            ];
            for (c, d) in cmds {
                println!("  {}   {}", c.green().bold(), render::dim(d));
            }
            CommandResult::Continue
        }

        "exit" | "quit" | "q" => {
            println!("{}", render::dim("再见 👋"));
            CommandResult::Exit
        }

        "provider" => {
            if arg.is_empty() {
                let names = llm.list().await;
                println!("{}", render::title("已注册的 LLM 提供方"));
                for n in &names {
                    let marker = if *n == settings.default_provider { " ← 当前".green().to_string() } else { String::new() };
                    println!("  {}{}", n.yellow(), marker);
                }
                if names.is_empty() {
                    println!("{}", render::warn("尚未注册任何 provider，请配置 API 密钥"));
                }
            } else if llm.get(arg).await.is_ok() {
                settings.default_provider = arg.to_string();
                println!("{} 提供方已切换为 {}", render::ok("✓"), arg.yellow().bold());
            } else {
                println!("{}", render::err(format!("provider '{arg}' 未注册")));
            }
            CommandResult::Continue
        }

        "model" => {
            let cur = settings.providers.get(&settings.default_provider);
            if arg.is_empty() {
                if let Some(c) = cur {
                    println!("当前模型: {} ({})", c.model.green(), settings.default_provider.yellow());
                }
            } else if let Some(c) = settings.providers.get_mut(&settings.default_provider) {
                c.model = arg.to_string();
                println!("{} 模型已切换为 {}", render::ok("✓"), arg.green().bold());
            } else {
                println!("{}", render::err("当前 provider 配置不存在"));
            }
            CommandResult::Continue
        }

        "memory" => {
            if let Some(mem) = &agent.ctx().memory {
                match mem.count().await {
                    Ok(n) => println!("{} 长期记忆条数: {}", render::title("记忆"), n.to_string().green().bold()),
                    Err(e) => println!("{}", render::err(format!("查询失败: {e}"))),
                }
            } else {
                println!("{}", render::warn("记忆系统未启用"));
            }
            CommandResult::Continue
        }

        "recall" => {
            if arg.is_empty() {
                println!("{}", render::warn("用法: /recall <查询内容>"));
                return CommandResult::Continue;
            }
            if let Some(mem) = &agent.ctx().memory {
                match mem.recall(arg, settings.memory.top_k, settings.memory.similarity_threshold).await {
                    Ok(recalls) => {
                        if recalls.is_empty() {
                            println!("{}", render::dim("未找到相关记忆"));
                        } else {
                            println!("{}", render::title(&format!("检索到 {} 条记忆", recalls.len())));
                            for (i, r) in recalls.iter().enumerate() {
                                println!("  {}. {} [{:?}] ({:.2})",
                                    i + 1, r.entry.content, r.entry.kind, r.score);
                            }
                        }
                    }
                    Err(e) => println!("{}", render::err(format!("{e}"))),
                }
            } else {
                println!("{}", render::warn("记忆系统未启用"));
            }
            CommandResult::Continue
        }

        "remember" => {
            let parts: Vec<&str> = arg.splitn(2, ' ').collect();
            if parts.len() < 2 {
                println!("{}", render::warn("用法: /remember <类型> <内容>"));
                println!("{}", render::dim("类型: fact / preference / project / decision / skill"));
                return CommandResult::Continue;
            }
            let kind = match parts[0] {
                "preference" => MemoryKind::Preference,
                "project" => MemoryKind::Project,
                "decision" => MemoryKind::Decision,
                "fact" => MemoryKind::Fact,
                "skill" => MemoryKind::Skill,
                other => {
                    println!("{}", render::err(format!("未知类型: {other}")));
                    return CommandResult::Continue;
                }
            };
            if let Some(mem) = &agent.ctx().memory {
                match mem.remember(kind, parts[1], 0.7, vec![], Some("user".into())).await {
                    Ok(e) => println!("{} 已记住: {}", render::ok("✓"), e.content),
                    Err(e) => println!("{}", render::err(format!("{e}"))),
                }
            } else {
                println!("{}", render::warn("记忆系统未启用"));
            }
            CommandResult::Continue
        }

        "tools" => {
            println!("{}", render::title("可用工具"));
            // 工具列表内置于 agent，这里展示常用工具名
            let tools = [
                "read_file", "write_file", "edit_file", "edit_file_diff", "list_dir",
                "run_command", "web_search",
                "git_status", "git_diff", "git_log", "git_add", "git_commit",
                "git_commit_all", "git_show", "git_branch",
                "recall_memory", "remember", "list_memory",
            ];
            for t in tools {
                println!("  {}", t.cyan());
            }
            CommandResult::Continue
        }

        "config" => {
            println!("{}", render::title("当前配置"));
            println!("  默认 Provider: {}", settings.default_provider.yellow());
            if let Some(c) = settings.providers.get(&settings.default_provider) {
                println!("  模型: {}", c.model.green());
                println!("  API Base: {}", render::dim(&c.api_base));
                println!("  Max Tokens: {}", c.max_tokens);
                println!("  Temperature: {}", c.temperature);
            }
            println!("  长期记忆: {}", if settings.memory.enabled { "启用".green().to_string() } else { "禁用".red().to_string() });
            println!("  多 Agent: {}", if settings.agent.multi_agent_enabled { "启用".green().to_string() } else { "禁用".red().to_string() });
            println!("  流式输出: {}", if settings.cli.streaming { "启用".green().to_string() } else { "禁用".red().to_string() });
            CommandResult::Continue
        }

        "clear" => {
            history.clear();
            println!("{}", render::ok("已清空对话历史"));
            CommandResult::Continue
        }

        "commit" => {
            // /commit [message]  — 自动 add -A + commit
            // /commit auto       — 让 LLM 根据 diff 生成 message 后提交
            // /commit (无参)     — 等同 auto
            run_commit_command(arg, llm, settings).await;
            CommandResult::Continue
        }

        "agents" => {
            if arg.is_empty() {
                println!("{}", render::warn("用法: /agents <任务>"));
                return CommandResult::Continue;
            }
            if !settings.agent.multi_agent_enabled {
                println!("{}", render::warn("多 Agent 已禁用，可在配置中启用"));
                return CommandResult::Continue;
            }
            let coord = Coordinator::new(
                llm.clone(),
                settings.clone(),
                agent.ctx().memory.clone(),
                agent.ctx().tool_ctx.cwd.clone(),
            );
            match coord.delegate(arg, history).await {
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
                                        render::dim(format!("(依赖: {})", st.depends_on.join(",")))
                                    };
                                    println!("  {} [{}] {} {}",
                                        st.id.green(),
                                        st.specialist.yellow(),
                                        st.task,
                                        dep);
                                }
                            }
                            Ok(crate::multi_agent::CoordinatorEvent::SpecialistStart { id, specialist, task }) => {
                                println!("\n{} [{}:{}] {}", "▸".bright_blue(), specialist, id, render::dim(&task));
                            }
                            Ok(crate::multi_agent::CoordinatorEvent::SpecialistDone { result }) => {
                                let icon = if result.success { "✓".green() } else { "✗".red() };
                                println!("{} [{}:{}] {}", icon, result.specialist, result.id, render::oneline(&result.result, 80));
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
                    println!("\n{}", render::title("综合结果"));
                    println!("{final_text}");
                    // 记入历史
                    history.push(crate::llm::LlmMessage::user(arg.to_string()));
                    history.push(crate::llm::LlmMessage::assistant(final_text));
                }
                Err(e) => println!("{}", render::err(format!("{e}"))),
            }
            CommandResult::Continue
        }

        "sessions" => {
            if let Some(mem) = memory {
                match mem.list_sessions().await {
                    Ok(sessions) => {
                        if sessions.is_empty() {
                            println!("{}", render::dim("暂无持久化会话"));
                        } else {
                            println!("{}", render::title(&format!("持久化会话 ({} 个)", sessions.len())));
                            for s in sessions {
                                let cur = if s.id == *session_id { " ← 当前".green().to_string() } else { String::new() };
                                let title = s.title.unwrap_or_else(|| "(无标题)".into());
                                println!("  {} {} {}",
                                    s.id.chars().take(8).collect::<String>().yellow(),
                                    title,
                                    render::dim(format!("({} 条消息 · {}){}", s.message_count, s.updated_at, cur)));
                            }
                        }
                    }
                    Err(e) => println!("{}", render::err(format!("{e}"))),
                }
            } else {
                println!("{}", render::warn("记忆系统未启用，无法持久化会话"));
            }
            CommandResult::Continue
        }

        "resume" => {
            if arg.is_empty() {
                println!("{}", render::warn("用法: /resume <会话ID> (用 /sessions 查看列表)"));
                return CommandResult::Continue;
            }
            if let Some(mem) = memory {
                // 先保存当前会话上下文已由 REPL 自动完成
                match mem.load_session_messages(arg).await {
                    Ok(msgs) => {
                        *session_id = arg.to_string();
                        *seq = msgs.len();
                        *history = msgs;
                        let count = history.len();
                        let title = mem.list_sessions().await.ok()
                            .and_then(|s| s.into_iter().find(|s| s.id == arg))
                            .and_then(|s| s.title);
                        println!("{} 已恢复会话 {} ({} 条消息)", render::ok("✓"),
                            arg.yellow(), count.to_string().green());
                        if let Some(t) = title {
                            println!("{}", render::dim(format!("标题: {t}")));
                        }
                    }
                    Err(e) => println!("{}", render::err(format!("恢复失败: {e}"))),
                }
            } else {
                println!("{}", render::warn("记忆系统未启用"));
            }
            CommandResult::Continue
        }

        "save" => {
            if let Some(mem) = memory {
                if history.is_empty() {
                    println!("{}", render::warn("当前无对话内容可保存"));
                    return CommandResult::Continue;
                }
                // 重新写入所有消息 (覆盖式保存)
                let sid = session_id.clone();
                let _ = mem.delete_session(&sid).await;
                let _ = mem.upsert_session(&sid, None).await;
                let mut n = 0;
                for (i, m) in history.iter().enumerate() {
                    if mem.save_session_message(&sid, i, m).await.is_ok() {
                        n += 1;
                    }
                }
                *seq = history.len();
                println!("{} 已保存 {} 条消息到会话 {}", render::ok("✓"),
                    n.to_string().green(), sid.yellow());
            } else {
                println!("{}", render::warn("记忆系统未启用"));
            }
            CommandResult::Continue
        }

        "title" => {
            if arg.is_empty() {
                println!("{}", render::warn("用法: /title <新标题>"));
                return CommandResult::Continue;
            }
            if let Some(mem) = memory {
                match mem.set_session_title(session_id, arg).await {
                    Ok(()) => println!("{} 会话标题已设为: {}", render::ok("✓"), arg.green()),
                    Err(e) => println!("{}", render::err(format!("{e}"))),
                }
            } else {
                println!("{}", render::warn("记忆系统未启用"));
            }
            CommandResult::Continue
        }

        "forget-session" => {
            if let Some(mem) = memory {
                let sid = session_id.clone();
                match mem.delete_session(&sid).await {
                    Ok(()) => {
                        println!("{} 已删除会话 {}", render::ok("✓"), sid.yellow());
                        // 开新会话
                        *session_id = uuid::Uuid::new_v4().to_string();
                        *seq = 0;
                        history.clear();
                        let _ = mem.upsert_session(session_id, None).await;
                        println!("{}", render::dim(format!("已开启新会话: {session_id}")));
                    }
                    Err(e) => println!("{}", render::err(format!("{e}"))),
                }
            } else {
                println!("{}", render::warn("记忆系统未启用"));
            }
            CommandResult::Continue
        }

        _ => {
            println!("{}", render::err(format!("未知命令: /{cmd} (输入 /help 查看帮助)")));
            CommandResult::Continue
        }
    }
}

/// 抑制未使用告警
#[allow(dead_code)]
fn _unused(_s: &Settings, _a: &Arc<()>) {}

/// 执行 /commit 命令
async fn run_commit_command(arg: &str, llm: &LlmClient, settings: &Settings) {
    use std::process::Stdio;
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".into());

    // 1. 检查是否 git 仓库
    let check = tokio::process::Command::new("git")
        .arg("rev-parse").arg("--is-inside-work-tree")
        .current_dir(&cwd).stdout(Stdio::piped()).stderr(Stdio::null())
        .output().await;
    if !matches!(check, Ok(o) if o.status.success()) {
        println!("{}", render::err("当前目录不是 git 仓库"));
        return;
    }

    // 2. 获取状态
    let status_out = tokio::process::Command::new("git")
        .args(["status", "--short"]).current_dir(&cwd)
        .stdout(Stdio::piped()).stderr(Stdio::null())
        .output().await;
    let status_text = match status_out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
        Err(_) => { println!("{}", render::err("git status 失败")); return; }
    };
    if status_text.trim().is_empty() {
        println!("{}", render::dim("工作区干净，无需提交"));
        return;
    }
    let changed_count = status_text.lines().count();
    println!("{} 检测到 {} 处改动", render::info("ℹ"), changed_count);

    // 3. 确定提交信息
    let message = if arg.is_empty() || arg == "auto" {
        // 让 LLM 生成
        println!("{}", render::dim("正在生成提交信息..."));
        let diff_out = tokio::process::Command::new("git")
            .args(["diff", "HEAD"]).current_dir(&cwd)
            .stdout(Stdio::piped()).stderr(Stdio::null())
            .output().await;
        let diff_text = match diff_out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
            Err(_) => String::new(),
        };
        let preview: String = diff_text.chars().take(4000).collect();
        let prompt = format!(
            "请根据以下 git diff 生成一条简洁的 conventional commit 提交信息 (不超过 72 字符，中文或英文均可，不要解释，只输出信息本身):\n\n---\n{}\n---",
            if preview.is_empty() { status_text.clone() } else { preview }
        );
        let req = crate::llm::provider::CompletionRequest {
            model: None,
            messages: vec![crate::llm::message::LlmMessage::user(&prompt)],
            tools: vec![],
            temperature: 0.3,
            max_tokens: 200,
            stream: false,
        };
        match llm.complete(&settings.default_provider, &req).await {
            Ok(msg) => {
                let m = msg.content.trim().trim_matches('"').trim_matches('\'').to_string();
                let m: String = m.lines().next().unwrap_or(&m).to_string();
                if m.is_empty() {
                    println!("{}", render::warn("生成失败，使用默认信息"));
                    format!("{} update {} files", settings.git.auto_commit_prefix, changed_count)
                } else {
                    m
                }
            }
            Err(e) => {
                println!("{}", render::warn(format!("LLM 生成失败 ({e})，使用默认信息")));
                format!("{} update {} files", settings.git.auto_commit_prefix, changed_count)
            }
        }
    } else {
        arg.to_string()
    };

    println!("{} 提交信息: {}", render::info("ℹ"), message.green());

    // 4. git add -A
    let add_out = tokio::process::Command::new("git")
        .args(["add", "-A"]).current_dir(&cwd)
        .stdout(Stdio::piped()).stderr(Stdio::piped())
        .output().await;
    let add_ok = matches!(&add_out, Ok(o) if o.status.success());
    if !add_ok {
        let err = match &add_out {
            Ok(o) => String::from_utf8_lossy(&o.stderr).to_string(),
            Err(e) => e.to_string(),
        };
        println!("{}", render::err(format!("git add 失败: {err}")));
        return;
    }

    // 5. git commit
    let commit_out = tokio::process::Command::new("git")
        .args(["commit", "-m", &message]).current_dir(&cwd)
        .stdout(Stdio::piped()).stderr(Stdio::piped())
        .output().await;
    match commit_out {
        Ok(o) if o.status.success() => {
            let out_text = String::from_utf8_lossy(&o.stdout).to_string();
            let summary: String = out_text.lines().take(3).collect::<Vec<_>>().join("\n");
            println!("{} 已提交\n{}", render::ok("✓"), render::dim(&summary));
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).to_string();
            if err.contains("nothing to commit") {
                println!("{}", render::warn("没有可提交的改动"));
            } else {
                println!("{}", render::err(format!("提交失败: {err}")));
            }
        }
        Err(e) => println!("{}", render::err(format!("git commit 执行失败: {e}"))),
    }
}
