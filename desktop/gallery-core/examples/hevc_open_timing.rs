//! Live open→first-frame timing for msg-154 / msg-153 against the local vault.
//!
//! ```text
//! set GALLERY_PIN=******
//! cargo run -p gallery-core --example hevc_open_timing --release
//! ```
//!
//! Never prints the PIN. Uses vault hits only (no connector) so offline gallery
//! behavior is what we measure.

use std::env;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gallery_core::{
    drive_playback, open_source, MediaCache, MediaItem, RemoteBytes, VaultError, VaultSession,
    CHUNK_BYTES,
};

struct VaultOnly;

impl RemoteBytes for VaultOnly {
    fn max_range(&self) -> u32 {
        CHUNK_BYTES
    }
    fn thumbnail(&mut self, _item: &MediaItem) -> Result<Vec<u8>, VaultError> {
        Err(VaultError::Catalog("vault-only".into()))
    }
    fn chunk(&mut self, _item: &MediaItem, _index: u32) -> Result<Vec<u8>, VaultError> {
        Err(VaultError::Catalog("vault-only".into()))
    }
}

fn main() {
    let pin = env::var("GALLERY_PIN").expect("set GALLERY_PIN");
    let root = env::var_os("GALLERY_VAULT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"))
                .join("GalleryLite")
                .join("vault")
        });
    let session = VaultSession::unlock_with_pin(&root, pin.as_bytes()).expect("unlock");
    let catalog = session.catalog();
    let items = catalog.list_media(None, 500).expect("list");
    drop(pin);

    for want in [154i64, 153] {
        let Some(item) = items.iter().find(|m| m.id == want).cloned() else {
            println!("msg-{want}: missing from catalog");
            continue;
        };
        time_open(&session, &item);
    }
}

fn time_open(session: &VaultSession, item: &MediaItem) {
    let mut cache = MediaCache::new();
    let mut remote = VaultOnly;
    let mut cached = 0u32;
    for i in 0..item.chunks() {
        if cache.has_chunk(session, item, i) {
            cached += 1;
        }
    }
    println!(
        "{}: id={} mime={} size={} chunks={cached}/{}",
        item.name,
        item.id,
        item.mime,
        item.size,
        item.chunks()
    );

    let cancel = Arc::new(AtomicBool::new(false));
    let t0 = Instant::now();
    let result = drive_playback(
        session,
        &mut cache,
        &mut remote,
        item,
        Arc::clone(&cancel),
        true,
        |source| {
            let open_at = Instant::now();
            let mut player = open_source(source, Arc::clone(&cancel))?;
            let opened = open_at.elapsed();
            let duration_ms = player.duration_ms();
            let frame_at = Instant::now();
            let frame = player
                .next_frame()?
                .ok_or_else(|| VaultError::Catalog("no frame".into()))?;
            let first = frame_at.elapsed();
            let mut frames = 1u32;
            let mut last_pts = frame.pts_ms;
            let mut motion = false;
            let first_pixels = frame.image.pixels.clone();
            while frames < 24 {
                match player.next_frame()? {
                    Some(next) => {
                        if next.image.pixels != first_pixels {
                            motion = true;
                        }
                        last_pts = next.pts_ms;
                        frames += 1;
                    }
                    None => break,
                }
            }
            cancel.store(true, Ordering::Release);
            Ok::<_, VaultError>((
                opened,
                first,
                frame.image.width,
                frame.image.height,
                frame.pts_ms,
                duration_ms,
                frames,
                last_pts,
                motion,
            ))
        },
    );

    match result {
        Ok((opened, first, w, h, pts, duration_ms, frames, last_pts, motion)) => {
            let total = t0.elapsed();
            println!(
                "{}: {w}x{h} pts={pts}ms duration={duration_ms}ms frames={frames} last_pts={last_pts}ms motion={motion}",
                item.name
            );
            println!(
                "{}: open_demux={}ms first_frame={}ms wall={}ms",
                item.name,
                opened.as_millis(),
                first.as_millis(),
                total.as_millis()
            );
        }
        Err(err) => println!("{}: ERROR {err}", item.name),
    }
}
