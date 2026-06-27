# Supreme Agent 架构文档

> 本文档供其他 AI / 开发者复现本项目使用。详细描述模块划分、数据流、关键算法。

## 目录结构

```
src/
├── main.rs                  # 入口 · CLI 参数解析 (clap) · 子命令分发
├── error.rs                 # 错误类型 (AgentError: Config/Tool/Io/Other)
├── config/
│   ├── mod.rs               # 配置加载/保存 · 路径管理
│   ├── settings.rs          # Settings/CliConfig/GitConfig/MemoryConfig/AgentConfig
│   └── provider_config.rs   # ProviderConfig/ProviderKind (OpenAi/Anthropic/Gemini/Ollama)
├── llm/
│   ├── mod.rs
│   ├── client.rs            # LlmClient: 多 provider 注册 · complete/stream/stream_to_message
│   ├── provider.rs          # LlmProvider trait · CompletionRequest · ToolDefinition · StreamChunk
│   ├── message.rs           # LlmMessage · LlmRole · ToolCall · Usage
│   ├── embedding.rs         # Embedder · EmbeddingProvider (OpenAI/Ollama/Gemini)
│   └── providers/
│       ├── openai.rs        # OpenAI 兼容 (OpenAI/DeepSeek) · tools/function_calling
│       ├── ollama.rs        # Ollama /api/chat · tools 支持 · 流式 NDJSON
│       ├── anthropic.rs     # Claude messages API · tool_use
│       └── gemini.rs        # Gemini generateContent · functionDeclarations
├── agent/
│   ├── mod.rs
│   ├── context.rs           # AgentContext · ToolContext 构建 · 系统提示词 · 命令审批回调
│   └── core.rs              # Agent · ReAct 循环 · 事件流 · auto_stage hook
├── tools/
│   ├── mod.rs
│   ├── registry.rs          # Tool trait · ToolContext · ToolOutput · ToolRegistry
│   ├── builtin.rs           # 内置工具注册
│   ├── fs_tool.rs           # read/write/edit/edit_file_diff/list_dir + diff 解析
│   ├── exec_tool.rs         # run_command · 危险命令检测 · 审批
│   ├── git_tool.rs          # git_status/diff/log/add/commit/commit_all/show/branch
│   ├── memory_tool.rs       # recall/remember/list_memory
│   └── search_tool.rs       # web_search
├── mcp/
│   ├── mod.rs               # JSON-RPC 类型 · McpToolDef/McpCallResult
│   ├── client.rs            # McpClient: stdio 子进程 · 握手 · tools/list · tools/call
│   ├── tool.rs              # McpTool: 适配到 Tool trait
│   └── manager.rs           # McpManager: 多 server 启动/注册/清理
├── memory/
│   ├── mod.rs
│   ├── store.rs             # Store: SQLite · memories/session_messages 表 · CRUD
│   └── memory.rs            # Memory: 记忆检索/存储 · Consolidator 自动固化
├── multi_agent/
│   ├── mod.rs
│   ├── coordinator.rs       # Coordinator: 任务拆分 · 依赖拓扑 · 并行调度
│   └── specialist.rs        # Specialist: 子任务执行者
└── cli/
    ├── mod.rs
    ├── repl.rs              # 交互 REPL · 事件渲染 · 工具计时
    ├── commands.rs          # 斜杠命令 · /commit auto (AI 生成 message)
    ├── run_once.rs          # 单次问答模式
    └── render.rs            # 终端渲染辅助 (colored)
```

## 核心数据流

### 1. ReAct 推理-行动循环 (agent/core.rs)

```
用户输入
   ↓
[1] 检索长期记忆 (recall_memories) → 注入系统提示
[2] 构建 CompletionRequest { messages, tools, stream }
[3] 调用 LLM (stream/complete)
   ├─ 流式: 缓冲文本 → 有工具调用则作 Thinking，无则作 Delta
   └─ 收集 tool_calls
[4] 若有 tool_calls:
   ├─ 发 ToolCall 事件 (含编号)
   ├─ 执行工具 → 发 ToolResult 事件 (含计时)
   ├─ auto_stage_after_edit hook (write/edit_file_diff 后 git add)
   └─ 工具结果作为 tool 消息加入 history → 回到 [3]
[5] 若无 tool_calls:
   ├─ 发 Delta (最终回答)
   ├─ 记录到情景记忆
   └─ auto_consolidate: Consolidator 提炼事实入长期记忆
[6] 发 Done 事件 (含 iterations/usage)
```

### 2. 工具调用 (tools/registry.rs)

```rust
trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> Value;  // JSON Schema
    async fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput>;
    fn definition(&self) -> ToolDefinition { ... }  // 转为 LLM 工具定义
}

struct ToolContext {
    cwd: String,
    memory: Option<Arc<Memory>>,
    llm: Option<LlmClient>,
    provider: String,
    command_approval: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
}
```

