//! SQLCipher catalog (subset of Android Lite `Library` schema).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};

use crate::crypto::MasterKey;
use crate::download::{enqueue_now_ms, DownloadRow, DownloadStatus};
use crate::error::{Result, VaultError};
use crate::media::MediaItem;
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

/// Android Lite `Library.SyncCursor` — history resume or incremental pull of newer media.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCursor {
    /// `true` = pull newer until `floor`; `false` = continue older history until complete.
    pub incremental: bool,
    /// Resume / page cursor (message id). `0` means “start from newest”.
    pub cursor: i64,
    /// Incremental stop: previously known newest id (0 if unknown).
    pub floor: i64,
    /// Highest message id seen in this scan.
    pub top: i64,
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
                    newest INTEGER NOT NULL DEFAULT 0,
                    scanning INTEGER NOT NULL DEFAULT 0,
                    scan_cursor INTEGER NOT NULL DEFAULT 0,
                    scan_floor INTEGER NOT NULL DEFAULT 0,
                    scan_top INTEGER NOT NULL DEFAULT 0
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

                CREATE INDEX IF NOT EXISTS downloads_priority
                    ON downloads(priority DESC, added, channel, id);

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
        // Older vaults created before scan columns existed.
        self.ensure_column("channels", "scanning", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("channels", "scan_cursor", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("channels", "scan_floor", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("channels", "scan_top", "INTEGER NOT NULL DEFAULT 0")?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, column: &str, decl: &str) -> Result<()> {
        let pragma = format!("PRAGMA table_info({table})");
        let mut stmt = self.conn.prepare(&pragma).map_err(VaultError::catalog)?;
        let mut rows = stmt.query([]).map_err(VaultError::catalog)?;
        let mut found = false;
        while let Some(row) = rows.next().map_err(VaultError::catalog)? {
            let name: String = row.get(1).map_err(VaultError::catalog)?;
            if name == column {
                found = true;
                break;
            }
        }
        if !found {
            let sql = format!("ALTER TABLE {table} ADD COLUMN {column} {decl}");
            self.conn
                .execute(&sql, [])
                .map_err(VaultError::catalog)?;
        }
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

    /// Stub media row for local import.
    pub fn insert_media_stub(
        &self,
        channel: i64,
        content_key: &str,
        name: &str,
        size: i64,
    ) -> Result<()> {
        let now = now_ms() / 1000;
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

    /// Ensure a channel exists for an IPC remote key; returns the integer catalog id.
    pub fn ensure_channel(&self, remote_key: &str, title: &str) -> Result<i64> {
        if remote_key.is_empty() {
            return Err(VaultError::Catalog("remote_key required".into()));
        }
        if let Some(id) = self.channel_id_for_remote(remote_key)? {
            self.upsert_channel(id, title, remote_key)?;
            return Ok(id);
        }
        let next_id: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(id), 0) + 1 FROM channels",
                [],
                |r| r.get(0),
            )
            .map_err(VaultError::catalog)?;
        self.upsert_channel(next_id, title, remote_key)?;
        Ok(next_id)
    }

    pub fn channel_id_for_remote(&self, remote_key: &str) -> Result<Option<i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM channels WHERE remote_key=?1 LIMIT 1")
            .map_err(VaultError::catalog)?;
        let mut rows = stmt.query(params![remote_key]).map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(Some(row.get(0).map_err(VaultError::catalog)?)),
            None => Ok(None),
        }
    }

    pub fn upsert_media(&self, item: &MediaItem) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO media(id, channel, name, mime, size, date, width, height, duration, revision, content_key, offline)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0)
                 ON CONFLICT(channel, id) DO UPDATE SET
                   name=excluded.name,
                   mime=excluded.mime,
                   size=excluded.size,
                   date=excluded.date,
                   width=excluded.width,
                   height=excluded.height,
                   duration=excluded.duration,
                   revision=excluded.revision,
                   content_key=excluded.content_key",
                params![
                    item.id,
                    item.channel,
                    item.name,
                    item.mime,
                    item.size as i64,
                    item.date,
                    item.width as i64,
                    item.height as i64,
                    item.duration as i64,
                    item.revision,
                    item.content_key,
                ],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    /// Begin catalogue sync for a channel (Android `Library.beginSync`).
    ///
    /// Incomplete history resumes from `cursor`. Completed channels start (or
    /// resume) an incremental scan from the newest edge down to `floor`.
    pub fn begin_sync(&self, channel: i64) -> Result<SyncCursor> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT cursor, complete, newest, scan_cursor, scan_floor, scan_top, scanning
                 FROM channels WHERE id=?1",
            )
            .map_err(VaultError::catalog)?;
        let mut rows = stmt.query(params![channel]).map_err(VaultError::catalog)?;
        let Some(row) = rows.next().map_err(VaultError::catalog)? else {
            return Err(VaultError::Catalog(format!("unknown channel {channel}")));
        };
        let cursor: i64 = row.get(0).map_err(VaultError::catalog)?;
        let complete: i64 = row.get(1).map_err(VaultError::catalog)?;
        let newest: i64 = row.get(2).map_err(VaultError::catalog)?;
        let scan_cursor: i64 = row.get(3).map_err(VaultError::catalog)?;
        let scan_floor: i64 = row.get(4).map_err(VaultError::catalog)?;
        let scan_top: i64 = row.get(5).map_err(VaultError::catalog)?;
        let scanning: i64 = row.get(6).map_err(VaultError::catalog)?;

        if complete == 0 {
            return Ok(SyncCursor {
                incremental: false,
                cursor,
                floor: 0,
                top: newest,
            });
        }
        if scanning != 0 {
            return Ok(SyncCursor {
                incremental: true,
                cursor: scan_cursor,
                floor: scan_floor,
                top: scan_top,
            });
        }
        self.conn
            .execute(
                "UPDATE channels SET scanning=1, scan_cursor=0, scan_floor=?1, scan_top=0 WHERE id=?2",
                params![newest, channel],
            )
            .map_err(VaultError::catalog)?;
        Ok(SyncCursor {
            incremental: true,
            cursor: 0,
            floor: newest,
            top: 0,
        })
    }

    /// Upsert a page of media and advance the channel sync cursor.
    ///
    /// `next` is the older-edge cursor (`None` / negative → history exhausted).
    /// Returns `true` when this channel's current scan is complete.
    pub fn commit_page(
        &self,
        channel: i64,
        scan: &mut SyncCursor,
        items: &[MediaItem],
        next: Option<i64>,
        page_newest: i64,
    ) -> Result<bool> {
        let next_id = next.unwrap_or(-1);
        if next_id == 0 || (scan.cursor > 0 && next_id >= scan.cursor) {
            return Err(VaultError::Catalog(
                "catalogue cursor did not advance; sync again".into(),
            ));
        }
        let done = next_id < 0
            || (scan.incremental && scan.floor > 0 && next_id <= scan.floor);
        let top = scan.top.max(page_newest);
        self.conn
            .execute("BEGIN IMMEDIATE", [])
            .map_err(VaultError::catalog)?;
        let tx = (|| -> Result<()> {
            for item in items {
                self.upsert_media(item)?;
            }
            if scan.incremental {
                self.conn
                    .execute(
                        "UPDATE channels SET
                           scan_cursor=?1,
                           scan_top=?2,
                           scanning=?3,
                           newest=CASE WHEN ?4 THEN MAX(newest, ?5) ELSE newest END
                         WHERE id=?6",
                        params![
                            if done { 0 } else { next_id },
                            if done { 0 } else { top },
                            if done { 0 } else { 1 },
                            if done { 1 } else { 0 },
                            top,
                            channel
                        ],
                    )
                    .map_err(VaultError::catalog)?;
            } else {
                self.conn
                    .execute(
                        "UPDATE channels SET cursor=?1, complete=?2, newest=MAX(newest, ?3) WHERE id=?4",
                        params![
                            if done { 0 } else { next_id },
                            if done { 1 } else { 0 },
                            top,
                            channel
                        ],
                    )
                    .map_err(VaultError::catalog)?;
            }
            Ok(())
        })();
        match tx {
            Ok(()) => {
                self.conn
                    .execute("COMMIT", [])
                    .map_err(VaultError::catalog)?;
            }
            Err(e) => {
                let _ = self.conn.execute("ROLLBACK", []);
                return Err(e);
            }
        }
        scan.cursor = next_id;
        scan.top = top;
        Ok(done)
    }

    pub fn list_media(&self, channel: Option<i64>, limit: i64) -> Result<Vec<MediaItem>> {
        let limit = limit.clamp(1, 10_000);
        let mut out = Vec::new();
        if let Some(ch) = channel {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, channel, name, mime, size, date, width, height, duration, revision, content_key
                     FROM media WHERE channel=?1
                     ORDER BY date DESC, id DESC LIMIT ?2",
                )
                .map_err(VaultError::catalog)?;
            let rows = stmt
                .query_map(params![ch, limit], map_media_row)
                .map_err(VaultError::catalog)?;
            for row in rows {
                out.push(row.map_err(VaultError::catalog)?);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, channel, name, mime, size, date, width, height, duration, revision, content_key
                     FROM media
                     ORDER BY date DESC, id DESC LIMIT ?1",
                )
                .map_err(VaultError::catalog)?;
            let rows = stmt
                .query_map(params![limit], map_media_row)
                .map_err(VaultError::catalog)?;
            for row in rows {
                out.push(row.map_err(VaultError::catalog)?);
            }
        }
        Ok(out)
    }

    pub fn get_media(&self, channel: i64, id: i64) -> Result<Option<MediaItem>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, channel, name, mime, size, date, width, height, duration, revision, content_key
                 FROM media WHERE channel=?1 AND id=?2",
            )
            .map_err(VaultError::catalog)?;
        let mut rows = stmt
            .query(params![channel, id])
            .map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(Some(map_media_row(row).map_err(VaultError::catalog)?)),
            None => Ok(None),
        }
    }

    pub fn is_offline(&self, item: &MediaItem) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT offline FROM media WHERE channel=?1 AND id=?2 AND revision=?3",
            )
            .map_err(VaultError::catalog)?;
        let mut rows = stmt
            .query(params![item.channel, item.id, item.revision])
            .map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(row.get::<_, i64>(0).map_err(VaultError::catalog)? != 0),
            None => Ok(false),
        }
    }

    pub fn set_offline(&self, item: &MediaItem, value: bool) -> Result<()> {
        self.conn
            .execute(
                "UPDATE media SET offline=?1 WHERE channel=?2 AND id=?3 AND revision=?4",
                params![value as i64, item.channel, item.id, item.revision],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    /// Enqueue items for offline download (Android `Library.enqueueSelection`, limit 1000).
    pub fn enqueue_downloads(&self, items: &[MediaItem]) -> Result<usize> {
        const LIMIT: i64 = 1000;
        let total: i64 = self.download_count()?;
        let mut current = Vec::new();
        let mut added_new = 0i64;
        for selected in items {
            let Some(item) = self.get_media(selected.channel, selected.id)? else {
                continue;
            };
            if item.revision != selected.revision || self.is_offline(&item)? {
                continue;
            }
            if self.get_download(item.channel, item.id)?.is_none() {
                added_new += 1;
            }
            current.push(item);
        }
        if total + added_new > LIMIT {
            return Err(VaultError::Catalog(format!(
                "download queue full (limit {LIMIT})"
            )));
        }
        let mut now = enqueue_now_ms();
        for item in &current {
            self.conn
                .execute(
                    "INSERT INTO downloads(channel, id, added, revision, status, progress, error)
                     VALUES (?1, ?2, ?3, ?4, 'queued', 0, '')
                     ON CONFLICT(channel, id) DO UPDATE SET
                       status=CASE WHEN downloads.status='running' THEN 'running' ELSE 'queued' END,
                       error='',
                       revision=excluded.revision",
                    params![item.channel, item.id, now, item.revision],
                )
                .map_err(VaultError::catalog)?;
            now += 1;
        }
        Ok(current.len())
    }

    pub fn get_download(&self, channel: i64, id: i64) -> Result<Option<DownloadRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT d.channel, d.id, d.progress, d.status, d.error, d.revision, d.priority, d.added,
                        COALESCE(m.name, ''), COALESCE(m.size, 0)
                 FROM downloads d
                 LEFT JOIN media m ON m.channel=d.channel AND m.id=d.id
                 WHERE d.channel=?1 AND d.id=?2",
            )
            .map_err(VaultError::catalog)?;
        let mut rows = stmt
            .query(params![channel, id])
            .map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(Some(map_download_row(row).map_err(VaultError::catalog)?)),
            None => Ok(None),
        }
    }

    pub fn list_downloads(&self, limit: i64, offset: i64) -> Result<Vec<DownloadRow>> {
        let limit = limit.clamp(1, 1000);
        let offset = offset.max(0);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT d.channel, d.id, d.progress, d.status, d.error, d.revision, d.priority, d.added,
                        COALESCE(m.name, ''), COALESCE(m.size, 0)
                 FROM downloads d
                 LEFT JOIN media m ON m.channel=d.channel AND m.id=d.id
                 ORDER BY CASE d.status
                   WHEN 'running' THEN 0
                   WHEN 'queued' THEN 1
                   WHEN 'error' THEN 2
                   ELSE 3 END,
                   d.priority DESC, d.added, d.channel, d.id
                 LIMIT ?1 OFFSET ?2",
            )
            .map_err(VaultError::catalog)?;
        let rows = stmt
            .query_map(params![limit, offset], map_download_row)
            .map_err(VaultError::catalog)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(VaultError::catalog)?);
        }
        Ok(out)
    }

    pub fn download_summary(&self) -> Result<(i64, i64, u64)> {
        self.conn
            .query_row(
                "SELECT count(*),
                        COALESCE(sum(CASE WHEN status IN('queued','running') THEN 1 ELSE 0 END), 0),
                        COALESCE(sum(progress), 0)
                 FROM downloads",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64)),
            )
            .map_err(VaultError::catalog)
    }

    pub fn next_download(&self) -> Result<Option<DownloadRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT d.channel, d.id, d.progress, d.status, d.error, d.revision, d.priority, d.added,
                        COALESCE(m.name, ''), COALESCE(m.size, 0)
                 FROM downloads d
                 LEFT JOIN media m ON m.channel=d.channel AND m.id=d.id
                 WHERE d.status IN('queued','running')
                 ORDER BY d.priority DESC, d.added, d.channel, d.id
                 LIMIT 1",
            )
            .map_err(VaultError::catalog)?;
        let mut rows = stmt.query([]).map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(Some(map_download_row(row).map_err(VaultError::catalog)?)),
            None => Ok(None),
        }
    }

    pub fn reset_running_downloads(&self) -> Result<()> {
        self.conn
            .execute(
                "UPDATE downloads SET status='queued' WHERE status='running'",
                [],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn set_download_statuses(
        &self,
        from: &[&str],
        to: DownloadStatus,
        _clear_error: &str,
    ) -> Result<()> {
        let placeholders = from
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(",");
        // Resume clears errors; pause leaves prior error text alone only for error→paused N/A.
        let sql = format!(
            "UPDATE downloads SET status=?1, error=CASE WHEN ?1='queued' THEN '' ELSE error END
             WHERE status IN ({placeholders})"
        );
        let mut stmt = self.conn.prepare(&sql).map_err(VaultError::catalog)?;
        let status = to.as_str();
        let mut vals: Vec<&dyn rusqlite::types::ToSql> = vec![&status];
        for s in from {
            vals.push(s);
        }
        stmt.execute(vals.as_slice()).map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn set_download_status(
        &self,
        channel: i64,
        id: i64,
        status: DownloadStatus,
        error: Option<&str>,
        progress: Option<u64>,
    ) -> Result<()> {
        match (error, progress) {
            (Some(err), Some(prog)) => {
                self.conn
                    .execute(
                        "UPDATE downloads SET status=?1, error=?2, progress=?3
                         WHERE channel=?4 AND id=?5",
                        params![status.as_str(), err, prog as i64, channel, id],
                    )
                    .map_err(VaultError::catalog)?;
            }
            (Some(err), None) => {
                self.conn
                    .execute(
                        "UPDATE downloads SET status=?1, error=?2 WHERE channel=?3 AND id=?4",
                        params![status.as_str(), err, channel, id],
                    )
                    .map_err(VaultError::catalog)?;
            }
            (None, Some(prog)) => {
                self.conn
                    .execute(
                        "UPDATE downloads SET status=?1, progress=?2 WHERE channel=?3 AND id=?4",
                        params![status.as_str(), prog as i64, channel, id],
                    )
                    .map_err(VaultError::catalog)?;
            }
            (None, None) => {
                self.conn
                    .execute(
                        "UPDATE downloads SET status=?1 WHERE channel=?2 AND id=?3",
                        params![status.as_str(), channel, id],
                    )
                    .map_err(VaultError::catalog)?;
            }
        }
        Ok(())
    }

    pub fn set_download_revision(&self, channel: i64, id: i64, revision: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE downloads SET revision=?1 WHERE channel=?2 AND id=?3",
                params![revision, channel, id],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn update_download_progress(
        &self,
        channel: i64,
        id: i64,
        added: i64,
        revision: &str,
        progress: u64,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE downloads SET progress=?1
                 WHERE channel=?2 AND id=?3 AND added=?4 AND revision=?5",
                params![progress as i64, channel, id, added, revision],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn delete_download(&self, channel: i64, id: i64) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM downloads WHERE channel=?1 AND id=?2",
                params![channel, id],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn delete_download_added(&self, channel: i64, id: i64, added: i64) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM downloads WHERE channel=?1 AND id=?2 AND added=?3",
                params![channel, id, added],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn clear_downloads(&self) -> Result<()> {
        self.conn
            .execute("DELETE FROM downloads", [])
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    /// Move one row to the front of the priority order (Android `prioritizeDownload`).
    pub fn prioritize_download(&self, channel: i64, id: i64) -> Result<bool> {
        let exists: bool = self
            .conn
            .query_row(
                "SELECT 1 FROM downloads d
                 JOIN media m ON m.channel=d.channel AND m.id=d.id AND m.revision=d.revision
                 WHERE d.channel=?1 AND d.id=?2",
                params![channel, id],
                |_| Ok(true),
            )
            .unwrap_or(false);
        if !exists {
            return Ok(false);
        }
        let mut rows = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT channel, id FROM downloads
                     ORDER BY priority DESC, added, channel, id",
                )
                .map_err(VaultError::catalog)?;
            let mapped = stmt
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                .map_err(VaultError::catalog)?;
            for row in mapped {
                rows.push(row.map_err(VaultError::catalog)?);
                if rows.len() > 1000 {
                    return Err(VaultError::Catalog("download queue full".into()));
                }
            }
        }
        let mut rank = rows.len() as i64 - 1;
        for (ch, mid) in &rows {
            if *ch == channel && *mid == id {
                continue;
            }
            self.conn
                .execute(
                    "UPDATE downloads SET priority=?1 WHERE channel=?2 AND id=?3",
                    params![rank, ch, mid],
                )
                .map_err(VaultError::catalog)?;
            rank -= 1;
        }
        self.conn
            .execute(
                "UPDATE downloads SET priority=?1 WHERE channel=?2 AND id=?3",
                params![rows.len() as i64, channel, id],
            )
            .map_err(VaultError::catalog)?;
        Ok(true)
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

fn map_media_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MediaItem> {
    Ok(MediaItem {
        id: row.get(0)?,
        channel: row.get(1)?,
        name: row.get(2)?,
        mime: row.get(3)?,
        size: row.get::<_, i64>(4)? as u64,
        date: row.get(5)?,
        width: row.get::<_, Option<i64>>(6)?.unwrap_or(0).max(0) as u32,
        height: row.get::<_, Option<i64>>(7)?.unwrap_or(0).max(0) as u32,
        duration: row.get::<_, Option<i64>>(8)?.unwrap_or(0).max(0) as u32,
        revision: row.get::<_, Option<String>>(9)?.unwrap_or_default(),
        content_key: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
    })
}

fn map_download_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRow> {
    let status_raw: String = row.get(3)?;
    let status = DownloadStatus::parse(&status_raw).unwrap_or(DownloadStatus::Queued);
    Ok(DownloadRow {
        channel: row.get(0)?,
        id: row.get(1)?,
        progress: row.get::<_, i64>(2)?.max(0) as u64,
        status,
        error: row.get(4)?,
        revision: row.get(5)?,
        priority: row.get(6)?,
        added: row.get(7)?,
        name: row.get(8)?,
        size: row.get::<_, i64>(9)?.max(0) as u64,
    })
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
