//! 终端渲染辅助

use colored::*;

/// 主品牌色: 亮青
pub fn brand(s: impl AsRef<str>) -> String {
    s.as_ref().bright_cyan().bold().to_string()
}

/// 次要文字: 暗灰
pub fn dim(s: impl AsRef<str>) -> String {
    s.as_ref().bright_black().to_string()
}

/// 强调: 绿
pub fn ok(s: impl AsRef<str>) -> String {
    s.as_ref().green().to_string()
}

/// 警告: 黄
pub fn warn(s: impl AsRef<str>) -> String {
    s.as_ref().yellow().to_string()
}

/// 错误: 红
pub fn err(s: impl AsRef<str>) -> String {
    s.as_ref().red().to_string()
}

/// 信息: 蓝
pub fn info(s: impl AsRef<str>) -> String {
    s.as_ref().blue().to_string()
}

/// 标题
pub fn title(s: impl AsRef<str>) -> String {
    format!("{} {}", "◆".bright_magenta(), s.as_ref().bold())
}

/// 分隔线
pub fn divider() -> String {
    dim("─".repeat(60))
}

/// 截断长文本用于单行显示
pub fn oneline(s: &str, max: usize) -> String {
    let single: String = s.chars().filter(|c| *c != '\n' && *c != '\r').collect();
    if single.chars().count() <= max {
        single
    } else {
        let t: String = single.chars().take(max).collect();
        format!("{t}...")
    }
}

/// 打印横幅
pub fn banner() {
    let art = r#"
   ____                      _                      _                 _       
  / ___| _ __   __ _ _ __ __| | ___ _ __ __ ___   _(_) ___  _ __  ___| |__    
  \___ \| '_ \ / _` | '__/ _` |/ _ \ '__/ _` \ \ / / |/ _ \| '_ \/ __| '_ \   
   ___) | |_) | (_| | | | (_| |  __/ | | (_| |\ V /| | (_) | | | \__ \ | | |  
  |____/| .__/ \__,_|_|  \__,_|\___|_|  \__,_| \_/ |_|\___/|_| |_|___/_| |_|  
        |_|                                                                   
"#;
    println!("{}", art.bright_cyan().bold());
    println!("{}", "  最强 Agent 命令行助手 · 永久记忆 · 多 Agent 协调 · 多模型支持".bright_black());
    println!();
}
