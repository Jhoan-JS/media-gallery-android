//! Independent local viewport / search state for the PC shell.
//!
//! Not synced with the phone. Scroll and search are restored from the encrypted
//! catalog under `desktop:` keys when a vault session is open.

use std::collections::HashMap;

use gallery_core::{query_key_for, Destination, LibraryFilter, SourceKind, VaultSession};

/// In-memory view state for one destination on this PC.
#[derive(Debug, Clone, Default)]
pub struct DestinationView {
    pub search: String,
    pub videos_only: bool,
    pub filter: LibraryFilter,
    pub scroll_offset: f32,
    pub anchor_offset: f32,
    pub anchor_channel: i64,
    pub anchor_id: i64,
    pub list_position: i64,
}

impl DestinationView {
    pub fn reset_position(&mut self) {
        self.scroll_offset = 0.;
        self.anchor_offset = 0.;
        self.anchor_channel = 0;
        self.anchor_id = 0;
        self.list_position = 0;
    }
}

/// Per-destination local state keyed by source (PC-only).
#[derive(Debug, Default)]
pub struct LocalViewports {
    by_source: HashMap<&'static str, HashMap<Destination, DestinationView>>,
}

impl LocalViewports {
    pub fn view_mut(&mut self, source: SourceKind, dest: Destination) -> &mut DestinationView {
        self.by_source
            .entry(source.key())
            .or_default()
            .entry(dest)
            .or_default()
    }

    pub fn view(&self, source: SourceKind, dest: Destination) -> DestinationView {
        self.by_source
            .get(source.key())
            .and_then(|m| m.get(&dest))
            .cloned()
            .unwrap_or_default()
    }

    /// Restore the filter and an anchor within its saved collection.
    pub fn hydrate_from_session(&mut self, source: SourceKind, session: &VaultSession) {
        for dest in Destination::ALL {
            let catalog = session.catalog();
            let slot = self.view_mut(source, dest);
            let search_key = format!("desktop:{}:{}:search", source.key(), dest_slug(dest));
            let filter_key = format!("desktop:{}:{}:videos", source.key(), dest_slug(dest));
            slot.search = catalog
                .setting(&search_key)
                .ok()
                .flatten()
                .unwrap_or_default();
            slot.videos_only = catalog.setting(&filter_key).ok().flatten().as_deref() == Some("1");
            let packed_key = format!(
                "desktop:{}:{}:library-filter",
                source.key(),
                dest_slug(dest)
            );
            slot.filter = catalog
                .setting(&packed_key)
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_else(|| LibraryFilter::from_legacy(&slot.search, slot.videos_only));
            slot.filter.query = slot.search.clone();
            if slot.videos_only {
                slot.filter.type_filter = 2;
            }
            let key = viewport_key(source, dest, slot);
            let search_legacy = query_key_for(source.key(), dest_slug(dest), slot.search.trim());
            let empty_legacy = query_key_for(source.key(), dest_slug(dest), "");
            let saved = catalog
                .viewport(&key)
                .ok()
                .flatten()
                .or_else(|| catalog.viewport(&search_legacy).ok().flatten())
                .or_else(|| catalog.viewport(&empty_legacy).ok().flatten());
            if let Some(vp) = saved {
                slot.list_position = vp.position;
                slot.anchor_channel = vp.channel;
                slot.anchor_id = vp.id;
                if vp.id > 0 {
                    slot.anchor_offset = vp.top as f32;
                } else {
                    slot.scroll_offset = vp.top as f32;
                }
            }
        }
    }

    pub fn persist(
        &self,
        source: SourceKind,
        dest: Destination,
        session: &VaultSession,
    ) -> gallery_core::Result<()> {
        let mut view = self.view(source, dest);
        view.filter.query = view.search.clone();
        if view.videos_only {
            view.filter.type_filter = 2;
        }
        let catalog = session.catalog();
        let search_key = format!("desktop:{}:{}:search", source.key(), dest_slug(dest));
        let filter_key = format!("desktop:{}:{}:videos", source.key(), dest_slug(dest));
        catalog.set_setting(&search_key, &view.search)?;
        catalog.set_setting(
            &filter_key,
            if view.filter.videos_only() || view.videos_only {
                "1"
            } else {
                "0"
            },
        )?;
        let packed_key = format!(
            "desktop:{}:{}:library-filter",
            source.key(),
            dest_slug(dest)
        );
        if let Ok(raw) = serde_json::to_string(&view.filter) {
            catalog.set_setting(&packed_key, &raw)?;
        }
        catalog.save_viewport(
            &viewport_key(source, dest, &view),
            view.anchor_channel,
            view.anchor_id,
            view.list_position.max(0),
            if view.anchor_id > 0 {
                view.anchor_offset
            } else {
                view.scroll_offset
            } as i64,
        )
    }
}

fn viewport_key(source: SourceKind, dest: Destination, view: &DestinationView) -> String {
    let mut filter = view.filter.clone();
    filter.query = view.search.clone();
    if view.videos_only {
        filter.type_filter = 2;
    }
    query_key_for(
        source.key(),
        dest_slug(dest),
        &format!("{}:{}", filter.key(), view.search.trim()),
    )
}

fn dest_slug(dest: Destination) -> &'static str {
    match dest {
        Destination::Library => "library",
        Destination::Saved => "saved",
        Destination::Downloads => "downloads",
        Destination::Sources => "sources",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_search_filter_and_anchor_after_reopen() {
        let root = std::env::temp_dir().join(format!(
            "gallery-viewport-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let session = VaultSession::create(&root, b"4242", None).unwrap();
        let mut saved = LocalViewports::default();
        let view = saved.view_mut(SourceKind::Tato, Destination::Library);
        view.search = "vídeo".into();
        view.videos_only = true;
        view.filter.type_filter = 2;
        view.anchor_channel = 2;
        view.anchor_id = 3;
        view.anchor_offset = 25.;
        view.list_position = 512;
        saved
            .persist(SourceKind::Tato, Destination::Library, &session)
            .unwrap();
        let mut reopened = LocalViewports::default();
        reopened.hydrate_from_session(SourceKind::Tato, &session);
        let view = reopened.view(SourceKind::Tato, Destination::Library);
        assert_eq!(view.search, "vídeo");
        assert!(view.videos_only);
        assert_eq!(view.filter.type_filter, 2);
        assert_eq!(
            (view.anchor_channel, view.anchor_id, view.list_position),
            (2, 3, 512)
        );
        assert_eq!(view.anchor_offset, 25.);
        drop(session);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn views_are_independent_per_source() {
        let mut state = LocalViewports::default();
        state
            .view_mut(SourceKind::Local, Destination::Library)
            .search = "cats".into();
        assert!(state
            .view(SourceKind::Tato, Destination::Library)
            .search
            .is_empty());
        assert_eq!(
            state.view(SourceKind::Local, Destination::Library).search,
            "cats"
        );
    }
}
