//! 文件系统工具：读、写、列目录、编辑

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::error::{AgentError, Result};
use crate::tools::registry::{Tool, ToolContext, ToolOutput};

/// 读取文件
pub struct ReadFileTool;

#[async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &str { "read_file" }
    fn description(&self) -> &str {
        "读取指定文件内容。返回文件内容文本 (大文件自动截断到前 8000 字符)。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "文件路径 (相对或绝对)" },
                "offset": { "type": "integer", "description": "起始行 (从1开始, 可选)", "default": 1 },
                "limit": { "type": "integer", "description": "读取行数 (可选)", "default": 2000 }
            },
            "required": ["path"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)]
        struct Args { path: String, #[serde(default)] offset: Option<usize>, #[serde(default)] limit: Option<usize> }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;

        let path = resolve(&ctx.cwd, &a.path);
        if !path.exists() {
            return Ok(ToolOutput::err(format!("文件不存在: {}", a.path)));
        }
        let content = tokio::fs::read_to_string(&path).await
            .map_err(|e| AgentError::Io(e))?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let offset = a.offset.unwrap_or(1).saturating_sub(1);
        let limit = a.limit.unwrap_or(2000);
        let end = (offset + limit).min(total);
        let slice = if offset < total { lines[offset..end].join("\n") } else { String::new() };

        let mut out = format!("文件: {} ({} 行)\n", display_path(&path, &ctx.cwd), total);
        if offset > 0 { out.push_str(&format!("(从第 {} 行开始)\n", offset + 1)); }
        out.push_str(&slice);
        if slice.len() > 8000 {
            out.truncate(8000);
            out.push_str("\n\n...(内容已截断)");
        }
        Ok(ToolOutput::ok(out))
    }
}

/// 写入文件
pub struct WriteFileTool;

#[async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &str { "write_file" }
    fn description(&self) -> &str {
        "写入文件 (覆盖)。会自动创建不存在的父目录。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "文件路径" },
                "content": { "type": "string", "description": "要写入的内容" }
            },
            "required": ["path", "content"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)]
        struct Args { path: String, content: String }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;

        let path = resolve(&ctx.cwd, &a.path);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(AgentError::Io)?;
        }
        tokio::fs::write(&path, &a.content).await.map_err(AgentError::Io)?;
        let bytes = a.content.len();
        Ok(ToolOutput::ok(format!("已写入 {} ({} 字节) 到 {}",
            bytes, bytes, display_path(&path, &ctx.cwd))))
    }
}

/// 列目录
pub struct ListDirTool;

#[async_trait]
impl Tool for ListDirTool {
    fn name(&self) -> &str { "list_dir" }
    fn description(&self) -> &str {
        "列出目录内容。返回文件/子目录列表，含类型与大小。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "目录路径 (默认当前目录)", "default": "." }
            }
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)]
        struct Args { #[serde(default)] path: Option<String> }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;
        let dir = resolve(&ctx.cwd, a.path.as_deref().unwrap_or("."));
        if !dir.is_dir() {
            return Ok(ToolOutput::err(format!("不是目录: {}", a.path.unwrap_or_default())));
        }
        let mut entries = tokio::fs::read_dir(&dir).await.map_err(AgentError::Io)?;
        let mut items: Vec<(String, char, u64)> = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(AgentError::Io)? {
            let name = entry.file_name().to_string_lossy().to_string();
            let ft = entry.file_type().await.map_err(AgentError::Io)?;
            let ty = if ft.is_dir() { 'd' } else if ft.is_symlink() { 'l' } else { '-' };
            let size = if ft.is_file() {
                entry.metadata().await.map(|m| m.len()).unwrap_or(0)
            } else { 0 };
            items.push((name, ty, size));
        }
        items.sort_by(|a, b| {
            (a.1 != 'd', &a.0).cmp(&(b.1 != 'd', &b.0))
        });
        let mut out = format!("目录: {} ({} 项)\n", display_path(&dir, &ctx.cwd), items.len());
        for (name, ty, size) in items {
            out.push_str(&format!("  {} {:>8}  {}\n", ty, size, name));
        }
        Ok(ToolOutput::ok(out))
    }
}

