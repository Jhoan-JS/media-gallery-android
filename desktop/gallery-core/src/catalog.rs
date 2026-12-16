//! SQLCipher catalog (subset of Android Lite `Library` schema).

use std::path::Path;

use rusqlite::{params, Connection};

use crate::crypto::MasterKey;
use crate::error::{Result, VaultError};

/// Open SQLCipher database holding channels / media / downloads / viewport state.
pub struct Catalog {
    conn: Connection,
}

impl Catalog {
    pub fn create(path: impl AsRef<Path>, master: &MasterKey) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path.as_ref()).map_err(VaultError::catalog)?;
        apply_key(&conn, master)?;
        let catalog = Self { conn };
        catalog.migrate()?;
        Ok(catalog)
    }

    pub fn open(path: impl AsRef<Path>, master: &MasterKey) -> Result<Self> {
        if !path.as_ref().is_file() {
            return Err(VaultError::NotInitialized);
        }
        let conn = Connection::open(path.as_ref()).map_err(VaultError::catalog)?;
        apply_key(&conn, master)?;
        // Verify the key actually works.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
            .map_err(|_| VaultError::WrongCredentials)?;
        let catalog = Self { conn };
        catalog.migrate()?;
        Ok(catalog)
    }

    fn migrate(&self) -> Result<()> {
        self.conn
            .execute_batch(
                "
                PRAGMA temp_store=MEMORY;
                PRAGMA foreign_keys=ON;

                CREATE TABLE IF NOT EXISTS local_settings(
                    name TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS channels(
                    id INTEGER PRIMARY KEY,
                    title TEXT NOT NULL,
                    cursor INTEGER NOT NULL DEFAULT 0,
                    complete INTEGER NOT NULL DEFAULT 0,
                    remote_key TEXT NOT NULL DEFAULT '',
                    newest INTEGER NOT NULL DEFAULT 0
                );

                CREATE UNIQUE INDEX IF NOT EXISTS channels_remote_key
                    ON channels(remote_key) WHERE remote_key<>'';

                CREATE TABLE IF NOT EXISTS media(
                    id INTEGER NOT NULL,
                    channel INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    mime TEXT NOT NULL,
                    size INTEGER NOT NULL,
                    date INTEGER NOT NULL,
                    width INTEGER,
                    height INTEGER,
                    duration INTEGER,
                    revision TEXT NOT NULL DEFAULT '',
                    content_key TEXT NOT NULL DEFAULT '',
                    offline INTEGER NOT NULL DEFAULT 0,
                    UNIQUE(channel, id)
                );

                CREATE INDEX IF NOT EXISTS media_order ON media(channel, date DESC, id DESC);
                CREATE INDEX IF NOT EXISTS media_offline ON media(offline, channel, date DESC, id DESC);

                CREATE TABLE IF NOT EXISTS downloads(
                    channel INTEGER NOT NULL,
                    id INTEGER NOT NULL,
                    added INTEGER NOT NULL,
                    progress INTEGER NOT NULL DEFAULT 0,
                    status TEXT NOT NULL DEFAULT 'queued',
                    error TEXT NOT NULL DEFAULT '',
                    revision TEXT NOT NULL DEFAULT '',
                    priority INTEGER NOT NULL DEFAULT 0,
                    UNIQUE(channel, id)
                );

                CREATE TABLE IF NOT EXISTS media_state(
                    channel INTEGER NOT NULL,
                    id INTEGER NOT NULL,
                    revision TEXT NOT NULL,
                    favorite INTEGER NOT NULL DEFAULT 0 CHECK(favorite IN (0,1)),
                    later INTEGER NOT NULL DEFAULT 0 CHECK(later IN (0,1)),
                    position_ms INTEGER NOT NULL DEFAULT 0,
                    duration_ms INTEGER NOT NULL DEFAULT 0,
                    completed INTEGER NOT NULL DEFAULT 0 CHECK(completed IN (0,1)),
                    updated INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY(channel, id)
                );

                CREATE TABLE IF NOT EXISTS viewports(
                    query_key TEXT PRIMARY KEY,
                    channel INTEGER NOT NULL,
                    id INTEGER NOT NULL,
                    position INTEGER NOT NULL,
                    top INTEGER NOT NULL,
                    updated INTEGER NOT NULL
                );
                ",
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        if name.len() > 64 || value.len() > 16_384 {
            return Err(VaultError::Catalog("setting too large".into()));
        }
        self.conn
            .execute(
                "INSERT INTO local_settings(name, value) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET value=excluded.value",
                params![name, value],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn setting(&self, name: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT value FROM local_settings WHERE name=?1")
            .map_err(VaultError::catalog)?;
        let mut rows = stmt.query(params![name]).map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(Some(row.get(0).map_err(VaultError::catalog)?)),
            None => Ok(None),
        }
    }

    pub fn upsert_channel(&self, id: i64, title: &str, remote_key: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO channels(id, title, remote_key) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title,
                   remote_key=CASE WHEN excluded.remote_key='' THEN channels.remote_key ELSE excluded.remote_key END",
                params![id, title, remote_key],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn channel_count(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT count(*) FROM channels", [], |r| r.get(0))
            .map_err(VaultError::catalog)
    }
}

fn apply_key(conn: &Connection, master: &MasterKey) -> Result<()> {
    // SQLCipher raw key: x'<64 hex chars>'
    let hex = master.sqlcipher_hex();
    let pragma = format!("PRAGMA key = \"x'{hex}'\"");
    conn.execute_batch(&pragma).map_err(VaultError::catalog)?;
    // Prefer WAL when the VFS supports it; ignore failure on exotic setups.
    let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
    Ok(())
}
