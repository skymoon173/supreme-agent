//! Agent 核心
//!
//! ReAct 推理-行动循环：
//! 1. 根据用户输入从长期记忆检索相关上下文
//! 2. 调用 LLM，若返回工具调用则执行后继续
//! 3. 无工具调用时产出最终回答
//! 4. 记录对话到情景记忆，并自动固化重要事实

pub mod context;
pub mod core;

pub use context::{AgentContext, build_system_prompt};
pub use core::{Agent, AgentEvent, RunOptions};
