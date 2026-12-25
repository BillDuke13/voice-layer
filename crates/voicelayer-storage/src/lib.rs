//! SQLite persistence layer with WAL mode and FTS5 full-text search.
//!
//! Stores dictation/workflow history, personal vocabulary, spoken snippets,
//! prompt presets, and installed model records in a single owner-only database.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;
use voicelayer_core::{
    CreatePresetRequest, CreateSnippetRequest, CreateVocabularyRequest, HistoryQuery,
    HistoryRecord, ModelKind, PromptPreset, Snippet, VocabularyEntry, now_epoch_millis,
};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("record not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("storage lock poisoned")]
    LockPoisoned,
}

/// Record stored in `installed_models`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledModelRow {
    pub id: String,
    pub kind: ModelKind,
    pub engine: String,
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub installed_at_millis: u64,
}

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS history (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    session_id TEXT NOT NULL,
    mode TEXT NOT NULL,
    provider_id TEXT,
    model_id TEXT,
    language TEXT,
    raw_text TEXT NOT NULL,
    final_text TEXT NOT NULL,
    target_app TEXT,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    audio_path TEXT,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_history_created ON history(created_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_history_mode ON history(mode);

CREATE VIRTUAL TABLE IF NOT EXISTS history_fts USING fts5(
    final_text,
    raw_text,
    target_app,
    content='history',
    content_rowid='rowid'
);

CREATE TRIGGER IF NOT EXISTS history_ai AFTER INSERT ON history BEGIN
    INSERT INTO history_fts(rowid, final_text, raw_text, target_app)
    VALUES (new.rowid, new.final_text, new.raw_text, COALESCE(new.target_app, ''));
END;

CREATE TRIGGER IF NOT EXISTS history_ad AFTER DELETE ON history BEGIN
    INSERT INTO history_fts(history_fts, rowid, final_text, raw_text, target_app)
    VALUES ('delete', old.rowid, old.final_text, old.raw_text, COALESCE(old.target_app, ''));
END;

CREATE TRIGGER IF NOT EXISTS history_au AFTER UPDATE ON history BEGIN
    INSERT INTO history_fts(history_fts, rowid, final_text, raw_text, target_app)
    VALUES ('delete', old.rowid, old.final_text, old.raw_text, COALESCE(old.target_app, ''));
    INSERT INTO history_fts(rowid, final_text, raw_text, target_app)
    VALUES (new.rowid, new.final_text, new.raw_text, COALESCE(new.target_app, ''));
END;

CREATE TABLE IF NOT EXISTS vocabulary (
    id TEXT PRIMARY KEY,
    term TEXT NOT NULL,
    aliases_json TEXT NOT NULL,
    boost REAL NOT NULL DEFAULT 1.0,
    app_scope TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS snippets (
    id TEXT PRIMARY KEY,
    trigger_phrase TEXT NOT NULL UNIQUE,
    expansion TEXT NOT NULL,
    description TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS prompt_presets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    system_prompt TEXT NOT NULL,
    is_builtin INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS installed_models (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    engine TEXT NOT NULL,
    path TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    installed_at_ms INTEGER NOT NULL
);
"#;

const BUILTIN_PRESETS: &[(&str, &str, &str, &str)] = &[
    (
        "builtin-compose-email",
        "Email Draft",
        "compose",
        "You are VoiceLayer Compose. Turn spoken intent into a clear, concise email ready to send. Output only the email text without commentary or markdown fences.",
    ),
    (
        "builtin-compose-prompt",
        "Coding Agent Prompt",
        "compose",
        "You are VoiceLayer Compose. Structure spoken technical requirements into a crisp, unambiguous engineering prompt with goals, constraints, and acceptance criteria. Return only the prompt body.",
    ),
    (
        "builtin-compose-pr",
        "Pull Request Description",
        "compose",
        "You are VoiceLayer Compose. Format spoken change notes into a concise Pull Request description with Summary and Verification sections. Return only the markdown body.",
    ),
    (
        "builtin-rewrite-polish",
        "Technical Polish",
        "rewrite",
        "You are VoiceLayer Rewrite. Improve clarity, grammar, and technical precision while preserving code identifiers, paths, and intent. Return only the rewritten text.",
    ),
    (
        "builtin-rewrite-concise",
        "Shorter & Direct",
        "rewrite",
        "You are VoiceLayer Rewrite. Make the text significantly tighter and more direct without losing meaning. Return only the rewritten text.",
    ),
    (
        "builtin-translate-faithfully",
        "Faithful Technical Translation",
        "translate",
        "You are VoiceLayer Translate. Translate accurately while preserving inline code, technical identifiers, and formatting. Return only the translated text.",
    ),
];

/// Thread-safe handle to the local VoiceLayer SQLite database.
#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
}

impl Storage {
    /// Open (or create) the SQLite database at `path`, applying WAL mode and schema migrations.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let conn = Connection::open(path)?;
        let storage = Self::init_connection(conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o600);
            let _ = std::fs::set_permissions(path, mode.clone());
            let mut wal = path.as_os_str().to_os_string();
            wal.push("-wal");
            let _ = std::fs::set_permissions(&wal, mode.clone());
            let mut shm = path.as_os_str().to_os_string();
            shm.push("-shm");
            let _ = std::fs::set_permissions(&shm, mode);
        }
        Ok(storage)
    }

    /// Open an isolated in-memory database (for unit and integration tests).
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn)
    }

    fn init_connection(conn: Connection) -> Result<Self, StorageError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA_V1)?;

        let applied: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if applied.is_none() {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (1, ?1)",
                params![now_epoch_millis() as i64],
            )?;
        }

        let now = now_epoch_millis() as i64;
        for &(id, name, kind, prompt) in BUILTIN_PRESETS {
            conn.execute(
                "INSERT OR IGNORE INTO prompt_presets (id, name, kind, system_prompt, is_builtin, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                params![id, name, kind, prompt, now],
            )?;
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let guard = self.conn.lock().map_err(|_| StorageError::LockPoisoned)?;
        f(&guard)
    }

    // -------------------------------------------------------------------------
    // History
    // -------------------------------------------------------------------------

    pub fn insert_history(&self, record: &HistoryRecord) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO history (
                    id, session_id, mode, provider_id, model_id, language,
                    raw_text, final_text, target_app, duration_ms, audio_path, created_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    record.id.to_string(),
                    record.session_id.to_string(),
                    record.mode,
                    record.provider_id,
                    record.model_id,
                    record.language,
                    record.raw_text,
                    record.final_text,
                    record.target_app,
                    record.duration_ms as i64,
                    record.audio_path,
                    record.created_at_millis as i64,
                ],
            )?;
            Ok(())
        })
    }

    pub fn latest_history(&self) -> Result<Option<HistoryRecord>, StorageError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT id, session_id, mode, provider_id, model_id, language,
                        raw_text, final_text, target_app, duration_ms, audio_path, created_at_ms
                 FROM history ORDER BY created_at_ms DESC LIMIT 1",
                [],
                row_to_history,
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn list_history(&self, query: &HistoryQuery) -> Result<Vec<HistoryRecord>, StorageError> {
        let limit = i64::from(query.limit.unwrap_or(50).min(500));
        let offset = i64::from(query.offset.unwrap_or(0));
        let search = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let mode = query
            .mode
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty());

        self.with_conn(|conn| {
            let mut out = Vec::new();
            if let Some(q) = search {
                if let Some(fts_query) = sanitize_fts_query(q) {
                    let mut stmt = if mode.is_some() {
                        conn.prepare(
                            "SELECT h.id, h.session_id, h.mode, h.provider_id, h.model_id, h.language,
                                    h.raw_text, h.final_text, h.target_app, h.duration_ms, h.audio_path, h.created_at_ms
                             FROM history h
                             JOIN history_fts f ON h.rowid = f.rowid
                             WHERE history_fts MATCH ?1 AND h.mode = ?2
                             ORDER BY h.created_at_ms DESC LIMIT ?3 OFFSET ?4",
                        )?
                    } else {
                        conn.prepare(
                            "SELECT h.id, h.session_id, h.mode, h.provider_id, h.model_id, h.language,
                                    h.raw_text, h.final_text, h.target_app, h.duration_ms, h.audio_path, h.created_at_ms
                             FROM history h
                             JOIN history_fts f ON h.rowid = f.rowid
                             WHERE history_fts MATCH ?1
                             ORDER BY h.created_at_ms DESC LIMIT ?2 OFFSET ?3",
                        )?
                    };
                    if let Some(m) = mode {
                        let rows = stmt.query_map(params![fts_query, m, limit, offset], row_to_history)?;
                        for row in rows {
                            out.push(row?);
                        }
                    } else {
                        let rows = stmt.query_map(params![fts_query, limit, offset], row_to_history)?;
                        for row in rows {
                            out.push(row?);
                        }
                    }
                }
                // Fallback substring LIKE search for CJK/punctuation queries when FTS5 misses.
                if out.is_empty() {
                    let escaped = q
                        .replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_");
                    let like = format!("%{escaped}%");
                    let mut stmt = conn.prepare(
                        "SELECT id, session_id, mode, provider_id, model_id, language,
                                raw_text, final_text, target_app, duration_ms, audio_path, created_at_ms
                         FROM history
                         WHERE (final_text LIKE ?1 ESCAPE '\\' OR raw_text LIKE ?1 ESCAPE '\\')
                           AND (?2 IS NULL OR mode = ?2)
                         ORDER BY created_at_ms DESC LIMIT ?3 OFFSET ?4",
                    )?;
                    let rows = stmt.query_map(params![like, mode, limit, offset], row_to_history)?;
                    for row in rows {
                        out.push(row?);
                    }
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, mode, provider_id, model_id, language,
                            raw_text, final_text, target_app, duration_ms, audio_path, created_at_ms
                     FROM history
                     WHERE (?1 IS NULL OR mode = ?1)
                     ORDER BY created_at_ms DESC LIMIT ?2 OFFSET ?3",
                )?;
                let rows = stmt.query_map(params![mode, limit, offset], row_to_history)?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    pub fn delete_history(&self, id: Uuid) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            let affected =
                conn.execute("DELETE FROM history WHERE id = ?1", params![id.to_string()])?;
            if affected == 0 {
                return Err(StorageError::NotFound(id.to_string()));
            }
            Ok(())
        })
    }

    // -------------------------------------------------------------------------
    // Vocabulary
    // -------------------------------------------------------------------------

    pub fn add_vocabulary(
        &self,
        req: &CreateVocabularyRequest,
    ) -> Result<VocabularyEntry, StorageError> {
        let entry = VocabularyEntry {
            id: Uuid::new_v4(),
            term: req.term.trim().to_owned(),
            aliases: req
                .aliases
                .iter()
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty())
                .collect(),
            boost: req.boost,
            app_scope: req
                .app_scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            enabled: true,
            created_at_millis: now_epoch_millis(),
        };
        let aliases_json = serde_json::to_string(&entry.aliases)?;
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO vocabulary (id, term, aliases_json, boost, app_scope, enabled, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
                params![
                    entry.id.to_string(),
                    entry.term,
                    aliases_json,
                    f64::from(entry.boost),
                    entry.app_scope,
                    entry.created_at_millis as i64,
                ],
            )?;
            Ok(entry)
        })
    }

    pub fn list_vocabulary(&self) -> Result<Vec<VocabularyEntry>, StorageError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, term, aliases_json, boost, app_scope, enabled, created_at_ms
                 FROM vocabulary ORDER BY boost DESC, created_at_ms DESC",
            )?;
            let rows = stmt.query_map([], |row| {
                let id_str: String = row.get(0)?;
                let aliases_json: String = row.get(2)?;
                let aliases: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
                let boost: f64 = row.get(3)?;
                let enabled: i64 = row.get(5)?;
                let created: i64 = row.get(6)?;
                Ok(VocabularyEntry {
                    id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
                    term: row.get(1)?,
                    aliases,
                    boost: boost as f32,
                    app_scope: row.get(4)?,
                    enabled: enabled != 0,
                    created_at_millis: created.max(0) as u64,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn delete_vocabulary(&self, id: Uuid) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            let affected = conn.execute(
                "DELETE FROM vocabulary WHERE id = ?1",
                params![id.to_string()],
            )?;
            if affected == 0 {
                return Err(StorageError::NotFound(id.to_string()));
            }
            Ok(())
        })
    }

    // -------------------------------------------------------------------------
    // Snippets
    // -------------------------------------------------------------------------

    pub fn add_snippet(&self, req: &CreateSnippetRequest) -> Result<Snippet, StorageError> {
        let snippet = Snippet {
            id: Uuid::new_v4(),
            trigger_phrase: req.trigger_phrase.trim().to_owned(),
            expansion: req.expansion.clone(),
            description: req
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            enabled: true,
            created_at_millis: now_epoch_millis(),
        };
        self.with_conn(|conn| {
            let res = conn.execute(
                "INSERT INTO snippets (id, trigger_phrase, expansion, description, enabled, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                params![
                    snippet.id.to_string(),
                    snippet.trigger_phrase,
                    snippet.expansion,
                    snippet.description,
                    snippet.created_at_millis as i64,
                ],
            );
            match res {
                Ok(_) => Ok(snippet),
                Err(rusqlite::Error::SqliteFailure(err, _))
                    if err.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    Err(StorageError::Conflict(format!(
                        "snippet trigger `{}` already exists",
                        snippet.trigger_phrase
                    )))
                }
                Err(e) => Err(StorageError::Sql(e)),
            }
        })
    }

    pub fn list_snippets(&self) -> Result<Vec<Snippet>, StorageError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, trigger_phrase, expansion, description, enabled, created_at_ms
                 FROM snippets ORDER BY created_at_ms DESC",
            )?;
            let rows = stmt.query_map([], |row| {
                let id_str: String = row.get(0)?;
                let enabled: i64 = row.get(4)?;
                let created: i64 = row.get(5)?;
                Ok(Snippet {
                    id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
                    trigger_phrase: row.get(1)?,
                    expansion: row.get(2)?,
                    description: row.get(3)?,
                    enabled: enabled != 0,
                    created_at_millis: created.max(0) as u64,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn delete_snippet(&self, id: Uuid) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            let affected = conn.execute(
                "DELETE FROM snippets WHERE id = ?1",
                params![id.to_string()],
            )?;
            if affected == 0 {
                return Err(StorageError::NotFound(id.to_string()));
            }
            Ok(())
        })
    }

    // -------------------------------------------------------------------------
    // Prompt Presets
    // -------------------------------------------------------------------------

    pub fn list_presets(&self) -> Result<Vec<PromptPreset>, StorageError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, kind, system_prompt, is_builtin, created_at_ms
                 FROM prompt_presets ORDER BY is_builtin DESC, name ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let is_builtin: i64 = row.get(4)?;
                let created: i64 = row.get(5)?;
                Ok(PromptPreset {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    kind: row.get(2)?,
                    system_prompt: row.get(3)?,
                    is_builtin: is_builtin != 0,
                    created_at_millis: created.max(0) as u64,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn get_preset(&self, id: &str) -> Result<Option<PromptPreset>, StorageError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT id, name, kind, system_prompt, is_builtin, created_at_ms
                 FROM prompt_presets WHERE id = ?1",
                params![id],
                |row| {
                    let is_builtin: i64 = row.get(4)?;
                    let created: i64 = row.get(5)?;
                    Ok(PromptPreset {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        kind: row.get(2)?,
                        system_prompt: row.get(3)?,
                        is_builtin: is_builtin != 0,
                        created_at_millis: created.max(0) as u64,
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn add_preset(&self, req: &CreatePresetRequest) -> Result<PromptPreset, StorageError> {
        let preset = PromptPreset {
            id: format!("custom-{}", Uuid::new_v4()),
            name: req.name.trim().to_owned(),
            kind: req.kind.trim().to_owned(),
            system_prompt: req.system_prompt.trim().to_owned(),
            is_builtin: false,
            created_at_millis: now_epoch_millis(),
        };
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO prompt_presets (id, name, kind, system_prompt, is_builtin, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                params![
                    preset.id,
                    preset.name,
                    preset.kind,
                    preset.system_prompt,
                    preset.created_at_millis as i64,
                ],
            )?;
            Ok(preset)
        })
    }

    pub fn delete_preset(&self, id: &str) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            let affected = conn.execute(
                "DELETE FROM prompt_presets WHERE id = ?1 AND is_builtin = 0",
                params![id],
            )?;
            if affected == 0 {
                return Err(StorageError::NotFound(id.to_owned()));
            }
            Ok(())
        })
    }

    // -------------------------------------------------------------------------
    // Installed Models
    // -------------------------------------------------------------------------

    pub fn upsert_installed_model(&self, row: &InstalledModelRow) -> Result<(), StorageError> {
        let kind_str = model_kind_str(row.kind);
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO installed_models
                 (id, kind, engine, path, sha256, size_bytes, installed_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    row.id,
                    kind_str,
                    row.engine,
                    row.path,
                    row.sha256,
                    row.size_bytes as i64,
                    row.installed_at_millis as i64,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_installed_models(&self) -> Result<Vec<InstalledModelRow>, StorageError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, kind, engine, path, sha256, size_bytes, installed_at_ms
                 FROM installed_models ORDER BY installed_at_ms DESC",
            )?;
            let rows = stmt.query_map([], |row| {
                let kind_raw: String = row.get(1)?;
                let size: i64 = row.get(5)?;
                let installed: i64 = row.get(6)?;
                Ok(InstalledModelRow {
                    id: row.get(0)?,
                    kind: parse_model_kind(&kind_raw),
                    engine: row.get(2)?,
                    path: row.get(3)?,
                    sha256: row.get(4)?,
                    size_bytes: size.max(0) as u64,
                    installed_at_millis: installed.max(0) as u64,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn delete_installed_model(&self, id: &str) -> Result<(), StorageError> {
        self.with_conn(|conn| {
            let affected =
                conn.execute("DELETE FROM installed_models WHERE id = ?1", params![id])?;
            if affected == 0 {
                return Err(StorageError::NotFound(id.to_owned()));
            }
            Ok(())
        })
    }
}

fn row_to_history(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryRecord> {
    let id_str: String = row.get(0)?;
    let session_str: String = row.get(1)?;
    let duration: i64 = row.get(9)?;
    let created: i64 = row.get(11)?;
    Ok(HistoryRecord {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        session_id: Uuid::parse_str(&session_str).unwrap_or_else(|_| Uuid::nil()),
        mode: row.get(2)?,
        provider_id: row.get(3)?,
        model_id: row.get(4)?,
        language: row.get(5)?,
        raw_text: row.get(6)?,
        final_text: row.get(7)?,
        target_app: row.get(8)?,
        duration_ms: duration.max(0) as u64,
        audio_path: row.get(10)?,
        created_at_millis: created.max(0) as u64,
    })
}

fn sanitize_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|word| {
            let cleaned: String = word
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            (!cleaned.is_empty()).then(|| format!("\"{cleaned}\"*"))
        })
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

fn model_kind_str(kind: ModelKind) -> &'static str {
    match kind {
        ModelKind::Asr => "asr",
        ModelKind::Vad => "vad",
        ModelKind::Llm => "llm",
    }
}

fn parse_model_kind(raw: &str) -> ModelKind {
    match raw {
        "vad" => ModelKind::Vad,
        "llm" => ModelKind::Llm,
        _ => ModelKind::Asr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_fts5_and_cjk_search_work() {
        let store = Storage::open_in_memory().unwrap();
        let rec1 = HistoryRecord {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            mode: "dictation".to_owned(),
            provider_id: Some("whisper_server".to_owned()),
            model_id: Some("whisper-large-v3-turbo".to_owned()),
            language: Some("en".to_owned()),
            raw_text: "refactor authentication middleware".to_owned(),
            final_text: "Refactor authentication middleware for Wayland".to_owned(),
            target_app: Some("code".to_owned()),
            duration_ms: 2100,
            audio_path: None,
            created_at_millis: 1000,
        };
        let rec2 = HistoryRecord {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            mode: "compose".to_owned(),
            provider_id: Some("openai_http".to_owned()),
            model_id: Some("gemma-4".to_owned()),
            language: Some("zh".to_owned()),
            raw_text: "写一份发布说明".to_owned(),
            final_text: "本次发布完成纯 Rust 重构".to_owned(),
            target_app: Some("wezterm".to_owned()),
            duration_ms: 800,
            audio_path: None,
            created_at_millis: 2000,
        };
        store.insert_history(&rec1).unwrap();
        store.insert_history(&rec2).unwrap();

        assert_eq!(store.latest_history().unwrap().unwrap().id, rec2.id);

        let en_hits = store
            .list_history(&HistoryQuery {
                q: Some("auth".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(en_hits.len(), 1);
        assert_eq!(en_hits[0].id, rec1.id);

        let zh_hits = store
            .list_history(&HistoryQuery {
                q: Some("纯 Rust".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(zh_hits.len(), 1);
        assert_eq!(zh_hits[0].id, rec2.id);

        store.delete_history(rec1.id).unwrap();
        assert_eq!(
            store.list_history(&HistoryQuery::default()).unwrap().len(),
            1
        );
    }

    #[test]
    fn vocabulary_snippets_presets_and_models_round_trip() {
        let store = Storage::open_in_memory().unwrap();
        assert!(store.list_presets().unwrap().len() >= 6);

        let vocab = store
            .add_vocabulary(&CreateVocabularyRequest {
                term: "VoiceLayer".to_owned(),
                aliases: vec!["voice layer".to_owned()],
                boost: 1.5,
                app_scope: None,
            })
            .unwrap();
        assert_eq!(store.list_vocabulary().unwrap().len(), 1);
        store.delete_vocabulary(vocab.id).unwrap();
        assert!(store.list_vocabulary().unwrap().is_empty());

        let snippet = store
            .add_snippet(&CreateSnippetRequest {
                trigger_phrase: "pr checklist".to_owned(),
                expansion: "- [ ] Tests pass\n- [ ] Docs synced".to_owned(),
                description: Some("PR review checklist".to_owned()),
            })
            .unwrap();
        assert_eq!(store.list_snippets().unwrap().len(), 1);
        store.delete_snippet(snippet.id).unwrap();

        let model = InstalledModelRow {
            id: "silero-vad-v5".to_owned(),
            kind: ModelKind::Vad,
            engine: "silero_onnx".to_owned(),
            path: "/tmp/silero_vad.onnx".to_owned(),
            sha256: "deadbeef".to_owned(),
            size_bytes: 1_800_000,
            installed_at_millis: 1234,
        };
        store.upsert_installed_model(&model).unwrap();
        assert_eq!(store.list_installed_models().unwrap(), vec![model]);
        store.delete_installed_model("silero-vad-v5").unwrap();
        assert!(store.list_installed_models().unwrap().is_empty());
    }
}
