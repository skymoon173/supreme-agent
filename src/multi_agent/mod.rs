//! 多 Agent 协调系统
//!
//! 架构：
//! - **编排器 (Coordinator)**：接收复杂任务，用 LLM 拆解为子任务，分派给专家 Agent
//! - **专家 Agent (Specialist)**：带专属系统提示的子 Agent，并行处理子任务
//! - **通信通道 (Channel)**：子 Agent 通过结构化消息回传结果，编排器汇总
//!
//! 协调流程：
//! 1. 编排器评估任务复杂度，超过阈值则触发委派
//! 2. LLM 将任务分解为多个子任务 + 指定专家类型
//! 3. 子任务并行执行 (各自独立的 Agent 循环)
//! 4. 编排器收集结果并综合为最终答案

pub mod specialist;
pub mod coordinator;

pub use coordinator::{Coordinator, CoordinatorEvent, DelegationPlan, SubTaskResult};
pub use specialist::{Specialist, SpecialistKind};
