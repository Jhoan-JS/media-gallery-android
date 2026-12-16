//! Independent local viewport / search state for the PC shell.
//!
//! Not synced with the phone. Scroll and search are restored from the encrypted
//! catalog under `desktop:` keys when a vault session is open.

use std::collections::HashMap;

use gallery_core::{query_key_for, Destination, SourceKind, VaultSession};

/// In-memory view state for one destination on this PC.
#[derive(Debug, Clone, Default)]
pub struct DestinationView {
    pub search: String,
    /// Stub filter: videos-only toggle (UI only until catalog filter lands).
    pub videos_only: bool,
    pub scroll_offset: f32,
    pub anchor_channel: i64,
    pub anchor_id: i64,
    pub list_position: i64,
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

    /// Load saved scroll stubs from the vault catalog into memory.
    pub fn hydrate_from_session(&mut self, source: SourceKind, session: &VaultSession) {
        for dest in Destination::ALL {
            let key = query_key_for(source.key(), dest_slug(dest), "");
            if let Ok(Some(vp)) = session.catalog().viewport(&key) {
                let slot = self.view_mut(source, dest);
                slot.list_position = vp.position;
                slot.scroll_offset = vp.top as f32;
                slot.anchor_channel = vp.channel;
                slot.anchor_id = vp.id;
            }
        }
    }

    /// Persist the active destination viewport into the catalog.
    pub fn persist(
        &self,
        source: SourceKind,
        dest: Destination,
        session: &VaultSession,
    ) -> gallery_core::Result<()> {
        let view = self.view(source, dest);
        let key = query_key_for(source.key(), dest_slug(dest), view.search.trim());
        session.catalog().save_viewport(
            &key,
            view.anchor_channel,
            view.anchor_id,
            view.list_position.max(0),
            view.scroll_offset as i64,
        )
    }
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
    fn views_are_independent_per_source() {
        let mut state = LocalViewports::default();
        state.view_mut(SourceKind::Local, Destination::Library).search = "cats".into();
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
