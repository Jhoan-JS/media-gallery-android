use super::{connector_error, IpcRemote, SyncProgress, SyncSummary};
use crate::media_jobs::{fetch_remote_thumb_rgba, ThumbFetchMode};
use gallery_core::{
    catalog::MediaScope, MediaCache, MediaItem, Result as CoreResult, VaultSession,
};
use gallery_ipc::{
    fresh_challenge, Capabilities, ChannelInfo, ConnectorHandler, ConnectorServer, GalleryClient,
    Identity, InstallSecret, IpcError, MediaRow, PageResult, Request, Response, SmokeHandler,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

const PAGE_SIZE: usize = 50;
const VIEWPORT_SIZE: usize = 16;
const PAGE_DELAY: Duration = Duration::from_millis(1);
const THUMB_DELAY: Duration = Duration::from_millis(6);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Traffic {
    pages: AtomicUsize,
    thumbs: AtomicUsize,
    ranges: AtomicUsize,
}

struct SyntheticSource {
    fixture: SmokeHandler,
    total: usize,
    busy_replies: usize,
    unavailable_page: Option<&'static str>,
    traffic: Arc<Traffic>,
}

impl ConnectorHandler for SyntheticSource {
    fn identity(&mut self) -> gallery_ipc::Result<Identity> {
        self.fixture.identity()
    }

    fn capabilities(&mut self) -> Capabilities {
        self.fixture.capabilities()
    }

    fn channels(&mut self, account: &str) -> gallery_ipc::Result<Vec<ChannelInfo>> {
        self.fixture.channels(account)
    }

    fn page(&mut self, req: &Request) -> gallery_ipc::Result<Response> {
        self.traffic.pages.fetch_add(1, Ordering::Relaxed);
        if self.unavailable_page.is_some() && self.unavailable_page == req.channel.as_deref() {
            return Err(IpcError::DialogUnavailable);
        }
        if self.busy_replies > 0 {
            assert!(req.cursor.is_none(), "retry changed the uncommitted cursor");
            self.busy_replies -= 1;
            return Err(IpcError::SourceUnavailable);
        }
        thread::sleep(PAGE_DELAY);
        let cursor = req.cursor.as_deref().map_or(self.total + 1, |id| {
            id.parse().expect("numeric synthetic cursor")
        });
        assert_eq!(req.limit, Some(PAGE_SIZE as u32));
        let channel = req.channel.as_deref().expect("synthetic channel");
        let items: Vec<_> = (1..cursor)
            .rev()
            .take(PAGE_SIZE)
            .map(|id| MediaRow {
                id: id.to_string(),
                channel: channel.into(),
                name: format!("fixture-{id}"),
                mime: if id % 2 == 0 {
                    "image/jpeg"
                } else {
                    "video/mp4"
                }
                .into(),
                size: 100_000,
                date: id as i64,
                width: 64,
                height: 48,
                duration: 0,
                revision: "fixture-r1".into(),
                content_key: None,
            })
            .collect();
        let mut response = self.fixture.page(req)?;
        response.page = Some(PageResult {
            newest: items.first().map(|item| item.id.clone()),
            // Like Tato, keep paging until a request actually returns zero rows.
            next: items.last().map(|item| item.id.clone()),
            items,
        });
        Ok(response)
    }

    fn thumb(&mut self, req: &Request) -> gallery_ipc::Result<Response> {
        self.traffic.thumbs.fetch_add(1, Ordering::Relaxed);
        thread::sleep(THUMB_DELAY);
        let id: usize = req.message_id.as_deref().unwrap().parse().unwrap();
        if id % 17 == 0 {
            return Err(IpcError::ThumbnailUnavailable);
        }
        self.fixture.thumb(req)
    }

    fn range(&mut self, _req: &Request) -> gallery_ipc::Result<Response> {
        self.traffic.ranges.fetch_add(1, Ordering::Relaxed);
        Err(IpcError::Other(
            "preview-only must not request a media range".into(),
        ))
    }
}

struct TestDirectory(PathBuf);

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temporary_endpoint() -> (TestDirectory, String) {
    let random = fresh_challenge();
    let nonce = u64::from_le_bytes(random[..8].try_into().unwrap());
    let label = format!("gallery-sync-{nonce:016x}");
    let root = std::env::temp_dir().join(&label);
    // Create exclusively before constructing the cleanup guard.
    std::fs::create_dir(&root).unwrap();
    #[cfg(windows)]
    let endpoint = format!(r"\\.\pipe\{label}");
    #[cfg(unix)]
    let endpoint = root.join("ipc.sock").to_str().unwrap().to_owned();
    (TestDirectory(root), endpoint)
}

fn connect(endpoint: &str, secret: &InstallSecret) -> CoreResult<IpcRemote> {
    let mut client = GalleryClient::connect(Some(endpoint), secret).map_err(connector_error)?;
    let account = client.identity().map_err(connector_error)?.account;
    Ok(IpcRemote {
        max_range: client.capabilities().max_range,
        client,
        account,
        channel_remote: HashMap::new(),
    })
}

fn run_sync(total: usize, busy_replies: usize) {
    let (root, endpoint) = temporary_endpoint();
    let vault = VaultSession::create(root.0.join("vault"), b"4242", None).unwrap();

    let traffic = Arc::new(Traffic::default());
    let mut fixture = SmokeHandler::demo();
    fixture.channels.truncate(1);
    fixture.page_items.clear();
    let secret = InstallSecret::generate();
    let mut server = ConnectorServer::bind(
        Some(&endpoint),
        InstallSecret::from_bytes(*secret.as_bytes()),
    )
    .unwrap();
    let source = SyntheticSource {
        fixture,
        total,
        busy_replies,
        unavailable_page: None,
        traffic: Arc::clone(&traffic),
    };
    // The production server listens for the life of its process. This unique
    // listener ends with the test binary; the temp socket file is unlinked here.
    thread::spawn(move || server.serve(source).unwrap());

    let mut catalogue = connect(&endpoint, &secret).unwrap();
    let mut previews = connect(&endpoint, &secret).unwrap();
    let access = vault.worker_access();
    let cancel = Arc::new(AtomicBool::new(false));
    let preview_cancel = Arc::clone(&cancel);
    let (view_tx, view_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (first_thumb_tx, first_thumb_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let vault = access.open().unwrap();
        let mut cache = MediaCache::new();
        let mut ready = 0;
        ready_tx.send(()).unwrap();
        for offset in view_rx {
            let channel = vault.catalog().list_channels().unwrap().pop().unwrap();
            previews.register_channel(channel.id, channel.remote_key);
            let items = vault
                .catalog()
                .query_media(MediaScope::Library, "", false, VIEWPORT_SIZE as i64, offset)
                .unwrap();
            assert_eq!(items.len(), VIEWPORT_SIZE);
            for (position, item) in items.iter().enumerate() {
                assert_eq!(item.id, total as i64 - offset - position as i64);
                let image = fetch_remote_thumb_rgba(
                    &vault,
                    &mut cache,
                    item,
                    &mut previews,
                    Arc::clone(&preview_cancel),
                    ThumbFetchMode::PreviewOnly,
                )
                .unwrap();
                let has_preview = item.id % 17 != 0;
                assert_eq!(image.is_some(), has_preview);
                assert_eq!(
                    vault.get_chunk(&item.thumb_chunk_id()).unwrap().is_some(),
                    has_preview
                );
                if has_preview {
                    if ready == 0 {
                        first_thumb_tx.send(Instant::now()).unwrap();
                    }
                    ready += 1;
                }
            }
        }
        ready
    });
    ready_rx.recv_timeout(HANDOFF_TIMEOUT).unwrap();

    let mut progress_events = 0;
    let mut last_media = 0;
    let mut first_page = None;
    let mut first_thumb = None;
    let mut coordination_wait = Duration::ZERO;
    let mut reconnects = 0;
    let started = Instant::now();
    let summary = catalogue
        .sync_catalog(
            &vault,
            &cancel,
            |progress: SyncProgress| {
                assert_eq!(progress.channels, 1);
                assert!(progress.media >= last_media);
                if progress.media > last_media {
                    progress_events += 1;
                    if progress_events == 1 {
                        first_page = Some(started.elapsed());
                        assert_eq!(traffic.thumbs.load(Ordering::Relaxed), 0);
                        view_tx.send(0_i64).unwrap();
                    } else if progress_events == 2 {
                        view_tx.send(PAGE_SIZE as i64).unwrap();
                    }
                    last_media = progress.media;
                }
                // Wait outside the source handler, well after publishing the
                // first pages. This guarantees overlap even on a slow worker.
                if progress.media >= total.div_ceil(2) && first_thumb.is_none() {
                    let wait_started = Instant::now();
                    first_thumb = Some(first_thumb_rx.recv_timeout(HANDOFF_TIMEOUT).unwrap());
                    coordination_wait = wait_started.elapsed();
                }
            },
            || {
                reconnects += 1;
                connect(&endpoint, &secret)
            },
        )
        .unwrap();
    let sync_elapsed = started.elapsed();
    drop(view_tx);
    let ready = worker.join().unwrap();

    assert_eq!(
        summary,
        SyncSummary {
            channels: 1,
            media: total,
            unavailable: 0
        }
    );
    assert_eq!(
        reconnects, 0,
        "framed busy replies must keep the IPC session"
    );
    assert_eq!(progress_events, total.div_ceil(PAGE_SIZE));
    let pages = traffic.pages.load(Ordering::Relaxed);
    let thumbs = traffic.thumbs.load(Ordering::Relaxed);
    let ranges = traffic.ranges.load(Ordering::Relaxed);
    assert_eq!(pages, total.div_ceil(PAGE_SIZE) + 1 + busy_replies);
    assert_eq!(thumbs, 2 * VIEWPORT_SIZE);
    assert!(
        ready > 0 && ready < thumbs,
        "fixture must have previews and misses"
    );
    assert_eq!(ranges, 0);

    let reopened = vault.worker_access().open().unwrap();
    assert_eq!(
        reopened
            .catalog()
            .count_media(MediaScope::Library, "", false)
            .unwrap(),
        total as i64
    );
    let all = reopened
        .catalog()
        .query_media(MediaScope::Library, "", false, total as i64, 0)
        .unwrap();
    assert_eq!(all.len(), total);
    for (position, item) in all.iter().enumerate() {
        assert_eq!(item.id, (total - position) as i64);
    }

    let first_page = first_page.unwrap();
    let first_thumb = first_thumb.unwrap().duration_since(started);
    assert!(first_page < first_thumb && first_thumb < sync_elapsed);
    println!(
        "synthetic_sync files={total} pages={pages} busy_replies={busy_replies} thumbs={thumbs} ready={ready} ranges={ranges} first_page_ms={} first_visible_thumb_ms={} catalogue_ms={} coordination_wait_ms={} injected_page_ms={} injected_thumb_ms={}",
        first_page.as_millis(),
        first_thumb.as_millis(),
        sync_elapsed.as_millis(),
        coordination_wait.as_millis(),
        PAGE_DELAY.as_millis(),
        THUMB_DELAY.as_millis(),
    );
}

#[test]
fn synthetic_catalogue_pages_and_visible_thumbs_progress_after_busy_replies() {
    run_sync(150, 4);
}

#[test]
fn unavailable_dialogs_preserve_cached_rows_and_do_not_stop_other_channels() {
    let (root, endpoint) = temporary_endpoint();
    let vault = VaultSession::create(root.0.join("vault"), b"4242", None).unwrap();
    let catalog = vault.catalog();
    let mut fixture = SmokeHandler::demo();
    fixture.channels = [
        ("fixture-first", "First channel", false),
        ("fixture-skipped", "Unavailable channel", true),
        ("fixture-late", "Late channel", false),
        ("fixture-last", "Last channel", false),
    ]
    .into_iter()
    .map(|(id, title, unavailable)| ChannelInfo {
        id: id.into(),
        title: title.into(),
        peer_key: None,
        unavailable,
    })
    .collect();
    fixture.page_items.clear();
    catalog.bind_tato_account(&fixture.account).unwrap();
    let preexisting: Vec<_> = ["fixture-skipped", "fixture-late"]
        .into_iter()
        .map(|id| {
            let channel = catalog.ensure_channel(id, "Saved title").unwrap();
            let item = MediaItem {
                id: 80,
                channel,
                name: "Cached fixture".into(),
                mime: "image/jpeg".into(),
                size: 150,
                date: 80,
                width: 1,
                height: 1,
                duration: 0,
                revision: "fixture-r1".into(),
                content_key: String::new(),
            };
            let mut scan = catalog.begin_sync(channel).unwrap();
            assert!(!catalog
                .commit_page(channel, &mut scan, &[item], Some(70), 80)
                .unwrap());
            channel
        })
        .collect();
    let traffic = Arc::new(Traffic::default());
    let source = SyntheticSource {
        fixture,
        total: 1,
        busy_replies: 0,
        unavailable_page: Some("fixture-late"),
        traffic: Arc::clone(&traffic),
    };
    let secret = InstallSecret::generate();
    let mut server = ConnectorServer::bind(
        Some(&endpoint),
        InstallSecret::from_bytes(*secret.as_bytes()),
    )
    .unwrap();
    thread::spawn(move || server.serve(source).unwrap());
    let mut remote = connect(&endpoint, &secret).unwrap();
    let summary = remote
        .sync_catalog(
            &vault,
            &AtomicBool::new(false),
            |_| {},
            || panic!("an unavailable dialog must not reconnect"),
        )
        .unwrap();
    assert_eq!(
        summary,
        SyncSummary {
            channels: 2,
            media: 2,
            unavailable: 2
        }
    );
    assert_eq!(traffic.pages.load(Ordering::Relaxed), 5);
    assert_eq!(traffic.thumbs.load(Ordering::Relaxed), 0);
    assert_eq!(traffic.ranges.load(Ordering::Relaxed), 0);
    for channel in preexisting {
        assert_eq!(catalog.begin_sync(channel).unwrap().cursor, 70);
        let saved = catalog.list_media(Some(channel), 10).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].id, 80);
        assert_eq!(saved[0].name, "Cached fixture");
    }
    let channels = catalog.list_channels().unwrap();
    let skipped = channels
        .iter()
        .find(|ch| ch.remote_key == "fixture-skipped")
        .unwrap();
    assert_eq!(skipped.title, "Saved title");
    for id in ["fixture-first", "fixture-last"] {
        let channel = channels.iter().find(|ch| ch.remote_key == id).unwrap();
        assert!(catalog.get_media(channel.id, 1).unwrap().is_some());
    }
}

#[test]
#[ignore = "100,000-entry benchmark, run explicitly"]
fn synthetic_catalogue_100000_files() {
    run_sync(100_000, 0);
}