/// 编辑文件 (精确替换)
pub struct EditFileTool;

#[async_trait]
impl Tool for EditFileTool {
    fn name(&self) -> &str { "edit_file" }
    fn description(&self) -> &str {
        "编辑文件：将文件中 old_text 替换为 new_text。要求 old_text 在文件中唯一。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "文件路径" },
                "old_text": { "type": "string", "description": "要替换的原文" },
                "new_text": { "type": "string", "description": "替换后的文本" },
                "replace_all": { "type": "boolean", "description": "是否替换所有出现 (默认 false)", "default": false }
            },
            "required": ["path", "old_text", "new_text"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)]
        struct Args { path: String, old_text: String, new_text: String, #[serde(default)] replace_all: bool }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;

        let path = resolve(&ctx.cwd, &a.path);
        let content = tokio::fs::read_to_string(&path).await.map_err(AgentError::Io)?;
        let count = content.matches(&a.old_text).count();
        if count == 0 {
            return Ok(ToolOutput::err(format!("未找到要替换的文本")));
        }
        if count > 1 && !a.replace_all {
            return Ok(ToolOutput::err(format!("old_text 出现 {count} 次，不唯一。设置 replace_all=true 或提供更长上下文")));
        }
        let new_content = if a.replace_all {
            content.replace(&a.old_text, &a.new_text)
        } else {
            content.replacen(&a.old_text, &a.new_text, 1)
        };
        tokio::fs::write(&path, &new_content).await.map_err(AgentError::Io)?;
        Ok(ToolOutput::ok(format!("已替换 {} 处，文件: {}", count, display_path(&path, &ctx.cwd))))
    }
}

// ===== 辅助函数 =====

fn resolve(cwd: &str, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() { p.to_path_buf() } else { Path::new(cwd).join(p) }
}

/// diff 块编辑工具 (search-replace blocks, 类似 Aider)
///
/// 一次应用多个 SEARCH/REPLACE 块。格式：
/// ```text
/// <<<<<<< SEARCH
/// 要查找的原文 (必须精确匹配, 含缩进)
/// =======
/// 替换后的内容
/// >>>>>>> REPLACE
/// ```
pub struct EditFileDiffTool;

#[async_trait]
impl Tool for EditFileDiffTool {
    fn name(&self) -> &str { "edit_file_diff" }
    fn description(&self) -> &str {
        "用 search-replace 块精准编辑文件。一次可含多个块。每块格式:\n<<<<<<< SEARCH\n原文\n=======\n新文\n>>>>>>> REPLACE\n原文必须精确匹配(含缩进/空行),且唯一。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "文件路径" },
                "diff": { "type": "string", "description": "一个或多个 SEARCH/REPLACE 块" }
            },
            "required": ["path", "diff"]
        })
    }
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)]
        struct Args { path: String, diff: String }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| AgentError::Tool(format!("参数错误: {e}")))?;

        let path = resolve(&ctx.cwd, &a.path);
        let content = tokio::fs::read_to_string(&path).await
            .map_err(|e| AgentError::Tool(format!("读取文件失败: {e}")))?;

        let blocks = parse_search_replace_blocks(&a.diff);
        if blocks.is_empty() {
            return Ok(ToolOutput::err("未解析到任何 SEARCH/REPLACE 块"));
        }

        let mut current = content;
        let mut applied = 0usize;
        let mut errors: Vec<String> = Vec::new();

        for (i, (search, replace)) in blocks.iter().enumerate() {
            let count = current.matches(search).count();
            if count == 0 {
                errors.push(format!("块 {}: 未找到匹配的原文", i + 1));
                continue;
            }
            if count > 1 {
                errors.push(format!("块 {}: 原文出现 {} 次,不唯一。请提供更长上下文", i + 1, count));
                continue;
            }
            current = current.replacen(search, replace, 1);
            applied += 1;
        }

        if applied == 0 {
            let mut msg = format!("0 个块应用成功。");
            if !errors.is_empty() {
                msg.push_str(&format!(" 错误: {}", errors.join("; ")));
            }
            return Ok(ToolOutput::err(msg));
        }

        tokio::fs::write(&path, &current).await
            .map_err(|e| AgentError::Tool(format!("写入文件失败: {e}")))?;

        let mut msg = format!("已应用 {}/{} 个块, 文件: {}", applied, blocks.len(), display_path(&path, &ctx.cwd));
        if !errors.is_empty() {
            msg.push_str(&format!("\n部分失败: {}", errors.join("; ")));
        }
        Ok(ToolOutput::ok(msg))
    }
}

