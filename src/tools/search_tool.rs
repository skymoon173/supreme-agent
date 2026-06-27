//! Web 搜索工具
//!
//! 使用 DuckDuckGo HTML 接口做无需密钥的轻量搜索。

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use regex::Regex;

use crate::error::Result;
use crate::tools::registry::{Tool, ToolContext, ToolOutput};

pub struct WebSearchTool;

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str { "web_search" }
    fn description(&self) -> &str {
        "在网络上搜索信息 (DuckDuckGo)。返回相关结果的标题、摘要与链接。"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "搜索关键词" },
                "max_results": { "type": "integer", "description": "最大结果数 (默认 5)", "default": 5 }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: &Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        #[derive(Deserialize)]
        struct Args { query: String, #[serde(default)] max_results: Option<usize> }
        let a: Args = serde_json::from_value(args.clone())
            .map_err(|e| crate::error::AgentError::Tool(format!("参数错误: {e}")))?;

        let max = a.max_results.unwrap_or(5).min(10);
        let url = format!(
            "https://html.duckduckgo.com/html/?q={}",
            urlencoding(&a.query)
        );

        let client = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| crate::error::AgentError::Tool(format!("HTTP 客户端构建失败: {e}")))?;

        let resp = client.get(&url).send().await
            .map_err(crate::error::AgentError::Http)?;
        let html = resp.text().await
            .map_err(crate::error::AgentError::Http)?;

        let results = parse_ddg_html(&html, max);
        if results.is_empty() {
            return Ok(ToolOutput::ok("未找到搜索结果。"));
        }
        let mut out = format!("搜索 \"{}\" 的结果:\n\n", a.query);
        for (i, r) in results.iter().enumerate() {
            out.push_str(&format!("{}. {}\n   {}\n   {}\n\n", i + 1, r.title, r.snippet, r.url));
        }
        Ok(ToolOutput::ok(out))
    }
}

struct SearchResult {
    title: String,
    snippet: String,
    url: String,
}

fn parse_ddg_html(html: &str, max: usize) -> Vec<SearchResult> {
    let mut results = Vec::new();
    // DuckDuckGo HTML 结果块
    let result_re = Regex::new(
        r#"(?s)<a[^>]+class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>.*?<a[^>]+class="result__snippet"[^>]*>(.*?)</a>"#
    ).unwrap();
    let title_re = Regex::new(r"<[^>]+>").unwrap();

    for cap in result_re.captures_iter(html) {
        let raw_url = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let url = decode_ddg_url(raw_url);
        let title = title_re.replace_all(cap.get(2).map(|m| m.as_str()).unwrap_or(""), "").trim().to_string();
        let snippet = title_re.replace_all(cap.get(3).map(|m| m.as_str()).unwrap_or(""), "")
            .trim().to_string();
        if !title.is_empty() {
            results.push(SearchResult { title, snippet, url });
        }
        if results.len() >= max { break; }
    }
    results
}

fn decode_ddg_url(raw: &str) -> String {
    // DDG 链接形如 //duckduckgo.com/l/?uddg=<encoded_url>&...
    if let Some(idx) = raw.find("uddg=") {
        let rest = &raw[idx + 5..];
        let end = rest.find('&').unwrap_or(rest.len());
        let encoded = &rest[..end];
        return urlencoding_decode(encoded);
    }
    if raw.starts_with("//") {
        format!("https:{}", raw)
    } else {
        raw.to_string()
    }
}

fn urlencoding(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn urlencoding_decode(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let h1 = chars.next();
            let h2 = chars.next();
            if let (Some(a), Some(b)) = (h1, h2) {
                if let Ok(byte) = u8::from_str_radix(&format!("{a}{b}"), 16) {
                    out.push(byte as char);
                    continue;
                }
            }
            out.push(c);
        } else if c == '+' {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}
