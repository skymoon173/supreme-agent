//! SQLite 存储层
//!
//! 表结构：
//! - memories: 语义记忆 (含向量 BLOB + FTS 虚拟表)
//! - episodes: 情景记忆 (对话片段)
//! - sessions: 会话元数据

use std::path::Path;
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::Mutex;

use crate::error::{AgentError, Result};

/// 异步 SQLite 连接包装 (通过 Mutex 串行化访问)
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    /// 打开/创建数据库，初始化 schema
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn init_schema(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS memories (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                content TEXT NOT NULL,
                summary TEXT,
                importance REAL NOT NULL DEFAULT 0.5,
                tags TEXT,
                source TEXT,
                vector BLOB,
                dim INTEGER,
                created_at TEXT NOT NULL,
                last_accessed TEXT,
                access_count INTEGER NOT NULL DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS idx_memories_kind ON memories(kind);
            CREATE INDEX IF NOT EXISTS idx_memories_importance ON memories(importance);

            CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
                content,
                content='memories',
                content_rowid='rowid'
            );

            CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
                INSERT INTO memories_fts(rowid, content) VALUES (new.rowid, new.content);
            END;
            CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, content) VALUES('delete', old.rowid, old.content);
            END;
            CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, content) VALUES('delete', old.rowid, old.content);
                INSERT INTO memories_fts(rowid, content) VALUES (new.rowid, new.content);
            END;

            CREATE TABLE IF NOT EXISTS episodes (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                vector BLOB,
                dim INTEGER,
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_episodes_session ON episodes(session_id);

            CREATE VIRTUAL TABLE IF NOT EXISTS episodes_fts USING fts5(
                content,
                content='episodes',
                content_rowid='rowid'
            );

            CREATE TRIGGER IF NOT EXISTS episodes_ai AFTER INSERT ON episodes BEGIN
                INSERT INTO episodes_fts(rowid, content) VALUES (new.rowid, new.content);
            END;

            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                message_count INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS session_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL DEFAULT '',
                tool_calls TEXT,
                tool_call_id TEXT,
                name TEXT,
                created_at TEXT NOT NULL,
                FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_session_messages ON session_messages(session_id, seq);

            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT
            );
            "#,
        )?;
        Ok(())
    }

    // ===== 语义记忆 =====

    pub async fn insert_memory(&self, row: &MemoryRow) -> Result<()> {
        let conn = self.conn.lock().await;
        let vec_blob = serialize_vec(&row.vector);
        conn.execute(
            r#"INSERT INTO memories (id, kind, content, summary, importance, tags, source, vector, dim, created_at, last_accessed, access_count)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, 0)"#,
            params![
                row.id, row.kind, row.content, row.summary,
                row.importance, row.tags, row.source, vec_blob,
                row.dim, row.created_at,
            ],
        )?;
        Ok(())
    }

    /// 全量加载记忆 (用于内存中向量检索)
    pub async fn load_all_memories(&self) -> Result<Vec<MemoryRow>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT id, kind, content, summary, importance, tags, source, vector, dim, created_at, last_accessed, access_count FROM memories",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let kind: String = r.get(1)?;
            let content: String = r.get(2)?;
            let summary: Option<String> = r.get(3)?;
            let importance: f64 = r.get(4)?;
            let tags: Option<String> = r.get(5)?;
            let source: Option<String> = r.get(6)?;
            let vec_blob: Option<Vec<u8>> = r.get(7)?;
            let dim: Option<i64> = r.get(8)?;
            let created_at: String = r.get(9)?;
            let last_accessed: Option<String> = r.get(10)?;
            let access_count: i64 = r.get(11)?;
            Ok(MemoryRow {
                id, kind, content, summary, importance,
                tags, source,
                vector: vec_blob.as_deref().and_then(deserialize_vec),
                dim: dim.map(|d| d as usize),
                created_at, last_accessed, access_count,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 关键词全文检索
    pub async fn fts_search_memories(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT m.id FROM memories_fts f JOIN memories m ON m.rowid = f.rowid
             WHERE memories_fts MATCH ?1 ORDER BY rank LIMIT ?2",
        )?;
        let ids = stmt.query_map(params![query, limit as i64], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for id in ids {
            out.push(id?);
        }
        Ok(out)
    }

    /// 更新访问信息 (提升被检索记忆的活跃度)
    pub async fn touch_memory(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "UPDATE memories SET access_count = access_count + 1, last_accessed = ?1 WHERE id = ?2",
            params![now_iso(), id],
        )?;
        Ok(())
    }

    pub async fn delete_memory(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute("DELETE FROM memories WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub async fn count_memories(&self) -> Result<i64> {
        let conn = self.conn.lock().await;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))?;
        Ok(count)
    }

    // ===== 情景记忆 =====

    pub async fn insert_episode(&self, row: &EpisodeRow) -> Result<()> {
        let conn = self.conn.lock().await;
        let vec_blob = serialize_vec(&row.vector);
        conn.execute(
            "INSERT INTO episodes (id, session_id, role, content, vector, dim, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![row.id, row.session_id, row.role, row.content, vec_blob, row.dim, row.created_at],
        )?;
        Ok(())
    }

    pub async fn load_recent_episodes(&self, session_id: &str, limit: usize) -> Result<Vec<EpisodeRow>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, role, content, vector, dim, created_at FROM episodes
             WHERE session_id = ?1 ORDER BY created_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![session_id, limit as i64], |r| {
            let id: String = r.get(0)?;
            let session_id: String = r.get(1)?;
            let role: String = r.get(2)?;
            let content: String = r.get(3)?;
            let vec_blob: Option<Vec<u8>> = r.get(4)?;
            let dim: Option<i64> = r.get(5)?;
            let created_at: String = r.get(6)?;
            Ok(EpisodeRow {
                id, session_id, role, content,
                vector: vec_blob.as_deref().and_then(deserialize_vec),
                dim: dim.map(|d| d as usize),
                created_at,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub async fn load_all_episodes(&self) -> Result<Vec<EpisodeRow>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, role, content, vector, dim, created_at FROM episodes",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let session_id: String = r.get(1)?;
            let role: String = r.get(2)?;
            let content: String = r.get(3)?;
            let vec_blob: Option<Vec<u8>> = r.get(4)?;
            let dim: Option<i64> = r.get(5)?;
            let created_at: String = r.get(6)?;
            Ok(EpisodeRow {
                id, session_id, role, content,
                vector: vec_blob.as_deref().and_then(deserialize_vec),
                dim: dim.map(|d| d as usize),
                created_at,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ===== 会话 =====

    pub async fn upsert_session(&self, id: &str, title: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO sessions (id, title, created_at, updated_at, message_count) VALUES (?1,?2,?3,?3,0)
             ON CONFLICT(id) DO UPDATE SET title = COALESCE(excluded.title, sessions.title), updated_at = ?3",
            params![id, title, now_iso()],
        )?;
        Ok(())
    }

    pub async fn increment_session_count(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "UPDATE sessions SET message_count = message_count + 1, updated_at = ?1 WHERE id = ?2",
            params![now_iso(), id],
        )?;
        Ok(())
    }

    // ===== 会话持久化 (完整消息存储) =====

    /// 列出所有会话 (按更新时间倒序)
    pub async fn list_sessions(&self) -> Result<Vec<SessionRow>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT id, title, created_at, updated_at, message_count FROM sessions
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SessionRow {
                id: r.get(0)?,
                title: r.get(1)?,
                created_at: r.get(2)?,
                updated_at: r.get(3)?,
                message_count: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 更新会话标题
    pub async fn set_session_title(&self, id: &str, title: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now_iso(), id],
        )?;
        Ok(())
    }

    /// 保存一条消息到会话
    pub async fn save_session_message(
        &self,
        session_id: &str,
        seq: usize,
        role: &str,
        content: &str,
        tool_calls: Option<&str>,
        tool_call_id: Option<&str>,
        name: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO session_messages (session_id, seq, role, content, tool_calls, tool_call_id, name, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![session_id, seq as i64, role, content, tool_calls, tool_call_id, name, now_iso()],
        )?;
        conn.execute(
            "UPDATE sessions SET message_count = message_count + 1, updated_at = ?1 WHERE id = ?2",
            params![now_iso(), session_id],
        )?;
        Ok(())
    }

    /// 加载会话所有消息 (按 seq 升序)
    pub async fn load_session_messages(&self, session_id: &str) -> Result<Vec<StoredMessage>> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT seq, role, content, tool_calls, tool_call_id, name FROM session_messages
             WHERE session_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(StoredMessage {
                seq: r.get::<_, i64>(0)? as usize,
                role: r.get(1)?,
                content: r.get(2)?,
                tool_calls: r.get(3)?,
                tool_call_id: r.get(4)?,
                name: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 删除会话及其消息
    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute("DELETE FROM session_messages WHERE session_id = ?1", params![session_id])?;
        conn.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(())
    }

    // ===== Meta =====

    pub async fn get_meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().await;
        let v = conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        ).optional()?;
        Ok(v)
    }

    pub async fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
}