/// 解析 diff 中的 SEARCH/REPLACE 块, 返回 (search, replace) 列表
fn parse_search_replace_blocks(diff: &str) -> Vec<(String, String)> {
    const SEARCH_START: &str = "<<<<<<< SEARCH";
    const DIVIDER: &str = "=======";
    const REPLACE_END: &str = ">>>>>>> REPLACE";

    let lines: Vec<&str> = diff.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i].trim();
        if line == SEARCH_START {
            i += 1;
            let mut search = String::new();
            while i < lines.len() && lines[i].trim() != DIVIDER {
                if !search.is_empty() { search.push('\n'); }
                search.push_str(lines[i]);
                i += 1;
            }
            if i >= lines.len() {
                break; // 缺少分隔符
            }
            i += 1; // 跳过 =======
            let mut replace = String::new();
            while i < lines.len() && lines[i].trim() != REPLACE_END {
                if !replace.is_empty() { replace.push('\n'); }
                replace.push_str(lines[i]);
                i += 1;
            }
            // i 指向 >>>>>>> REPLACE (或末尾)
            blocks.push((search, replace));
        }
        i += 1;
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_single_block() {
        let diff = "<<<<<<< SEARCH\nline2\n=======\nCHANGED\n>>>>>>> REPLACE";
        let blocks = parse_search_replace_blocks(diff);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].0, "line2");
        assert_eq!(blocks[0].1, "CHANGED");
    }

    #[test]
    fn test_parse_multiple_blocks() {
        let diff = "<<<<<<< SEARCH\na\n=======\nX\n>>>>>>> REPLACE\nsome text\n<<<<<<< SEARCH\nc\n=======\nY\n>>>>>>> REPLACE";
        let blocks = parse_search_replace_blocks(diff);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0], ("a".to_string(), "X".to_string()));
        assert_eq!(blocks[1], ("c".to_string(), "Y".to_string()));
    }

    #[test]
    fn test_parse_multiline_search() {
        let diff = "<<<<<<< SEARCH\nline1\nline2\n=======\nA\nB\n>>>>>>> REPLACE";
        let blocks = parse_search_replace_blocks(diff);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].0, "line1\nline2");
        assert_eq!(blocks[0].1, "A\nB");
    }

    #[test]
    fn test_parse_no_blocks() {
        let diff = "just some text without markers";
        let blocks = parse_search_replace_blocks(diff);
        assert!(blocks.is_empty());
    }

    #[test]
    fn test_parse_empty_replace() {
        let diff = "<<<<<<< SEARCH\nline2\n=======\n>>>>>>> REPLACE";
        let blocks = parse_search_replace_blocks(diff);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].0, "line2");
        assert_eq!(blocks[0].1, "");
    }
}

fn display_path(path: &Path, cwd: &str) -> String {
    let cwd_path = Path::new(cwd);
    if let Ok(rel) = path.strip_prefix(cwd_path) {
        rel.display().to_string()
    } else {
        path.display().to_string()
    }
}
