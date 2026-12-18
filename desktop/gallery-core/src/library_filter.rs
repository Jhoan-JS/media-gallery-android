//! Android Lite library filters, sort, viewed marks, and playback progress.

use serde::{Deserialize, Serialize};

use crate::error::{Result, VaultError};
use crate::media::MediaItem;

/// Metadata-only library query, matching Android `MediaFilter` / `MediaFilterDialog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryFilter {
    pub query: String,
    /// 0 all, 1 images, 2 videos.
    pub type_filter: i32,
    /// 0 all, 1 saved offline, 2 not saved.
    pub availability: i32,
    /// 0 all, 1 unwatched videos, 2 watched videos.
    pub watched: i32,
    /// 0 newest, 1 oldest, 2 largest, 3 smallest, 4 longest, 5 name A–Z, 6 last opened.
    pub sort: i32,
    /// 0 any, 1 landscape, 2 portrait, 3 square.
    pub shape: i32,
    /// 0 any, 1 JPEG … 7 MKV (Android `MediaFilter.mime()`).
    pub format: i32,
    /// 0 library, 1 archived only, 2 include archived.
    pub archive: i32,
    pub duplicates: bool,
    pub from: i64,
    pub until: i64,
    pub min_bytes: i64,
    pub max_bytes: i64,
    pub min_seconds: i64,
    pub max_seconds: i64,
}

impl Default for LibraryFilter {
    fn default() -> Self {
        Self {
            query: String::new(),
            type_filter: 0,
            availability: 0,
            watched: 0,
            sort: 0,
            shape: 0,
            format: 0,
            archive: 0,
            duplicates: false,
            from: 0,
            until: 0,
            min_bytes: 0,
            max_bytes: 0,
            min_seconds: 0,
            max_seconds: 0,
        }
    }
}

impl LibraryFilter {
    pub fn from_legacy(query: impl Into<String>, videos_only: bool) -> Self {
        let mut filter = Self::default();
        filter.query = query.into();
        if videos_only {
            filter.type_filter = 2;
        }
        filter
    }

    pub fn videos_only(&self) -> bool {
        self.type_filter == 2
    }

    pub fn with_query(&self, query: impl Into<String>) -> Self {
        let mut next = self.clone();
        next.query = query.into();
        next
    }

    pub fn mime(&self) -> &'static str {
        match self.format {
            1 => "image/jpeg",
            2 => "image/png",
            3 => "image/webp",
            4 => "image/gif",
            5 => "video/mp4",
            6 => "video/webm",
            7 => "video/x-matroska",
            _ => "",
        }
    }

    pub fn active_count(&self) -> i32 {
        (self.type_filter > 0) as i32
            + (self.availability > 0) as i32
            + (self.watched > 0) as i32
            + self.duplicates as i32
            + (self.from > 0 || self.until > 0) as i32
            + (self.min_bytes > 0 || self.max_bytes > 0) as i32
            + (self.min_seconds > 0 || self.max_seconds > 0) as i32
            + (self.shape > 0) as i32
            + (self.format > 0) as i32
            + (self.archive > 0) as i32
            + (self.sort > 0) as i32
    }

    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
            self.type_filter,
            self.availability,
            self.watched,
            self.sort,
            self.shape,
            self.format,
            self.archive,
            self.duplicates,
            self.from,
            self.until,
            self.min_bytes,
            self.max_bytes,
            self.min_seconds,
            self.max_seconds,
            self.query.len(),
            self.query
        )
    }

    pub fn check(&self) -> Result<()> {
        if self.query.len() > 16_384
            || !(0..=2).contains(&self.type_filter)
            || !(0..=2).contains(&self.availability)
            || !(0..=2).contains(&self.watched)
            || !(0..=6).contains(&self.sort)
            || !(0..=3).contains(&self.shape)
            || !(0..=7).contains(&self.format)
            || !(0..=2).contains(&self.archive)
            || self.from < 0
            || self.until < 0
            || (self.from > 0 && self.until > 0 && self.until <= self.from)
            || self.min_bytes < 0
            || self.max_bytes < 0
            || (self.max_bytes > 0 && self.min_bytes > self.max_bytes)
            || self.min_seconds < 0
            || self.max_seconds < 0
            || (self.max_seconds > 0 && self.min_seconds > self.max_seconds)
        {
            return Err(VaultError::Catalog("Review the ranges and filters".into()));
        }
        let image_format = self.format > 0 && self.format <= 4;
        let video_format = self.format >= 5;
        if (self.type_filter == 1 && video_format) || (self.type_filter == 2 && image_format) {
            return Err(VaultError::Catalog(
                "File type and format do not match".into(),
            ));
        }
        if self.type_filter == 1 && self.watched > 0 {
            return Err(VaultError::Catalog("Watch status applies to videos".into()));
        }
        if self.type_filter == 1 && (self.min_seconds > 0 || self.max_seconds > 0) {
            return Err(VaultError::Catalog("Duration applies to videos".into()));
        }
        Ok(())
    }

    pub fn order_sql(&self) -> String {
        let (primary, ascending) = match self.sort {
            1 => ("m.date", true),
            2 => ("m.size", false),
            3 => ("m.size", true),
            4 => ("m.duration", false),
            5 => ("m.name COLLATE NOCASE", true),
            6 => ("COALESCE(s.opened_at,0)", false),
            _ => ("m.date", false),
        };
        let mut order = format!("{primary} {}", if ascending { "ASC" } else { "DESC" });
        if primary != "m.date" {
            order.push_str(", m.date DESC");
        }
        if self.sort == 1 {
            order.push_str(", m.id ASC, m.channel ASC");
        } else {
            order.push_str(", m.id DESC, m.channel ASC");
        }
        order
    }
}

