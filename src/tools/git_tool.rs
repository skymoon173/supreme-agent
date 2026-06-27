//! Git 工具：状态、diff、log、add、commit

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::process::Stdio;

use crate::error::{AgentError, Result};
use crate::tools::registry::{Tool, ToolContext, ToolOutput};

async fn git(args: &[&str], cwd: &str) -> Result<(bool, String, String)> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args).current_dir(cwd)
        .stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = cmd.output().await
        .map_err(|e| AgentError::Tool(format!("git 执行失败: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    Ok((output.status.success(), stdout, stderr))
}

pub struct GitStatusTool;
#[async_trait]
impl Tool for GitStatusTool {
    fn name(&self) -> &str { "git_status" }
    fn description(&self) -> &str { "查看 Git 仓库状态 (status --short -b)。" }
    fn parameters(&self) -> Value { json!({"type":"object","properties":{}}) }
    async fn execute(&self, _args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let (ok, out, err) = git(&["status", "--short", "-b"], &ctx.cwd).await?;
        if !ok { return Ok(ToolOutput::err(err)); }
        Ok(ToolOutput::ok(if out.trim().is_empty() { "工作区干净".into() } else { out }))
    }
}

pub struct GitDiffTool;
#[async_trait]
impl Tool for GitDiffTool {
    fn name(&self) -> &str { "git_diff" }
    fn description(&self) -> &str { "查看未提交的改动 (git diff HEAD)。" }
    fn parameters(&self) -> Value { json!({"type":"object","properties":{"staged":{"type":"boolean","default":true}}}) }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)] struct Args { #[serde(default)] staged: bool }
        let a: Args = serde_json::from_value(args.clone()).unwrap_or(Args{staged:true});
        let (ok, out, err) = if a.staged {
            git(&["diff", "HEAD"], &ctx.cwd).await?
        } else {
            git(&["diff"], &ctx.cwd).await?
        };
        if !ok { return Ok(ToolOutput::err(err)); }
        Ok(ToolOutput::ok(if out.trim().is_empty() { "无改动".into() } else { out }))
    }
}

pub struct GitLogTool;
#[async_trait]
impl Tool for GitLogTool {
    fn name(&self) -> &str { "git_log" }
    fn description(&self) -> &str { "查看最近提交历史 (git log --oneline -n 10)。" }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"limit":{"type":"integer","default":10}}})
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)] struct Args { #[serde(default)] limit: Option<usize> }
        let a: Args = serde_json::from_value(args.clone()).unwrap_or(Args{limit:None});
        let n = a.limit.unwrap_or(10);
        let (ok, out, err) = git(&["log", "--oneline", "-n", &n.to_string()], &ctx.cwd).await?;
        if !ok { return Ok(ToolOutput::err(err)); }
        Ok(ToolOutput::ok(out))
    }
}

pub struct GitAddTool;
#[async_trait]
impl Tool for GitAddTool {
    fn name(&self) -> &str { "git_add" }
    fn description(&self) -> &str { "暂存文件 (git add)。建议指定具体文件名而非全部，避免误加敏感文件。" }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"files":{"type":"array","items":{"type":"string"},"description":"要暂存的文件列表"}},"required":["files"]})
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)] struct Args { files: Vec<String> }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;
        let mut full_args: Vec<&str> = vec!["add"];
        for f in &a.files { full_args.push(f.as_str()); }
        let (ok, out, err) = git(&full_args, &ctx.cwd).await?;
        if !ok { return Ok(ToolOutput::err(err)); }
        Ok(ToolOutput::ok(format!("已暂存 {} 个文件", a.files.len())))
    }
}

pub struct GitCommitTool;
#[async_trait]
impl Tool for GitCommitTool {
    fn name(&self) -> &str { "git_commit" }
    fn description(&self) -> &str { "提交暂存区改动 (git commit -m)。仅在用户明确要求时使用。" }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"message":{"type":"string","description":"提交信息"}},"required":["message"]})
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)] struct Args { message: String }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;
        let (ok, out, err) = git(&["commit", "-m", &a.message], &ctx.cwd).await?;
        if !ok { return Ok(ToolOutput::err(err)); }
        Ok(ToolOutput::ok(out))
    }
}

/// 暂存指定文件并提交 (一步完成)
pub struct GitCommitAllTool;
#[async_trait]
impl Tool for GitCommitAllTool {
    fn name(&self) -> &str { "git_commit_all" }
    fn description(&self) -> &str {
        "暂存指定文件并提交 (git add + git commit 一步完成)。files 留空则暂存所有改动 (-A)。仅在用户明确要求提交时使用。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "files": { "type": "array", "items": {"type":"string"}, "description": "要暂存的文件 (留空=全部)" },
                "message": { "type": "string", "description": "提交信息" }
            },
            "required": ["message"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)] struct Args { #[serde(default)] files: Vec<String>, message: String }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;

        // 暂存
        let add_ok = if a.files.is_empty() {
            let (ok, _, err) = git(&["add", "-A"], &ctx.cwd).await?;
            if !ok { return Ok(ToolOutput::err(format!("git add -A 失败: {err}"))); }
            true
        } else {
            let mut full: Vec<&str> = vec!["add"];
            for f in &a.files { full.push(f.as_str()); }
            let (ok, _, err) = git(&full, &ctx.cwd).await?;
            if !ok { return Ok(ToolOutput::err(format!("git add 失败: {err}"))); }
            false
        };
        let _ = add_ok;

        // 提交
        let (ok, out, err) = git(&["commit", "-m", &a.message], &ctx.cwd).await?;
        if !ok {
            // 可能是 nothing to commit
            return Ok(ToolOutput::err(format!("提交失败: {err} (可能无改动)")));
        }
        Ok(ToolOutput::ok(format!("已提交: {out}")))
    }
}

/// 查看指定提交的改动
pub struct GitShowTool;
#[async_trait]
impl Tool for GitShowTool {
    fn name(&self) -> &str { "git_show" }
    fn description(&self) -> &str { "查看指定提交的详细改动 (git show)。参数为 commit hash 或 HEAD~n。" }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "revision": { "type": "string", "description": "提交 hash 或引用 (如 HEAD, HEAD~1)", "default": "HEAD" }
            }
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)] struct Args { #[serde(default)] revision: Option<String> }
        let a: Args = serde_json::from_value(args.clone()).unwrap_or(Args{revision:None});
        let rev = a.revision.unwrap_or_else(|| "HEAD".into());
        let (ok, out, err) = git(&["show", "--stat", &rev], &ctx.cwd).await?;
        if !ok { return Ok(ToolOutput::err(err)); }
        Ok(ToolOutput::ok(out))
    }
}

/// 查看当前分支信息
pub struct GitBranchTool;
#[async_trait]
impl Tool for GitBranchTool {
    fn name(&self) -> &str { "git_branch" }
    fn description(&self) -> &str { "查看本地与远程分支列表及当前分支。" }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"all":{"type":"boolean","default":true}}})
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)] struct Args { #[serde(default)] all: bool }
        let a: Args = serde_json::from_value(args.clone()).unwrap_or(Args{all:true});
        let mut full: Vec<&str> = vec!["branch"];
        if a.all { full.push("-a"); }
        let (ok, out, err) = git(&full, &ctx.cwd).await?;
        if !ok { return Ok(ToolOutput::err(err)); }
        Ok(ToolOutput::ok(out))
    }
}
