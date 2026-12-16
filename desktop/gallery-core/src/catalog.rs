//! SQLCipher catalog (subset of Android Lite `Library` schema).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};

use crate::crypto::MasterKey;
use crate::error::{Result, VaultError};
use crate::viewport::{desktop_key, Viewport};

/// Open SQLCipher database holding channels / media / downloads / viewport state.
pub struct Catalog {
    conn: Connection,
}

/// Channel row used by the Sources / Library headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRow {
    pub id: i64,
    pub title: String,
    pub remote_key: String,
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

    pub fn list_channels(&self) -> Result<Vec<ChannelRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, title, remote_key FROM channels ORDER BY title COLLATE NOCASE, id")
            .map_err(VaultError::catalog)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ChannelRow {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    remote_key: row.get(2)?,
                })
            })
            .map_err(VaultError::catalog)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(VaultError::catalog)?);
        }
        Ok(out)
    }

    pub fn media_count(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT count(*) FROM media", [], |r| r.get(0))
            .map_err(VaultError::catalog)
    }

    pub fn download_count(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT count(*) FROM downloads", [], |r| r.get(0))
            .map_err(VaultError::catalog)
    }

    pub fn favorite_count(&self) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT count(*) FROM media_state WHERE favorite=1",
                [],
                |r| r.get(0),
            )
            .map_err(VaultError::catalog)
    }

    /// Stub media row for local import until the thumbs/chunks catalog API lands.
    pub fn insert_media_stub(
        &self,
        channel: i64,
        content_key: &str,
        name: &str,
        size: i64,
    ) -> Result<()> {
        let now = now_ms() / 1000;
        // Stable negative-ish id from content key hash is overkill; use max+1.
        let next_id: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(id), 0) + 1 FROM media WHERE channel=?1",
                params![channel],
                |r| r.get(0),
            )
            .map_err(VaultError::catalog)?;
        self.conn
            .execute(
                "INSERT INTO media(id, channel, name, mime, size, date, content_key, offline)
                 VALUES (?1, ?2, ?3, 'application/octet-stream', ?4, ?5, ?6, 1)
                 ON CONFLICT(channel, id) DO UPDATE SET
                   name=excluded.name,
                   size=excluded.size,
                   content_key=excluded.content_key,
                   offline=1",
                params![next_id, channel, name, size, now, content_key],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    /// Persist a grid/list viewport for this PC only (`desktop:` prefixed key).
    pub fn save_viewport(
        &self,
        query_key: &str,
        channel: i64,
        id: i64,
        position: i64,
        top: i64,
    ) -> Result<()> {
        if query_key.is_empty() || position < 0 {
            return Ok(());
        }
        let scoped = desktop_key(query_key);
        let updated = now_ms();
        self.conn
            .execute(
                "INSERT INTO viewports(query_key, channel, id, position, top, updated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(query_key) DO UPDATE SET
                   channel=excluded.channel,
                   id=excluded.id,
                   position=excluded.position,
                   top=excluded.top,
                   updated=excluded.updated",
                params![scoped, channel, id, position, top, updated],
            )
            .map_err(VaultError::catalog)?;
        // Keep the 64 most recent desktop viewports (Android Library.saveViewport parity).
        self.conn
            .execute(
                "DELETE FROM viewports WHERE query_key LIKE 'desktop:%'
                 AND query_key NOT IN (
                   SELECT query_key FROM viewports
                   WHERE query_key LIKE 'desktop:%'
                   ORDER BY updated DESC LIMIT 64
                 )",
                [],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn viewport(&self, query_key: &str) -> Result<Option<Viewport>> {
        let scoped = desktop_key(query_key);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT query_key, channel, id, position, top, updated
                 FROM viewports WHERE query_key=?1",
            )
            .map_err(VaultError::catalog)?;
        let mut rows = stmt.query(params![scoped]).map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(Some(Viewport {
                query_key: row.get(0).map_err(VaultError::catalog)?,
                channel: row.get(1).map_err(VaultError::catalog)?,
                id: row.get(2).map_err(VaultError::catalog)?,
                position: row.get(3).map_err(VaultError::catalog)?,
                top: row.get(4).map_err(VaultError::catalog)?,
                updated: row.get(5).map_err(VaultError::catalog)?,
            })),
            None => Ok(None),
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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
