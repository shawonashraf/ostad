//! SQLite storage: schema, upserts, default-profile bookkeeping, and
//! configuration resolution with (profile, shagred) over (profile, global)
//! precedence.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};

/// Scope that acts as the fallback for every shagred inside a profile.
pub const GLOBAL_SCOPE: &str = "global";
/// Settings key holding the active default profile name.
const DEFAULT_PROFILE_KEY: &str = "default_profile";
/// Profile name used when nothing is configured in settings.
pub const FALLBACK_PROFILE: &str = "default";

const SCHEMA: &str = r"
CREATE TABLE IF NOT EXISTS configs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    profile     TEXT NOT NULL DEFAULT 'default',
    scope       TEXT NOT NULL,
    base_url    TEXT NOT NULL,
    api_key     TEXT NOT NULL,
    model_name  TEXT NOT NULL,
    context_window INTEGER,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(profile, scope)
);

CREATE TABLE IF NOT EXISTS settings (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL
);
";

/// One stored (profile, scope) configuration row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigRow {
    pub profile: String,
    pub scope: String,
    pub base_url: String,
    pub api_key: String,
    pub model_name: String,
    /// Optional model context-window metadata (tokens), passed through to
    /// agents that accept it (e.g. codex `model_context_window`).
    pub context_window: Option<i64>,
}

/// Root ostad directory: $HOME/.config/ostad (or $XDG_CONFIG_HOME/ostad).
pub fn config_dir() -> Result<PathBuf> {
    let base = dirs::config_dir().context("could not determine the system config directory")?;
    Ok(base.join("ostad"))
}

/// Path to the SQLite database file.
pub fn db_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("ostad.db"))
}

/// Root for per-profile ephemeral runtime files (codex/vibe config.toml).
pub fn runtime_root() -> Result<PathBuf> {
    Ok(config_dir()?.join("runtime"))
}

pub struct Db {
    conn: Connection,
}

impl Db {
    /// Open (creating parent dirs and schema if needed) the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("could not open database at {}", path.display()))?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    /// Open the standard database at `$HOME/.config/ostad/ostad.db`.
    pub fn open_default() -> Result<Self> {
        Self::open(&db_path()?)
    }

