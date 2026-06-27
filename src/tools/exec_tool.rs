//! 命令执行工具

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

use crate::error::{AgentError, Result};
use crate::tools::registry::{Tool, ToolContext, ToolOutput};

pub struct RunCommandTool;

#[async_trait]
impl Tool for RunCommandTool {
    fn name(&self) -> &str { "run_command" }
    fn description(&self) -> &str {
        "执行 shell 命令并返回输出。注意：在 Windows 使用 PowerShell，其他系统使用默认 shell。命令超时 60 秒。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "要执行的命令" },
                "cwd": { "type": "string", "description": "工作目录 (可选, 默认当前目录)" }
            },
            "required": ["command"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)]
        struct Args { command: String, #[serde(default)] cwd: Option<String> }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;

        let cwd = a.cwd.unwrap_or_else(|| ctx.cwd.clone());

        // 危险命令审批
        if is_dangerous(&a.command) {
            if let Some(approve) = &ctx.command_approval {
                let allowed = tokio::task::spawn_blocking({
                    let cmd = a.command.clone();
                    let approve = approve.clone();
                    move || approve(&cmd)
                }).await.map_err(|e| AgentError::Tool(format!("审批任务失败: {e}")))?;
                if !allowed {
                    return Ok(ToolOutput::err(format!("用户拒绝了危险命令的执行: {}", truncate(&a.command, 80))));
                }
            }
        }

        #[cfg(windows)]
        let mut cmd = {
            let mut c = tokio::process::Command::new("powershell");
            c.arg("-NoProfile").arg("-Command").arg(&a.command);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = tokio::process::Command::new("sh");
            c.arg("-c").arg(&a.command);
            c
        };

        cmd.current_dir(&cwd)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let output = tokio::time::timeout(Duration::from_secs(60), cmd.output())
            .await
            .map_err(|_| AgentError::Tool("命令执行超时 (60s)".into()))?
            .map_err(|e| AgentError::Tool(format!("执行失败: {e}")))?;

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let code = output.status.code().unwrap_or(-1);

        let mut result = String::new();
        result.push_str(&format!("退出码: {}\n", code));
        if !stdout.is_empty() {
            result.push_str(&format!("--- stdout ---\n{}\n", truncate(&stdout, 6000)));
        }
        if !stderr.is_empty() {
            result.push_str(&format!("--- stderr ---\n{}\n", truncate(&stderr, 3000)));
        }
        let success = output.status.success();
        Ok(ToolOutput { content: result, success })
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut t = s[..max].to_string();
        t.push_str("\n...(已截断)");
        t
    }
}

/// 判断命令是否危险 (需要用户确认)
/// 安全命令: ls/cat/echo/git status/git diff/git log/pwd/cd/grep 等
/// 危险命令: rm/del/format/shutdown/curl|sh/git push --force 等
fn is_dangerous(command: &str) -> bool {
    let lower = command.to_lowercase();
    // 危险模式: 删除、格式化、关机、强制推送、管道执行远程脚本
    let dangerous_patterns = [
        "rm -rf", "rmdir", "del ", "rd /s", "format ", "mkfs", "shutdown",
        "reboot", "dd if=", "chmod 777", "git push --force", "git push -f",
        "git reset --hard", "git clean -f", "curl ", "wget ",
        ":(){", ">/dev/sda", "mv / ", "sudo ",
        "remove-item", "delete-item", "clear-content",
        "taskkill", "stop-process",
    ];
    // 管道执行脚本 (curl ... | sh / wget ... | bash)
    let pipe_exec = lower.contains("| sh") || lower.contains("| bash") || lower.contains("|sh") || lower.contains("|bash");
    for pat in dangerous_patterns {
        if lower.contains(pat) {
            return true;
        }
    }
    if pipe_exec {
        return true;
    }
    false
}