/// Per-tile state loaded with a library page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRow {
    pub item: MediaItem,
    pub viewed: bool,
    pub favorite: bool,
    pub later: bool,
    pub archived: bool,
    pub opened: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub completed: bool,
}

impl LibraryRow {
    pub fn cache_key(&self) -> String {
        self.item.cache_key()
    }

    /// Android tile bar: video with a resume point that is not completed.
    pub fn in_progress(&self) -> bool {
        self.item.is_video() && self.position_ms > 0 && self.duration_ms > 0 && !self.completed
    }

    pub fn progress_percent(&self) -> u8 {
        if !self.in_progress() {
            return 0;
        }
        ((100 * self.position_ms) / self.duration_ms).min(100) as u8
    }

    /// Android shows the watched mark on videos; images use the opened mark.
    pub fn show_viewed_mark(&self) -> bool {
        if self.item.is_video() {
            self.viewed
        } else {
            self.opened
        }
    }
}

/// Android `PlaybackProgress`.
pub fn playback_checkpoint(position_ms: u64, duration_ms: u64) -> u64 {
    if duration_ms == 0
        || position_ms < 3_000
        || duration_ms.saturating_sub(position_ms) <= 2_000
        || position_ms.saturating_mul(100) >= duration_ms.saturating_mul(95)
    {
        0
    } else {
        position_ms
    }
}

pub fn playback_resume(position_ms: u64, duration_ms: u64, completed: bool) -> u64 {
    if completed {
        0
    } else {
        playback_checkpoint(position_ms, duration_ms)
    }
}

/// Android `PlaybackWatch`: count advancing playback, not open/seek/pause time.
#[derive(Debug, Clone)]
pub struct PlaybackWatch {
    played_ms: u64,
    last_elapsed_ms: Option<u64>,
    last_position_ms: u64,
    duration_ms: u64,
}

impl Default for PlaybackWatch {
    fn default() -> Self {
        Self {
            played_ms: 0,
            last_elapsed_ms: None,
            last_position_ms: 0,
            duration_ms: 0,
        }
    }
}

impl PlaybackWatch {
    pub fn duration(&mut self, milliseconds: u64) {
        self.duration_ms = milliseconds;
    }

    pub fn reset_sample(&mut self) {
        self.last_elapsed_ms = None;
    }

    pub fn sample(&mut self, elapsed_ms: u64, position_ms: u64, playing: bool) -> bool {
        self.sample_rate(elapsed_ms, position_ms, playing, 1.0)
    }

    pub fn sample_rate(
        &mut self,
        elapsed_ms: u64,
        position_ms: u64,
        playing: bool,
        rate: f32,
    ) -> bool {
        let rate = if rate.is_finite() && rate > 0.0 {
            rate.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let threshold = (self.duration_ms as f32 * 0.9 / rate).max(1.0).min(5_000.0) as u64;
        let wall = self
            .last_elapsed_ms
            .map(|last| elapsed_ms.saturating_sub(last))
            .unwrap_or(0);
        let advance = position_ms.saturating_sub(self.last_position_ms);
        if playing && wall > 0 && advance > 0 && (advance as f32) <= wall as f32 * rate + 500.0 {
            let credited = wall.min(((advance as f32) / rate).ceil() as u64);
            self.played_ms = self.played_ms.saturating_add(credited);
        }
        self.last_elapsed_ms = Some(elapsed_ms);
        self.last_position_ms = position_ms;
        self.played_ms >= threshold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_filter_rejects_image_watch_and_inverted_ranges() {
        let mut filter = LibraryFilter::default();
        filter.type_filter = 1;
        filter.watched = 1;
        assert!(filter.check().is_err());
        filter.watched = 0;
        filter.from = 20;
        filter.until = 10;
        assert!(filter.check().is_err());
        filter.until = 30;
        assert!(filter.check().is_ok());
    }

    #[test]
    fn playback_resume_matches_android_thresholds() {
        assert_eq!(playback_checkpoint(2_000, 60_000), 0);
        assert_eq!(playback_checkpoint(10_000, 60_000), 10_000);
        assert_eq!(playback_checkpoint(59_000, 60_000), 0);
        assert_eq!(playback_resume(10_000, 60_000, true), 0);
    }

    #[test]
    fn viewed_requires_advancing_playback() {
        let mut watch = PlaybackWatch::default();
        watch.duration(60_000);
        assert!(!watch.sample(0, 0, true));
        assert!(!watch.sample(1_000, 0, true));
        assert!(!watch.sample(2_000, 1_000, true));
        assert!(!watch.sample(4_000, 3_000, true));
        assert!(watch.sample(7_000, 6_000, true));
    }

    #[test]
    fn progress_bar_hides_when_completed_or_unstarted() {
        let item = MediaItem {
            id: 1,
            channel: 1,
            name: "clip.mp4".into(),
            mime: "video/mp4".into(),
            size: 10,
            date: 1,
            width: 16,
            height: 9,
            duration: 60,
            revision: "r".into(),
            content_key: String::new(),
        };
        let mut row = LibraryRow {
            item,
            viewed: false,
            favorite: false,
            later: false,
            archived: false,
            opened: false,
            position_ms: 15_000,
            duration_ms: 60_000,
            completed: false,
        };
        assert!(row.in_progress());
        assert_eq!(row.progress_percent(), 25);
        row.completed = true;
        assert!(!row.in_progress());
    }
}
