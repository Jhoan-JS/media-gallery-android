//! SQLCipher catalog (subset of Android Lite `Library` schema).

use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::functions::FunctionFlags;
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};

use crate::crypto::MasterKey;
use crate::download::{enqueue_now_ms, DownloadRow, DownloadStatus};
use crate::error::{Result, VaultError};
use crate::library_filter::{playback_resume, LibraryFilter, LibraryRow};
use crate::media::{local_mime, MediaItem};
use crate::source::SourceKind;
use crate::viewport::{desktop_key, Viewport};
use rusqlite::types::Value;

/// Open SQLCipher database holding channels / media / downloads / viewport state.
pub struct Catalog {
    conn: Connection,
    source: Option<SourceKind>,
    revoked: Option<Arc<AtomicBool>>,
}

/// A gallery collection within the currently open source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaScope {
    Library,
    Saved,
    Offline,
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
        Self::initialize(path.as_ref(), master, true)
    }

    pub fn open(path: impl AsRef<Path>, master: &MasterKey) -> Result<Self> {
        Self::initialize(path.as_ref(), master, false)
    }

    fn initialize(path: &Path, master: &MasterKey, create: bool) -> Result<Self> {
        let catalog = Self::open_connection(path, master, create, None)?;
        catalog
            .conn
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(VaultError::catalog)?;
        catalog.migrate()?;
        Ok(catalog)
    }

    pub(crate) fn reopen(path: &Path, master: &MasterKey, source: SourceKind) -> Result<Self> {
        Self::open_connection(path, master, false, Some(source))
    }

    fn open_connection(
        path: &Path,
        master: &MasterKey,
        create: bool,
        source: Option<SourceKind>,
    ) -> Result<Self> {
        if !create && !path.is_file() {
            return Err(VaultError::NotInitialized);
        }
        let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
        if create {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
        let conn = Connection::open_with_flags(path, flags).map_err(VaultError::catalog)?;
        conn.busy_timeout(Duration::from_millis(1_500))
            .map_err(VaultError::catalog)?;
        apply_key(&conn, master)?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(|error| match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::NotADatabase) => VaultError::WrongCredentials,
            _ => VaultError::catalog(error),
        })?;
        conn.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=ON;")
            .map_err(VaultError::catalog)?;
        conn.create_scalar_function(
            "gallery_contains",
            2,
            FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_INNOCUOUS,
            |ctx| {
                let value = ctx.get::<String>(0)?;
                let lowercase_query = ctx.get::<String>(1)?;
                Ok(value.to_lowercase().contains(&lowercase_query))
            },
        )
        .map_err(VaultError::catalog)?;
        Ok(Self {
            conn,
            source,
            revoked: None,
        })
    }

    pub(crate) fn bind_scope(&mut self, source: SourceKind, revoked: Arc<AtomicBool>) {
        self.source = Some(source);
        self.revoked = Some(revoked);
    }

    fn check_unlocked(&self) -> Result<()> {
        if self
            .revoked
            .as_ref()
            .is_some_and(|revoked| revoked.load(Ordering::Acquire))
        {
            return Err(VaultError::Locked);
        }
        Ok(())
    }

    fn migrate(&self) -> Result<()> {
        self.conn
            .execute_batch(
                "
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
                CREATE INDEX IF NOT EXISTS media_date_order ON media(date DESC, id DESC, channel DESC);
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

                CREATE INDEX IF NOT EXISTS media_favorites
                    ON media_state(favorite, channel, id);
                CREATE TRIGGER IF NOT EXISTS delete_media_state AFTER DELETE ON media
                    BEGIN DELETE FROM media_state WHERE channel=old.channel AND id=old.id; END;
                CREATE TRIGGER IF NOT EXISTS reset_media_state AFTER UPDATE OF revision ON media
                    WHEN old.revision<>new.revision
                    BEGIN DELETE FROM media_state WHERE channel=old.channel AND id=old.id; END;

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
        self.ensure_column("media_state", "viewed", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("media_state", "opened_at", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("media_state", "archived", "INTEGER NOT NULL DEFAULT 0")?;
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
            self.conn.execute(&sql, []).map_err(VaultError::catalog)?;
        }
        Ok(())
    }

    pub fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
        self.conn
            .query_row(
                "SELECT count(*) FROM channels WHERE NOT ?1 OR remote_key<>'local'",
                [self.source == Some(SourceKind::Tato)],
                |r| r.get(0),
            )
            .map_err(VaultError::catalog)
    }

    pub fn list_channels(&self) -> Result<Vec<ChannelRow>> {
        self.check_unlocked()?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, title, remote_key FROM channels
                       WHERE NOT ?1 OR remote_key<>'local'
                       ORDER BY title COLLATE NOCASE, id",
            )
            .map_err(VaultError::catalog)?;
        let rows = stmt
            .query_map([self.source == Some(SourceKind::Tato)], |row| {
                Ok(ChannelRow {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    remote_key: row.get(2)?,
                })
            })
            .map_err(VaultError::catalog)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(VaultError::catalog)
    }

    fn tato_media_filter() -> &'static str {
        "(NOT ?1 OR (
            NOT EXISTS(SELECT 1 FROM channels c WHERE c.id=m.channel AND c.remote_key='local')
            AND NOT (m.revision='' AND m.content_key LIKE 'import-%')
        ))"
    }

    pub fn media_count(&self) -> Result<i64> {
        self.check_unlocked()?;
        let sql = format!(
            "SELECT count(*) FROM media m WHERE {}",
            Self::tato_media_filter()
        );
        self.conn
            .query_row(&sql, [self.source == Some(SourceKind::Tato)], |r| r.get(0))
            .map_err(VaultError::catalog)
    }

    pub fn download_count(&self) -> Result<i64> {
        self.check_unlocked()?;
        self.conn
            .query_row("SELECT count(*) FROM downloads", [], |r| r.get(0))
            .map_err(VaultError::catalog)
    }

    fn scope_filter(scope: MediaScope) -> &'static str {
        match scope {
            MediaScope::Library => "1",
            MediaScope::Saved => {
                "EXISTS(SELECT 1 FROM media_state s WHERE
                s.channel=m.channel AND s.id=m.id AND s.revision=m.revision AND s.favorite=1)"
            }
            MediaScope::Offline => "m.offline=1",
        }
    }

    fn count_scope(&self, scope: MediaScope) -> Result<i64> {
        let sql = format!(
            "SELECT count(*) FROM media m WHERE {} AND {}",
            Self::scope_filter(scope),
            Self::tato_media_filter()
        );
        self.conn
            .query_row(&sql, [self.source == Some(SourceKind::Tato)], |r| r.get(0))
            .map_err(VaultError::catalog)
    }

    pub fn favorite_count(&self) -> Result<i64> {
        self.check_unlocked()?;
        self.count_scope(MediaScope::Saved)
    }

    pub fn offline_count(&self) -> Result<i64> {
        self.check_unlocked()?;
        self.count_scope(MediaScope::Offline)
    }

    fn library_from(scope: MediaScope) -> String {
        format!(
            " FROM media m
             LEFT JOIN media_state s ON s.channel=m.channel AND s.id=m.id AND s.revision=m.revision
             WHERE {} AND {}",
            Self::tato_media_filter(),
            Self::scope_filter(scope),
        )
    }

    fn push_library_filter(sql: &mut String, args: &mut Vec<Value>, filter: &LibraryFilter) {
        sql.push_str(" AND (m.mime LIKE 'video/%' OR m.mime LIKE 'image/%')");
        match filter.type_filter {
            1 => sql.push_str(" AND m.mime LIKE 'image/%'"),
            2 => sql.push_str(" AND m.mime LIKE 'video/%'"),
            _ => {}
        }
        match filter.availability {
            1 => sql.push_str(" AND m.offline=1"),
            2 => sql.push_str(" AND m.offline=0"),
            _ => {}
        }
        if filter.archive < 2 {
            if filter.archive == 0 {
                sql.push_str(" AND COALESCE(s.archived,0)=0");
            } else {
                sql.push_str(" AND COALESCE(s.archived,0)=1");
            }
        }
        if filter.from > 0 {
            sql.push_str(" AND m.date>=?");
            args.push(Value::Integer(filter.from));
        }
        if filter.until > 0 {
            sql.push_str(" AND m.date<?");
            args.push(Value::Integer(filter.until));
        }
        if filter.min_bytes > 0 {
            sql.push_str(" AND m.size>=?");
            args.push(Value::Integer(filter.min_bytes));
        }
        if filter.max_bytes > 0 {
            sql.push_str(" AND m.size<=?");
            args.push(Value::Integer(filter.max_bytes));
        }
        if filter.min_seconds > 0 {
            sql.push_str(" AND m.duration>=?");
            args.push(Value::Integer(filter.min_seconds));
        }
        if filter.max_seconds > 0 {
            sql.push_str(" AND m.mime LIKE 'video/%' AND m.duration<=?");
            args.push(Value::Integer(filter.max_seconds));
        }
        if filter.watched > 0 {
            sql.push_str(" AND m.mime LIKE 'video/%' AND ");
            if filter.watched == 1 {
                sql.push_str("COALESCE(s.viewed,0)=0");
            } else {
                sql.push_str("COALESCE(s.viewed,0)=1");
            }
        }
        match filter.shape {
            1 => sql.push_str(" AND m.width>0 AND m.height>0 AND m.width>m.height"),
            2 => sql.push_str(" AND m.width>0 AND m.height>0 AND m.width<m.height"),
            3 => sql.push_str(" AND m.width>0 AND m.height>0 AND m.width=m.height"),
            _ => {}
        }
        if filter.format > 0 {
            sql.push_str(" AND m.mime=?");
            args.push(Value::Text(filter.mime().into()));
        }
        if filter.duplicates {
            sql.push_str(
                " AND m.content_key<>'' AND m.content_key IN (
                    SELECT content_key FROM media WHERE content_key<>''
                    GROUP BY content_key HAVING count(*)>1)",
            );
        }
        let query = filter.query.trim().to_lowercase();
        if !query.is_empty() {
            sql.push_str(" AND gallery_contains(m.name, ?)");
            args.push(Value::Text(query));
        }
    }

    fn library_args(&self, filter: &LibraryFilter) -> Result<(String, Vec<Value>)> {
        filter.check()?;
        let mut sql = String::new();
        let mut args = vec![Value::Integer(i64::from(
            self.source == Some(SourceKind::Tato),
        ))];
        Self::push_library_filter(&mut sql, &mut args, filter);
        Ok((sql, args))
    }

    pub fn count_media(&self, scope: MediaScope, query: &str, videos_only: bool) -> Result<i64> {
        self.count_library(scope, &LibraryFilter::from_legacy(query, videos_only))
    }

    pub fn count_library(&self, scope: MediaScope, filter: &LibraryFilter) -> Result<i64> {
        self.check_unlocked()?;
        let (predicate, args) = self.library_args(filter)?;
        let sql = format!("SELECT count(*){}{}", Self::library_from(scope), predicate);
        self.conn
            .query_row(&sql, rusqlite::params_from_iter(args), |row| row.get(0))
            .map_err(VaultError::catalog)
    }

    pub fn media_position(
        &self,
        scope: MediaScope,
        query: &str,
        videos_only: bool,
        channel: i64,
        id: i64,
    ) -> Result<Option<i64>> {
        self.library_position(
            scope,
            &LibraryFilter::from_legacy(query, videos_only),
            channel,
            id,
        )
    }

    pub fn library_position(
        &self,
        scope: MediaScope,
        filter: &LibraryFilter,
        channel: i64,
        id: i64,
    ) -> Result<Option<i64>> {
        self.check_unlocked()?;
        let (predicate, mut args) = self.library_args(filter)?;
        let sql = format!(
            "WITH matching AS (
                SELECT m.channel, m.id,
                       ROW_NUMBER() OVER (ORDER BY {}) - 1 AS pos
                {}{}
             )
             SELECT pos FROM matching WHERE channel=? AND id=?",
            filter.order_sql(),
            Self::library_from(scope),
            predicate,
        );
        args.push(Value::Integer(channel));
        args.push(Value::Integer(id));
        self.conn
            .query_row(&sql, rusqlite::params_from_iter(args), |row| row.get(0))
            .optional()
            .map_err(VaultError::catalog)
    }

    /// Filter the full collection in SQL and return an ordered page.
    pub fn query_media(
        &self,
        scope: MediaScope,
        query: &str,
        videos_only: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<MediaItem>> {
        Ok(self
            .query_library(
                scope,
                &LibraryFilter::from_legacy(query, videos_only),
                limit,
                offset,
            )?
            .into_iter()
            .map(|row| row.item)
            .collect())
    }

    pub fn query_library(
        &self,
        scope: MediaScope,
        filter: &LibraryFilter,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<LibraryRow>> {
        self.check_unlocked()?;
        if limit <= 0 || offset < 0 {
            return Ok(Vec::new());
        }
        let (predicate, mut args) = self.library_args(filter)?;
        let sql = format!(
            "SELECT m.id,m.channel,m.name,m.mime,m.size,m.date,m.width,m.height,m.duration,m.revision,m.content_key,
                    COALESCE(s.viewed,0), COALESCE(s.favorite,0), COALESCE(s.later,0),
                    COALESCE(s.archived,0), COALESCE(s.opened_at,0),
                    COALESCE(s.position_ms,0), COALESCE(s.duration_ms,0), COALESCE(s.completed,0)
             {}{}
             ORDER BY {} LIMIT ? OFFSET ?",
            Self::library_from(scope),
            predicate,
            filter.order_sql(),
        );
        args.push(Value::Integer(limit));
        args.push(Value::Integer(offset));
        let mut stmt = self
            .conn
            .prepare_cached(&sql)
            .map_err(VaultError::catalog)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args), map_library_row)
            .map_err(VaultError::catalog)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(VaultError::catalog)
    }

    pub fn favorite(&self, item: &MediaItem) -> Result<bool> {
        self.check_unlocked()?;
        self.conn
            .query_row(
                "SELECT favorite FROM media_state WHERE channel=?1 AND id=?2 AND revision=?3",
                params![item.channel, item.id, item.revision],
                |row| row.get::<_, bool>(0),
            )
            .optional()
            .map(|flag| flag.unwrap_or(false))
            .map_err(VaultError::catalog)
    }

    pub fn set_favorite(&self, item: &MediaItem, favorite: bool) -> Result<()> {
        self.check_unlocked()?;
        self.conn.execute(
            "INSERT INTO media_state(channel,id,revision,favorite,updated)
             SELECT channel,id,revision,?4,?5 FROM media WHERE channel=?1 AND id=?2 AND revision=?3
             ON CONFLICT(channel,id) DO UPDATE SET revision=excluded.revision, favorite=excluded.favorite,
                 position_ms=CASE WHEN media_state.revision=excluded.revision THEN media_state.position_ms ELSE 0 END,
                 updated=excluded.updated",
            params![item.channel, item.id, item.revision, favorite, now_ms()],
        ).map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn playback_position(&self, item: &MediaItem) -> Result<Option<u64>> {
        self.check_unlocked()?;
        let row = self
            .conn
            .query_row(
                "SELECT position_ms, duration_ms, completed FROM media_state
                 WHERE channel=?1 AND id=?2 AND revision=?3",
                params![item.channel, item.id, item.revision],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as u64,
                        row.get::<_, i64>(1)?.max(0) as u64,
                        row.get::<_, i64>(2)? != 0,
                    ))
                },
            )
            .optional()
            .map_err(VaultError::catalog)?;
        Ok(row.and_then(|(position, duration, completed)| {
            let duration = if duration > 0 {
                duration
            } else {
                u64::from(item.duration).saturating_mul(1000)
            };
            let resume = if duration > 0 {
                playback_resume(position, duration, completed)
            } else if completed {
                0
            } else {
                position
            };
            (resume > 0).then_some(resume)
        }))
    }

    pub fn save_playback_position(&self, item: &MediaItem, position: Option<u64>) -> Result<()> {
        self.check_unlocked()?;
        self.conn.execute(
            "INSERT INTO media_state(channel,id,revision,position_ms,updated)
             SELECT channel,id,revision,?4,?5 FROM media WHERE channel=?1 AND id=?2 AND revision=?3
             ON CONFLICT(channel,id) DO UPDATE SET revision=excluded.revision, position_ms=excluded.position_ms,
                 favorite=CASE WHEN media_state.revision=excluded.revision THEN media_state.favorite ELSE 0 END,
                 updated=excluded.updated",
            params![item.channel, item.id, item.revision, position.unwrap_or(0).min(i64::MAX as u64) as i64, now_ms()],
        ).map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn save_playback(
        &self,
        item: &MediaItem,
        position_ms: u64,
        duration_ms: u64,
        completed: bool,
    ) -> Result<()> {
        self.check_unlocked()?;
        let stored = if completed {
            0
        } else {
            crate::library_filter::playback_checkpoint(position_ms, duration_ms)
        };
        self.conn
            .execute(
                "INSERT INTO media_state(channel,id,revision,position_ms,duration_ms,completed,updated)
                 SELECT channel,id,revision,?4,?5,?6,?7 FROM media WHERE channel=?1 AND id=?2 AND revision=?3
                 ON CONFLICT(channel,id) DO UPDATE SET revision=excluded.revision,
                     position_ms=excluded.position_ms, duration_ms=excluded.duration_ms,
                     completed=excluded.completed,
                     favorite=CASE WHEN media_state.revision=excluded.revision THEN media_state.favorite ELSE 0 END,
                     viewed=CASE WHEN media_state.revision=excluded.revision THEN media_state.viewed ELSE 0 END,
                     opened_at=CASE WHEN media_state.revision=excluded.revision THEN media_state.opened_at ELSE 0 END,
                     archived=CASE WHEN media_state.revision=excluded.revision THEN media_state.archived ELSE 0 END,
                     later=CASE WHEN media_state.revision=excluded.revision THEN media_state.later ELSE 0 END,
                     updated=excluded.updated",
                params![
                    item.channel,
                    item.id,
                    item.revision,
                    stored.min(i64::MAX as u64) as i64,
                    duration_ms.min(i64::MAX as u64) as i64,
                    completed as i64,
                    now_ms()
                ],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn mark_opened(&self, item: &MediaItem) -> Result<()> {
        self.check_unlocked()?;
        self.conn
            .execute(
                "INSERT INTO media_state(channel,id,revision,opened_at,updated)
                 SELECT channel,id,revision,?4,?4 FROM media WHERE channel=?1 AND id=?2 AND revision=?3
                 ON CONFLICT(channel,id) DO UPDATE SET revision=excluded.revision,
                     opened_at=excluded.opened_at,
                     viewed=CASE WHEN media_state.revision=excluded.revision THEN media_state.viewed ELSE 0 END,
                     favorite=CASE WHEN media_state.revision=excluded.revision THEN media_state.favorite ELSE 0 END,
                     updated=excluded.updated",
                params![item.channel, item.id, item.revision, now_ms()],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn mark_viewed(&self, item: &MediaItem, viewed: bool) -> Result<()> {
        self.check_unlocked()?;
        if viewed && !item.is_video() {
            return Ok(());
        }
        self.conn
            .execute(
                "INSERT INTO media_state(channel,id,revision,viewed,updated)
                 SELECT channel,id,revision,?4,?5 FROM media WHERE channel=?1 AND id=?2 AND revision=?3
                 ON CONFLICT(channel,id) DO UPDATE SET revision=excluded.revision, viewed=excluded.viewed,
                     favorite=CASE WHEN media_state.revision=excluded.revision THEN media_state.favorite ELSE 0 END,
                     updated=excluded.updated",
                params![item.channel, item.id, item.revision, viewed as i64, now_ms()],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn set_archived(&self, item: &MediaItem, archived: bool) -> Result<()> {
        self.check_unlocked()?;
        self.conn
            .execute(
                "INSERT INTO media_state(channel,id,revision,archived,updated)
                 SELECT channel,id,revision,?4,?5 FROM media WHERE channel=?1 AND id=?2 AND revision=?3
                 ON CONFLICT(channel,id) DO UPDATE SET revision=excluded.revision, archived=excluded.archived,
                     favorite=CASE WHEN media_state.revision=excluded.revision THEN media_state.favorite ELSE 0 END,
                     updated=excluded.updated",
                params![
                    item.channel,
                    item.id,
                    item.revision,
                    archived as i64,
                    now_ms()
                ],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn set_later(&self, item: &MediaItem, later: bool) -> Result<()> {
        self.check_unlocked()?;
        self.conn
            .execute(
                "INSERT INTO media_state(channel,id,revision,later,updated)
                 SELECT channel,id,revision,?4,?5 FROM media WHERE channel=?1 AND id=?2 AND revision=?3
                 ON CONFLICT(channel,id) DO UPDATE SET revision=excluded.revision, later=excluded.later,
                     favorite=CASE WHEN media_state.revision=excluded.revision THEN media_state.favorite ELSE 0 END,
                     updated=excluded.updated",
                params![item.channel, item.id, item.revision, later as i64, now_ms()],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub fn library_row(&self, item: &MediaItem) -> Result<Option<LibraryRow>> {
        self.check_unlocked()?;
        self.conn
            .query_row(
                "SELECT m.id,m.channel,m.name,m.mime,m.size,m.date,m.width,m.height,m.duration,m.revision,m.content_key,
                        COALESCE(s.viewed,0), COALESCE(s.favorite,0), COALESCE(s.later,0),
                        COALESCE(s.archived,0), COALESCE(s.opened_at,0),
                        COALESCE(s.position_ms,0), COALESCE(s.duration_ms,0), COALESCE(s.completed,0)
                 FROM media m
                 LEFT JOIN media_state s ON s.channel=m.channel AND s.id=m.id AND s.revision=m.revision
                 WHERE m.channel=?1 AND m.id=?2 AND m.revision=?3",
                params![item.channel, item.id, item.revision],
                map_library_row,
            )
            .optional()
            .map_err(VaultError::catalog)
    }

    /// The display identity is stored locally and checked before using an existing library.
    pub fn verify_tato_account(&self, account: &str) -> Result<()> {
        self.check_unlocked()?;
        match self.setting("tato_account")? {
            Some(current) if !account.is_empty() && current == account => Ok(()),
            Some(_) => Err(VaultError::Catalog(
                "Tato account differs from the account bound to this library".into(),
            )),
            None => Err(VaultError::Catalog(
                "This Tato library has no verified account".into(),
            )),
        }
    }

    pub fn bind_tato_account(&self, account: &str) -> Result<()> {
        self.check_unlocked()?;
        if self.source == Some(SourceKind::Local) || account.is_empty() {
            return Err(VaultError::Catalog(
                "Cannot bind a Tato account to this library".into(),
            ));
        }
        self.conn
            .execute(
                "INSERT INTO local_settings(name,value)
             SELECT 'tato_account', ?1
             WHERE NOT EXISTS(SELECT 1 FROM channels WHERE remote_key<>'local')
               AND NOT EXISTS(SELECT 1 FROM media WHERE revision<>'' OR content_key NOT LIKE 'import-%')
             ON CONFLICT(name) DO NOTHING",
                [account],
            )
            .map_err(VaultError::catalog)?;
        self.verify_tato_account(account)
    }

    /// Ensure a channel exists for an IPC remote key; returns the integer catalog id.
    pub fn ensure_channel(&self, remote_key: &str, title: &str) -> Result<i64> {
        self.check_unlocked()?;
        if remote_key.is_empty() {
            return Err(VaultError::Catalog("remote_key required".into()));
        }
        self.conn
            .query_row(
                "INSERT INTO channels(title,remote_key) VALUES (?2,?1)
             ON CONFLICT(remote_key) WHERE remote_key<>'' DO UPDATE SET title=excluded.title
             RETURNING id",
                params![remote_key, title],
                |row| row.get(0),
            )
            .map_err(VaultError::catalog)
    }

    pub(crate) fn insert_local_media(&self, item: &MediaItem) -> Result<i64> {
        self.check_unlocked()?;
        self.conn
            .query_row(
                "INSERT INTO media(id,channel,name,mime,size,date,revision,content_key,offline)
             SELECT COALESCE(MAX(id),0)+1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, 1
             FROM media WHERE channel=?1 RETURNING id",
                params![
                    item.channel,
                    item.name,
                    item.mime,
                    item.size as i64,
                    item.date,
                    item.revision,
                    item.content_key
                ],
                |row| row.get(0),
            )
            .map_err(VaultError::catalog)
    }

    /// Copy the original desktop import rows once. Ciphertext remains readable
    /// from its original path so activating the new scope doesn't rewrite albums.
    pub(crate) fn migrate_legacy_local(&self, legacy: &Self) -> Result<()> {
        self.check_unlocked()?;
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
            .map_err(VaultError::catalog)?;
        let done = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM local_settings WHERE name='legacy_local_migrated')",
                [],
                |row| row.get::<_, bool>(0),
            )
            .map_err(VaultError::catalog)?;
        if !done {
            let mut stmt = legacy.conn.prepare(
                "SELECT id,channel,name,mime,size,date,width,height,duration,revision,content_key
                 FROM media WHERE revision='' AND content_key LIKE 'import-%' ORDER BY channel,id",
            ).map_err(VaultError::catalog)?;
            let items = stmt
                .query_map([], map_media_row)
                .map_err(VaultError::catalog)?;
            for item in items {
                let item = item.map_err(VaultError::catalog)?;
                tx.execute(
                    "INSERT OR IGNORE INTO channels(id,title,remote_key) VALUES (?1,'On this device',?2)",
                    params![item.channel, format!("local-legacy-{}", item.channel)],
                ).map_err(VaultError::catalog)?;
                let mime = local_mime(&item.name).unwrap_or("application/octet-stream");
                tx.execute(
                    "INSERT OR IGNORE INTO media(id,channel,name,mime,size,date,revision,content_key,offline)
                     VALUES (?1,?2,?3,?4,?5,?6,'',?7,1)",
                    params![item.id,item.channel,item.name,mime,item.size as i64,item.date,item.content_key],
                ).map_err(VaultError::catalog)?;
            }
            tx.execute(
                "INSERT INTO local_settings(name,value) VALUES ('legacy_local_migrated','1')",
                [],
            )
            .map_err(VaultError::catalog)?;
        }
        tx.commit().map_err(VaultError::catalog)
    }

    pub fn channel_id_for_remote(&self, remote_key: &str) -> Result<Option<i64>> {
        self.check_unlocked()?;
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM channels WHERE remote_key=?1 LIMIT 1")
            .map_err(VaultError::catalog)?;
        let mut rows = stmt
            .query(params![remote_key])
            .map_err(VaultError::catalog)?;
        match rows.next().map_err(VaultError::catalog)? {
            Some(row) => Ok(Some(row.get(0).map_err(VaultError::catalog)?)),
            None => Ok(None),
        }
    }

    pub fn upsert_media(&self, item: &MediaItem) -> Result<()> {
        self.check_unlocked()?;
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
                   offline=CASE WHEN media.revision=excluded.revision THEN media.offline ELSE 0 END,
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
        let next_id = next.unwrap_or(-1);
        if next_id == 0 || (scan.cursor > 0 && next_id >= scan.cursor) {
            return Err(VaultError::Catalog(
                "catalogue cursor did not advance; sync again".into(),
            ));
        }
        let done = next_id < 0 || (scan.incremental && scan.floor > 0 && next_id <= scan.floor);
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
        let mut stmt = self
            .conn
            .prepare("SELECT offline FROM media WHERE channel=?1 AND id=?2 AND revision=?3")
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
        const LIMIT: i64 = 1000;
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
            .map_err(VaultError::catalog)?;
        let total: i64 = self.download_count()?;
        let mut current = Vec::new();
        let mut selected_ids = std::collections::HashSet::new();
        let mut added_new = 0i64;
        for selected in items {
            if selected_ids.contains(&(selected.channel, selected.id)) {
                continue;
            }
            let Some(item) = self.get_media(selected.channel, selected.id)? else {
                continue;
            };
            if item.revision != selected.revision || self.is_offline(&item)? {
                continue;
            }
            if self.get_download(item.channel, item.id)?.is_none() {
                added_new += 1;
            }
            selected_ids.insert((item.channel, item.id));
            current.push(item);
        }
        if total + added_new > LIMIT {
            return Err(VaultError::Catalog(format!(
                "download queue full (limit {LIMIT})"
            )));
        }
        let mut now = enqueue_now_ms();
        for item in &current {
            tx.execute(
                "INSERT INTO downloads(channel, id, added, revision, status, progress, error)
                     VALUES (?1, ?2, ?3, ?4, 'queued', 0, '')
                     ON CONFLICT(channel, id) DO UPDATE SET
                       status=CASE WHEN downloads.status='running' THEN 'running' ELSE 'queued' END,
                       error=''",
                params![item.channel, item.id, now, item.revision],
            )
            .map_err(VaultError::catalog)?;
            now += 1;
        }
        self.check_unlocked()?;
        tx.commit().map_err(VaultError::catalog)?;
        Ok(current.len())
    }

    pub fn get_download(&self, channel: i64, id: i64) -> Result<Option<DownloadRow>> {
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
        let placeholders = from.iter().map(|_| "?").collect::<Vec<_>>().join(",");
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
        self.conn
            .execute(
                "DELETE FROM downloads WHERE channel=?1 AND id=?2",
                params![channel, id],
            )
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    pub(crate) fn finish_download(&self, item: &MediaItem, added: i64) -> Result<bool> {
        self.check_unlocked()?;
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
            .map_err(VaultError::catalog)?;
        let updated = tx
            .execute(
                "UPDATE media SET offline=1 WHERE channel=?1 AND id=?2 AND revision=?3
             AND EXISTS(SELECT 1 FROM downloads WHERE channel=?1 AND id=?2 AND revision=?3
                        AND added=?4 AND status='running' AND progress>=media.size)",
                params![item.channel, item.id, item.revision, added],
            )
            .map_err(VaultError::catalog)?;
        if updated == 0 {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM downloads WHERE channel=?1 AND id=?2 AND revision=?3 AND added=?4",
            params![item.channel, item.id, item.revision, added],
        )
        .map_err(VaultError::catalog)?;
        self.check_unlocked()?;
        tx.commit().map_err(VaultError::catalog)?;
        Ok(true)
    }

    pub fn clear_downloads(&self) -> Result<()> {
        self.check_unlocked()?;
        self.conn
            .execute("DELETE FROM downloads", [])
            .map_err(VaultError::catalog)?;
        Ok(())
    }

    /// Move one row to the front of the priority order (Android `prioritizeDownload`).
    pub fn prioritize_download(&self, channel: i64, id: i64) -> Result<bool> {
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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
        self.check_unlocked()?;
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

fn map_library_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryRow> {
    let item = map_media_row(row)?;
    let duration_ms = row.get::<_, i64>(17)?.max(0) as u64;
    let duration_ms = if duration_ms > 0 {
        duration_ms
    } else {
        u64::from(item.duration).saturating_mul(1000)
    };
    Ok(LibraryRow {
        viewed: row.get::<_, i64>(11)? != 0,
        favorite: row.get::<_, i64>(12)? != 0,
        later: row.get::<_, i64>(13)? != 0,
        archived: row.get::<_, i64>(14)? != 0,
        opened: row.get::<_, i64>(15)? > 0,
        position_ms: row.get::<_, i64>(16)?.max(0) as u64,
        duration_ms,
        completed: row.get::<_, i64>(18)? != 0,
        item,
    })
}

fn map_media_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MediaItem> {
    Ok(MediaItem {
        id: row.get(0)?,
        channel: row.get(1)?,
        name: row.get(2)?,
        mime: row.get(3)?,
        size: row.get::<_, i64>(4)?.max(0) as u64,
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
    Ok(())
}

#[cfg(test)]
mod parity_tests {
    use super::*;

    fn temporary_catalog() -> Catalog {
        let conn = Connection::open_in_memory().unwrap();
        let catalog = Catalog {
            conn,
            source: Some(SourceKind::Tato),
            revoked: None,
        };
        catalog
            .conn
            .create_scalar_function(
                "gallery_contains",
                2,
                FunctionFlags::SQLITE_DETERMINISTIC,
                |ctx| {
                    let value = ctx.get::<String>(0)?;
                    let query = ctx.get::<String>(1)?;
                    Ok(value.to_lowercase().contains(&query))
                },
            )
            .unwrap();
        catalog.migrate().unwrap();
        catalog
    }

    #[test]
    fn catalogue_pages_filter_before_limit_and_preserve_revision_state() {
        let catalog = temporary_catalog();
        catalog.bind_tato_account("account-a").unwrap();
        let channel = catalog.ensure_channel("tato9", "Channel 9").unwrap();
        let mut sought = MediaItem {
            id: 1,
            channel,
            name: "VÍDEO Único.mp4".into(),
            mime: "video/mp4".into(),
            size: 128,
            date: 1,
            width: 320,
            height: 240,
            duration: 8,
            revision: "revision-1".into(),
            content_key: String::new(),
        };
        catalog.upsert_media(&sought).unwrap();
        let latest_image = MediaItem {
            id: 2,
            name: "other.jpg".into(),
            mime: "image/jpeg".into(),
            date: 2,
            ..sought.clone()
        };
        catalog.upsert_media(&latest_image).unwrap();
        assert_eq!(
            catalog.count_media(MediaScope::Library, "", false).unwrap(),
            2
        );
        assert_eq!(
            catalog
                .query_media(MediaScope::Library, "", false, 1, 0)
                .unwrap(),
            vec![latest_image]
        );
        assert_eq!(
            catalog
                .query_media(MediaScope::Library, " VÍDEO úNICO ", true, 1, 0)
                .unwrap(),
            vec![sought.clone()]
        );
        assert_eq!(
            catalog
                .media_position(MediaScope::Library, "", false, channel, 1)
                .unwrap(),
            Some(1)
        );
        assert_eq!(
            catalog
                .media_position(MediaScope::Library, "", true, channel, 1)
                .unwrap(),
            Some(0)
        );

        catalog.set_favorite(&sought, true).unwrap();
        catalog.save_playback_position(&sought, Some(1500)).unwrap();
        catalog.set_offline(&sought, true).unwrap();
        assert_eq!(
            catalog
                .query_media(MediaScope::Saved, "", false, 5, 0)
                .unwrap(),
            vec![sought.clone()]
        );
        // Resume starts only after 3 s, matching Android PlaybackProgress.
        assert_eq!(catalog.playback_position(&sought).unwrap(), None);
        catalog.save_playback_position(&sought, Some(4000)).unwrap();
        assert_eq!(catalog.playback_position(&sought).unwrap(), Some(4000));
        let stale = sought.clone();
        sought.revision = "revision-2".into();
        catalog.upsert_media(&sought).unwrap();
        catalog.set_favorite(&stale, true).unwrap();
        assert!(!catalog.favorite(&sought).unwrap());
        assert!(!catalog.is_offline(&sought).unwrap());
        assert_eq!(catalog.playback_position(&sought).unwrap(), None);
        assert_eq!(catalog.offline_count().unwrap(), 0);
        assert_eq!(catalog.favorite_count().unwrap(), 0);
    }

    #[test]
    fn library_filters_viewed_and_progress_use_synthetic_rows() {
        let catalog = temporary_catalog();
        catalog.bind_tato_account("account-a").unwrap();
        let channel = catalog.ensure_channel("tato9", "Channel 9").unwrap();
        let video = MediaItem {
            id: 1,
            channel,
            name: "clip.mp4".into(),
            mime: "video/mp4".into(),
            size: 2_000_000,
            date: 1_700_000_000,
            width: 1920,
            height: 1080,
            duration: 60,
            revision: "r1".into(),
            content_key: "aa".into(),
        };
        let image = MediaItem {
            id: 2,
            name: "still.jpg".into(),
            mime: "image/jpeg".into(),
            size: 40_000,
            date: 1_700_000_100,
            width: 800,
            height: 1200,
            duration: 0,
            content_key: "bb".into(),
            ..video.clone()
        };
        let twin = MediaItem {
            id: 3,
            name: "twin.jpg".into(),
            content_key: "bb".into(),
            date: 1_700_000_200,
            ..image.clone()
        };
        catalog.upsert_media(&video).unwrap();
        catalog.upsert_media(&image).unwrap();
        catalog.upsert_media(&twin).unwrap();

        let mut images = LibraryFilter::default();
        images.type_filter = 1;
        assert_eq!(
            catalog.count_library(MediaScope::Library, &images).unwrap(),
            2
        );

        catalog.mark_opened(&image).unwrap();
        catalog.mark_viewed(&video, true).unwrap();
        catalog
            .save_playback(&video, 15_000, 60_000, false)
            .unwrap();
        let mut watched = LibraryFilter::default();
        watched.watched = 2;
        let rows = catalog
            .query_library(MediaScope::Library, &watched, 10, 0)
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].viewed);
        assert!(rows[0].in_progress());
        assert_eq!(rows[0].progress_percent(), 25);

        let mut dupes = LibraryFilter::default();
        dupes.duplicates = true;
        assert_eq!(
            catalog.count_library(MediaScope::Library, &dupes).unwrap(),
            2
        );

        catalog.set_archived(&twin, true).unwrap();
        assert_eq!(
            catalog
                .count_library(MediaScope::Library, &LibraryFilter::default())
                .unwrap(),
            2
        );

        let mut by_name = LibraryFilter::default();
        by_name.sort = 5;
        let names: Vec<_> = catalog
            .query_library(MediaScope::Library, &by_name, 10, 0)
            .unwrap()
            .into_iter()
            .map(|row| row.item.name)
            .collect();
        assert_eq!(names, vec!["clip.mp4".to_string(), "still.jpg".to_string()]);
        assert_eq!(
            catalog
                .library_position(MediaScope::Library, &by_name, channel, 2)
                .unwrap(),
            Some(1)
        );
    }

    #[test]
    fn catalogue_binding_rejects_switches_and_unverified_legacy_channels() {
        let catalog = temporary_catalog();
        catalog.bind_tato_account("account-a").unwrap();
        assert!(catalog.bind_tato_account("account-b").is_err());
        assert!(catalog.verify_tato_account("account-a").is_ok());

        let no_identity = temporary_catalog();
        no_identity.ensure_channel("tato9", "Channel 9").unwrap();
        assert!(no_identity.bind_tato_account("account-a").is_err());
    }
}