### 3. 记忆系统 (memory/)

**SQLite Schema:**
```sql
-- 长期记忆
CREATE TABLE memories (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,          -- fact/preference/project/decision/skill
    content TEXT NOT NULL,
    importance REAL DEFAULT 0.5,
    tags TEXT,                   -- JSON 数组
    source TEXT,                 -- cli/agent/consolidator
    embedding BLOB,              -- 向量 (f32 数组序列化)
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 会话
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    title TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 会话消息 (永不删减)
CREATE TABLE session_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,          -- user/assistant/tool
    content TEXT NOT NULL,
    tool_calls TEXT,             -- JSON
    tool_call_id TEXT,
    name TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
);
```

**检索流程:**
```
query → embed(query) → 余弦相似度比对 → top_k + 阈值过滤 → 返回 MemoryRecall
```

**自动固化 (Consolidator):**
```
对话达阈值 → 构建提炼 prompt → LLM 输出 JSON 事实列表 → 逐条嵌入 → INSERT memories
```

### 4. 多 Agent 协调 (multi_agent/)

```
Coordinator
   ├─ Planner (LLM): 把任务拆成 SubTask[] + 依赖关系
   ├─ 拓扑排序: 计算可并行的任务层
   └─ 对每层: tokio::spawn 并行执行 Specialist
         └─ Specialist: 独立 Agent 实例 + 子工具集 → 返回 SubTaskResult
   └─ 汇总所有结果 → 最终回答
```

### 5. MCP 客户端 (mcp/)

```
[McpManager] 启动时
   ↓ 遍历 settings.mcp
[McpClient::start]
   ├─ spawn 子进程 (Command::new(cfg.command).args(cfg.args))
   ├─ stdin/stdout 管道
   ├─ reader_task: 逐行读 stdout → 按 JSON-RPC id 分发到 oneshot
   ├─ initialize 握手 (protocolVersion 2024-11-05)
   ├─ tools/list → 获取工具定义
   └─ 注册 McpTool 到 ToolRegistry (命名 mcp_{server}_{tool})

[调用时] McpTool::execute
   └─ client.call_tool(remote_name, args) → JSON-RPC tools/call → McpCallResult
```

### 6. 命令沙箱 (tools/exec_tool.rs)

```
run_command 执行前:
   ↓
is_dangerous(cmd)?  -- 匹配 rm -rf/format/git push --force/curl|sh/sudo 等
   ↓ 是
ctx.command_approval(cmd)?  -- 回调 (REPL: stdin 读 y/N; 单次: 默认拒绝)
   ↓ 拒绝
返回 ToolOutput::err("用户拒绝了危险命令")
   ↓ 允许
执行命令
```

## 关键设计决策

### 流式工具调用缓冲策略
含工具的请求中，文本流被缓冲而非实时输出。若最终出现 tool_calls，缓冲文本作为 `Thinking` 事件；若无 tool_calls，一次性补发为 `Delta`。避免了"思考文本既显示又作为最终回答"的重复问题。

### 记忆永不删减
按产品需求，所有记忆和会话消息只有 INSERT。清理仅通过用户显式命令（`/forget-session`、`supreme sessions delete`、`supreme memory clear`）。

### auto_stage_after_edit hook
工具执行成功后，若为 `write_file`/`edit_file`/`edit_file_diff` 且配置开启，异步 `git add` 该文件，不阻塞主循环。

### MCP kill_on_drop
`Command::kill_on_drop(true)` 确保 McpClient 被 drop 时子进程自动终止，无需显式 shutdown。

### 跨平台命令执行
- Windows: `powershell -Command <cmd>`
- Unix: `sh -c <cmd>`

## 复现指南（给其他 AI）

1. **依赖**: 见 `Cargo.toml`（tokio full / clap derive / reqwest rustls / rusqlite bundled / serde / async-trait / uuid v4 / sha2 / colored / indicatif / rustyline）
2. **入口**: `src/main.rs` → `run()` → 加载配置 → 初始化 LLM/Memory → `Agent::new` → `load_mcp` → REPL/run_once
3. **添加新 Provider**: 实现 `LlmProvider` trait（complete/stream/embed），在 `LlmClient::from_settings` 注册
4. **添加新工具**: 实现 `Tool` trait，在 `builtin_registry()` 注册
5. **添加新 MCP server**: 在 config.toml `[mcp.xxx]` 段配置 command/args/env
6. **测试**: `cargo test --bin supreme`（注意：bin crate 无 lib target，用 `--bin`）

## 性能参考

- release 编译: ~53s (LTO + codegen-units=1)
- 二进制大小: 9.32 MB (strip)
- ollama qwen3-coder:30b 首次问答: ~37s (含模型加载)
- 单次问答内存: ~50 MB