    /// In-memory database for tests.
    #[cfg(test)]
    fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn
            .execute_batch(SCHEMA)
            .context("could not initialize the ostad database schema")?;
        self.migrate()?;
        Ok(())
    }

    /// Bring older databases up to date. `CREATE TABLE IF NOT EXISTS` never
    /// adds columns to a table that already exists, so new columns need an
    /// explicit `ALTER TABLE` here.
    fn migrate(&self) -> Result<()> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(configs)")?;
        let columns = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !columns.iter().any(|c| c == "context_window") {
            self.conn
                .execute("ALTER TABLE configs ADD COLUMN context_window INTEGER", [])
                .context("could not add the context_window column")?;
        }
        Ok(())
    }

    /// Insert or replace the configuration for (profile, scope).
    // Transitional: the setup wizard was the last caller; task 6 switches the
    // remaining commands off db. Drop the allow once db goes away.
    #[allow(dead_code)]
    pub fn upsert_config(
        &self,
        profile: &str,
        scope: &str,
        base_url: &str,
        api_key: &str,
        model_name: &str,
        context_window: Option<i64>,
    ) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO configs (profile, scope, base_url, api_key, model_name, context_window)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(profile, scope) DO UPDATE SET
                    base_url       = excluded.base_url,
                    api_key        = excluded.api_key,
                    model_name     = excluded.model_name,
                    context_window = excluded.context_window,
                    updated_at     = datetime('now')",
                params![profile, scope, base_url, api_key, model_name, context_window],
            )
            .with_context(|| {
                format!("could not save configuration for profile '{profile}' / scope '{scope}'")
            })?;
        Ok(())
    }

    /// Fetch one (profile, scope) row, if it exists.
    // Transitional: the setup wizard was the last caller; see upsert_config.
    #[allow(dead_code)]
    pub fn get_config(&self, profile: &str, scope: &str) -> Result<Option<ConfigRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT profile, scope, base_url, api_key, model_name, context_window
             FROM configs WHERE profile = ?1 AND scope = ?2",
        )?;
        let row = stmt
            .query_row(params![profile, scope], map_row)
            .optional()?;
        Ok(row)
    }

    /// Resolve the configuration to launch with: exact (profile, shagred)
    /// first, then the (profile, 'global') fallback.
    pub fn resolve(&self, profile: &str, shagred: &str) -> Result<ConfigRow> {
        if let Some(row) = self.get_config(profile, shagred)? {
            return Ok(row);
        }
        if shagred != GLOBAL_SCOPE
            && let Some(row) = self.get_config(profile, GLOBAL_SCOPE)?
        {
            return Ok(row);
        }
        bail!(
            "no configuration found for profile '{profile}' (looked for scope '{shagred}' and fallback '{GLOBAL_SCOPE}'); run `ostad setup` to create one"
        )
    }

    /// Make `profile` the default, refusing profiles with no configurations.
    pub fn set_default_profile(&self, profile: &str) -> Result<()> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM configs WHERE profile = ?1",
            params![profile],
            |row| row.get(0),
        )?;
        if count == 0 {
            bail!("profile '{profile}' has no configurations yet; run `ostad setup` first");
        }
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![DEFAULT_PROFILE_KEY, profile],
        )?;
        Ok(())
    }

    /// The active default profile ('default' when unset).
    pub fn default_profile(&self) -> String {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![DEFAULT_PROFILE_KEY],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_else(|_| FALLBACK_PROFILE.to_string())
    }

    /// All configurations, ordered by profile then scope.
    pub fn list_configs(&self) -> Result<Vec<ConfigRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT profile, scope, base_url, api_key, model_name, context_window
             FROM configs ORDER BY profile, scope",
        )?;
        let rows = stmt
            .query_map([], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Configurations for one profile, ordered by scope.
    pub fn list_configs_for_profile(&self, profile: &str) -> Result<Vec<ConfigRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT profile, scope, base_url, api_key, model_name, context_window
             FROM configs WHERE profile = ?1 ORDER BY scope",
        )?;
        let rows = stmt
            .query_map(params![profile], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Distinct profile names present in `configs`, sorted.
    // Transitional: the setup wizard was the last caller; see upsert_config.
    #[allow(dead_code)]
    pub fn profiles(&self) -> Result<Vec<String>> {
        let mut stmt =
            self.conn.prepare("SELECT DISTINCT profile FROM configs ORDER BY profile")?;
        let rows = stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConfigRow> {
    Ok(ConfigRow {
        profile: row.get(0)?,
        scope: row.get(1)?,
        base_url: row.get(2)?,
        api_key: row.get(3)?,
        model_name: row.get(4)?,
        context_window: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_creates_then_updates() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_config("local", "claude", "http://a", "key1", "model-a", None)
            .unwrap();
        let cfg = db.get_config("local", "claude").unwrap().unwrap();
        assert_eq!(cfg.base_url, "http://a");
        assert_eq!(cfg.model_name, "model-a");

        db.upsert_config("local", "claude", "http://b", "key2", "model-b", None)
            .unwrap();
        let cfg = db.get_config("local", "claude").unwrap().unwrap();
        assert_eq!(cfg.base_url, "http://b");
        assert_eq!(cfg.api_key, "key2");
        assert_eq!(cfg.model_name, "model-b");
        // still exactly one row for this (profile, scope)
        assert_eq!(db.list_configs().unwrap().len(), 1);
    }

    #[test]
    fn context_window_round_trip() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_config("local", "codex", "http://a", "k", "m", None)
            .unwrap();
        assert_eq!(
            db.get_config("local", "codex").unwrap().unwrap().context_window,
            None
        );
        db.upsert_config("local", "codex", "http://a", "k", "m", Some(1048576))
            .unwrap();
        assert_eq!(
            db.get_config("local", "codex").unwrap().unwrap().context_window,
            Some(1048576)
        );
        // upsert overwrites, including clearing back to NULL
        db.upsert_config("local", "codex", "http://a", "k", "m", None)
            .unwrap();
        assert_eq!(
            db.get_config("local", "codex").unwrap().unwrap().context_window,
            None
        );
    }

    #[test]
    fn default_profile_switching() {
        let db = Db::open_in_memory().unwrap();
        // unset -> 'default'
        assert_eq!(db.default_profile(), FALLBACK_PROFILE);
        db.upsert_config("local", "global", "http://a", "k", "m", None)
            .unwrap();
        db.upsert_config("cloud", "global", "http://b", "k", "m", None)
            .unwrap();
        db.set_default_profile("local").unwrap();
        assert_eq!(db.default_profile(), "local");
        db.set_default_profile("cloud").unwrap();
        assert_eq!(db.default_profile(), "cloud");
    }

    #[test]
    fn set_default_profile_rejects_unknown_profile() {
        let db = Db::open_in_memory().unwrap();
        let err = db.set_default_profile("nowhere").unwrap_err();
        assert!(err.to_string().contains("nowhere"));
        // unchanged
        assert_eq!(db.default_profile(), FALLBACK_PROFILE);
    }

    #[test]
    fn resolution_prefers_shagred_over_global() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_config("local", "global", "http://global", "gk", "gmodel", None)
            .unwrap();
        db.upsert_config("local", "claude", "http://claude", "ck", "cmodel", None)
            .unwrap();
        let cfg = db.resolve("local", "claude").unwrap();
        assert_eq!(cfg.scope, "claude");
        assert_eq!(cfg.model_name, "cmodel");
        // codex has no exact row -> falls back to global
        let cfg = db.resolve("local", "codex").unwrap();
        assert_eq!(cfg.scope, GLOBAL_SCOPE);
        assert_eq!(cfg.model_name, "gmodel");
    }

    #[test]
    fn resolution_error_when_nothing_matches() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_config("cloud", "global", "http://x", "k", "m", None)
            .unwrap();
        let err = db.resolve("local", "claude").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("local"), "{msg}");
        assert!(msg.contains("ostad setup"), "{msg}");
    }

    #[test]
    fn resolve_global_scope_directly() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_config("local", "global", "http://x", "k", "m", None)
            .unwrap();
        let cfg = db.resolve("local", "global").unwrap();
        assert_eq!(cfg.scope, "global");
    }

    #[test]
    fn profiles_lists_distinct_sorted() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_config("cloud", "global", "u", "k", "m", None).unwrap();
        db.upsert_config("local", "global", "u", "k", "m", None).unwrap();
        db.upsert_config("local", "claude", "u", "k", "m", None).unwrap();
        assert_eq!(
            db.profiles().unwrap(),
            vec!["cloud".to_string(), "local".to_string()]
        );
    }

    #[test]
    fn migration_adds_context_window_to_old_databases() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("old.db");
        {
            // Build a database with the pre-context_window schema.
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE configs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    profile TEXT NOT NULL DEFAULT 'default',
                    scope TEXT NOT NULL,
                    base_url TEXT NOT NULL,
                    api_key TEXT NOT NULL,
                    model_name TEXT NOT NULL,
                    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
                    UNIQUE(profile, scope)
                );
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO configs (profile, scope, base_url, api_key, model_name)
                 VALUES ('local', 'claude', 'http://a', 'k', 'm')",
                [],
            )
            .unwrap();
        }
        // Opening with current code must add the column and preserve the data.
        let db = Db::open(&path).unwrap();
        let cfg = db.get_config("local", "claude").unwrap().unwrap();
        assert_eq!(cfg.model_name, "m");
        assert_eq!(cfg.context_window, None);
        db.upsert_config("local", "claude", "http://a", "k", "m", Some(128000))
            .unwrap();
        let cfg = db.get_config("local", "claude").unwrap().unwrap();
        assert_eq!(cfg.context_window, Some(128000));
    }
}