// ===== 行结构 =====

#[derive(Debug, Clone)]
pub struct MemoryRow {
    pub id: String,
    pub kind: String,
    pub content: String,
    pub summary: Option<String>,
    pub importance: f64,
    pub tags: Option<String>,
    pub source: Option<String>,
    pub vector: Option<Vec<f32>>,
    pub dim: Option<usize>,
    pub created_at: String,
    pub last_accessed: Option<String>,
    pub access_count: i64,
}

#[derive(Debug, Clone)]
pub struct EpisodeRow {
    pub id: String,
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub vector: Option<Vec<f32>>,
    pub dim: Option<usize>,
    pub created_at: String,
}

/// 会话元数据行
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: String,
    pub title: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: i64,
}

/// 持久化的消息
#[derive(Debug, Clone)]
pub struct StoredMessage {
    pub seq: usize,
    pub role: String,
    pub content: String,
    pub tool_calls: Option<String>,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
}

// ===== 工具函数 =====

/// 向量序列化为 BLOB (little-endian f32)
pub fn serialize_vec(v: &Option<Vec<f32>>) -> Option<Vec<u8>> {
    v.as_ref().map(|v| {
        let mut bytes = Vec::with_capacity(v.len() * 4);
        for f in v {
            bytes.extend_from_slice(&f.to_le_bytes());
        }
        bytes
    })
}

/// 从 BLOB 反序列化向量
pub fn deserialize_vec(blob: &[u8]) -> Option<Vec<f32>> {
    if blob.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(blob.len() / 4);
    for chunk in blob.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Some(out)
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}
